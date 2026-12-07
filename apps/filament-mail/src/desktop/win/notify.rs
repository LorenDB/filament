//! New-mail notifications as Windows toasts, with the same buttons and the same
//! rules (the shared [`Book`]) as on Linux.
//!
//! An unpackaged app shows toasts under an app user model ID it registers itself
//! (`HKCU\Software\Classes\AppUserModelId\<id>`: the name and icon a toast shows,
//! and the activator that clicks in the notification center go to). A click or
//! button arrives as the toast's `Activated` event, or through the activator
//! ([`super::activator`]), with the toast's arguments: the action and the toast's
//! id. Both lead to the same book, which acts on a toast once. Mail clears its
//! toasts when it ends, since nothing would act on them (and when it starts, after
//! a run that ended without clearing them).
//!
//! Every toast gets an id of its own, its tag. A summary that takes the place of
//! another is shown under a new id and the old one removed, so a late event
//! from the old toast can't touch the new one.

use super::super::book::{ARCHIVE_ACTION, Book, DEFAULT_ACTION, Invoked, READ_ACTION};
use super::super::{APP_ID, DesktopEvent, NoticeAction};
use super::{activator, icon};
use crate::new_mail::{NewMail, NotificationText, notification_text};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastDismissalReason, ToastDismissedEventArgs, ToastFailedEventArgs,
    ToastNotification, ToastNotificationManager, ToastNotifier,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::{HSTRING, IInspectable, Interface, Ref};

/// Every toast is in this group, so they are removed together.
const GROUP: &str = "mail";

/// Where the toasts' name and icon are registered.
fn registration_key() -> String {
    format!(r"Software\Classes\AppUserModelId\{APP_ID}")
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
    /// Shows toasts from a thread of its own, so a slow notification platform
    /// never holds up the UI.
    pub fn start(events: flume::Sender<DesktopEvent>) -> Self {
        let (tx, rx) = flume::unbounded::<Command>();
        let book: Arc<Mutex<Book>> = Arc::default();
        let shared = book.clone();
        let _ = std::thread::Builder::new()
            .name("notify".into())
            .spawn(move || {
                let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
                register();
                clear();
                let (book, sender) = (shared.clone(), events.clone());
                activator::serve(move |arguments| activate(&book, &sender, &arguments));
                let Ok(notifier) =
                    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
                else {
                    return;
                };
                let mut toasts = Toasts {
                    notifier,
                    shown: HashMap::new(),
                    next_id: 0,
                    book: shared,
                    events,
                };
                for command in rx {
                    match command {
                        Command::Show(arrivals, text) => toasts.show(&arrivals, text),
                        Command::Withdraw(gone) => {
                            let close = lock(&toasts.book).withdraw(&gone);
                            for id in close {
                                toasts.remove(id);
                            }
                        }
                    }
                    toasts.forget_closed();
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

/// Removes every toast of Mail's from the screen and the notification center.
pub fn clear() {
    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.ClearWithId(&HSTRING::from(APP_ID));
    }
}

/// Registers the name and icon toasts show. Without it, Windows shows none.
fn register() {
    let Ok(key) = windows_registry::CURRENT_USER.create(registration_key()) else {
        return;
    };
    let _ = key.set_string("DisplayName", "Filament Mail");
    if let Some(icon) = write_icon() {
        let _ = key.set_string("IconUri", icon.to_string_lossy());
    }
    activator::register(&key);
}

/// Writes the icon toasts show into Mail's data folder, if it isn't there yet.
fn write_icon() -> Option<std::path::PathBuf> {
    let path = filament_dirs::data_home()?
        .join("filamentmail")
        .join("notification-icon.png");
    let png = icon::app_icon_png(256)?;
    if std::fs::read(&path).ok().as_deref() != Some(&png[..]) {
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::write(&path, &png).ok()?;
    }
    Some(path)
}

/// The toasts on show, owned by the notify thread.
struct Toasts {
    notifier: ToastNotifier,
    shown: HashMap<u32, ToastNotification>,
    next_id: u32,
    book: Arc<Mutex<Book>>,
    events: flume::Sender<DesktopEvent>,
}

impl Toasts {
    fn show(&mut self, arrivals: &[NewMail], text: NotificationText) {
        let Some(plan) = lock(&self.book).plan(arrivals) else {
            return;
        };
        let Some((title, body)) = notification_text(&plan.mail, text) else {
            return;
        };
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        let Ok(toast) = self.toast(id, &toast_xml(id, &title, &body, plan.summary)) else {
            return;
        };
        let replaces = plan.replaces;
        // In the book before it can be clicked.
        lock(&self.book).shown(plan, id);
        if self.notifier.Show(&toast).is_err() {
            lock(&self.book).forget(id);
            return;
        }
        self.shown.insert(id, toast);
        if let Some(old) = replaces {
            self.remove(old);
        }
    }

    /// Builds toast `id` and connects its events to the book.
    fn toast(&self, id: u32, xml: &str) -> windows::core::Result<ToastNotification> {
        let document = XmlDocument::new()?;
        document.LoadXml(&HSTRING::from(xml))?;
        let toast = ToastNotification::CreateToastNotification(&document)?;
        toast.SetTag(&HSTRING::from(id.to_string()))?;
        toast.SetGroup(&HSTRING::from(GROUP))?;

        let book = self.book.clone();
        let events = self.events.clone();
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, args: Ref<IInspectable>| {
                let arguments = args
                    .ok()
                    .and_then(|args| args.cast::<ToastActivatedEventArgs>())
                    .and_then(|args| args.Arguments())
                    .map(|arguments| arguments.to_string())
                    .unwrap_or_default();
                activate(&book, &events, &arguments);
                Ok(())
            },
        ))?;
        let book = self.book.clone();
        toast.Dismissed(&TypedEventHandler::<
            ToastNotification,
            ToastDismissedEventArgs,
        >::new(
            move |_, args: Ref<ToastDismissedEventArgs>| {
                // A toast that timed out waits in the notification center; one
                // the app hid is already out of the book.
                if args.ok()?.Reason()? == ToastDismissalReason::UserCanceled {
                    lock(&book).forget(id);
                }
                Ok(())
            },
        ))?;
        let book = self.book.clone();
        toast.Failed(
            &TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(move |_, _| {
                lock(&book).forget(id);
                Ok(())
            }),
        )?;
        Ok(toast)
    }

    /// Takes toast `id` off the screen and out of the notification center.
    fn remove(&mut self, id: u32) {
        if let Some(toast) = self.shown.remove(&id) {
            let _ = self.notifier.Hide(&toast);
        }
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.RemoveGroupedTagWithId(
                &HSTRING::from(id.to_string()),
                &HSTRING::from(GROUP),
                &HSTRING::from(APP_ID),
            );
        }
    }

    /// Lets go of toasts the book no longer has (clicked, dismissed, too old).
    fn forget_closed(&mut self) {
        let book = lock(&self.book);
        self.shown.retain(|id, _| book.has(*id));
    }
}

/// A toast was clicked, or one of its buttons: `arguments` say which action, on
/// which toast. A toast is acted on once, however many ways the click arrives.
fn activate(book: &Mutex<Book>, events: &flume::Sender<DesktopEvent>, arguments: &str) {
    let Some((key, id)) = parse_arguments(arguments) else {
        return;
    };
    if let Some(invoked) = lock(book).invoke(id, key) {
        let _ = events.send(event(invoked));
    }
}

/// A toast's arguments: the action, a space, the toast's id.
fn arguments(key: &str, id: u32) -> String {
    format!("{key} {id}")
}

fn parse_arguments(arguments: &str) -> Option<(&str, u32)> {
    let (key, id) = arguments.split_once(' ')?;
    Some((key, id.parse().ok()?))
}

fn event(invoked: Invoked) -> DesktopEvent {
    match invoked {
        Invoked::Open(thread) => DesktopEvent::OpenThread(thread),
        Invoked::ShowWindow => DesktopEvent::ShowWindow,
        Invoked::MarkRead(threads) => {
            DesktopEvent::NotificationAction(NoticeAction::MarkRead, threads)
        }
        Invoked::Archive(threads) => {
            DesktopEvent::NotificationAction(NoticeAction::Archive, threads)
        }
    }
}

fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Not allowed in XML 1.0 at all.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// Toast `id`'s XML: `title`, the body's first line, the rest of it, and the
/// buttons (as on Linux: a summary has no Archive). A click on the toast itself
/// gives the `launch` arguments.
fn toast_xml(id: u32, title: &str, body: &str, summary: bool) -> String {
    let (first, rest) = body.split_once('\n').unwrap_or((body, ""));
    let mut texts = format!("<text>{}</text>", escape_xml(title));
    for line in [first, rest] {
        if !line.trim().is_empty() {
            texts.push_str(&format!("<text>{}</text>", escape_xml(line)));
        }
    }
    let actions: &[(&str, &str)] = if summary {
        &[(READ_ACTION, "Mark all as read")]
    } else {
        &[(READ_ACTION, "Mark as read"), (ARCHIVE_ACTION, "Archive")]
    };
    let actions: String = actions
        .iter()
        .map(|(key, label)| {
            let arguments = arguments(key, id);
            format!(r#"<action content="{label}" arguments="{arguments}"/>"#)
        })
        .collect();
    let launch = arguments(DEFAULT_ACTION, id);
    format!(
        r#"<toast launch="{launch}"><visual><binding template="ToastGeneric">{texts}</binding></visual><actions>{actions}</actions><audio src="ms-winsoundevent:Notification.Mail"/></toast>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toasts_carry_the_text_and_the_buttons() {
        let one = toast_xml(5, "A & B", "Hello <you>\nFirst line", false);
        assert!(
            one.contains(
                "<text>A &amp; B</text><text>Hello &lt;you&gt;</text><text>First line</text>"
            ),
            "{one}"
        );
        assert!(one.starts_with(r#"<toast launch="default 5">"#), "{one}");
        assert!(
            one.contains(
                r#"<action content="Mark as read" arguments="read 5"/><action content="Archive" arguments="archive 5"/>"#
            ),
            "{one}"
        );
        assert!(one.contains("Notification.Mail"), "{one}");

        let summary = toast_xml(6, "3 new messages", "A: x\nB: y\nC: z", true);
        assert!(
            summary.contains("<text>A: x</text><text>B: y\nC: z</text>"),
            "{summary}"
        );
        assert!(
            summary.contains(
                r#"<actions><action content="Mark all as read" arguments="read 6"/></actions>"#
            ),
            "{summary}"
        );
        // A subject alone makes one line of body.
        assert!(
            toast_xml(1, "Sender", "Subject", false)
                .contains("<text>Sender</text><text>Subject</text></binding>")
        );
        assert_eq!(escape_xml("it's \"x\"\u{1}"), "it&apos;s &quot;x&quot;");
    }

    #[test]
    fn toast_xml_is_what_windows_accepts() {
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        for xml in [
            toast_xml(1, "A & B <c>", "Subject \"quoted\"\nPreview 'line'", false),
            toast_xml(2, "2 new messages", "A: x\nB: y", true),
        ] {
            let document = XmlDocument::new().unwrap();
            document.LoadXml(&HSTRING::from(&xml)).unwrap();
            ToastNotification::CreateToastNotification(&document).unwrap();
        }
    }

    #[test]
    fn a_click_acts_once_on_the_toast_its_arguments_name() {
        let book = Mutex::new(Book::default());
        let plan = lock(&book).plan(&[mail(1)]).unwrap();
        lock(&book).shown(plan, 4);
        let (events_tx, events) = flume::unbounded();
        assert_eq!(
            parse_arguments(&arguments(READ_ACTION, 4)),
            Some((READ_ACTION, 4))
        );
        for junk in ["", "read", "read x", "read 99", "read  4"] {
            activate(&book, &events_tx, junk);
        }
        assert!(events.try_recv().is_err());
        // The same click through the toast's event and through the activator.
        activate(&book, &events_tx, "archive 4");
        activate(&book, &events_tx, "archive 4");
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [DesktopEvent::NotificationAction(
                NoticeAction::Archive,
                vec!["t1".into()]
            )]
        );
        assert!(!lock(&book).has(4));
    }

    #[test]
    fn actions_become_app_events() {
        assert_eq!(
            event(Invoked::Open("t".into())),
            DesktopEvent::OpenThread("t".into())
        );
        assert_eq!(event(Invoked::ShowWindow), DesktopEvent::ShowWindow);
        assert_eq!(
            event(Invoked::Archive(vec!["t".into()])),
            DesktopEvent::NotificationAction(NoticeAction::Archive, vec!["t".into()])
        );
    }

    fn mail(n: i64) -> NewMail {
        NewMail {
            thread_id: format!("t{n}"),
            message_id: format!("m{n}"),
            from: format!("Sender {n}"),
            subject: format!("Hello {n}"),
            snippet: "A first line".into(),
            sort_epoch: n,
        }
    }

    /// Shows real toasts on this desktop, so it is run by hand:
    /// `cargo test -p filament-mail toasts_reach -- --ignored`. Leaves no toast.
    #[test]
    #[ignore]
    fn toasts_reach_the_notification_center() {
        let (events_tx, _events) = flume::unbounded();
        let notifier = Notifier::start(events_tx);
        let in_center = || {
            ToastNotificationManager::History()
                .and_then(|h| h.GetHistoryWithId(&HSTRING::from(APP_ID)))
                .and_then(|list| list.Size())
                .unwrap_or(u32::MAX)
        };
        let wait_for = |what: &str, count: u32| {
            for _ in 0..100 {
                if in_center() == count {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("{what}: {} toasts, not {count}", in_center());
        };
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };

        notifier.show(vec![mail(1)], NotificationText::Full);
        wait_for("one message", 1);
        notifier.show(vec![mail(3), mail(2)], NotificationText::Sender);
        wait_for("a summary beside it", 2);
        // A later arrival replaces the summary rather than adding a toast.
        notifier.show(vec![mail(4)], NotificationText::Hidden);
        std::thread::sleep(std::time::Duration::from_millis(300));
        wait_for("the summary replaced", 2);
        assert_eq!(notifier.live().len(), 4);

        notifier.withdraw(vec!["m1".into()]);
        wait_for("the single withdrawn", 1);
        notifier.withdraw(vec!["m2".into(), "m3".into(), "m4".into()]);
        wait_for("the summary withdrawn", 0);
        assert!(!notifier.any_live());
    }
}
