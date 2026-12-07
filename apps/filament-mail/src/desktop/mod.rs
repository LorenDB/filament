//! Running in the background on the Linux and Windows desktops: one instance per
//! session, a tray icon, new-mail notifications, the unread count on the app's
//! icon, and starting at login.
//!
//! The app (`MailApp`) is owned here rather than by its window, so closing the
//! window to the tray keeps it, its sync and its INBOX watchers alive; showing the
//! window again opens a new one around the same app. Everything that talks to the
//! session bus (Linux) or the shell (Windows, `win`) runs on background threads,
//! and what the UI must act on arrives as a [`DesktopEvent`], handled on the main
//! thread. On Android, and in demo mode, these features are off.

#[cfg(target_os = "linux")]
mod autostart;
#[cfg(target_os = "linux")]
mod badge;
#[cfg(any(target_os = "linux", windows))]
mod book;
#[cfg(target_os = "linux")]
mod connectivity;
#[cfg(target_os = "linux")]
mod instance;
#[cfg(any(target_os = "linux", windows))]
mod menu;
#[cfg(target_os = "linux")]
mod notify;
#[cfg(target_os = "linux")]
mod tray;
#[cfg(windows)]
mod win;

use crate::app::MailApp;
use crate::new_mail::{NewMail, NotificationText};
use crate::shell::AppShell;
use gpui::{App, Entity, Global, WindowHandle};

#[cfg(target_os = "linux")]
pub use instance::Claim;
#[cfg(target_os = "linux")]
use notify::Notifier;
#[cfg(windows)]
pub use win::Shell;
#[cfg(windows)]
use win::Notifier;

/// Wayland `app_id`, X11 `WM_CLASS`, bus name and desktop entry name.
pub const APP_ID: &str = "dev.lorendb.FilamentMail";

/// A button on a new-mail notification.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeAction {
    MarkRead,
    Archive,
}

// Only the Linux bus code and the Windows shell send these.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopEvent {
    /// Show the window, opening it if it was closed to the tray.
    ShowWindow,
    /// Show the window with this conversation open (a notification was clicked).
    OpenThread(String),
    /// A notification's button was pressed for these conversations. Nothing is
    /// shown or raised: the mail is dealt with where it is.
    NotificationAction(NoticeAction, Vec<String>),
    SyncNow,
    /// Open the composer: blank for an empty string, else filled in from a `mailto:` link.
    Compose(String),
    About,
    Quit,
    /// The network went away (`false`), or came back or changed (`true`).
    Network {
        online: bool,
    },
    /// The computer woke from sleep.
    Resumed,
}

/// The background options from `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackgroundSettings {
    pub notify_new_mail: bool,
    pub notification_text: NotificationText,
    /// The Inbox's unread count on the launcher icon.
    pub badge_unread: bool,
    pub close_to_tray: bool,
    pub start_in_tray: bool,
    pub start_at_login: bool,
}

/// Claims this session's instance. `None` means another instance was running and
/// has been asked to show its window: exit.
#[cfg(target_os = "linux")]
pub fn claim_instance(
    events: flume::Sender<DesktopEvent>,
    compose: Option<&str>,
) -> Option<Option<zbus::blocking::Connection>> {
    match instance::claim(events, compose) {
        Claim::First(conn) => Some(Some(conn)),
        Claim::NoBus => Some(None),
        Claim::AlreadyRunning => None,
    }
}

/// Claims this session's instance. `None` means another instance was running and
/// has been asked to show its window: exit. `Some(None)`: no shell window, so run
/// without background features.
#[cfg(windows)]
pub fn claim_instance(
    events: flume::Sender<DesktopEvent>,
    compose: Option<&str>,
) -> Option<Option<Shell>> {
    match win::claim(events, compose) {
        win::Claim::First(shell) => Some(shell),
        win::Claim::AlreadyRunning => None,
    }
}

struct Desktop {
    app: Entity<MailApp>,
    window: Option<WindowHandle<AppShell>>,
    settings: BackgroundSettings,
    /// Whether background features run at all (a session bus, not demo mode).
    enabled: bool,
    #[cfg(target_os = "linux")]
    bus: Option<zbus::blocking::Connection>,
    #[cfg(target_os = "linux")]
    tray: Option<tray::Tray>,
    /// The hidden window that is the instance, and holds the tray icon.
    #[cfg(windows)]
    shell: Option<Shell>,
    #[cfg(any(target_os = "linux", windows))]
    notifier: Option<Notifier>,
    /// The launcher badge, and the count last sent to it.
    #[cfg(target_os = "linux")]
    badge: Option<badge::Badge>,
    #[cfg(target_os = "linux")]
    badge_sent: Option<usize>,
    /// The count on the window's taskbar button.
    #[cfg(windows)]
    badge: win::Badge,
    #[cfg(any(target_os = "linux", windows))]
    stale_check: book::Throttle,
    #[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
    events: flume::Sender<DesktopEvent>,
    unread: Option<usize>,
}

impl Global for Desktop {}

/// Takes ownership of `app`, starts what `settings` ask for, and opens the window
/// unless the app should start in the tray.
pub fn start(
    cx: &mut App,
    app: Entity<MailApp>,
    settings: BackgroundSettings,
    #[cfg(target_os = "linux")] bus: Option<zbus::blocking::Connection>,
    #[cfg(windows)] shell: Option<Shell>,
    events: (flume::Sender<DesktopEvent>, flume::Receiver<DesktopEvent>),
    demo_mode: bool,
) {
    let (events_tx, events_rx) = events;
    #[cfg(target_os = "linux")]
    let enabled = bus.is_some() && !demo_mode;
    #[cfg(windows)]
    let enabled = shell.is_some() && !demo_mode;
    #[cfg(not(any(target_os = "linux", windows)))]
    let enabled = {
        let _ = demo_mode;
        false
    };
    cx.set_global(Desktop {
        app,
        window: None,
        settings: BackgroundSettings::default(),
        enabled,
        #[cfg(target_os = "linux")]
        bus,
        #[cfg(target_os = "linux")]
        tray: None,
        #[cfg(windows)]
        shell,
        #[cfg(any(target_os = "linux", windows))]
        notifier: None,
        #[cfg(target_os = "linux")]
        badge: None,
        #[cfg(target_os = "linux")]
        badge_sent: None,
        #[cfg(windows)]
        badge: win::Badge::default(),
        #[cfg(any(target_os = "linux", windows))]
        stale_check: book::Throttle::default(),
        events: events_tx,
        unread: None,
    });
    cx.spawn(async move |cx| {
        while let Ok(event) = events_rx.recv_async().await {
            if cx.update(|cx| handle_event(event, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
    // Whenever the app changes (mail read, archived, synced), close the
    // notifications for mail that is no longer new.
    #[cfg(any(target_os = "linux", windows))]
    cx.observe(&cx.global::<Desktop>().app.clone(), |_, cx| {
        check_notifications(cx)
    })
    .detach();

    #[cfg(target_os = "linux")]
    {
        // Also in demo mode, whose sample inbox shows the offline line too.
        let desktop = cx.global::<Desktop>();
        connectivity::watch_network(desktop.bus.clone(), desktop.events.clone());
        if enabled {
            connectivity::watch_sleep(desktop.events.clone());
        }
        // However the app ends, the launcher stops showing its count.
        let bus = desktop.bus.clone().filter(|_| enabled);
        cx.on_app_quit(move |_| {
            if let Some(bus) = &bus {
                badge::clear(bus);
            }
            std::future::ready(())
        })
        .detach();
    }

    #[cfg(windows)]
    {
        // Also in demo mode, whose sample inbox shows the offline line too. Waking
        // from sleep arrives at the shell window.
        win::watch_network(cx.global::<Desktop>().events.clone());
        // However the app ends, its tray icon goes, and its toasts, which nothing
        // would answer any more.
        cx.on_app_quit(|cx| {
            if let Some(desktop) = cx.try_global::<Desktop>() {
                if let Some(shell) = &desktop.shell {
                    shell.remove_tray_now();
                }
                if desktop.notifier.is_some() {
                    win::clear_notifications();
                }
            }
            std::future::ready(())
        })
        .detach();
    }
    apply_settings(cx, settings);
    let unread = cx.global::<Desktop>().app.read(cx).inbox_unread();
    set_unread_count(cx, unread);
    #[cfg(target_os = "linux")]
    if enabled && settings.start_at_login {
        // Fire and forget: the work runs on its own thread either way.
        drop(crate::background::run_blocking("autostart", autostart::refresh));
    }
    #[cfg(windows)]
    if enabled && settings.start_at_login {
        drop(crate::background::run_blocking("autostart", win::refresh_autostart));
    }
    if !(enabled && settings.start_in_tray) {
        show_window(cx);
    }
}

fn handle_event(event: DesktopEvent, cx: &mut App) {
    let app = cx.global::<Desktop>().app.clone();
    match event {
        DesktopEvent::ShowWindow => show_window(cx),
        DesktopEvent::OpenThread(thread_id) => {
            show_window(cx);
            app.update(cx, |app, cx| app.open_notified_thread(thread_id, cx));
        }
        DesktopEvent::NotificationAction(action, threads) => {
            app.update(cx, |app, cx| app.notification_action(action, &threads, cx))
        }
        DesktopEvent::SyncNow => app.update(cx, |app, cx| app.sync_now(cx)),
        DesktopEvent::Compose(url) => {
            show_window(cx);
            app.update(cx, |app, cx| app.open_launch_compose(&url, cx));
        }
        DesktopEvent::About => {
            show_window(cx);
            app.update(cx, |app, cx| app.open_about(cx));
        }
        DesktopEvent::Quit => quit(cx),
        DesktopEvent::Network { online } => {
            app.update(cx, |app, cx| app.network_changed(online, cx))
        }
        DesktopEvent::Resumed => app.update(cx, |app, cx| app.resumed(cx)),
    }
}

/// Shows the main window: raises it if open, otherwise opens it.
pub fn show_window(cx: &mut App) {
    if let Some(window) = cx.global::<Desktop>().window
        && window
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let app = cx.global::<Desktop>().app.clone();
    let window = crate::open_main_window(cx, app);
    if window.is_none() {
        eprintln!("Filament Mail: could not open the window");
        if !keeps_running(cx) {
            cx.quit();
        }
    }
    cx.global_mut::<Desktop>().window = window;
    // The new window's taskbar button gets the count once Windows has made it.
    #[cfg(windows)]
    if window.is_some() {
        cx.global_mut::<Desktop>().badge.reset();
        cx.spawn(async move |cx| {
            for delay in [100, 1000] {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay))
                    .await;
                if cx.update(sync_taskbar_badge).is_err() {
                    return;
                }
            }
        })
        .detach();
    }
}

/// Saves what the app keeps across runs and ends it.
pub fn quit(cx: &mut App) {
    let app = cx.global::<Desktop>().app.clone();
    // Unsaved work or mail still going out holds the quit (and asks, if it has to).
    if !app.update(cx, |app, cx| app.request_quit(cx)) {
        show_window(cx);
        return;
    }
    cx.quit();
}

/// Whether closing the window leaves the app running.
pub fn keeps_running(cx: &App) -> bool {
    cx.try_global::<Desktop>()
        .is_some_and(|d| d.enabled && d.settings.close_to_tray)
}

/// Whether background options can work here (a session bus, not demo mode).
pub fn available(cx: &App) -> bool {
    cx.try_global::<Desktop>().is_some_and(|d| d.enabled)
}

/// Whether a tray host shows the icon. `None` if there is no icon or it can't tell.
pub fn tray_visible(cx: &App) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        cx.try_global::<Desktop>()?.tray.as_ref()?.host_present()
    }
    #[cfg(windows)]
    {
        let desktop = cx.try_global::<Desktop>()?;
        let want_tray = desktop.settings.close_to_tray || desktop.settings.start_in_tray;
        desktop.shell.as_ref().filter(|_| want_tray)?.tray_visible()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = cx;
        None
    }
}

/// Starts or stops the tray and notifications to match `settings`. Start at login
/// is applied by [`set_start_at_login`], which may ask the user.
pub fn apply_settings(cx: &mut App, settings: BackgroundSettings) {
    if !cx.has_global::<Desktop>() {
        return;
    }
    let desktop = cx.global_mut::<Desktop>();
    desktop.settings = settings;
    #[cfg(target_os = "linux")]
    sync_badge(desktop);
    let keep_running = desktop.enabled && settings.close_to_tray;
    #[cfg(target_os = "linux")]
    if let Some(bus) = desktop.bus.clone().filter(|_| desktop.enabled) {
        let want_tray = settings.close_to_tray || settings.start_in_tray;
        if want_tray && desktop.tray.is_none() {
            desktop.tray = tray::Tray::start(bus.clone(), desktop.events.clone()).ok();
            desktop.unread = None;
        } else if !want_tray {
            desktop.tray = None;
        }
        if settings.notify_new_mail && desktop.notifier.is_none() {
            desktop.notifier = Some(notify::Notifier::start(bus, desktop.events.clone()));
        }
    }
    #[cfg(windows)]
    if let Some(shell) = desktop.shell.as_ref().filter(|_| desktop.enabled) {
        shell.set_tray(settings.close_to_tray || settings.start_in_tray);
        if settings.notify_new_mail && desktop.notifier.is_none() {
            desktop.notifier = Some(Notifier::start(desktop.events.clone()));
        }
    }
    cx.set_quit_when_last_window_closes(!keep_running);
    #[cfg(windows)]
    sync_taskbar_badge(cx);
}

/// Turns starting at login on or off in the background; `done` gets the outcome.
pub fn set_start_at_login(
    cx: &mut App,
    enabled: bool,
    done: impl FnOnce(Result<(), String>, &mut App) + 'static,
) {
    #[cfg(target_os = "linux")]
    {
        let job = crate::background::run_blocking("autostart", move || autostart::set(enabled));
        cx.spawn(async move |cx| {
            let result = job.await.and_then(|r| r);
            let _ = cx.update(|cx| done(result, cx));
        })
        .detach();
    }
    #[cfg(windows)]
    {
        let job = crate::background::run_blocking("autostart", move || win::set_autostart(enabled));
        cx.spawn(async move |cx| {
            let result = job.await.and_then(|r| r);
            let _ = cx.update(|cx| done(result, cx));
        })
        .detach();
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = enabled;
        done(Err("not supported here".into()), cx);
    }
}

/// Whether the app runs in a Flatpak sandbox, where some options go through portals.
pub fn sandboxed() -> bool {
    #[cfg(target_os = "linux")]
    {
        autostart::in_flatpak()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Notifies about `mail` unless notifications are off or the window has focus.
pub fn notify_new_mail(cx: &App, mail: &[NewMail], window_focused: bool) {
    let Some(desktop) = cx.try_global::<Desktop>() else {
        return;
    };
    if !desktop.enabled || !desktop.settings.notify_new_mail || mail.is_empty() || window_focused {
        return;
    }
    #[cfg(any(target_os = "linux", windows))]
    if let Some(notifier) = &desktop.notifier {
        notifier.show(mail.to_vec(), desktop.settings.notification_text);
    }
}

/// Called whenever the app changes, which includes every frame of a scroll or
/// animation: does nothing while no notification is showing, and otherwise looks
/// at the mail at most every quarter second (the last change always gets its look).
#[cfg(any(target_os = "linux", windows))]
fn check_notifications(cx: &mut App) {
    let desktop = cx.global_mut::<Desktop>();
    if !desktop.notifier.as_ref().is_some_and(|n| n.any_live()) {
        return;
    }
    match desktop.stale_check.request(std::time::Instant::now()) {
        book::Gate::Skip => {}
        book::Gate::Now => withdraw_stale_notifications(cx),
        book::Gate::Later(delay) => cx
            .spawn(async move |cx| {
                cx.background_executor().timer(delay).await;
                let _ = cx.update(|cx| {
                    cx.global_mut::<Desktop>().stale_check.fire(std::time::Instant::now());
                    withdraw_stale_notifications(cx);
                });
            })
            .detach(),
    }
}

/// Closes the notifications whose mail has been read, archived or deleted, here
/// or on another device (seen during sync).
#[cfg(any(target_os = "linux", windows))]
fn withdraw_stale_notifications(cx: &mut App) {
    let desktop = cx.global::<Desktop>();
    let Some(notifier) = &desktop.notifier else {
        return;
    };
    let live = notifier.live();
    let gone = desktop.app.read(cx).no_longer_new(&live);
    if !gone.is_empty() {
        notifier.withdraw(gone);
    }
}

/// Shows the Inbox unread count in the tray icon's tooltip (and on the app's icon,
/// when that is on).
pub fn set_unread_count(cx: &mut App, unread: usize) {
    if !cx.has_global::<Desktop>() {
        return;
    }
    let desktop = cx.global_mut::<Desktop>();
    if desktop.unread == Some(unread) {
        return;
    }
    desktop.unread = Some(unread);
    #[cfg(target_os = "linux")]
    sync_badge(desktop);
    #[cfg(target_os = "linux")]
    if let Some(tray) = &desktop.tray {
        tray.set_tooltip(unread_text(unread));
    }
    #[cfg(windows)]
    {
        // Kept by the shell even while there is no icon, for when there is one.
        if let Some(shell) = &desktop.shell {
            shell.set_tooltip(unread_text(unread));
        }
        sync_taskbar_badge(cx);
    }
}

/// The tray icon's tooltip line for `unread` Inbox conversations.
#[cfg(any(target_os = "linux", windows))]
fn unread_text(unread: usize) -> String {
    match unread {
        0 => "No unread mail".to_string(),
        1 => "1 unread conversation in Inbox".to_string(),
        n => format!("{n} unread conversations in Inbox"),
    }
}

/// Shows the Inbox count on the open window's taskbar button (or hides it when
/// the option is off). A count that didn't take, because the button wasn't there
/// yet, is tried again on the next change.
#[cfg(windows)]
fn sync_taskbar_badge(cx: &mut App) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Some(desktop) = cx.try_global::<Desktop>() else {
        return;
    };
    let (Some(window), Some(unread)) = (desktop.window, desktop.unread) else {
        return;
    };
    if !desktop.enabled {
        return;
    }
    let count = if desktop.settings.badge_unread { unread } else { 0 };
    let hwnd = window
        .update(cx, |_, window, _| match window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => Some(handle.hwnd.get()),
            _ => None,
        })
        .ok()
        .flatten();
    if let Some(hwnd) = hwnd {
        cx.global_mut::<Desktop>().badge.set(hwnd, count);
    }
}

/// Tells the launcher the Inbox count, when it differs from what it was last told
/// (and hides it when the option is off).
#[cfg(target_os = "linux")]
fn sync_badge(desktop: &mut Desktop) {
    let Some(bus) = desktop.bus.clone().filter(|_| desktop.enabled) else {
        return;
    };
    let count = if desktop.settings.badge_unread {
        match desktop.unread {
            Some(count) => count,
            None => return,
        }
    } else {
        0
    };
    if desktop.badge_sent == Some(count) {
        return;
    }
    desktop.badge_sent = Some(count);
    desktop
        .badge
        .get_or_insert_with(|| badge::Badge::start(bus))
        .set(count);
}
