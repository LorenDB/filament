//! People the user writes to, gathered from the mail already in the cache, for
//! completing recipients as they type.

use crate::model::{Address, FolderRole, Thread};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Contact {
    pub name: Option<String>,
    pub email: String,
    /// How often and how recently they appear; mail the user sent counts for more.
    pub weight: f32,
}

impl Contact {
    /// The address as it goes in a recipient field: `Name <addr>`, with the name quoted
    /// when it holds punctuation that would split or end the address.
    pub fn as_recipient(&self) -> String {
        match self.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) if name.contains([',', ';', '"', '<', '>', '(', ')']) => {
                format!("\"{}\" <{}>", name.replace('\\', "\\\\").replace('"', "\\\""), self.email)
            }
            Some(name) => format!("{name} <{}>", self.email),
            None => self.email.clone(),
        }
    }
}

/// Everyone in the conversations except the user's own addresses, most-used first.
pub fn collect_contacts(threads: &[Thread], self_emails: &[String]) -> Vec<Contact> {
    let mine = |email: &str| self_emails.iter().any(|e| e.trim().eq_ignore_ascii_case(email.trim()));
    let mut by_email: HashMap<String, Contact> = HashMap::new();
    let mut add = |addr: &Address, weight: f32| {
        let email = addr.email.trim();
        if email.is_empty() || email == "unknown@unknown" || !email.contains('@') || mine(email) {
            return;
        }
        let entry = by_email.entry(email.to_ascii_lowercase()).or_insert_with(|| Contact {
            name: None,
            email: email.to_string(),
            weight: 0.0,
        });
        entry.weight += weight;
        if let Some(name) = addr.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            entry.name = Some(name.to_string());
        }
    };
    for thread in threads {
        for msg in &thread.messages {
            if msg.folder == FolderRole::Drafts {
                continue;
            }
            if msg.folder == FolderRole::Sent {
                for addr in msg.to.iter().chain(&msg.cc).chain(&msg.bcc) {
                    add(addr, 3.0);
                }
            } else {
                add(&msg.from, 1.0);
                for addr in msg.cc.iter().chain(&msg.to) {
                    add(addr, 0.25);
                }
            }
        }
    }
    let mut out: Vec<Contact> = by_email.into_values().collect();
    out.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.email.cmp(&b.email))
    });
    out
}

/// Contacts whose name or address matches what has been typed: a word of the name or
/// the start of the address first, then anywhere in either. Addresses in `exclude`
/// (already in the field) are left out.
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
    let mut hits: Vec<(u8, usize, &Contact)> = Vec::new();
    for (order, c) in contacts.iter().enumerate() {
        if exclude.iter().any(|e| e.trim().eq_ignore_ascii_case(&c.email)) {
            continue;
        }
        let email = c.email.to_lowercase();
        let name = c.name.as_deref().unwrap_or("").to_lowercase();
        let rank = if email.starts_with(&typed)
            || name.split(|ch: char| !ch.is_alphanumeric()).any(|w| w.starts_with(&typed))
            || name.starts_with(&typed)
        {
            0
        } else if email.contains(&typed) || name.contains(&typed) {
            1
        } else {
            continue;
        };
        hits.push((rank, order, c));
    }
    hits.sort_by_key(|(rank, order, _)| (*rank, *order));
    hits.into_iter().take(limit).map(|(_, _, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Message;

    fn msg(folder: FolderRole, from: Address, to: Vec<Address>) -> Message {
        Message { folder, from, to, ..Default::default() }
    }

    fn thread(messages: Vec<Message>) -> Thread {
        Thread { messages, ..Default::default() }
    }

    #[test]
    fn people_i_write_to_rank_above_people_who_write_to_me() {
        let me = Address::new("Me", "me@example.com");
        let threads = vec![
            thread(vec![
                msg(FolderRole::Inbox, Address::new("Ann Lee", "ann@x.org"), vec![me.clone()]),
                msg(FolderRole::Inbox, Address::new("Ann Lee", "ann@x.org"), vec![me.clone()]),
            ]),
            thread(vec![msg(FolderRole::Sent, me.clone(), vec![Address::new("Bob Hall", "bob@y.org")])]),
        ];
        let contacts = collect_contacts(&threads, &["me@example.com".to_string()]);
        let emails: Vec<_> = contacts.iter().map(|c| c.email.as_str()).collect();
        assert_eq!(emails, ["bob@y.org", "ann@x.org"]);
        assert!(!emails.contains(&"me@example.com"));
    }

    #[test]
    fn suggestions_match_name_words_and_address_starts_before_substrings() {
        let contacts = vec![
            Contact { name: Some("Zed Allen".into()), email: "zed@q.org".into(), weight: 9.0 },
            Contact { name: Some("Al Quist".into()), email: "al@q.org".into(), weight: 1.0 },
            Contact { name: None, email: "pal@q.org".into(), weight: 5.0 },
        ];
        let got: Vec<_> = suggest(&contacts, "al", &[], 5).iter().map(|c| c.email.clone()).collect();
        assert_eq!(got, ["zed@q.org", "al@q.org", "pal@q.org"]);
        let got = suggest(&contacts, "al", &["zed@q.org".to_string()], 5);
        assert_eq!(got.len(), 2);
        assert!(suggest(&contacts, "  ", &[], 5).is_empty());
    }

    #[test]
    fn names_with_commas_are_quoted_in_the_field() {
        let c = Contact { name: Some("Doe, Jo".into()), email: "jo@x.org".into(), weight: 1.0 };
        assert_eq!(c.as_recipient(), "\"Doe, Jo\" <jo@x.org>");
        let c = Contact { name: Some("Jo Doe".into()), email: "jo@x.org".into(), weight: 1.0 };
        assert_eq!(c.as_recipient(), "Jo Doe <jo@x.org>");
    }
}
