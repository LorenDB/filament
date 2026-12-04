//! People the user writes to, gathered from the mail already in the cache, for
//! completing recipients as they type, and the addresses the user asked never to
//! be suggested again.

use crate::model::{Address, FolderRole, Thread};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// A message this many days old counts half as much as one from today, so this
/// week's correspondents come before people last heard from years ago.
pub const HALF_LIFE_DAYS: f32 = 75.0;

/// What a message with no known date counts for, next to one from today.
const UNDATED: f32 = 1.0 / 64.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Contact {
    pub name: Option<String>,
    pub email: String,
    /// How often and how recently they appear: mail the user sent counts for more,
    /// and every message counts for less as it ages.
    pub weight: f32,
    /// When they last appeared, in Unix seconds (0 when no message had a date).
    pub last_seen: i64,
}

impl Contact {
    /// The address as it goes in a recipient field: `Name <addr>`, with the name quoted
    /// when it holds punctuation that would split or end the address.
    pub fn as_recipient(&self) -> String {
        crate::drafts::format_recipient(&self.address())
    }

    pub fn address(&self) -> Address {
        Address {
            name: self.name.clone(),
            email: self.email.clone(),
        }
    }
}

/// How much a message sent at `epoch` counts at `now` (both Unix seconds): 1 for
/// today, half after [`HALF_LIFE_DAYS`], a quarter after twice that.
pub fn recency(epoch: i64, now: i64) -> f32 {
    if epoch <= 0 {
        return UNDATED;
    }
    let days = (now - epoch).max(0) as f32 / 86_400.0;
    0.5f32.powf(days / HALF_LIFE_DAYS)
}

/// Everyone in the conversations except the user's own addresses (aliases too),
/// most-used and most recent first.
pub fn collect_contacts(threads: &[Thread], self_emails: &[String]) -> Vec<Contact> {
    collect_contacts_at(threads, self_emails, crate::storage::now_epoch_secs())
}

/// [`collect_contacts`] as of `now` (Unix seconds).
pub fn collect_contacts_at(threads: &[Thread], self_emails: &[String], now: i64) -> Vec<Contact> {
    let mine = |email: &str| {
        self_emails
            .iter()
            .any(|e| e.trim().eq_ignore_ascii_case(email.trim()))
    };
    // Each contact, and the date of the message its name was taken from.
    let mut by_email: HashMap<String, (Contact, i64)> = HashMap::new();
    let mut add = |addr: &Address, weight: f32, epoch: i64| {
        let email = addr.email.trim();
        if email.is_empty() || email == "unknown@unknown" || !email.contains('@') || mine(email) {
            return;
        }
        let (entry, named_at) = by_email
            .entry(email.to_ascii_lowercase())
            .or_insert_with(|| {
                let contact = Contact {
                    name: None,
                    email: email.to_string(),
                    weight: 0.0,
                    last_seen: 0,
                };
                (contact, i64::MIN)
            });
        entry.weight += weight * recency(epoch, now);
        entry.last_seen = entry.last_seen.max(epoch);
        // The name they used most recently.
        if let Some(name) = addr
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            && epoch >= *named_at
        {
            entry.name = Some(name.to_string());
            *named_at = epoch;
        }
    };
    for thread in threads {
        for msg in &thread.messages {
            if msg.folder == FolderRole::Drafts {
                continue;
            }
            let epoch = msg.sort_epoch;
            if msg.folder == FolderRole::Sent {
                for addr in msg.to.iter().chain(&msg.cc).chain(&msg.bcc) {
                    add(addr, 3.0, epoch);
                }
            } else {
                add(&msg.from, 1.0, epoch);
                for addr in msg.cc.iter().chain(&msg.to) {
                    add(addr, 0.25, epoch);
                }
            }
        }
    }
    let mut out: Vec<Contact> = by_email.into_values().map(|(c, _)| c).collect();
    out.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.last_seen.cmp(&a.last_seen))
            .then_with(|| a.email.cmp(&b.email))
    });
    out
}

/// Contacts whose name or address matches what has been typed: a word of the name or
/// the start of the address first, then anywhere in either. `@domain` lists the
/// people at that domain. Addresses in `exclude` (already in the field) are left out.
pub fn suggest<'a>(
    contacts: &'a [Contact],
    typed: &str,
    exclude: &[String],
    limit: usize,
) -> Vec<&'a Contact> {
    let typed = typed.trim().to_lowercase();
    if typed.is_empty() {
        return Vec::new();
    }
    let domain = typed.strip_prefix('@');
    if domain == Some("") {
        return Vec::new();
    }
    let mut hits: Vec<(u8, usize, &Contact)> = Vec::new();
    for (order, c) in contacts.iter().enumerate() {
        if exclude
            .iter()
            .any(|e| e.trim().eq_ignore_ascii_case(&c.email))
        {
            continue;
        }
        let email = c.email.to_lowercase();
        let rank = if let Some(domain) = domain {
            // The domain itself, then one under it (`@northwind` finds mail.northwind.example).
            let host = email.rsplit_once('@').map_or("", |(_, d)| d);
            if host.starts_with(domain) {
                0
            } else if host.split('.').any(|label| label.starts_with(domain)) {
                1
            } else {
                continue;
            }
        } else {
            let name = c.name.as_deref().unwrap_or("").to_lowercase();
            if email.starts_with(&typed)
                || name
                    .split(|ch: char| !ch.is_alphanumeric())
                    .any(|w| w.starts_with(&typed))
                || name.starts_with(&typed)
            {
                0
            } else if email.contains(&typed) || name.contains(&typed) {
                1
            } else {
                continue;
            }
        };
        hits.push((rank, order, c));
    }
    hits.sort_by_key(|(rank, order, _)| (*rank, *order));
    hits.into_iter().take(limit).map(|(_, _, c)| c).collect()
}

/// Where what was typed matches `contact`, the way [`suggest`] matched it, as byte
/// ranges of its name and of its address, for highlighting in the list.
pub fn matched_ranges(
    contact: &Contact,
    typed: &str,
) -> (Option<Range<usize>>, Option<Range<usize>>) {
    let typed = typed.trim();
    let email = contact.email.as_str();
    if let Some(domain) = typed.strip_prefix('@') {
        let Some(at) = email.rfind('@').filter(|_| !domain.is_empty()) else {
            return (None, None);
        };
        let host = &email[at + 1..];
        let hit = match find_ci(host, domain, true) {
            Some(r) if r.start == 0 => Some(at..at + 1 + r.end),
            Some(r) => Some(at + 1 + r.start..at + 1 + r.end),
            None => None,
        };
        return (None, hit);
    }
    let name = contact.name.as_deref().unwrap_or("");
    let in_name = find_ci(name, typed, true).or_else(|| find_ci(name, typed, false));
    (in_name, find_ci(email, typed, false))
}

/// The first place `needle` appears in `hay`, ignoring case; with `word_start`, only
/// where a word starts (after anything that isn't a letter or digit).
fn find_ci(hay: &str, needle: &str, word_start: bool) -> Option<Range<usize>> {
    let needle: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return None;
    }
    let mut prev: Option<char> = None;
    for (i, c) in hay.char_indices() {
        let starts_word = prev.is_none_or(|p| !p.is_alphanumeric());
        prev = Some(c);
        if word_start && !starts_word {
            continue;
        }
        let mut n = 0;
        for (j, c) in hay[i..].char_indices() {
            if !c.to_lowercase().all(|l| {
                let same = needle.get(n) == Some(&l);
                n += 1;
                same
            }) {
                break;
            }
            if n == needle.len() {
                return Some(i..i + j + c.len_utf8());
            }
        }
    }
    None
}

/// Addresses the user asked not to be suggested again ("Forget" in the list). Kept
/// in the state folder, apart from the settings and the mail cache: forgetting an
/// address hides it from suggestions and deletes no mail.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgottenAddresses {
    /// Lowercase and sorted.
    #[serde(default)]
    pub addresses: Vec<String>,
}

impl ForgottenAddresses {
    /// `$XDG_STATE_HOME/filamentmail/forgotten-addresses.toml`, else
    /// `~/.local/state/filamentmail/forgotten-addresses.toml`.
    pub fn path() -> PathBuf {
        crate::ui_state::state_dir().map_or_else(
            || PathBuf::from("filamentmail-forgotten-addresses.toml"),
            |dir| dir.join("forgotten-addresses.toml"),
        )
    }

    /// The saved list, or an empty one when there is none or it cannot be read.
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Self {
        let read: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str(&raw).ok())
            .unwrap_or_default();
        let mut list = Self::default();
        for address in &read.addresses {
            list.forget(address);
        }
        list
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }

    /// Writes through a temp file and a rename.
    pub fn save_to(&self, path: &Path) -> anyhow::Result<()> {
        crate::ui_state::write_atomic(path, &toml::to_string(self)?)
    }

    pub fn contains(&self, email: &str) -> bool {
        self.addresses.binary_search(&key(email)).is_ok()
    }

    /// Stops suggesting `email`. Returns whether the list changed.
    pub fn forget(&mut self, email: &str) -> bool {
        let key = key(email);
        if key.is_empty() {
            return false;
        }
        match self.addresses.binary_search(&key) {
            Ok(_) => false,
            Err(at) => {
                self.addresses.insert(at, key);
                true
            }
        }
    }

    /// Suggests `email` again. Returns whether the list changed.
    pub fn remember(&mut self, email: &str) -> bool {
        match self.addresses.binary_search(&key(email)) {
            Ok(at) => {
                self.addresses.remove(at);
                true
            }
            Err(_) => false,
        }
    }
}

fn key(email: &str) -> String {
    email.trim().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Message;

    const DAY: i64 = 86_400;
    const NOW: i64 = 1_800_000_000;

    fn msg(folder: FolderRole, from: Address, to: Vec<Address>) -> Message {
        Message {
            folder,
            from,
            to,
            sort_epoch: NOW,
            ..Default::default()
        }
    }

    fn dated(folder: FolderRole, from: Address, to: Vec<Address>, days_ago: i64) -> Message {
        Message {
            sort_epoch: NOW - days_ago * DAY,
            ..msg(folder, from, to)
        }
    }

    fn thread(messages: Vec<Message>) -> Thread {
        Thread {
            messages,
            ..Default::default()
        }
    }

    fn contact(name: Option<&str>, email: &str, weight: f32) -> Contact {
        Contact {
            name: name.map(str::to_string),
            email: email.into(),
            weight,
            last_seen: 0,
        }
    }

    #[test]
    fn people_i_write_to_rank_above_people_who_write_to_me() {
        let me = Address::new("Me", "me@example.com");
        let threads = vec![
            thread(vec![
                msg(
                    FolderRole::Inbox,
                    Address::new("Ann Lee", "ann@x.org"),
                    vec![me.clone()],
                ),
                msg(
                    FolderRole::Inbox,
                    Address::new("Ann Lee", "ann@x.org"),
                    vec![me.clone()],
                ),
            ]),
            thread(vec![msg(
                FolderRole::Sent,
                me.clone(),
                vec![Address::new("Bob Hall", "bob@y.org")],
            )]),
        ];
        let contacts = collect_contacts_at(&threads, &["me@example.com".to_string()], NOW);
        let emails: Vec<_> = contacts.iter().map(|c| c.email.as_str()).collect();
        assert_eq!(emails, ["bob@y.org", "ann@x.org"]);
        assert!(!emails.contains(&"me@example.com"));
    }

    #[test]
    fn this_weeks_correspondents_come_before_old_ones_within_limits() {
        let me = Address::new("Me", "me@example.com");
        let from = |name: &str, email: &str, days_ago: i64| {
            dated(
                FolderRole::Inbox,
                Address::new(name, email),
                vec![me.clone()],
                days_ago,
            )
        };
        let sent = |email: &str, days_ago: i64| {
            dated(
                FolderRole::Sent,
                me.clone(),
                vec![Address::from_email(email)],
                days_ago,
            )
        };
        let threads = vec![
            // Wrote four times, a year and a half ago.
            thread(
                (0..4)
                    .map(|_| from("Old Friend", "old@x.org", 540))
                    .collect(),
            ),
            // Wrote once, this week.
            thread(vec![from("New Colleague", "new@y.org", 3)]),
            // Written to ten times a month ago: still more than one message this week.
            thread((0..10).map(|_| sent("busy@z.org", 30)).collect()),
            thread(vec![sent("once@z.org", 1)]),
        ];
        let contacts = collect_contacts_at(&threads, &["me@example.com".to_string()], NOW);
        let emails: Vec<_> = contacts.iter().map(|c| c.email.as_str()).collect();
        assert_eq!(
            emails,
            ["busy@z.org", "once@z.org", "new@y.org", "old@x.org"]
        );
        let old = contacts.iter().find(|c| c.email == "old@x.org").unwrap();
        assert_eq!(old.last_seen, NOW - 540 * DAY);
        assert!(recency(NOW - 75 * DAY, NOW) > 0.49 && recency(NOW - 75 * DAY, NOW) < 0.51);
        assert_eq!(
            recency(NOW + DAY, NOW),
            1.0,
            "a date in the future counts as today"
        );
        assert!(recency(0, NOW) < recency(NOW - 365 * DAY, NOW));
    }

    #[test]
    fn equal_weights_keep_a_steady_order() {
        let me = Address::new("Me", "me@example.com");
        let threads = vec![thread(vec![
            dated(
                FolderRole::Inbox,
                Address::from_email("zed@x.org"),
                vec![me.clone()],
                0,
            ),
            dated(
                FolderRole::Inbox,
                Address::from_email("amy@x.org"),
                vec![me.clone()],
                0,
            ),
            msg(
                FolderRole::Inbox,
                Address::from_email("cal@x.org"),
                vec![me.clone()],
            ),
        ])];
        for _ in 0..3 {
            let contacts = collect_contacts_at(&threads, &[], NOW);
            let emails: Vec<_> = contacts.iter().map(|c| c.email.as_str()).collect();
            assert_eq!(
                emails,
                ["amy@x.org", "cal@x.org", "zed@x.org", "me@example.com"]
            );
        }
    }

    #[test]
    fn the_latest_name_is_kept() {
        let me = Address::from_email("me@example.com");
        let threads = vec![thread(vec![
            dated(
                FolderRole::Inbox,
                Address::new("Ann Lee-Park", "ann@x.org"),
                vec![me.clone()],
                1,
            ),
            dated(
                FolderRole::Inbox,
                Address::new("Ann Lee", "ann@x.org"),
                vec![me.clone()],
                300,
            ),
            dated(
                FolderRole::Inbox,
                Address::from_email("ann@x.org"),
                vec![me.clone()],
                0,
            ),
        ])];
        let contacts = collect_contacts_at(&threads, &["me@example.com".to_string()], NOW);
        assert_eq!(contacts[0].name.as_deref(), Some("Ann Lee-Park"));
    }

    #[test]
    fn every_own_address_is_left_out_aliases_too() {
        let me = Address::new("Me", "me@example.com");
        let alias = Address::new("Support", "support@example.com");
        let threads = vec![thread(vec![
            msg(
                FolderRole::Inbox,
                Address::new("Ann", "ann@x.org"),
                vec![alias.clone(), me.clone()],
            ),
            msg(
                FolderRole::Sent,
                alias.clone(),
                vec![Address::new("Ann", "ann@x.org"), me.clone()],
            ),
        ])];
        let mine = [
            "me@example.com".to_string(),
            "Support@Example.com".to_string(),
        ];
        let contacts = collect_contacts_at(&threads, &mine, NOW);
        let emails: Vec<_> = contacts.iter().map(|c| c.email.as_str()).collect();
        assert_eq!(emails, ["ann@x.org"]);
    }

    #[test]
    fn suggestions_match_name_words_and_address_starts_before_substrings() {
        let contacts = vec![
            contact(Some("Zed Allen"), "zed@q.org", 9.0),
            contact(Some("Al Quist"), "al@q.org", 1.0),
            contact(None, "pal@q.org", 5.0),
        ];
        let got: Vec<_> = suggest(&contacts, "al", &[], 5)
            .iter()
            .map(|c| c.email.clone())
            .collect();
        assert_eq!(got, ["zed@q.org", "al@q.org", "pal@q.org"]);
        let got = suggest(&contacts, "al", &["zed@q.org".to_string()], 5);
        assert_eq!(got.len(), 2);
        assert!(suggest(&contacts, "  ", &[], 5).is_empty());
    }

    #[test]
    fn typing_a_domain_lists_the_people_there() {
        let contacts = vec![
            contact(Some("Mia North"), "mia@acme.example", 9.0),
            contact(Some("Jo"), "jo@northwind.example", 1.0),
            contact(Some("Lu"), "lu@mail.northwind.example", 5.0),
            contact(Some("Kim"), "kim@northwind.example", 3.0),
        ];
        let got: Vec<_> = suggest(&contacts, "@northwind", &[], 5)
            .iter()
            .map(|c| c.email.clone())
            .collect();
        assert_eq!(
            got,
            [
                "jo@northwind.example",
                "kim@northwind.example",
                "lu@mail.northwind.example"
            ]
        );
        let got: Vec<_> = suggest(&contacts, "@North", &[], 5)
            .iter()
            .map(|c| c.email.clone())
            .collect();
        assert_eq!(got.len(), 3, "names don't match a domain: {got:?}");
        assert!(suggest(&contacts, "@", &[], 5).is_empty());
    }

    #[test]
    fn the_match_is_found_for_highlighting() {
        let c = contact(Some("Zed Allen"), "zallen@q.org", 1.0);
        assert_eq!(matched_ranges(&c, "al"), (Some(4..6), Some(1..3)));
        assert_eq!(matched_ranges(&c, "ZED"), (Some(0..3), None));
        assert_eq!(matched_ranges(&c, "@q"), (None, Some(6..8)));
        let c = contact(Some("Lu"), "lu@mail.northwind.example", 1.0);
        assert_eq!(matched_ranges(&c, "@north"), (None, Some(8..13)));
        let c = contact(Some("Émile Zola"), "emile@x.org", 1.0);
        assert_eq!(matched_ranges(&c, "émi"), (Some(0..4), None));
        assert_eq!(matched_ranges(&c, "zo"), (Some(7..9), None));
    }

    #[test]
    fn names_with_commas_are_quoted_in_the_field() {
        let c = contact(Some("Doe, Jo"), "jo@x.org", 1.0);
        assert_eq!(c.as_recipient(), "\"Doe, Jo\" <jo@x.org>");
        let c = contact(Some("Jo Doe"), "jo@x.org", 1.0);
        assert_eq!(c.as_recipient(), "Jo Doe <jo@x.org>");
        let c = contact(None, "jo@x.org", 1.0);
        assert_eq!(c.as_recipient(), "jo@x.org");
    }

    #[test]
    fn forgotten_addresses_are_kept_once_and_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "filamentmail-forgotten-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state/forgotten-addresses.toml");
        assert_eq!(
            ForgottenAddresses::load_from(&path),
            ForgottenAddresses::default()
        );

        let mut list = ForgottenAddresses::default();
        assert!(list.forget(" Bob@Y.org "));
        assert!(!list.forget("bob@y.org"), "already forgotten");
        assert!(list.forget("ann@x.org"));
        assert!(!list.forget("  "));
        assert!(list.contains("BOB@y.org"));
        assert_eq!(list.addresses, ["ann@x.org", "bob@y.org"]);
        list.save_to(&path).unwrap();
        assert_eq!(ForgottenAddresses::load_from(&path), list);
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            ["forgotten-addresses.toml"],
            "no temp file is left behind"
        );

        assert!(list.remember("ann@x.org"));
        assert!(!list.remember("ann@x.org"));
        assert!(!list.contains("ann@x.org"));

        // Hand-edited: unsorted, mixed case, repeated.
        std::fs::write(
            &path,
            "addresses = [\"Zed@q.org\", \"amy@q.org\", \"zed@q.org\"]\n",
        )
        .unwrap();
        assert_eq!(
            ForgottenAddresses::load_from(&path).addresses,
            ["amy@q.org", "zed@q.org"]
        );
        std::fs::write(&path, "addresses = 3").unwrap();
        assert_eq!(
            ForgottenAddresses::load_from(&path),
            ForgottenAddresses::default()
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
