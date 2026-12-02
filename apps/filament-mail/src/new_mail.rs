//! Spotting mail that arrived since the last look, for new-mail notifications.

use mail_core::{FolderRole, MailStore};
use std::collections::HashSet;

/// One newly arrived Inbox message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMail {
    pub thread_id: String,
    pub from: String,
    pub subject: String,
    sort_epoch: i64,
}

/// Remembers which messages have been seen. Each account's first appearance is
/// taken in silently (startup, a newly added account), so only mail that arrives
/// after that is reported.
#[derive(Debug, Default)]
pub struct NewMailTracker {
    seen: HashSet<String>,
    accounts: HashSet<String>,
}

impl NewMailTracker {
    /// Unread Inbox messages not sent by the account itself that were not there
    /// last time, newest first. Every current message counts as seen afterwards.
    pub fn take(&mut self, store: &MailStore) -> Vec<NewMail> {
        let mut new = Vec::new();
        let mut accounts_now = HashSet::new();
        for thread in &store.threads {
            accounts_now.insert(thread.account_id.as_str());
            let known_account = self.accounts.contains(&thread.account_id);
            let own = store.self_emails(&thread.account_id);
            for msg in &thread.messages {
                if !self.seen.insert(msg.id.clone()) || !known_account {
                    continue;
                }
                if msg.unread && msg.in_role(FolderRole::Inbox) && !msg.is_from_any(&own) {
                    new.push(NewMail {
                        thread_id: thread.id.clone(),
                        from: msg.from.display_short().to_string(),
                        subject: msg.subject.clone(),
                        sort_epoch: msg.sort_epoch,
                    });
                }
            }
        }
        self.accounts
            .extend(accounts_now.into_iter().map(str::to_string));
        new.sort_by_key(|m| std::cmp::Reverse(m.sort_epoch));
        new
    }
}

/// Summary and body of the notification for `mail` (newest first).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn notification_text(mail: &[NewMail]) -> Option<(String, String)> {
    let subject = |m: &NewMail| {
        let s = m.subject.trim();
        if s.is_empty() { "(no subject)".to_string() } else { s.to_string() }
    };
    match mail {
        [] => None,
        [one] => Some((one.from.clone(), subject(one))),
        many => {
            const LISTED: usize = 3;
            let mut lines: Vec<String> = many
                .iter()
                .take(LISTED)
                .map(|m| format!("{}: {}", m.from, subject(m)))
                .collect();
            if many.len() > LISTED {
                lines.push(format!("and {} more", many.len() - LISTED));
            }
            Some((format!("{} new messages", many.len()), lines.join("\n")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_core::mock;

    /// Adds an unread Inbox message `id` to the first Inbox thread; returns the thread.
    fn unread_inbox_message(store: &mut MailStore, id: &str, from_self: bool) -> String {
        let idx = store
            .threads
            .iter()
            .position(|t| t.messages.iter().any(|m| m.in_role(FolderRole::Inbox)))
            .expect("demo store has an Inbox thread");
        let own = store.self_emails(&store.threads[idx].account_id);
        let thread = &mut store.threads[idx];
        let mut msg = thread.messages[0].clone();
        msg.id = id.to_string();
        msg.unread = true;
        msg.subject = format!("Subject {id}");
        msg.sort_epoch = i64::MAX / 2;
        msg.copies.clear();
        msg.folder = FolderRole::Inbox;
        if from_self {
            msg.from.email = own[0].clone();
        }
        thread.messages.push(msg);
        thread.id.clone()
    }

    #[test]
    fn existing_mail_is_taken_in_silently_and_only_arrivals_count() {
        let mut store = mock::seed_store();
        let mut tracker = NewMailTracker::default();
        assert!(tracker.take(&store).is_empty(), "startup must not notify");

        let thread_id = unread_inbox_message(&mut store, "arrived-1", false);
        let new = tracker.take(&store);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].thread_id, thread_id);
        assert_eq!(new[0].subject, "Subject arrived-1");

        assert!(tracker.take(&store).is_empty(), "reported once");
    }

    #[test]
    fn own_and_read_messages_are_not_new_mail() {
        let mut store = mock::seed_store();
        let mut tracker = NewMailTracker::default();
        tracker.take(&store);
        unread_inbox_message(&mut store, "mine", true);
        assert!(tracker.take(&store).is_empty());
    }

    #[test]
    fn a_newly_added_account_does_not_notify_about_its_inbox() {
        let store = mock::seed_store();
        let mut tracker = NewMailTracker::default();
        let mut first = store.clone();
        let account = first.threads[0].account_id.clone();
        first.threads.retain(|t| t.account_id != account);
        tracker.take(&first);
        // The account's whole Inbox shows up at once: taken in silently.
        assert!(tracker.take(&store).is_empty());
    }

    #[test]
    fn notification_text_names_one_message_and_summarizes_several() {
        let mail = |n: i64| NewMail {
            thread_id: format!("t{n}"),
            from: format!("Sender {n}"),
            subject: format!("Hello {n}"),
            sort_epoch: n,
        };
        assert_eq!(notification_text(&[]), None);
        assert_eq!(
            notification_text(&[mail(1)]),
            Some(("Sender 1".to_string(), "Hello 1".to_string()))
        );
        let (summary, body) = notification_text(&(1..=5).map(mail).collect::<Vec<_>>()).unwrap();
        assert_eq!(summary, "5 new messages");
        assert_eq!(body.lines().count(), 4);
        assert!(body.ends_with("and 2 more"));
    }
}
