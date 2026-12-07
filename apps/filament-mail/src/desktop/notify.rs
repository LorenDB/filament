//! New-mail notifications through the `org.freedesktop.Notifications` service.
//! What to show, and what each notification's actions apply to, is the shared
//! [`Book`]'s to decide.
//!
//! The service is only ever spoken to from background threads; the app talks to
//! them through channels and the shared [`Book`].

use super::book::{ARCHIVE_ACTION, Book, DEFAULT_ACTION, Invoked, READ_ACTION};
use super::{APP_ID, DesktopEvent, NoticeAction};
use crate::new_mail::{NewMail, NotificationText, notification_text};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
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
        !lock(&self.book).is_empty()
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
    use std::time::Duration;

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
