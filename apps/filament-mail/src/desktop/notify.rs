//! New-mail notifications through the `org.freedesktop.Notifications` service.

use super::{APP_ID, DesktopEvent};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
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

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;
}

/// Notifications whose click is still acted on; older ones just close.
const RECENT: usize = 32;

/// The recent notifications' ids, with the conversation each one opens.
type ClickTargets = Arc<Mutex<VecDeque<(u32, Option<String>)>>>;

/// One notification to show. Clicking it opens `thread_id`, or just the window.
pub struct Notice {
    pub summary: String,
    pub body: String,
    pub thread_id: Option<String>,
}

pub struct Notifier {
    tx: flume::Sender<Notice>,
}

impl Notifier {
    /// Shows notices from a background thread, so a slow or missing notification
    /// service never holds up the UI.
    pub fn start(conn: Connection, events: flume::Sender<DesktopEvent>) -> Self {
        let (tx, rx) = flume::unbounded::<Notice>();
        let _ = std::thread::Builder::new()
            .name("notify".into())
            .spawn(move || {
                let Ok(proxy) = NotificationsProxyBlocking::new(&conn) else {
                    return;
                };
                // Which conversation each recent notification opens when clicked.
                let targets: ClickTargets = Arc::default();
                if let Ok(clicks) = proxy.receive_action_invoked() {
                    let targets = targets.clone();
                    let _ = std::thread::Builder::new()
                        .name("notify-clicks".into())
                        .spawn(move || {
                            for click in clicks {
                                let Ok(args) = click.args() else { continue };
                                if args.action_key != "default" {
                                    continue;
                                }
                                let Some(target) = targets.lock().ok().and_then(|mut t| {
                                    let pos = t.iter().position(|(id, _)| *id == args.id)?;
                                    t.remove(pos).map(|(_, target)| target)
                                }) else {
                                    continue;
                                };
                                let _ = events.send(match target {
                                    Some(thread) => DesktopEvent::OpenThread(thread),
                                    None => DesktopEvent::ShowWindow,
                                });
                            }
                        });
                }
                for notice in rx {
                    let hints = HashMap::from([
                        ("desktop-entry", Value::from(APP_ID)),
                        ("category", Value::from("email.arrived")),
                    ]);
                    if let Ok(id) = proxy.notify(
                        "Filament Mail",
                        0,
                        APP_ID,
                        &notice.summary,
                        &notice.body,
                        &["default", "Open"],
                        hints,
                        -1,
                    ) && let Ok(mut t) = targets.lock()
                    {
                        if t.len() == RECENT {
                            t.pop_front();
                        }
                        t.push_back((id, notice.thread_id));
                    }
                }
            });
        Self { tx }
    }

    pub fn show(&self, notice: Notice) {
        let _ = self.tx.send(notice);
    }
}
