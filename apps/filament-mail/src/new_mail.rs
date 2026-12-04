//! Spotting mail that arrived since the last look, for new-mail notifications.

use mail_core::{FolderRole, MailStore};
use std::collections::HashSet;

/// One newly arrived Inbox message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMail {
    pub thread_id: String,
    pub message_id: String,
    pub from: String,
    pub subject: String,
    /// The message's first line of text, for the notification's body.
    pub snippet: String,
    pub sort_epoch: i64,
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
                        message_id: msg.id.clone(),
                        from: msg.from.display_short().to_string(),
                        subject: msg.subject.clone(),
                        snippet: msg.snippet.clone(),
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

/// The message ids among `live` (`(thread id, message id)`) that are no longer new:
/// read, archived, deleted, snoozed or gone from the cache. One pass over the
/// threads, however many ids there are.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn no_longer_new(store: &MailStore, live: &[(String, String)]) -> Vec<String> {
    let threads: HashSet<&str> = live.iter().map(|(thread, _)| thread.as_str()).collect();
    let still_new: HashSet<&str> = store
        .threads
        .iter()
        .filter(|t| threads.contains(t.id.as_str()) && !store.snoozed.contains_key(&t.id))
        .flat_map(|t| &t.messages)
        .filter(|m| m.unread && m.in_role(FolderRole::Inbox))
        .map(|m| m.id.as_str())
        .collect();
    live.iter()
        .filter(|(_, message)| !still_new.contains(message.as_str()))
        .map(|(_, message)| message.clone())
        .collect()
}

/// Longest first line of a message shown in a notification.
const PREVIEW_CHARS: usize = 100;

/// How much of a message a notification may show, which matters on a shared
/// screen or a lock screen. Stored in the config as `notification_text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NotificationText {
    /// Sender, subject and the first line of the message.
    #[default]
    Full,
    /// Sender and subject.
    Sender,
    /// That there is new mail and how many, nothing else.
    Hidden,
}

impl NotificationText {
    pub const ALL: [Self; 3] = [Self::Full, Self::Sender, Self::Hidden];

    /// The config's value; anything unknown keeps today's behaviour.
    pub fn from_config_str(value: &str) -> Self {
        match value {
            "sender" => Self::Sender,
            "hidden" => Self::Hidden,
            _ => Self::Full,
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Sender => "sender",
            Self::Hidden => "hidden",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "Sender, subject and preview",
            Self::Sender => "Sender and subject",
            Self::Hidden => "Hidden",
        }
    }
}

/// Summary and body of the notification for `mail` (newest first). One message
/// shows its sender, and its subject and first line of text; several list the
/// newest few. `text` limits what is shown; hidden, only the count is.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn notification_text(mail: &[NewMail], text: NotificationText) -> Option<(String, String)> {
    let subject = |m: &NewMail| {
        let s = m.subject.trim();
        if s.is_empty() { "(no subject)".to_string() } else { s.to_string() }
    };
    if text == NotificationText::Hidden && !mail.is_empty() {
        let body = match mail.len() {
            1 => "1 new message".to_string(),
            n => format!("{n} new messages"),
        };
        return Some(("New mail".to_string(), body));
    }
    match mail {
        [] => None,
        [one] => {
            let line = one.snippet.lines().map(str::trim).find(|l| !l.is_empty());
            let line = line.filter(|_| text == NotificationText::Full);
            let body = match line {
                Some(line) if line.chars().count() > PREVIEW_CHARS => {
                    let cut: String = line.chars().take(PREVIEW_CHARS).collect();
                    format!("{}\n{}…", subject(one), cut.trim_end())
                }
                Some(line) => format!("{}\n{line}", subject(one)),
                None => subject(one),
            };
            Some((one.from.clone(), body))
        }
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
            message_id: format!("m{n}"),
            from: format!("Sender {n}"),
            subject: format!("Hello {n}"),
            snippet: String::new(),
            sort_epoch: n,
        };
        assert_eq!(notification_text(&[], NotificationText::Full), None);
        assert_eq!(
            notification_text(&[mail(1)], NotificationText::Full),
            Some(("Sender 1".to_string(), "Hello 1".to_string()))
        );
        let mut with_line = mail(2);
        with_line.snippet = "  Are we still on for lunch?\nmore".into();
        assert_eq!(
            notification_text(&[with_line], NotificationText::Full),
            Some(("Sender 2".to_string(), "Hello 2\nAre we still on for lunch?".to_string()))
        );
        let mut long = mail(3);
        long.snippet = "x".repeat(300);
        let (_, body) = notification_text(&[long], NotificationText::Full).unwrap();
        assert_eq!(body.lines().nth(1).unwrap().chars().count(), PREVIEW_CHARS + 1);
        let mut no_subject = mail(4);
        no_subject.subject = "  ".into();
        assert_eq!(notification_text(&[no_subject], NotificationText::Full).unwrap().1, "(no subject)");
        let (summary, body) = notification_text(&(1..=5).map(mail).collect::<Vec<_>>(), NotificationText::Full).unwrap();
        assert_eq!(summary, "5 new messages");
        assert_eq!(body.lines().count(), 4);
        assert!(body.ends_with("and 2 more"));
    }

    #[test]
    fn notification_text_shows_only_as_much_as_asked() {
        let mail = |n: i64| NewMail {
            thread_id: format!("t{n}"),
            message_id: format!("m{n}"),
            from: format!("Sender {n}"),
            subject: format!("Secret {n}"),
            snippet: "the password is hunter2".into(),
            sort_epoch: n,
        };
        let one = [mail(1)];
        let many: Vec<NewMail> = (1..=5).map(mail).collect();
        let text = |mail: &[NewMail], mode| notification_text(mail, mode).unwrap();

        assert_eq!(
            text(&one, NotificationText::Full),
            ("Sender 1".to_string(), "Secret 1\nthe password is hunter2".to_string())
        );
        assert_eq!(
            text(&one, NotificationText::Sender),
            ("Sender 1".to_string(), "Secret 1".to_string())
        );
        assert_eq!(
            text(&one, NotificationText::Hidden),
            ("New mail".to_string(), "1 new message".to_string())
        );

        // A summary never includes message text, but names senders and subjects
        // unless hidden.
        let (summary, body) = text(&many, NotificationText::Full);
        assert_eq!(summary, "5 new messages");
        assert!(body.contains("Sender 1: Secret 1") && !body.contains("hunter2"));
        assert_eq!(text(&many, NotificationText::Sender), (summary, body));
        assert_eq!(
            text(&many, NotificationText::Hidden),
            ("New mail".to_string(), "5 new messages".to_string())
        );
        assert_eq!(notification_text(&[], NotificationText::Hidden), None);
    }

    #[test]
    fn the_config_value_picks_the_mode_and_unknown_keeps_everything() {
        for mode in NotificationText::ALL {
            assert_eq!(NotificationText::from_config_str(mode.as_config_str()), mode);
        }
        assert_eq!(NotificationText::from_config_str(""), NotificationText::Full);
        assert_eq!(NotificationText::from_config_str("future"), NotificationText::Full);
    }

    #[test]
    fn a_message_is_new_only_while_it_is_unread_in_the_inbox() {
        let mut store = mock::seed_store();
        let thread = unread_inbox_message(&mut store, "arrived-1", false);
        let live = vec![
            (thread.clone(), "arrived-1".to_string()),
            (thread.clone(), "nope".to_string()),
            ("nope".to_string(), "arrived-1".to_string()),
        ];
        // Message ids are unique, so a wrong thread id alone does not matter.
        assert_eq!(no_longer_new(&store, &live), ["nope"]);
        let one = &live[..1];
        assert!(no_longer_new(&store, one).is_empty());

        let mut read = store.clone();
        read.mark_read(&thread);
        assert_eq!(no_longer_new(&read, one), ["arrived-1"]);

        let mut archived = store.clone();
        archived.archive_thread(&thread, &mail_core::FolderSelection::Role(FolderRole::Inbox));
        assert_eq!(no_longer_new(&archived, one), ["arrived-1"]);

        let mut deleted = store.clone();
        deleted.delete_thread(&thread, &mail_core::FolderSelection::Role(FolderRole::Inbox));
        assert_eq!(no_longer_new(&deleted, one), ["arrived-1"]);
    }
}
