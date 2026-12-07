//! What new-mail notifications are on show and the mail each is about: every
//! decision about them, apart from talking to the system's notification service
//! (`org.freedesktop.Notifications` on Linux, toasts on Windows).
//!
//! A single new message gets a notification of its own with "Mark as read" and
//! "Archive" buttons; a batch gets one summary that later batches replace (and
//! absorb), with "Mark all as read". Clicking a notification opens the
//! conversation. A notification is closed again once its mail is no longer new:
//! read here or elsewhere, archived or deleted.

use crate::new_mail::NewMail;
use std::time::{Duration, Instant};

/// Notifications that are still acted on or withdrawn; older ones are forgotten.
const RECENT: usize = 32;

/// Most messages one summary keeps track of.
const SUMMARY_MAIL: usize = 50;

/// The click on the notification itself.
pub const DEFAULT_ACTION: &str = "default";
pub const READ_ACTION: &str = "read";
pub const ARCHIVE_ACTION: &str = "archive";

/// One notification the service is showing.
#[derive(Debug)]
struct Entry {
    id: u32,
    /// Covers several messages (and offers no Archive).
    summary: bool,
    /// The messages it is about that are still new.
    mail: Vec<NewMail>,
}

/// What to send for a batch of arrivals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The summary this one takes the place of.
    pub replaces: Option<u32>,
    pub summary: bool,
    pub mail: Vec<NewMail>,
}

/// What a notification's action asks the app to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Invoked {
    Open(String),
    ShowWindow,
    MarkRead(Vec<String>),
    Archive(Vec<String>),
}

/// The notifications on show and the mail each is about.
#[derive(Debug, Default)]
pub struct Book {
    entries: Vec<Entry>,
}

impl Book {
    /// How to announce `arrivals` (newest first). One message gets its own
    /// notification. Several get a summary, which also takes over the mail of the
    /// summary still showing, so one summary stands for everything new and
    /// "Mark all as read" covers exactly that mail.
    pub fn plan(&self, arrivals: &[NewMail]) -> Option<Plan> {
        if arrivals.is_empty() {
            return None;
        }
        let showing = self.entries.iter().find(|e| e.summary);
        if arrivals.len() == 1 && showing.is_none() {
            return Some(Plan {
                replaces: None,
                summary: false,
                mail: arrivals.to_vec(),
            });
        }
        let mut mail = arrivals.to_vec();
        if let Some(showing) = showing {
            mail.extend(
                showing
                    .mail
                    .iter()
                    .filter(|m| !arrivals.iter().any(|a| a.message_id == m.message_id))
                    .cloned(),
            );
        }
        mail.sort_by_key(|m| std::cmp::Reverse(m.sort_epoch));
        mail.truncate(SUMMARY_MAIL);
        Some(Plan {
            replaces: showing.map(|e| e.id),
            summary: true,
            mail,
        })
    }

    /// Records that the service showed `plan` as notification `id`.
    pub fn shown(&mut self, plan: Plan, id: u32) {
        self.entries
            .retain(|e| e.id != id && Some(e.id) != plan.replaces);
        if self.entries.len() == RECENT {
            self.entries.remove(0);
        }
        self.entries.push(Entry {
            id,
            summary: plan.summary,
            mail: plan.mail,
        });
    }

    /// Forgets the messages `gone` (they are no longer new). Returns the
    /// notifications that have nothing left to say, to close. A summary with some
    /// mail left stays as it is: replacing it would only pop it up again.
    pub fn withdraw(&mut self, gone: &[String]) -> Vec<u32> {
        let mut close = Vec::new();
        self.entries.retain_mut(|entry| {
            entry.mail.retain(|m| !gone.contains(&m.message_id));
            if entry.mail.is_empty() {
                close.push(entry.id);
            }
            !entry.mail.is_empty()
        });
        close
    }

    /// The service closed notification `id` (dismissed, expired, acted on).
    pub fn forget(&mut self, id: u32) {
        self.entries.retain(|e| e.id != id);
    }

    /// The action `key` was invoked on notification `id`. The service closes the
    /// notification after an action, so it is forgotten too.
    pub fn invoke(&mut self, id: u32, key: &str) -> Option<Invoked> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        let entry = &self.entries[pos];
        let threads = || {
            let mut threads: Vec<String> = Vec::new();
            for m in &entry.mail {
                if !threads.contains(&m.thread_id) {
                    threads.push(m.thread_id.clone());
                }
            }
            threads
        };
        let invoked = match key {
            DEFAULT_ACTION => match (&entry.mail[..], entry.summary) {
                ([one], false) => Invoked::Open(one.thread_id.clone()),
                _ => Invoked::ShowWindow,
            },
            READ_ACTION => Invoked::MarkRead(threads()),
            ARCHIVE_ACTION if !entry.summary => Invoked::Archive(threads()),
            _ => return None,
        };
        self.entries.remove(pos);
        Some(invoked)
    }

    /// Whether notification `id` is on show.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn has(&self, id: u32) -> bool {
        self.entries.iter().any(|e| e.id == id)
    }

    /// Whether no notification is on show.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `(thread id, message id)` of every message a notification is showing.
    pub fn live(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .flat_map(|e| &e.mail)
            .map(|m| (m.thread_id.clone(), m.message_id.clone()))
            .collect()
    }
}

/// How often the app is looked at for notifications to withdraw.
const RECHECK: Duration = Duration::from_millis(250);

/// Limits how often the app's state is compared with the notifications on show
/// (the app reports a change on every frame of an animation). A change right
/// after a check is not dropped: it is checked once the interval is up.
#[derive(Debug, Default)]
pub struct Throttle {
    last: Option<Instant>,
    waiting: bool,
}

/// What [`Throttle::request`] decided.
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    /// Check now.
    Now,
    /// Check after this long, by calling [`Throttle::fire`].
    Later(Duration),
    /// A check is already scheduled.
    Skip,
}

impl Throttle {
    pub fn request(&mut self, now: Instant) -> Gate {
        if self.waiting {
            return Gate::Skip;
        }
        match self.last {
            Some(last) if now.duration_since(last) < RECHECK => {
                self.waiting = true;
                Gate::Later(RECHECK - now.duration_since(last))
            }
            _ => {
                self.last = Some(now);
                Gate::Now
            }
        }
    }

    /// The scheduled check is happening.
    pub fn fire(&mut self, now: Instant) {
        self.waiting = false;
        self.last = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(n: i64) -> NewMail {
        NewMail {
            thread_id: format!("t{n}"),
            message_id: format!("m{n}"),
            from: format!("Sender {n}"),
            subject: format!("Hello {n}"),
            snippet: String::new(),
            sort_epoch: n,
        }
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Shows `arrivals` as notification `id`.
    fn show(book: &mut Book, arrivals: &[NewMail], id: u32) -> Plan {
        let plan = book.plan(arrivals).unwrap();
        book.shown(plan.clone(), id);
        plan
    }

    #[test]
    fn rechecks_are_spaced_but_never_dropped() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut throttle = Throttle::default();
        assert_eq!(throttle.request(t0), Gate::Now);
        // A burst of frame updates schedules one check at the end of the interval.
        assert_eq!(throttle.request(t0 + ms(16)), Gate::Later(RECHECK - ms(16)));
        assert_eq!(throttle.request(t0 + ms(32)), Gate::Skip);
        assert_eq!(throttle.request(t0 + ms(240)), Gate::Skip);
        throttle.fire(t0 + RECHECK);
        assert_eq!(
            throttle.request(t0 + RECHECK + ms(10)),
            Gate::Later(RECHECK - ms(10))
        );
        throttle.fire(t0 + RECHECK * 2);
        // Quiet for a while: the next change is checked at once.
        assert_eq!(throttle.request(t0 + RECHECK * 10), Gate::Now);
    }

    #[test]
    fn one_message_gets_its_own_notification_and_several_share_a_summary() {
        let mut book = Book::default();
        let plan = show(&mut book, &[mail(1)], 10);
        assert_eq!((plan.summary, plan.replaces), (false, None));
        // A second single stacks beside the first.
        let plan = show(&mut book, &[mail(2)], 11);
        assert_eq!((plan.summary, plan.replaces), (false, None));
        let plan = show(&mut book, &[mail(4), mail(3)], 12);
        assert_eq!((plan.summary, plan.replaces), (true, None));
        assert_eq!(book.entries.len(), 3);

        // The next arrivals replace the summary and are counted with its mail.
        let plan = show(&mut book, &[mail(6), mail(5)], 12);
        assert_eq!(plan.replaces, Some(12));
        let epochs: Vec<_> = plan.mail.iter().map(|m| m.sort_epoch).collect();
        assert_eq!(epochs, [6, 5, 4, 3]);
        assert_eq!(book.entries.len(), 3, "replaced, not stacked");

        // Even one arrival joins a summary that is showing.
        let plan = show(&mut book, &[mail(7)], 13);
        assert_eq!(
            (plan.summary, plan.replaces, plan.mail.len()),
            (true, Some(12), 5)
        );
        assert_eq!(book.entries.len(), 3);
        assert!(book.plan(&[]).is_none());
    }

    #[test]
    fn mail_that_is_no_longer_new_withdraws_its_notifications() {
        let mut book = Book::default();
        show(&mut book, &[mail(1)], 10);
        show(&mut book, &[mail(2)], 11);
        show(&mut book, &[mail(5), mail(4), mail(3)], 12);

        assert!(book.withdraw(&ids(&["unrelated"])).is_empty());
        assert_eq!(book.withdraw(&ids(&["m2"])), [11]);
        // A summary stays while any of its mail is new, and shrinks.
        assert!(book.withdraw(&ids(&["m3", "m4"])).is_empty());
        assert_eq!(book.live().len(), 2);
        assert_eq!(book.withdraw(&ids(&["m5", "m1"])), [10, 12]);
        assert!(book.live().is_empty());
        assert!(book.is_empty());
    }

    #[test]
    fn actions_apply_to_exactly_the_mail_of_that_notification() {
        let mut book = Book::default();
        show(&mut book, &[mail(1)], 10);
        show(&mut book, &[mail(2)], 11);
        let mut same_thread = mail(3);
        same_thread.thread_id = "t4".into();
        show(&mut book, &[mail(4), same_thread, mail(5)], 12);

        assert_eq!(book.invoke(99, "read"), None);
        assert_eq!(book.invoke(10, "bogus"), None);
        assert_eq!(book.invoke(10, "default"), Some(Invoked::Open("t1".into())));
        assert_eq!(book.invoke(10, "default"), None, "an action is taken once");
        assert_eq!(
            book.invoke(11, "archive"),
            Some(Invoked::Archive(vec!["t2".into()]))
        );
        // The summary: no Archive, and Mark all as read names each thread once.
        assert_eq!(book.invoke(12, "archive"), None);
        assert_eq!(
            book.invoke(12, "read"),
            Some(Invoked::MarkRead(vec!["t5".into(), "t4".into()]))
        );
        assert!(book.is_empty());

        show(&mut book, &[mail(7), mail(6)], 20);
        assert_eq!(book.invoke(20, "default"), Some(Invoked::ShowWindow));
    }

    #[test]
    fn closed_notifications_and_old_ones_are_forgotten() {
        let mut book = Book::default();
        for n in 0..(RECENT as i64 + 3) {
            show(&mut book, &[mail(n)], 100 + n as u32);
        }
        assert_eq!(book.entries.len(), RECENT);
        assert_eq!(book.invoke(100, "default"), None);
        let newest = 100 + RECENT as u32 + 2;
        book.forget(newest);
        assert_eq!(book.invoke(newest, "default"), None);
        assert_eq!(book.entries.len(), RECENT - 1);
    }
}
