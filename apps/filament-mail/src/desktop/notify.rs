//! New-mail notifications through the `org.freedesktop.Notifications` service.
//!
//! A single new message gets a notification of its own with "Mark as read" and
//! "Archive" buttons; a batch gets one summary that later batches replace (and
//! absorb), with "Mark all as read". Clicking a notification opens the
//! conversation. A notification is closed again once its mail is no longer new:
//! read here or elsewhere, archived or deleted.
//!
//! The service is only ever spoken to from background threads; the app talks to
//! them through channels and the shared [`Book`].

use super::{APP_ID, DesktopEvent, NoticeAction};
use crate::new_mail::{NewMail, NotificationText, notification_text};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zbus::blocking::Connection;
use zbus::zvariant::Value;

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

/// Notifications that are still acted on or withdrawn; older ones are forgotten.
const RECENT: usize = 32;

/// Most messages one summary keeps track of.
const SUMMARY_MAIL: usize = 50;

const DEFAULT_ACTION: &str = "default";
const READ_ACTION: &str = "read";
const ARCHIVE_ACTION: &str = "archive";

/// What the notification service can do, from `GetCapabilities`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Capabilities {
    /// Shows buttons for actions beyond the click.
    actions: bool,
    /// Renders a little HTML in the body, so the body must be escaped.
    body_markup: bool,
}

impl Capabilities {
    fn from_list(list: &[String]) -> Self {
        let has = |name: &str| list.iter().any(|c| c == name);
        Self {
            actions: has("actions"),
            body_markup: has("body-markup"),
        }
    }
}

/// The actions to offer on a notification, as `[key, label, key, label, ...]`.
/// Clicking the notification is always offered (a server without actions ignores
/// it); the buttons only when the server has the `actions` capability.
fn actions_for(summary: bool, caps: Capabilities) -> Vec<&'static str> {
    let mut actions = vec![DEFAULT_ACTION, "Open"];
    if caps.actions {
        if summary {
            actions.extend([READ_ACTION, "Mark all as read"]);
        } else {
            actions.extend([READ_ACTION, "Mark as read", ARCHIVE_ACTION, "Archive"]);
        }
    }
    actions
}

/// Escapes text for a body that renders markup.
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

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
struct Plan {
    /// The summary this one takes the place of.
    replaces: Option<u32>,
    summary: bool,
    mail: Vec<NewMail>,
}

/// What a notification's action asks the app to do.
#[derive(Debug, PartialEq, Eq)]
enum Invoked {
    Open(String),
    ShowWindow,
    MarkRead(Vec<String>),
    Archive(Vec<String>),
}

/// The notifications on show and the mail each is about: all the decisions, apart
/// from the talking to the service.
#[derive(Debug, Default)]
struct Book {
    entries: Vec<Entry>,
}

impl Book {
    /// How to announce `arrivals` (newest first). One message gets its own
    /// notification. Several get a summary, which also takes over the mail of the
    /// summary still showing, so one summary stands for everything new and
    /// "Mark all as read" covers exactly that mail.
    fn plan(&self, arrivals: &[NewMail]) -> Option<Plan> {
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
    fn shown(&mut self, plan: Plan, id: u32) {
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
    fn withdraw(&mut self, gone: &[String]) -> Vec<u32> {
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
    fn forget(&mut self, id: u32) {
        self.entries.retain(|e| e.id != id);
    }

    /// The action `key` was invoked on notification `id`. The service closes the
    /// notification after an action, so it is forgotten too.
    fn invoke(&mut self, id: u32, key: &str) -> Option<Invoked> {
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

    /// `(thread id, message id)` of every message a notification is showing.
    fn live(&self) -> Vec<(String, String)> {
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

enum Command {
    Show(Vec<NewMail>, NotificationText),
    Withdraw(Vec<String>),
}

pub struct Notifier {
    tx: flume::Sender<Command>,
    book: Arc<Mutex<Book>>,
}

fn lock(book: &Mutex<Book>) -> MutexGuard<'_, Book> {
    book.lock().unwrap_or_else(|e| e.into_inner())
}

impl Notifier {
    /// Shows notifications from a background thread, so a slow or missing
    /// notification service never holds up the UI.
    pub fn start(conn: Connection, events: flume::Sender<DesktopEvent>) -> Self {
        let (tx, rx) = flume::unbounded::<Command>();
        let book: Arc<Mutex<Book>> = Arc::default();
        let shared = book.clone();
        let _ = std::thread::Builder::new()
            .name("notify".into())
            .spawn(move || {
                let Ok(proxy) = NotificationsProxyBlocking::new(&conn) else {
                    return;
                };
                if let Ok(signals) = proxy.receive_action_invoked() {
                    let book = shared.clone();
                    let proxy = proxy.clone();
                    let _ = std::thread::Builder::new()
                        .name("notify-actions".into())
                        .spawn(move || {
                            for signal in signals {
                                let Ok(args) = signal.args() else { continue };
                                let invoked = lock(&book).invoke(args.id, &args.action_key);
                                let Some(invoked) = invoked else { continue };
                                // Servers close the notification after an action
                                // unless it is resident; make sure.
                                if !matches!(invoked, Invoked::Open(_) | Invoked::ShowWindow) {
                                    let _ = proxy.close_notification(args.id);
                                }
                                let _ = events.send(match invoked {
                                    Invoked::Open(thread) => DesktopEvent::OpenThread(thread),
                                    Invoked::ShowWindow => DesktopEvent::ShowWindow,
                                    Invoked::MarkRead(threads) => DesktopEvent::NotificationAction(
                                        NoticeAction::MarkRead,
                                        threads,
                                    ),
                                    Invoked::Archive(threads) => DesktopEvent::NotificationAction(
                                        NoticeAction::Archive,
                                        threads,
                                    ),
                                });
                            }
                        });
                }
                if let Ok(signals) = proxy.receive_notification_closed() {
                    let book = shared.clone();
                    let _ = std::thread::Builder::new()
                        .name("notify-closed".into())
                        .spawn(move || {
                            for signal in signals {
                                if let Ok(args) = signal.args() {
                                    lock(&book).forget(args.id);
                                }
                            }
                        });
                }
                let mut caps: Option<Capabilities> = None;
                for command in rx {
                    match command {
                        Command::Withdraw(gone) => {
                            let close = lock(&shared).withdraw(&gone);
                            for id in close {
                                let _ = proxy.close_notification(id);
                            }
                        }
                        Command::Show(arrivals, text) => {
                            let Some(plan) = lock(&shared).plan(&arrivals) else {
                                continue;
                            };
                            let Some((mut summary, mut body)) = notification_text(&plan.mail, text)
                            else {
                                continue;
                            };
                            // Asked again after a failure: the service may start late.
                            if caps.is_none() {
                                caps = proxy
                                    .get_capabilities()
                                    .ok()
                                    .map(|list| Capabilities::from_list(&list));
                            }
                            let caps = caps.unwrap_or_default();
                            if caps.body_markup {
                                summary = escape_markup(&summary);
                                body = escape_markup(&body);
                            }
                            let hints = HashMap::from([
                                ("desktop-entry", Value::from(APP_ID)),
                                ("category", Value::from("email.arrived")),
                                ("urgency", Value::from(1u8)),
                            ]);
                            if let Ok(id) = proxy.notify(
                                "Filament Mail",
                                plan.replaces.unwrap_or(0),
                                APP_ID,
                                &summary,
                                &body,
                                &actions_for(plan.summary, caps),
                                hints,
                                -1,
                            ) {
                                lock(&shared).shown(plan, id);
                            }
                        }
                    }
                }
            });
        Self { tx, book }
    }

    /// Announces newly arrived mail (newest first).
    pub fn show(&self, mail: Vec<NewMail>, text: NotificationText) {
        let _ = self.tx.send(Command::Show(mail, text));
    }

    /// Whether any notification is on show.
    pub fn any_live(&self) -> bool {
        !lock(&self.book).entries.is_empty()
    }

    /// `(thread id, message id)` of the mail the notifications on show are about.
    pub fn live(&self) -> Vec<(String, String)> {
        lock(&self.book).live()
    }

    /// Closes the notifications whose mail is among `messages`, which are no
    /// longer new.
    pub fn withdraw(&self, messages: Vec<String>) {
        let _ = self.tx.send(Command::Withdraw(messages));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command as Process, Stdio};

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
    fn capabilities_choose_the_actions() {
        let caps = |list: &[&str]| Capabilities::from_list(&ids(list));
        let none = caps(&["body"]);
        let all = caps(&["actions", "body", "body-markup"]);
        assert_eq!(
            all,
            Capabilities {
                actions: true,
                body_markup: true
            }
        );
        assert_eq!(actions_for(false, none), ["default", "Open"]);
        assert_eq!(actions_for(true, none), ["default", "Open"]);
        assert_eq!(
            actions_for(false, all),
            [
                "default",
                "Open",
                "read",
                "Mark as read",
                "archive",
                "Archive"
            ]
        );
        assert_eq!(
            actions_for(true, all),
            ["default", "Open", "read", "Mark all as read"]
        );
        assert_eq!(escape_markup("a <b> & c"), "a &lt;b&gt; &amp; c");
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
        assert!(book.entries.is_empty());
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
        assert!(book.entries.is_empty());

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

    // ---- against a fake notification service on a private bus ----------------------

    /// What the fake service was asked, as readable lines.
    type Log = Arc<Mutex<Vec<String>>>;

    struct FakeService {
        log: Log,
        next_id: u32,
        capabilities: Vec<String>,
    }

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl FakeService {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &mut self,
            app_name: String,
            replaces_id: u32,
            _icon: String,
            summary: String,
            body: String,
            actions: Vec<String>,
            hints: HashMap<String, zbus::zvariant::OwnedValue>,
            _timeout: i32,
        ) -> u32 {
            let id = if replaces_id != 0 {
                replaces_id
            } else {
                self.next_id += 1;
                self.next_id
            };
            let mut keys: Vec<_> = hints
                .iter()
                .map(|(k, v)| {
                    let text = String::try_from(v.try_clone().unwrap())
                        .or_else(|_| u8::try_from(v.try_clone().unwrap()).map(|n| n.to_string()))
                        .unwrap_or_default();
                    format!("{k}={text}")
                })
                .collect();
            keys.sort();
            self.log.lock().unwrap().push(format!(
                "notify {app_name} replaces={replaces_id} id={id} [{summary}] [{body}] actions={} hints={}",
                actions.join("|"),
                keys.join(",")
            ));
            id
        }

        fn close_notification(&mut self, id: u32) {
            self.log.lock().unwrap().push(format!("close {id}"));
        }

        fn get_capabilities(&self) -> Vec<String> {
            self.capabilities.clone()
        }

        fn get_server_information(&self) -> (String, String, String, String) {
            ("fake".into(), "test".into(), "1".into(), "1.2".into())
        }
    }

    /// A private session bus, never the user's.
    struct PrivateBus {
        daemon: Child,
        address: String,
        dir: std::path::PathBuf,
    }

    impl PrivateBus {
        fn start() -> Option<Self> {
            use std::io::{BufRead, BufReader};
            static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "filament-notify-test-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).ok()?;
            let mut daemon = Process::new("dbus-daemon")
                .arg("--session")
                .arg("--nofork")
                .arg("--print-address")
                .arg(format!("--address=unix:path={}/bus", dir.display()))
                .stdout(Stdio::piped())
                .spawn()
                .ok()?;
            let mut address = String::new();
            BufReader::new(daemon.stdout.take()?)
                .read_line(&mut address)
                .ok()?;
            Some(Self {
                daemon,
                address: address.trim().to_string(),
                dir,
            })
        }

        fn connect(&self, name: Option<&str>) -> Connection {
            let mut builder = zbus::blocking::connection::Builder::address(self.address.as_str())
                .expect("bus address");
            if let Some(name) = name {
                builder = builder.name(name).expect("bus name");
            }
            builder.build().expect("connect to the private bus")
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        for _ in 0..200 {
            if let Some(v) = f() {
                return v;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("timed out waiting for {what}");
    }

    fn serve(bus: &PrivateBus, capabilities: &[&str]) -> (Connection, Log) {
        let log = Log::default();
        let service = FakeService {
            log: log.clone(),
            next_id: 0,
            capabilities: ids(capabilities),
        };
        let conn = bus.connect(None);
        conn.object_server()
            .at("/org/freedesktop/Notifications", service)
            .unwrap();
        conn.request_name("org.freedesktop.Notifications").unwrap();
        (conn, log)
    }

    fn emit_action(server: &Connection, id: u32, key: &str) {
        server
            .emit_signal(
                None::<&str>,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "ActionInvoked",
                &(id, key),
            )
            .unwrap();
    }

    fn emit_closed(server: &Connection, id: u32, reason: u32) {
        server
            .emit_signal(
                None::<&str>,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "NotificationClosed",
                &(id, reason),
            )
            .unwrap();
    }

    fn lines(log: &Log) -> Vec<String> {
        log.lock().unwrap().clone()
    }

    fn notifies(log: &Log) -> usize {
        lines(log)
            .iter()
            .filter(|l| l.starts_with("notify"))
            .count()
    }

    #[test]
    fn notifications_carry_actions_and_hints_and_follow_the_mail() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let (server, log) = serve(&bus, &["actions", "body", "body-markup"]);
        let (events_tx, events) = flume::unbounded();
        let notifier = Notifier::start(bus.connect(None), events_tx);

        let mut one = mail(1);
        one.from = "A & B".into();
        one.snippet = "First <line>".into();
        notifier.show(vec![one], NotificationText::Full);
        wait_for("the first notification", || {
            (!lines(&log).is_empty()).then_some(())
        });
        let first = lines(&log)[0].clone();
        assert!(
            first.starts_with(
                "notify Filament Mail replaces=0 id=1 [A &amp; B] [Hello 1\nFirst &lt;line&gt;]"
            ),
            "{first}"
        );
        assert!(
            first.contains("actions=default|Open|read|Mark as read|archive|Archive"),
            "{first}"
        );
        assert!(first.contains("category=email.arrived"), "{first}");
        assert!(
            first.contains("desktop-entry=dev.lorendb.FilamentMail"),
            "{first}"
        );
        assert!(first.contains("urgency=1"), "{first}");

        // A summary, then another one that replaces it.
        notifier.show(vec![mail(4), mail(3)], NotificationText::Full);
        notifier.show(vec![mail(6), mail(5)], NotificationText::Full);
        wait_for("both summaries", || (notifies(&log) == 3).then_some(()));
        let all = lines(&log);
        assert!(
            all[1].contains("replaces=0 id=2 [2 new messages]"),
            "{}",
            all[1]
        );
        assert!(
            all[1].contains("actions=default|Open|read|Mark all as read"),
            "{}",
            all[1]
        );
        assert!(
            all[2].contains("replaces=2 id=2 [4 new messages]"),
            "{}",
            all[2]
        );
        assert_eq!(notifier.live().len(), 5);

        // Reading the single message elsewhere withdraws its notification.
        notifier.withdraw(vec!["m1".into()]);
        wait_for("the withdrawal", || {
            lines(&log).contains(&"close 1".to_string()).then_some(())
        });
        assert_eq!(notifier.live().len(), 4);

        // "Mark all as read" on the summary names exactly its threads.
        emit_action(&server, 2, "read");
        let event = events
            .recv_timeout(Duration::from_secs(5))
            .expect("an event");
        assert_eq!(
            event,
            DesktopEvent::NotificationAction(
                NoticeAction::MarkRead,
                ids(&["t6", "t5", "t4", "t3"])
            )
        );
        wait_for("the close after the action", || {
            lines(&log).contains(&"close 2".to_string()).then_some(())
        });
        assert!(notifier.live().is_empty());

        // A click on a single message's notification opens it; an unknown id does nothing.
        notifier.show(vec![mail(8)], NotificationText::Full);
        wait_for("the next notification", || {
            (notifies(&log) == 4).then_some(())
        });
        emit_action(&server, 77, "default");
        emit_action(&server, 3, "default");
        assert_eq!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            DesktopEvent::OpenThread("t8".into())
        );
        assert!(events.try_recv().is_err());

        // The service closing a notification (the user dismissed it) forgets it.
        notifier.show(vec![mail(9)], NotificationText::Full);
        wait_for("another notification", || {
            (notifies(&log) == 5).then_some(())
        });
        emit_closed(&server, 4, 2);
        wait_for("the dismissal", || notifier.live().is_empty().then_some(()));
    }

    #[test]
    fn a_service_without_actions_gets_only_the_click() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let (_server, log) = serve(&bus, &["body"]);
        let (events_tx, _events) = flume::unbounded();
        let notifier = Notifier::start(bus.connect(None), events_tx);
        notifier.show(vec![mail(1)], NotificationText::Full);
        wait_for("the notification", || {
            (!lines(&log).is_empty()).then_some(())
        });
        let line = lines(&log)[0].clone();
        assert!(line.contains("actions=default|Open hints"), "{line}");
        assert!(
            line.contains("[Sender 1] [Hello 1]"),
            "no markup escaping: {line}"
        );
    }
}
