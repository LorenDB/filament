//! The search box: the query language of `mail_core::search_query` over the cached
//! mail (the full-text index, or the messages themselves in the sample mailbox),
//! a scope of the open folder or all mail (`in:` overrides it), matches lit in the
//! list and in plain-text messages, and suggestions of operators, values and recent
//! searches under the focused box.
//!
//! Matches are lit with the same `SelectableText` match marks Find uses: while Find
//! is closed, a conversation opened from a search shows the search's words there
//! (HTML messages are not marked, as with Find).

use super::*;
use gpui::{HighlightStyle, StyledText, anchored, deferred};
use mail_core::RecentSearches;
use mail_core::Thread;
use mail_core::contacts;
pub(super) use mail_core::search_query::Part;
use mail_core::search_query::{self, IndexHits, Location, SearchQuery, TextCheck};
use std::ops::Range;

/// Where a search looks when its query has no `in:`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SearchScope {
    /// The open folder (and account).
    #[default]
    ThisFolder,
    /// Every folder but Trash and Junk, of the selected account or of every account.
    AllMail,
}

/// Search state beside the box's text and its hits (`fts_hits`).
#[derive(Default)]
pub(super) struct SearchUi {
    pub(super) scope: SearchScope,
    /// The parsed query `fts_hits` holds the matches of.
    query: Option<Rc<SearchQuery>>,
    /// The highlighted suggestion; none until Up or Down picks one, so Enter still
    /// searches.
    suggest_index: Option<usize>,
    /// Esc put the suggestions away until the next edit.
    suggest_hidden: bool,
    /// Searches run lately; loaded on first use, never saved for the sample mailbox.
    recent: RefCell<Option<RecentSearches>>,
}

/// Most mailboxes searched on the server per account for "All mail".
const ALL_MAIL_MAILBOXES: usize = 12;
/// Suggestions shown at once.
const SUGGESTIONS: usize = 8;
/// Operators offered under an empty box (the first ones of [`OPERATORS`]).
const OPERATORS_WHEN_EMPTY: usize = 7;
/// Recent searches offered under an empty box.
const RECENT_SHOWN: usize = 4;

/// Operators and what they do, in the order they are offered.
const OPERATORS: &[(&str, &str)] = &[
    ("from:", "Sender's name or address"),
    ("to:", "A recipient (To, Cc or Bcc)"),
    ("subject:", "Words in the subject"),
    ("has:attachment", "Has an attachment"),
    ("is:unread", "Unread messages"),
    ("in:", "A folder: inbox, sent, trash… or its name"),
    ("newer_than:", "Within 7d, 2w, 3m or 1y"),
    ("filename:", "An attachment's name"),
    ("is:flagged", "Flagged messages"),
    ("is:read", "Read messages"),
    ("cc:", "A recipient in Cc"),
    ("after:", "On or after a day: after:2026-01-31"),
    ("before:", "Before a day: before:2026-01-31"),
    ("older_than:", "Older than 7d, 2w, 3m or 1y"),
];

/// Values offered after `in:` before the account's own folders.
const FOLDER_ROLES: &[&str] = &[
    "inbox", "sent", "archive", "drafts", "trash", "junk", "anywhere",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SuggestKind {
    Recent,
    Operator,
    Value,
}

/// A line of the suggestion list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Suggestion {
    pub(super) kind: SuggestKind,
    pub(super) label: String,
    pub(super) detail: String,
    /// Replaces the word being typed (a recent search replaces the whole box).
    pub(super) insert: String,
    /// The term is whole, so a space follows it.
    pub(super) complete: bool,
}

/// Where the word being typed starts in `text` (typed up to the caret).
fn word_start(text: &str) -> usize {
    text.char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8())
}

/// Suggestions for `text`, what is typed before the caret. An empty box offers
/// `recent` searches and the common operators; a word that starts an operator
/// offers the operators, and an operator's value offers its values: `folders` for
/// `in:`, the people `people` finds for `from:`/`to:`/`cc:` (label, address).
pub(super) fn suggestions_for(
    text: &str,
    recent: &[String],
    folders: &[String],
    people: &dyn Fn(&str) -> Vec<(String, String)>,
) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let operator = |insert: &str, detail: &str| Suggestion {
        kind: SuggestKind::Operator,
        label: insert.to_string(),
        detail: detail.to_string(),
        insert: insert.to_string(),
        complete: !insert.ends_with(':'),
    };
    if text.trim().is_empty() {
        for r in recent.iter().take(RECENT_SHOWN) {
            out.push(Suggestion {
                kind: SuggestKind::Recent,
                label: r.clone(),
                detail: "Recent".to_string(),
                insert: r.clone(),
                complete: true,
            });
        }
        out.extend(
            OPERATORS
                .iter()
                .take(OPERATORS_WHEN_EMPTY)
                .map(|(op, detail)| operator(op, detail)),
        );
        return out;
    }
    let word = &text[word_start(text)..];
    let (neg, word) = match word.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", word),
    };
    if word.contains('"') {
        return out;
    }
    let lower = word.to_lowercase();
    let Some((name, value)) = lower.split_once(':') else {
        if lower.chars().count() >= 2 {
            out.extend(
                OPERATORS
                    .iter()
                    .filter(|(op, _)| op.starts_with(lower.as_str()) && **op != lower)
                    .map(|(op, detail)| {
                        let mut s = operator(op, detail);
                        s.insert = format!("{neg}{op}");
                        s
                    }),
            );
        }
        out.truncate(SUGGESTIONS);
        return out;
    };
    let value_of = |insert: String, detail: &str| Suggestion {
        kind: SuggestKind::Value,
        label: insert.clone(),
        detail: detail.to_string(),
        insert: format!("{neg}{insert}"),
        complete: true,
    };
    let starts = |candidate: &str| {
        let c = candidate.to_lowercase();
        c.starts_with(value) && c != value
    };
    match name {
        "is" | "has" => {
            for (op, detail) in OPERATORS
                .iter()
                .filter(|(op, _)| op.starts_with(&format!("{name}:")))
            {
                if starts(&op[name.len() + 1..]) {
                    out.push(value_of(op.to_string(), detail));
                }
            }
        }
        "in" => {
            let mut seen: Vec<String> = Vec::new();
            for folder in FOLDER_ROLES
                .iter()
                .map(|r| r.to_string())
                .chain(folders.iter().cloned())
            {
                let key = folder.to_lowercase();
                if !starts(&folder) || seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                let value = if folder.contains(char::is_whitespace) {
                    format!("in:\"{folder}\"")
                } else {
                    format!("in:{folder}")
                };
                out.push(value_of(value, "Folder"));
            }
        }
        "from" | "to" | "cc" if !value.is_empty() => {
            for (label, email) in people(value) {
                let mut s = value_of(format!("{name}:{email}"), &email);
                s.label = label;
                out.push(s);
            }
        }
        "older_than" | "newer_than" => {
            for (age, detail) in [
                ("7d", "7 days"),
                ("2w", "2 weeks"),
                ("1m", "1 month"),
                ("1y", "1 year"),
            ] {
                if starts(age) {
                    out.push(value_of(format!("{name}:{age}"), detail));
                }
            }
        }
        _ => {}
    }
    out.truncate(SUGGESTIONS);
    out
}

/// `text` with `ranges` lit in the search highlight.
fn marked(text: String, ranges: Vec<Range<usize>>, theme: &FilamentTheme) -> AnyElement {
    if ranges.is_empty() {
        return text.into_any_element();
    }
    let style = HighlightStyle {
        background_color: Some(theme.sig.opacity(0.28)),
        ..Default::default()
    };
    StyledText::new(text)
        .with_highlights(ranges.into_iter().map(|r| (r, style)))
        .into_any_element()
}

/// How a location reads in the scope line.
fn location_label(location: &Location) -> String {
    match location {
        Location::Role(role) => role.display_name().to_string(),
        Location::Folder(name) => name.clone(),
        Location::Anywhere => "every folder".to_string(),
    }
}

impl MailApp {
    /// The query the listed matches are for, while the list shows a search.
    pub(super) fn active_search(&self) -> Option<&SearchQuery> {
        self.fts_hits.as_ref()?;
        self.search_ui.query.as_deref()
    }

    /// The folder an archive, delete or move of a listed conversation acts from:
    /// the open one, unless the search found the conversation elsewhere ("All mail"
    /// or `in:`). Then Trash or Junk if it is there, else the view across folders
    /// (Flagged): archive takes it out of the Inbox, delete trashes every copy.
    pub(super) fn action_source(&self, thread_id: &str) -> FolderSelection {
        let open = self.folder_selection.clone();
        let across = self.active_search().is_some_and(|q| {
            !q.locations.is_empty() || self.search_ui.scope == SearchScope::AllMail
        });
        let Some(thread) = self.store.threads.iter().find(|t| t.id == thread_id) else {
            return open;
        };
        let in_open = match &open {
            FolderSelection::Role(role) => thread.in_folder(*role),
            FolderSelection::Custom {
                account_id,
                mailbox_name,
            } => thread.account_id == *account_id && thread.in_mailbox(mailbox_name),
        };
        if !across || in_open {
            return open;
        }
        [FolderRole::Trash, FolderRole::Junk]
            .into_iter()
            .find(|role| thread.in_folder(*role))
            .map_or(
                FolderSelection::Role(FolderRole::Flagged),
                FolderSelection::Role,
            )
    }

    /// Whether a conversation is where the search looks, before its messages are
    /// checked: the account, then `in:` or the scope.
    fn search_covers(&self, thread: &Thread, query: &SearchQuery) -> bool {
        if self
            .active_account
            .as_deref()
            .is_some_and(|a| a != thread.account_id)
        {
            return false;
        }
        if !query.locations.is_empty() {
            return query
                .locations
                .iter()
                .any(|loc| loc.holds_thread(thread, &self.store.mailboxes));
        }
        match (self.search_ui.scope, &self.folder_selection) {
            (SearchScope::AllMail, _) => true,
            // Snoozed conversations are found in Snoozed (and All mail), not the Inbox.
            (SearchScope::ThisFolder, FolderSelection::Role(role)) => {
                self.store.shows_in(thread, *role)
            }
            (
                SearchScope::ThisFolder,
                FolderSelection::Custom {
                    account_id,
                    mailbox_name,
                },
            ) => thread.account_id == *account_id && thread.in_mailbox(mailbox_name),
        }
    }

    /// Whether a conversation matches: one of its messages, in scope, matches.
    fn search_matches(&self, thread: &Thread, query: &SearchQuery, check: &TextCheck<'_>) -> bool {
        let all_mail = query.locations.is_empty() && self.search_ui.scope == SearchScope::AllMail;
        self.search_covers(thread, query)
            && thread.messages.iter().any(|m| {
                (!all_mail || search_query::in_all_mail(m))
                    && query.matches_message(&thread.account_id, m, check, &self.store.mailboxes)
            })
    }

    /// Recomputes the search hits: the cache's matches (the full-text index decides
    /// the words; the sample mailbox is searched in memory), plus the server's
    /// matches when they belong to the current query and scope.
    pub(super) fn refresh_search_fts(&mut self) {
        let query = SearchQuery::parse_now(self.search_query.as_str());
        if query.is_empty() {
            self.fts_hits = None;
            self.search_ui.query = None;
            return;
        }
        let index: Option<IndexHits> = match (&self.db, self.demo_mode) {
            (Some(db), false) => db.search_index(&query).ok(),
            _ => None,
        };
        let check = match &index {
            Some(hits) => TextCheck::Index(hits),
            None => TextCheck::Memory,
        };
        let mut hits: HashSet<String> = self
            .store
            .threads
            .iter()
            .filter(|t| self.search_matches(t, &query, &check))
            .map(|t| t.id.clone())
            .collect();
        let key = self.search_key();
        if let (Some(db), Some(search)) = (
            &self.db,
            self.server_search
                .as_ref()
                .filter(|s| key.as_ref() == Some(&s.key)),
        ) {
            let mut found: HashSet<String> = HashSet::new();
            for mb in &search.mailboxes {
                if let Ok(ids) =
                    db.thread_ids_for_uids(&mb.account_id, &mb.mailbox, &mb.uids[..mb.shown])
                {
                    found.extend(ids);
                }
            }
            // The server matched the words; what it can't search for exactly is
            // checked here.
            hits.extend(
                self.store
                    .threads
                    .iter()
                    .filter(|t| {
                        found.contains(&t.id) && self.search_matches(t, &query, &TextCheck::Server)
                    })
                    .map(|t| t.id.clone()),
            );
        }
        self.fts_hits = Some(hits);
        self.search_ui.query = Some(Rc::new(query));
    }

    /// The listed conversations while the list shows a search: the hits still where
    /// the search looks (one archived or deleted since leaves it, as it leaves a
    /// folder), under the list's filter. `None` without a search.
    pub(super) fn search_visible_indices(&self) -> Option<Vec<usize>> {
        let hits = self.fts_hits.as_ref()?;
        let query = self.search_ui.query.as_deref();
        let all_mail = query.is_some_and(|q| q.locations.is_empty())
            && self.search_ui.scope == SearchScope::AllMail;
        Some(
            self.store
                .threads
                .iter()
                .enumerate()
                .filter(|(_, t)| hits.contains(&t.id))
                .filter(|(_, t)| query.is_none_or(|q| self.search_covers(t, q)))
                .filter(|(_, t)| !all_mail || t.messages.iter().any(search_query::in_all_mail))
                .filter(|(_, t)| match self.filter_mode {
                    FilterMode::All => true,
                    FilterMode::Unread => t.unread,
                    FilterMode::Flagged => t.flagged,
                })
                .map(|(i, _)| i)
                .collect(),
        )
    }

    /// Server mailboxes a search goes through, grouped by account: those `in:`
    /// names, else the open folder's (Flagged is virtual, so it searches the main
    /// mailboxes for flagged matches), or for "All mail" each account's folders but
    /// Trash and Junk — on Gmail its All Mail, which holds them all.
    pub(super) fn search_targets(&self) -> Vec<(AccountConfig, Vec<imap_smtp::SearchTarget>)> {
        let query = SearchQuery::parse_now(self.search_query.as_str());
        let in_account =
            |account: &str| self.active_account.as_deref().is_none_or(|a| a == account);
        let flagged_sources = || -> Vec<(String, String, FolderRole, bool)> {
            self.store
                .mailboxes
                .iter()
                .filter(|mb| {
                    matches!(
                        mb.role,
                        Some(FolderRole::Inbox | FolderRole::Archive | FolderRole::Sent)
                    ) && in_account(&mb.account_id)
                })
                .filter_map(|mb| Some((mb.account_id.clone(), mb.name.clone(), mb.role?, true)))
                .collect()
        };
        let mut sources: Vec<(String, String, FolderRole, bool)> = Vec::new();
        if !query.locations.is_empty() {
            for location in &query.locations {
                match location {
                    Location::Role(FolderRole::Flagged) => sources.extend(flagged_sources()),
                    Location::Anywhere => sources.extend(self.all_mail_sources(true)),
                    other => sources.extend(
                        other
                            .mailboxes(&self.store.mailboxes)
                            .into_iter()
                            .filter(|mb| in_account(&mb.account_id))
                            .map(|mb| {
                                let role = mb.role.unwrap_or(FolderRole::Custom);
                                (mb.account_id.clone(), mb.name.clone(), role, false)
                            }),
                    ),
                }
            }
        } else {
            match (self.search_ui.scope, &self.folder_selection) {
                (SearchScope::AllMail, _) => sources = self.all_mail_sources(false),
                (SearchScope::ThisFolder, FolderSelection::Role(FolderRole::Flagged)) => {
                    sources = flagged_sources();
                }
                (SearchScope::ThisFolder, selection) => {
                    sources = self
                        .mailboxes_for_selection(selection)
                        .into_iter()
                        .map(|(account, mailbox, role)| (account, mailbox, role, false))
                        .collect();
                }
            }
        }
        let mut out: Vec<(AccountConfig, Vec<imap_smtp::SearchTarget>)> = Vec::new();
        for (account_id, mailbox, role, flagged_only) in sources {
            let target = imap_smtp::SearchTarget {
                mailbox,
                role,
                flagged_only,
            };
            if let Some((_, targets)) = out.iter_mut().find(|(cfg, _)| cfg.id == account_id) {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            } else if let Some(cfg) = self.config.accounts.iter().find(|a| a.id == account_id) {
                out.push((cfg.clone(), vec![target]));
            }
        }
        out
    }

    /// Mailboxes "All mail" searches on the server, per account in scope: Gmail's
    /// All Mail, else the main folders and then user folders, at most
    /// [`ALL_MAIL_MAILBOXES`] each. Trash and Junk only for `in:anywhere`.
    fn all_mail_sources(&self, with_trash: bool) -> Vec<(String, String, FolderRole, bool)> {
        let mut out = Vec::new();
        for cfg in &self.config.accounts {
            if self.active_account.as_deref().is_some_and(|a| a != cfg.id) {
                continue;
            }
            let mine: Vec<&MailboxInfo> = self
                .store
                .mailboxes
                .iter()
                .filter(|mb| mb.account_id == cfg.id)
                .collect();
            let rank = |role: Option<FolderRole>| -> Option<u8> {
                Some(match role {
                    Some(FolderRole::Inbox) => 0,
                    Some(FolderRole::Sent) => 1,
                    Some(FolderRole::Archive) => 2,
                    Some(FolderRole::Drafts) => 3,
                    None | Some(FolderRole::Custom) => 4,
                    Some(FolderRole::Trash | FolderRole::Junk) if with_trash => 5,
                    _ => return None,
                })
            };
            let gmail_all = (cfg.provider == ProviderKind::Gmail)
                .then(|| mine.iter().find(|mb| mb.role == Some(FolderRole::Archive)))
                .flatten();
            let mut picked: Vec<(u8, &MailboxInfo)> = match gmail_all {
                Some(all) => {
                    let mut v = vec![(0, *all)];
                    if with_trash {
                        v.extend(
                            mine.iter()
                                .filter(|mb| {
                                    matches!(mb.role, Some(FolderRole::Trash | FolderRole::Junk))
                                })
                                .map(|mb| (5, *mb)),
                        );
                    }
                    v
                }
                None => mine
                    .iter()
                    .filter_map(|mb| Some((rank(mb.role)?, *mb)))
                    .collect(),
            };
            picked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
            picked.truncate(ALL_MAIL_MAILBOXES);
            out.extend(picked.into_iter().map(|(_, mb)| {
                let role = mb.role.unwrap_or(FolderRole::Custom);
                (cfg.id.clone(), mb.name.clone(), role, false)
            }));
        }
        out
    }

    pub(super) fn set_search_scope(&mut self, scope: SearchScope, cx: &mut Context<Self>) {
        if self.search_ui.scope == scope {
            return;
        }
        self.search_ui.scope = scope;
        self.search_scope_changed(cx);
        self.ensure_valid_selection(cx);
        cx.notify();
    }

    /// After the box's text changed: suggestions start over and the open
    /// conversation's marks follow the new words.
    pub(super) fn search_edited(&mut self, cx: &mut Context<Self>) {
        self.search_ui.suggest_index = None;
        self.search_ui.suggest_hidden = false;
        self.apply_find_highlights(cx);
    }

    /// Keeps the search in the recent list (not for the sample mailbox's file).
    pub(super) fn remember_search(&mut self) {
        let text = self.search_query.as_str().trim().to_string();
        if self.fts_hits.is_none() || text.is_empty() {
            return;
        }
        let demo = self.demo_mode;
        let mut recent = self.search_ui.recent.borrow_mut();
        let list = recent.get_or_insert_with(|| {
            if demo {
                RecentSearches::default()
            } else {
                RecentSearches::load()
            }
        });
        if list.remember(&text) && !demo {
            let _ = list.save();
        }
    }

    fn recent_searches(&self) -> Vec<String> {
        let demo = self.demo_mode;
        let mut recent = self.search_ui.recent.borrow_mut();
        recent
            .get_or_insert_with(|| {
                if demo {
                    RecentSearches::default()
                } else {
                    RecentSearches::load()
                }
            })
            .searches
            .clone()
    }

    /// What the suggestion list shows now: only under the focused box.
    pub(super) fn search_suggestions(&self) -> Vec<Suggestion> {
        if self.active_input != ActiveInput::Search || self.search_ui.suggest_hidden {
            return Vec::new();
        }
        let text = self.search_query.as_str();
        let typed = &text[..self.search_query.cursor().min(text.len())];
        let folders: Vec<String> = self
            .store
            .mailboxes
            .iter()
            .filter(|mb| mb.role.is_none() || mb.role == Some(FolderRole::Custom))
            .filter(|mb| {
                self.active_account
                    .as_deref()
                    .is_none_or(|a| a == mb.account_id)
            })
            .map(|mb| mb.leaf_name().to_string())
            .collect();
        let people = |typed: &str| -> Vec<(String, String)> {
            let all = self.contacts();
            contacts::suggest(&all, typed, &[], 4)
                .into_iter()
                .map(|c| {
                    (
                        c.name.clone().unwrap_or_else(|| c.email.clone()),
                        c.email.clone(),
                    )
                })
                .collect()
        };
        suggestions_for(typed, &self.recent_searches(), &folders, &people)
    }

    /// Puts suggestion `index` in place of the word being typed; a recent search
    /// replaces the box and runs.
    fn accept_search_suggestion(&mut self, index: usize, cx: &mut Context<Self>) {
        let picks = self.search_suggestions();
        let Some(pick) = picks.get(index) else {
            return;
        };
        self.active_input = ActiveInput::Search;
        if pick.kind == SuggestKind::Recent {
            self.search_query.replace_text(pick.insert.clone());
            self.after_input_edit(ActiveInput::Search, cx);
            self.search_ui.suggest_hidden = true;
            return;
        }
        let text = self.search_query.as_str();
        let cursor = self.search_query.cursor().min(text.len());
        let start = word_start(&text[..cursor]);
        let insert = if pick.complete {
            format!("{} ", pick.insert)
        } else {
            pick.insert.clone()
        };
        let caret = start + insert.len();
        self.search_query
            .replace_range_undoable(start..cursor, &insert, caret, caret);
        self.after_input_edit(ActiveInput::Search, cx);
    }

    /// Up, Down, Enter, Tab and Esc in the suggestion list. Returns whether the
    /// key was used.
    pub(super) fn handle_search_suggestion_key(
        &mut self,
        key: &str,
        ks: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let count = self.search_suggestions().len();
        if count == 0 {
            return false;
        }
        let plain = !ks.modifiers.control
            && !ks.modifiers.platform
            && !ks.modifiers.alt
            && !ks.modifiers.shift;
        let index = &mut self.search_ui.suggest_index;
        match key {
            "down" => *index = Some(index.map_or(0, |i| (i + 1) % count)),
            "up" => *index = Some(index.map_or(count - 1, |i| (i + count - 1) % count)),
            "enter" if plain && index.is_some() => {
                let i = index.unwrap_or(0).min(count - 1);
                self.accept_search_suggestion(i, cx);
            }
            "tab" if plain => {
                let i = index.unwrap_or(0).min(count - 1);
                self.accept_search_suggestion(i, cx);
            }
            "escape" => self.search_ui.suggest_hidden = true,
            _ => return false,
        }
        cx.stop_propagation();
        cx.notify();
        true
    }

    /// Search marks for a plain-text block of the open conversation.
    pub(super) fn search_body_ranges(&self, text: &str) -> Vec<Range<usize>> {
        self.active_search()
            .map(|q| q.highlight_ranges(text, Part::Body))
            .unwrap_or_default()
    }

    /// Marks the search's words in plain-text blocks just made for the reader.
    pub(super) fn mark_search_matches(
        &self,
        views: &[Entity<SelectableText>],
        cx: &mut Context<Self>,
    ) {
        if self
            .active_search()
            .is_none_or(|q| !q.highlights_anything())
            || self.find_open
        {
            return;
        }
        let color = FilamentTheme::from_mode(self.theme_mode).sig.opacity(0.28);
        for view in views {
            let ranges = self.search_body_ranges(view.read(cx).text());
            if !ranges.is_empty() {
                view.update(cx, |v, _| v.set_matches(ranges, None, color, color));
            }
        }
    }

    /// `text` for a thread row, with the search's words lit.
    pub(super) fn search_marked(
        &self,
        text: String,
        part: Part,
        theme: &FilamentTheme,
    ) -> AnyElement {
        let ranges = self
            .active_search()
            .map(|q| q.highlight_ranges(&text, part))
            .unwrap_or_default();
        marked(text, ranges, theme)
    }

    /// A thread row's sender, lit whole when the search found it by `email`
    /// (`from:` an address the row doesn't show).
    pub(super) fn search_marked_sender(
        &self,
        name: String,
        email: &str,
        theme: &FilamentTheme,
    ) -> AnyElement {
        let Some(query) = self.active_search() else {
            return name.into_any_element();
        };
        let mut ranges = query.highlight_ranges(&name, Part::Sender);
        if ranges.is_empty() && !query.highlight_ranges(email, Part::Sender).is_empty() {
            ranges.push(0..name.len());
        }
        marked(name, ranges, theme)
    }

    /// The line under the search box choosing where it looks: the open folder or
    /// all mail, or what `in:` asks for. Shown while searching; on a desktop the
    /// suggestions float under it.
    pub(super) fn render_search_scope(
        &self,
        theme: &FilamentTheme,
        mobile: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let typed = !self.search_query.as_str().trim().is_empty();
        let shown = if mobile {
            self.mobile_search_open
        } else {
            typed || self.active_input == ActiveInput::Search
        };
        if !shown {
            return None;
        }
        let query = SearchQuery::parse_now(self.search_query.as_str());
        let row = div()
            .id("search-scope")
            .relative()
            .w_full()
            .flex_shrink_0()
            .px(px(12.0))
            .pt(px(if mobile { 6.0 } else { 0.0 }))
            .pb(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .text_size(theme.sz(12.0))
            .text_color(theme.mute);
        let suggestions = if mobile {
            None
        } else {
            self.render_search_suggestions(theme, false, width, cx)
        };
        if !query.locations.is_empty() {
            let names: Vec<String> = query.locations.iter().map(location_label).collect();
            return Some(
                row.child(format!("Searching {} (in:)", names.join(", ")))
                    .children(suggestions)
                    .into_any_element(),
            );
        }
        let folder = match &self.folder_selection {
            FolderSelection::Role(role) => role.display_name().to_string(),
            FolderSelection::Custom { mailbox_name, .. } => self
                .store
                .mailboxes
                .iter()
                .find(|mb| mb.name == *mailbox_name)
                .map_or_else(|| mailbox_name.clone(), |mb| mb.leaf_name().to_string()),
        };
        let chip = |id: &'static str, label: String, scope: SearchScope| {
            let on = self.search_ui.scope == scope;
            div()
                .id(id)
                .h(theme.sp(if mobile { 40.0 } else { 24.0 }))
                .px(px(if mobile { 14.0 } else { 9.0 }))
                .flex()
                .items_center()
                .flex_shrink_0()
                .border_1()
                .border_color(if on { theme.sig } else { theme.line2 })
                .bg(if on { theme.selected } else { theme.surf })
                .text_color(if on { theme.ink } else { theme.mute })
                .text_size(theme.sz(if mobile { 13.0 } else { 12.0 }))
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .fl_focusable(theme)
                .on_click(cx.listener(move |this, _, _, cx| this.set_search_scope(scope, cx)))
                .child(label)
        };
        Some(
            row.child(div().flex_shrink_0().child("Search"))
                .child(chip("search-scope-folder", folder, SearchScope::ThisFolder))
                .child(chip(
                    "search-scope-all",
                    "All mail".to_string(),
                    SearchScope::AllMail,
                ))
                .children(suggestions)
                .into_any_element(),
        )
    }

    /// The suggestion list under the focused search box: floating over the list on
    /// a desktop, in the page with finger-sized rows on a phone.
    pub(super) fn render_search_suggestions(
        &self,
        theme: &FilamentTheme,
        mobile: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if mobile && !self.mobile_search_open {
            return None;
        }
        let picks = self.search_suggestions();
        if picks.is_empty() {
            return None;
        }
        let row_h = if mobile { 44.0 } else { 28.0 };
        let mut list = div()
            .id("search-suggestions")
            .flex()
            .flex_col()
            .py(px(4.0))
            .bg(theme.surf2)
            .border_1()
            .border_color(theme.line2);
        for (i, pick) in picks.iter().enumerate() {
            let on = self.search_ui.suggest_index == Some(i);
            list = list.child(
                div()
                    .id(SharedString::from(format!("search-suggestion-{i}")))
                    .h(theme.sp(row_h))
                    .px(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .bg(if on {
                        theme.selected
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(theme.hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.accept_search_suggestion(i, cx);
                        }),
                    )
                    .when(pick.kind == SuggestKind::Recent, |row| {
                        row.child(fl_icon(Icon::Search, theme.sf(12.0), theme.mute))
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(width * 0.6))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(theme.ink)
                            .text_size(theme.sz(13.0))
                            .child(pick.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(theme.mute)
                            .text_size(theme.sz(12.0))
                            .child(pick.detail.clone()),
                    ),
            );
        }
        list = list.child(
            div()
                .px(px(12.0))
                .pt(px(4.0))
                .pb(px(2.0))
                .text_color(theme.mute)
                .text_size(theme.sz(11.5))
                .child(if mobile {
                    "\"exact phrase\" · -word leaves out"
                } else {
                    "\"exact phrase\" · -word leaves out · ↑↓ and Enter pick"
                }),
        );
        if mobile {
            return Some(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(8.0))
                    .pb(px(6.0))
                    .child(list)
                    .into_any_element(),
            );
        }
        // Floats over the rows below instead of pushing them down.
        Some(
            div()
                .absolute()
                .left(px(12.0))
                .bottom_0()
                .child(
                    deferred(
                        anchored()
                            .child(div().w(px((width - 24.0).max(200.0))).occlude().child(list)),
                    )
                    .with_priority(1),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    fn inserts(text: &str) -> Vec<String> {
        suggestions_for(
            text,
            &[],
            &["Receipts".into(), "Old projects".into()],
            &none,
        )
        .into_iter()
        .map(|s| s.insert)
        .collect()
    }

    #[test]
    fn an_empty_box_offers_recent_searches_then_operators() {
        let recent = vec!["from:alex".to_string(), "invoice".to_string()];
        let picks = suggestions_for("  ", &recent, &[], &none);
        assert_eq!(picks[0].kind, SuggestKind::Recent);
        assert_eq!(picks[0].insert, "from:alex");
        assert_eq!(picks[1].insert, "invoice");
        assert_eq!(picks.len(), 2 + OPERATORS_WHEN_EMPTY);
        assert_eq!(picks[2].insert, "from:");
        assert!(!picks[2].complete, "an operator waits for its value");
        assert!(
            picks
                .iter()
                .any(|p| p.insert == "has:attachment" && p.complete)
        );
    }

    #[test]
    fn partial_operators_and_values() {
        assert_eq!(inserts("budget fr"), vec!["from:"]);
        assert_eq!(inserts("is"), vec!["is:unread", "is:flagged", "is:read"]);
        assert_eq!(inserts("-ha"), vec!["-has:attachment"]);
        assert_eq!(inserts("x is:"), vec!["is:unread", "is:flagged", "is:read"]);
        assert_eq!(inserts("is:un"), vec!["is:unread"]);
        assert!(inserts("is:unread").is_empty(), "nothing left to complete");
        assert_eq!(inserts("-is:f"), vec!["-is:flagged"]);
        assert_eq!(inserts("in:s"), vec!["in:sent"]);
        assert_eq!(inserts("in:r"), vec!["in:Receipts"]);
        assert_eq!(inserts("in:old"), vec!["in:\"Old projects\""]);
        assert_eq!(
            inserts("newer_than:"),
            vec![
                "newer_than:7d",
                "newer_than:2w",
                "newer_than:1m",
                "newer_than:1y"
            ]
        );
        assert!(inserts("f").is_empty(), "one letter is just a word");
        assert!(inserts("invoice ").is_empty());
        assert!(inserts("subject:\"q4").is_empty());
        assert!(inserts("budget").is_empty());
    }

    #[test]
    fn people_follow_from_and_to() {
        let people = |typed: &str| -> Vec<(String, String)> {
            assert_eq!(typed, "pri");
            vec![("Priya Shah".into(), "priya@northwind.example".into())]
        };
        let picks = suggestions_for("to:Pri", &[], &[], &people);
        assert_eq!(picks.len(), 1);
        assert_eq!(picks[0].label, "Priya Shah");
        assert_eq!(picks[0].insert, "to:priya@northwind.example");
        assert!(suggestions_for("from:", &[], &[], &people).is_empty());
    }

    #[test]
    fn the_word_being_typed_starts_after_the_last_space() {
        assert_eq!(word_start("from:alex is:un"), 10);
        assert_eq!(word_start("abc"), 0);
        assert_eq!(word_start("a\u{3000}b"), 4);
    }
}
