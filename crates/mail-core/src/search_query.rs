//! The search box's query language.
//!
//! Free words match as prefixes (`plan` finds "planning"), `"an exact phrase"`
//! matches as typed, and `-word` leaves out messages that have it. Operators
//! narrow the search, Gmail style: `from:`, `to:` (To, Cc and Bcc), `cc:`,
//! `subject:`, `filename:`, `has:attachment`, `is:unread`/`is:read`/`is:flagged`,
//! `in:` (a folder role such as `sent`, or a folder's name), `before:`/`after:`
//! (`YYYY-MM-DD`) and `older_than:`/`newer_than:` (`7d`, `2w`, `3m`, `1y`).
//! Operator values may be quoted (`from:"Priya Shah"`), and any term may be negated.
//! A `word:` that is not an operator is plain text.
//!
//! [`SearchQuery::parse`] turns what was typed into terms. The terms become an FTS5
//! MATCH expression for the cache (every text goes in as a quoted FTS string, so no
//! input can be an FTS syntax error), checks on loaded messages, highlight ranges, and
//! IMAP SEARCH keys (`imap_smtp::search_criteria`).

use crate::model::{FolderRole, MailboxInfo, Message, Thread};
use jiff::civil::Date;
use jiff::{Span, Zoned};
use std::collections::HashSet;
use std::ops::Range;

/// Where a text term looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    /// Anywhere: subject, sender, recipients, attachment names and body.
    Any,
    From,
    /// To, Cc and Bcc.
    To,
    Cc,
    Subject,
    Filename,
}

impl Field {
    /// The `messages_fts` column the field searches; `None` for all of them.
    fn fts_column(self) -> Option<&'static str> {
        match self {
            Self::Any => None,
            Self::From => Some("sender"),
            Self::To | Self::Cc => Some("recipients"),
            Self::Subject => Some("subject"),
            Self::Filename => Some("attachments"),
        }
    }
}

/// Words to find.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextTerm {
    pub field: Field,
    pub text: String,
    /// Whether the last word may be the start of a longer one. Only a quoted free
    /// phrase must match exactly.
    pub prefix: bool,
    pub negated: bool,
}

impl TextTerm {
    /// The words of the term, lowercased.
    pub fn words(&self) -> Vec<String> {
        words(&self.text).into_iter().map(|(_, w)| w).collect()
    }
}

/// A message state an `is:` or `has:` operator asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Attachment,
    Unread,
    Read,
    Flagged,
}

/// One side of a date range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateBound {
    /// `before:`/`older_than:` (earlier than `epoch`) or `after:`/`newer_than:`
    /// (at `epoch` or later).
    pub before: bool,
    /// Seconds since the epoch, compared with the message's date.
    pub epoch: i64,
    /// The local day of the bound, for IMAP's day-granular SINCE and BEFORE.
    pub day: Date,
}

impl DateBound {
    fn holds(&self, sort_epoch: i64) -> bool {
        if self.before {
            sort_epoch < self.epoch
        } else {
            sort_epoch >= self.epoch
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Flag(Flag),
    Date(DateBound),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterTerm {
    pub filter: Filter,
    pub negated: bool,
}

/// Where `in:` looks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Role(FolderRole),
    /// A folder by name: its full name or its last part, ignoring case.
    Folder(String),
    /// Every folder, Trash and Junk included (`in:anywhere`).
    Anywhere,
}

impl Location {
    fn parse(value: &str) -> Self {
        let role = match value.to_lowercase().as_str() {
            "inbox" => FolderRole::Inbox,
            "sent" => FolderRole::Sent,
            "archive" | "archived" => FolderRole::Archive,
            "trash" | "bin" | "deleted" => FolderRole::Trash,
            "junk" | "spam" => FolderRole::Junk,
            "drafts" | "draft" => FolderRole::Drafts,
            "flagged" | "starred" => FolderRole::Flagged,
            "important" => FolderRole::Important,
            "outbox" => FolderRole::Outbox,
            "notes" => FolderRole::Notes,
            "anywhere" | "all" => return Self::Anywhere,
            _ => return Self::Folder(value.to_string()),
        };
        Self::Role(role)
    }

    /// Server mailboxes `in:` names among `mailboxes` (all accounts'). A role means
    /// the mailboxes with that role; `Anywhere` and the virtual Flagged folder name none.
    pub fn mailboxes<'a>(&self, mailboxes: &'a [MailboxInfo]) -> Vec<&'a MailboxInfo> {
        mailboxes
            .iter()
            .filter(|mb| match self {
                Self::Role(FolderRole::Flagged) | Self::Anywhere => false,
                Self::Role(role) => mb.role == Some(*role),
                Self::Folder(name) => folder_name_matches(mb, name),
            })
            .collect()
    }

    /// Whether this copy of a message, in `account_id`, is in the location.
    pub fn holds_message(&self, account_id: &str, m: &Message, mailboxes: &[MailboxInfo]) -> bool {
        match self {
            Self::Role(role) => m.in_role(*role),
            Self::Anywhere => true,
            Self::Folder(name) => mailboxes
                .iter()
                .filter(|mb| mb.account_id == account_id && folder_name_matches(mb, name))
                .any(|mb| m.in_mailbox(&mb.name)),
        }
    }

    /// Whether the conversation shows up in the location.
    pub fn holds_thread(&self, t: &Thread, mailboxes: &[MailboxInfo]) -> bool {
        t.messages
            .iter()
            .any(|m| self.holds_message(&t.account_id, m, mailboxes))
    }
}

fn folder_name_matches(mb: &MailboxInfo, name: &str) -> bool {
    let name = name.to_lowercase();
    mb.name.to_lowercase() == name || mb.leaf_name().to_lowercase() == name
}

/// Whether a message counts for "All mail": anywhere but Trash and Junk.
pub fn in_all_mail(m: &Message) -> bool {
    !m.is_trashed() && !m.in_role(FolderRole::Junk)
}

/// A parsed search: every term must hold for a message to match.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    pub text: Vec<TextTerm>,
    pub filters: Vec<FilterTerm>,
    /// `in:` folders, searched instead of the folder (or all mail) the search box is
    /// set to. A conversation in any of them is in.
    pub locations: Vec<Location>,
    /// `-in:` folders: their messages never match.
    pub excluded: Vec<Location>,
}

/// The operators the parser knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Text(Field),
    Has,
    Is,
    In,
    Before,
    After,
    OlderThan,
    NewerThan,
}

impl Op {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "from" => Self::Text(Field::From),
            "to" => Self::Text(Field::To),
            "cc" => Self::Text(Field::Cc),
            "subject" => Self::Text(Field::Subject),
            "filename" => Self::Text(Field::Filename),
            "has" => Self::Has,
            "is" => Self::Is,
            "in" => Self::In,
            "before" => Self::Before,
            "after" => Self::After,
            "older_than" => Self::OlderThan,
            "newer_than" => Self::NewerThan,
            _ => return None,
        })
    }
}

/// `chars[at]` is a double quote: the text up to the closing quote (or the end, when
/// the quote is never closed) and the index after it.
fn read_quoted(chars: &[char], at: usize) -> (String, usize) {
    let start = at + 1;
    let mut end = start;
    while end < chars.len() && chars[end] != '"' {
        end += 1;
    }
    let text = chars[start..end].iter().collect();
    (text, (end + 1).min(chars.len()))
}

impl SearchQuery {
    /// Parses what was typed in the search box. `now` anchors `older_than:` and
    /// `newer_than:`, and its time zone decides where `before:`/`after:` days start.
    pub fn parse(input: &str, now: &Zoned) -> Self {
        let chars: Vec<char> = input.chars().filter(|c| !c.is_control()).collect();
        let mut q = Self::default();
        let mut i = 0;
        while i < chars.len() {
            if chars[i].is_whitespace() {
                i += 1;
                continue;
            }
            let negated = chars[i] == '-' && chars.get(i + 1).is_some_and(|c| !c.is_whitespace());
            if negated {
                i += 1;
            }
            if chars[i] == '"' {
                let (phrase, next) = read_quoted(&chars, i);
                i = next;
                q.push_text(Field::Any, phrase, false, negated);
                continue;
            }
            let start = i;
            while i < chars.len() && !chars[i].is_whitespace() && !matches!(chars[i], ':' | '"') {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect::<String>().to_lowercase();
            if chars.get(i) == Some(&':')
                && let Some(op) = Op::from_name(&name)
            {
                i += 1;
                let value = if chars.get(i) == Some(&'"') {
                    let (value, next) = read_quoted(&chars, i);
                    i = next;
                    value
                } else {
                    let value_start = i;
                    while i < chars.len() && !chars[i].is_whitespace() {
                        i += 1;
                    }
                    chars[value_start..i].iter().collect()
                };
                let value = value.trim();
                // `from:` with nothing after it yet: no term.
                if !value.is_empty() && !q.push_operator(op, value, negated, now) {
                    // A value the operator does not take is plain text.
                    let raw: String = chars[start..i].iter().collect();
                    q.push_text(Field::Any, raw, true, negated);
                }
                continue;
            }
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            q.push_text(Field::Any, word, true, negated);
        }
        q
    }

    /// [`Self::parse`] at the current time, in the local time zone.
    pub fn parse_now(input: &str) -> Self {
        Self::parse(input, &Zoned::now())
    }

    /// Plain words only, no operators: every word a prefix that must match.
    pub fn words_only(input: &str) -> Self {
        let mut q = Self::default();
        for word in input.split_whitespace() {
            let word: String = word.chars().filter(|c| !c.is_control()).collect();
            q.push_text(Field::Any, word, true, false);
        }
        q
    }

    fn push_text(&mut self, field: Field, text: String, prefix: bool, negated: bool) {
        // Text without a letter or digit has no words to find.
        if text.chars().any(char::is_alphanumeric) {
            self.text.push(TextTerm {
                field,
                text: text.trim().to_string(),
                prefix,
                negated,
            });
        }
    }

    /// Adds `op:value`. `false` when the operator does not take that value.
    fn push_operator(&mut self, op: Op, value: &str, negated: bool, now: &Zoned) -> bool {
        let filter = match op {
            Op::Text(field) => {
                self.push_text(field, value.to_string(), true, negated);
                return true;
            }
            Op::In => {
                let location = Location::parse(value);
                if negated {
                    self.excluded.push(location);
                } else {
                    self.locations.push(location);
                }
                return true;
            }
            Op::Has => match value.to_lowercase().as_str() {
                "attachment" | "attachments" => Filter::Flag(Flag::Attachment),
                _ => return false,
            },
            Op::Is => match value.to_lowercase().as_str() {
                "unread" => Filter::Flag(Flag::Unread),
                "read" => Filter::Flag(Flag::Read),
                "flagged" | "starred" => Filter::Flag(Flag::Flagged),
                _ => return false,
            },
            Op::Before | Op::After => {
                let Some(day) = parse_day(value) else {
                    return false;
                };
                let Ok(start) = day.to_zoned(now.time_zone().clone()) else {
                    return false;
                };
                Filter::Date(DateBound {
                    before: op == Op::Before,
                    epoch: start.timestamp().as_second(),
                    day,
                })
            }
            Op::OlderThan | Op::NewerThan => {
                let Some(cutoff) = parse_age(value).and_then(|span| now.checked_sub(span).ok())
                else {
                    return false;
                };
                Filter::Date(DateBound {
                    before: op == Op::OlderThan,
                    epoch: cutoff.timestamp().as_second(),
                    day: cutoff.date(),
                })
            }
        };
        self.filters.push(FilterTerm { filter, negated });
        true
    }

    /// Nothing to search for (an empty box, or only `from:` with no value yet).
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
            && self.filters.is_empty()
            && self.locations.is_empty()
            && self.excluded.is_empty()
    }

    /// FTS5 MATCH expression every matching row must satisfy: the text terms that
    /// are not negated. `None` when there are none. `cc:` is left out: the index keeps
    /// To and Cc in one column, so [`Self::matches_message`] checks it.
    pub fn fts_include(&self) -> Option<String> {
        let terms: Vec<String> = self
            .text
            .iter()
            .filter(|t| !t.negated && t.field != Field::Cc)
            .map(|t| format!("({})", fts_phrase(t)))
            .collect();
        (!terms.is_empty()).then(|| terms.join(" AND "))
    }

    /// FTS5 MATCH expression for rows to leave out: any negated text term.
    pub fn fts_exclude(&self) -> Option<String> {
        let terms: Vec<String> = self
            .text
            .iter()
            .filter(|t| t.negated && t.field != Field::Cc)
            .map(|t| format!("({})", fts_phrase(t)))
            .collect();
        (!terms.is_empty()).then(|| terms.join(" OR "))
    }

    /// Whether one message matches. `check` says who decides the text terms.
    /// Locations are the caller's business, except `-in:` ([`Self::excluded`]),
    /// checked here against `mailboxes`.
    pub fn matches_message(
        &self,
        account_id: &str,
        m: &Message,
        check: &TextCheck<'_>,
        mailboxes: &[MailboxInfo],
    ) -> bool {
        if !self
            .filters
            .iter()
            .all(|f| filter_holds(&f.filter, m) != f.negated)
        {
            return false;
        }
        if self
            .excluded
            .iter()
            .any(|loc| loc.holds_message(account_id, m, mailboxes))
        {
            return false;
        }
        let in_memory = |pick: &dyn Fn(&TextTerm) -> bool| {
            self.text
                .iter()
                .filter(|t| pick(t))
                .all(|t| term_in_message(t, m) != t.negated)
        };
        match check {
            TextCheck::Index(hits) => {
                let mut ids = std::iter::once(m.id.as_str())
                    .chain(m.copies.iter().map(|c| c.row_id.as_str()));
                let included = hits
                    .include
                    .as_ref()
                    .is_none_or(|inc| ids.clone().any(|id| inc.contains(id)));
                included
                    && !ids.any(|id| hits.exclude.contains(id))
                    && in_memory(&|t| t.field == Field::Cc)
            }
            TextCheck::Memory => in_memory(&|_| true),
            TextCheck::Server => in_memory(&|t| t.field == Field::Filename),
        }
    }

    /// Byte ranges of `text` to highlight as matches, sorted and apart. `part` says
    /// what `text` is, so `from:` terms light up only in senders, say.
    pub fn highlight_ranges(&self, text: &str, part: Part) -> Vec<Range<usize>> {
        let hay = words(text);
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for term in self.text.iter().filter(|t| !t.negated) {
            let applies = matches!(
                (term.field, part),
                (Field::Any, _)
                    | (Field::Subject, Part::Subject)
                    | (Field::From, Part::Sender)
                    | (Field::To | Field::Cc, Part::Recipients)
                    | (Field::Filename, Part::Filename)
            );
            if applies {
                ranges.extend(match_ranges(text, &hay, &term.words(), term.prefix));
            }
        }
        ranges.sort_by_key(|r| (r.start, r.end));
        let mut merged: Vec<Range<usize>> = Vec::new();
        for r in ranges {
            match merged.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => merged.push(r),
            }
        }
        merged
    }

    /// Whether any term asks for a highlight (a text term that is not negated).
    pub fn highlights_anything(&self) -> bool {
        self.text.iter().any(|t| !t.negated)
    }
}

/// What a piece of text shown for a message is, for [`SearchQuery::highlight_ranges`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Subject,
    Sender,
    Recipients,
    Filename,
    Body,
}

/// Rows of the cache's full-text index (`messages_fts.msg_id`) the text terms
/// matched, from `MailDb::search_index`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexHits {
    /// Rows matching every text term that is not negated; `None` when there is none.
    pub include: Option<HashSet<String>>,
    /// Rows matching a negated text term.
    pub exclude: HashSet<String>,
}

/// Who decides whether a message has the words a search asks for.
#[derive(Debug, Clone, Copy)]
pub enum TextCheck<'a> {
    /// The cache's full-text index.
    Index(&'a IndexHits),
    /// The message itself, loaded in memory (the sample mailbox, or no cache).
    Memory,
    /// The server, which found the message: only attachment names, which IMAP
    /// cannot search for, are checked here.
    Server,
}

/// The term as an FTS5 query: a quoted string (quotes doubled), with `*` for a
/// prefix, under its column filter.
fn fts_phrase(term: &TextTerm) -> String {
    let quoted = format!(
        "\"{}\"{}",
        term.text.replace('"', "\"\""),
        if term.prefix { "*" } else { "" }
    );
    match term.field.fts_column() {
        None => quoted,
        Some(column) => format!("{{{column}}} : {quoted}"),
    }
}

fn filter_holds(filter: &Filter, m: &Message) -> bool {
    match filter {
        Filter::Flag(Flag::Unread) => m.unread,
        Filter::Flag(Flag::Read) => !m.unread,
        Filter::Flag(Flag::Flagged) => m.flagged,
        Filter::Flag(Flag::Attachment) => {
            // A part without a Content-ID is always listed; only inline images need
            // the (slower) look at the HTML.
            m.attachments.iter().any(|a| a.content_id.is_none())
                || (!m.attachments.is_empty() && !m.visible_attachments().is_empty())
        }
        Filter::Date(bound) => bound.holds(m.sort_epoch),
    }
}

/// Whether the term's words are in the message, the way the index would find them.
fn term_in_message(term: &TextTerm, m: &Message) -> bool {
    let needle = term.words();
    if needle.is_empty() {
        return false;
    }
    let has = |text: &str| !match_ranges(text, &words(text), &needle, term.prefix).is_empty();
    let addresses = |list: &[crate::model::Address]| list.iter().any(|a| has(&a.display_full()));
    let from = || has(&m.from.display_full());
    let to = || addresses(&m.to) || addresses(&m.cc) || addresses(&m.bcc);
    let files = || m.attachments.iter().any(|a| has(&a.filename));
    match term.field {
        Field::From => from(),
        Field::To => to(),
        Field::Cc => addresses(&m.cc),
        Field::Subject => has(&m.subject),
        Field::Filename => files(),
        Field::Any => {
            has(&m.subject) || from() || to() || files() || {
                let body = m.plain_text();
                has(&body)
            }
        }
    }
}

/// The words of `text` (runs of letters and digits, as the index splits them),
/// lowercased, with their byte ranges.
fn words(text: &str) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s..i, text[s..i].to_lowercase()));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s..text.len(), text[s..].to_lowercase()));
    }
    out
}

/// Where the words `needle` follow one another in `text` (split into `hay`): byte
/// ranges from the first word to the end of the last, of which only the matching
/// start is covered when `prefix`.
fn match_ranges(
    text: &str,
    hay: &[(Range<usize>, String)],
    needle: &[String],
    prefix: bool,
) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let n = needle.len();
    if n == 0 || hay.len() < n {
        return out;
    }
    for i in 0..=hay.len() - n {
        let whole = (0..n - 1).all(|j| hay[i + j].1 == needle[j]);
        let (last_range, last) = &hay[i + n - 1];
        let tail = &needle[n - 1];
        if !whole
            || !(if prefix {
                last.starts_with(tail.as_str())
            } else {
                last == tail
            })
        {
            continue;
        }
        let end = if prefix && last != tail {
            prefix_end(&text[last_range.clone()], tail)
                .map_or(last_range.end, |len| last_range.start + len)
        } else {
            last_range.end
        };
        out.push(hay[i].0.start..end);
    }
    out
}

/// Bytes of `word` whose lowercase form starts with `tail`, when that is a whole
/// number of `word`'s characters.
fn prefix_end(word: &str, tail: &str) -> Option<usize> {
    let mut lower = String::new();
    for (i, c) in word.char_indices() {
        lower.extend(c.to_lowercase());
        if lower.len() >= tail.len() {
            return lower.starts_with(tail).then_some(i + c.len_utf8());
        }
    }
    None
}

/// `2026-01-31` or `2026/01/31`.
fn parse_day(value: &str) -> Option<Date> {
    let value = value.replace('/', "-");
    let mut parts = value.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || y.len() != 4 {
        return None;
    }
    Date::new(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?).ok()
}

/// `7d`, `2w`, `3m` or `1y`.
fn parse_age(value: &str) -> Option<Span> {
    let value = value.to_lowercase();
    let unit = value.chars().last()?;
    let n: i64 = value[..value.len() - unit.len_utf8()].parse().ok()?;
    if !(0..=100_000).contains(&n) {
        return None;
    }
    match unit {
        'd' => Span::new().try_days(n).ok(),
        'w' => Span::new().try_weeks(n).ok(),
        'm' => Span::new().try_months(n).ok(),
        'y' => Span::new().try_years(n).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Address, Attachment, BodyBlock, MessageCopy};
    use rusqlite::Connection;

    fn now() -> Zoned {
        "2026-12-03T12:00:00+00:00[UTC]".parse().unwrap()
    }

    fn parse(s: &str) -> SearchQuery {
        SearchQuery::parse(s, &now())
    }

    fn text(field: Field, s: &str, prefix: bool, negated: bool) -> TextTerm {
        TextTerm {
            field,
            text: s.to_string(),
            prefix,
            negated,
        }
    }

    fn epoch(s: &str) -> i64 {
        s.parse::<Zoned>().unwrap().timestamp().as_second()
    }

    #[test]
    fn free_words_phrases_and_exclusions() {
        let q = parse(r#"invoice "q3 report" -draft -"old news""#);
        assert_eq!(
            q.text,
            vec![
                text(Field::Any, "invoice", true, false),
                text(Field::Any, "q3 report", false, false),
                text(Field::Any, "draft", true, true),
                text(Field::Any, "old news", false, true),
            ]
        );
        assert!(q.filters.is_empty() && q.locations.is_empty());
        // A lone dash and punctuation are not words.
        assert!(parse(" - ... !! ").is_empty());
        assert!(parse("").is_empty());
    }

    #[test]
    fn text_operators_and_quoted_values() {
        let q = parse(
            r#"from:alex TO:priya@northwind.example cc:"Sam Lee" subject:"Q4 plan" filename:report.pdf"#,
        );
        assert_eq!(
            q.text,
            vec![
                text(Field::From, "alex", true, false),
                text(Field::To, "priya@northwind.example", true, false),
                text(Field::Cc, "Sam Lee", true, false),
                text(Field::Subject, "Q4 plan", true, false),
                text(Field::Filename, "report.pdf", true, false),
            ]
        );
        let q = parse("-from:newsletter");
        assert_eq!(q.text, vec![text(Field::From, "newsletter", true, true)]);
        // An operator still waiting for its value adds nothing.
        assert!(parse("from:").is_empty());
        assert!(parse(r#"from:"" to:  "#).is_empty());
        // Unknown operators and values are plain text.
        let q = parse("re:budget is:banana http://x.org");
        assert_eq!(
            q.text,
            vec![
                text(Field::Any, "re:budget", true, false),
                text(Field::Any, "is:banana", true, false),
                text(Field::Any, "http://x.org", true, false),
            ]
        );
    }

    #[test]
    fn flags_and_folders() {
        let q = parse(
            "has:attachment is:unread -is:flagged is:Starred is:read in:sent -in:trash in:Projects/2026 in:anywhere",
        );
        let flags: Vec<(Filter, bool)> = q.filters.iter().map(|f| (f.filter, f.negated)).collect();
        assert_eq!(
            flags,
            vec![
                (Filter::Flag(Flag::Attachment), false),
                (Filter::Flag(Flag::Unread), false),
                (Filter::Flag(Flag::Flagged), true),
                (Filter::Flag(Flag::Flagged), false),
                (Filter::Flag(Flag::Read), false),
            ]
        );
        assert_eq!(
            q.locations,
            vec![
                Location::Role(FolderRole::Sent),
                Location::Folder("Projects/2026".into()),
                Location::Anywhere,
            ]
        );
        assert_eq!(q.excluded, vec![Location::Role(FolderRole::Trash)]);
        assert!(q.text.is_empty());
        let q = parse(r#"in:"Old receipts" in:spam in:bin"#);
        assert_eq!(
            q.locations,
            vec![
                Location::Folder("Old receipts".into()),
                Location::Role(FolderRole::Junk),
                Location::Role(FolderRole::Trash),
            ]
        );
    }

    #[test]
    fn dates_and_ages() {
        let q =
            parse("after:2026-01-31 before:2026/03/01 newer_than:2w older_than:1y -newer_than:3m");
        let bounds: Vec<(DateBound, bool)> = q
            .filters
            .iter()
            .map(|f| match f.filter {
                Filter::Date(b) => (b, f.negated),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(bounds[0].0.epoch, epoch("2026-01-31T00:00:00+00:00[UTC]"));
        assert!(!bounds[0].0.before);
        assert_eq!(bounds[0].0.day, Date::new(2026, 1, 31).unwrap());
        assert_eq!(bounds[1].0.epoch, epoch("2026-03-01T00:00:00+00:00[UTC]"));
        assert!(bounds[1].0.before);
        assert_eq!(bounds[2].0.epoch, epoch("2026-11-19T12:00:00+00:00[UTC]"));
        assert!(!bounds[2].0.before);
        assert_eq!(bounds[3].0.epoch, epoch("2025-12-03T12:00:00+00:00[UTC]"));
        assert!(bounds[3].0.before);
        assert_eq!(bounds[4].0.epoch, epoch("2026-09-03T12:00:00+00:00[UTC]"));
        assert!(bounds[4].1);
        // Days start in the given time zone.
        let berlin: Zoned = "2026-12-03T12:00:00+01:00[Europe/Berlin]".parse().unwrap();
        let q = SearchQuery::parse("after:2026-07-01", &berlin);
        let Filter::Date(b) = q.filters[0].filter else {
            panic!()
        };
        assert_eq!(b.epoch, epoch("2026-06-30T22:00:00+00:00[UTC]"));
        // Bad dates and ages are plain text.
        let q = parse("after:2026-02-30 before:yesterday older_than:5x newer_than:d");
        assert!(q.filters.is_empty());
        assert_eq!(q.text.len(), 4);
        assert!(parse("older_than:99999999999d").filters.is_empty());
    }

    #[test]
    fn unbalanced_quotes_and_odd_input() {
        let q = parse(r#""unclosed phrase"#);
        assert_eq!(
            q.text,
            vec![text(Field::Any, "unclosed phrase", false, false)]
        );
        let q = parse(r#"from:"Alex"#);
        assert_eq!(q.text, vec![text(Field::From, "Alex", true, false)]);
        let q = parse("a\u{0}b\r\nc");
        assert_eq!(q.text, vec![text(Field::Any, "abc", true, false)]);
        let q = parse(r#"ab"cd ef""#);
        assert_eq!(q.text[0].text, r#"ab"cd"#);
    }

    /// Junk never becomes an FTS5 syntax error: every expression runs against a real
    /// FTS5 table.
    #[test]
    fn junk_input_is_never_an_fts_error() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE messages_fts USING fts5(msg_id UNINDEXED, thread_id UNINDEXED,
                subject, sender, recipients, attachments, body_text);
             INSERT INTO messages_fts VALUES ('1', 't', 'Q4 planning', 'Alex <alex@x.org>',
                'Priya <priya@y.org>', 'report.pdf', 'NEAR AND OR NOT 東京都 café');",
        )
        .unwrap();
        let inputs = [
            r#"""#,
            r#""""#,
            r#""a"b"c"#,
            "*",
            "a*",
            "*a",
            "(",
            ")",
            "(a OR b",
            "NEAR",
            "NEAR(a b)",
            "AND",
            "OR",
            "NOT",
            "a AND NOT b",
            "-NOT",
            "^start",
            "col:val",
            "{subject}: x",
            "subject:{",
            "from:\"",
            "from:\"\"\"",
            "😀",
            "😀 a😀b",
            "東京",
            "東京都",
            "café",
            "\\",
            "'",
            "a'b",
            "--x",
            "- -",
            ":::",
            "from:(a",
            "filename:*",
            "-subject:\"NEAR\"",
            "q4 -\"",
            "\u{0345}",
        ];
        for input in inputs {
            let q = parse(input);
            for expr in [q.fts_include(), q.fts_exclude()].into_iter().flatten() {
                let n: Result<i64, _> = conn.query_row(
                    "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH ?1",
                    [&expr],
                    |r| r.get(0),
                );
                assert!(n.is_ok(), "{input:?} -> {expr:?}: {n:?}");
            }
        }
        let count = |input: &str| -> i64 {
            let expr = parse(input).fts_include().unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH ?1",
                [&expr],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(count("NEAR AND"), 1, "operator words are plain words");
        assert_eq!(count("東京"), 1, "a CJK run matches by its start");
        assert_eq!(count("cafe"), 1, "accents fold");
        assert_eq!(count("from:alex@x.org"), 1);
        assert_eq!(count("from:priya"), 0);
        assert_eq!(count("to:priya"), 1);
        assert_eq!(count("filename:report"), 1);
        assert_eq!(count("subject:report"), 0);
        assert_eq!(count("\"q4 planning\""), 1);
        assert_eq!(count("\"q4 plan\""), 0, "a phrase is exact");
        assert_eq!(count("q4 plan"), 1, "words are prefixes");
    }

    #[test]
    fn fts_expressions() {
        let q = parse(r#"plan "q3 report" from:alex -draft -to:bob cc:sam"#);
        assert_eq!(
            q.fts_include().as_deref(),
            Some(r#"("plan"*) AND ("q3 report") AND ({sender} : "alex"*)"#)
        );
        assert_eq!(
            q.fts_exclude().as_deref(),
            Some(r#"("draft"*) OR ({recipients} : "bob"*)"#)
        );
        assert_eq!(
            parse(r#"a"b"#).fts_include().as_deref(),
            Some(r#"("a""b"*)"#)
        );
        assert_eq!(parse("is:unread").fts_include(), None);
    }

    fn message() -> Message {
        Message {
            id: "acc:INBOX:1".into(),
            from: Address::new("Alex Moreno", "alex@northwind.example"),
            to: vec![Address::new("Priya Shah", "priya@northwind.example")],
            cc: vec![Address::from_email("sam@northwind.example")],
            subject: "Q4 planning notes".into(),
            body_blocks: vec![BodyBlock::Paragraph("The budget moved to Friday.".into())],
            attachments: vec![Attachment {
                filename: "q4-budget.xlsx".into(),
                ..Default::default()
            }],
            sort_epoch: epoch("2026-11-20T09:00:00+00:00[UTC]"),
            unread: true,
            copies: vec![
                MessageCopy {
                    row_id: "acc:INBOX:1".into(),
                    folder: FolderRole::Inbox,
                    imap_mailbox: Some("INBOX".into()),
                    imap_uid: Some(1),
                },
                MessageCopy {
                    row_id: "acc:Archive:7".into(),
                    folder: FolderRole::Archive,
                    imap_mailbox: Some("Archive".into()),
                    imap_uid: Some(7),
                },
            ],
            ..Default::default()
        }
    }

    fn mem(q: &str) -> bool {
        parse(q).matches_message("acc", &message(), &TextCheck::Memory, &[])
    }

    #[test]
    fn messages_match_in_memory() {
        assert!(mem("plan"));
        assert!(mem("from:alex"));
        assert!(mem("from:northwind.example"));
        assert!(!mem("from:priya"));
        assert!(mem("to:priya"));
        assert!(mem("to:sam"), "to: covers Cc");
        assert!(mem("cc:sam"));
        assert!(!mem("cc:priya"));
        assert!(mem("subject:\"q4 planning\""));
        assert!(!mem("subject:budget"));
        assert!(mem("budget"), "body and attachment names");
        assert!(mem("filename:xlsx"));
        assert!(!mem("filename:pdf"));
        assert!(mem("\"moved to friday\""));
        assert!(!mem("\"moved to fri\""));
        assert!(mem("\"moved to\" fri"));
        assert!(!mem("plan -friday"));
        assert!(mem("has:attachment is:unread -is:flagged"));
        assert!(!mem("is:read"));
        assert!(mem("after:2026-11-20 before:2026-11-21 newer_than:2w"));
        assert!(!mem("newer_than:1w"));
        assert!(mem("older_than:1w"));
        assert!(!mem("-older_than:1w"));
        assert!(
            !mem("-in:inbox"),
            "a copy in an excluded folder rules it out"
        );
        assert!(mem("-in:trash"));
    }

    #[test]
    fn index_hits_decide_text_and_cc_is_checked_in_memory() {
        let m = message();
        let hits = IndexHits {
            include: Some(HashSet::from(["acc:Archive:7".to_string()])),
            exclude: HashSet::new(),
        };
        let check = TextCheck::Index(&hits);
        assert!(
            parse("anything").matches_message("acc", &m, &check, &[]),
            "any copy counts"
        );
        assert!(parse("anything cc:sam").matches_message("acc", &m, &check, &[]));
        assert!(!parse("anything cc:priya").matches_message("acc", &m, &check, &[]));
        assert!(!parse("anything is:read").matches_message("acc", &m, &check, &[]));
        let none = IndexHits {
            include: Some(HashSet::new()),
            exclude: HashSet::new(),
        };
        assert!(!parse("x").matches_message("acc", &m, &TextCheck::Index(&none), &[]));
        let excluded = IndexHits {
            include: None,
            exclude: HashSet::from(["acc:INBOX:1".to_string()]),
        };
        assert!(!parse("-x").matches_message("acc", &m, &TextCheck::Index(&excluded), &[]));
        // The server found the words; attachment names are still checked.
        assert!(parse("zzz from:nobody").matches_message("acc", &m, &TextCheck::Server, &[]));
        assert!(!parse("zzz filename:pdf").matches_message("acc", &m, &TextCheck::Server, &[]));
        assert!(!parse("zzz is:read").matches_message("acc", &m, &TextCheck::Server, &[]));
    }

    #[test]
    fn folders_by_role_and_name() {
        let mb = |account: &str, name: &str, role: Option<FolderRole>| MailboxInfo {
            account_id: account.into(),
            name: name.into(),
            delimiter: Some("/".into()),
            role,
            unread_count: 0,
        };
        let boxes = vec![
            mb("acc", "INBOX", Some(FolderRole::Inbox)),
            mb("acc", "Archive", Some(FolderRole::Archive)),
            mb("acc", "Projects/Kickoff", None),
            mb("other", "Kickoff", None),
        ];
        let m = message();
        let kickoff = Location::parse("kickoff");
        assert_eq!(kickoff.mailboxes(&boxes).len(), 2);
        assert!(!kickoff.holds_message("acc", &m, &boxes));
        let mut filed = m.clone();
        filed.copies[1].imap_mailbox = Some("Projects/Kickoff".into());
        filed.copies[1].folder = FolderRole::Custom;
        assert!(kickoff.holds_message("acc", &filed, &boxes));
        assert!(
            !kickoff.holds_message("other", &filed, &boxes),
            "another account's folder"
        );
        assert!(Location::parse("projects/kickoff").holds_message("acc", &filed, &boxes));
        assert_eq!(
            Location::parse("ARCHIVE").mailboxes(&boxes)[0].name,
            "Archive"
        );
        assert!(Location::parse("flagged").mailboxes(&boxes).is_empty());
        assert!(in_all_mail(&m));
        let mut trashed = m.clone();
        trashed.copies[0].folder = FolderRole::Trash;
        assert!(!in_all_mail(&trashed));
    }

    #[test]
    fn highlights_follow_the_terms() {
        let q = parse("plan from:alex -budget \"q4 planning\"");
        let subject = "Q4 planning notes, planned";
        let ranges = q.highlight_ranges(subject, Part::Subject);
        let lit: Vec<&str> = ranges.iter().map(|r| &subject[r.clone()]).collect();
        assert_eq!(lit, vec!["Q4 planning", "plan"]);
        let sender = "Alex Moreno";
        let ranges = q.highlight_ranges(sender, Part::Sender);
        assert_eq!(&sender[ranges[0].clone()], "Alex");
        assert!(
            q.highlight_ranges("Alex", Part::Body).is_empty(),
            "from: only lights senders"
        );
        assert!(
            q.highlight_ranges("budget", Part::Body).is_empty(),
            "exclusions are not lit"
        );
        // Case folding keeps ranges on character boundaries.
        let q = parse("straße é");
        let t = "STRASSE Straßenbahn École";
        let lit: Vec<&str> = q
            .highlight_ranges(t, Part::Body)
            .iter()
            .map(|r| &t[r.clone()])
            .collect();
        assert_eq!(lit, vec!["Straße", "É"]);
        assert!(!parse("is:unread").highlights_anything());
    }

    #[test]
    fn words_only_ignores_operators() {
        let q = SearchQuery::words_only("from:alex  q4");
        assert_eq!(
            q.text,
            vec![
                text(Field::Any, "from:alex", true, false),
                text(Field::Any, "q4", true, false)
            ]
        );
    }
}
