//! Background mode on Windows: one instance per session, the notification-area
//! icon, toasts, the unread count on the taskbar button, starting at login, and
//! following the network and sleep.
//!
//! A hidden top-level window on a thread of its own (the shell window) is the
//! running instance's address. A named mutex says whether an instance is running;
//! a later launch then finds the shell window by its class, hands it what its
//! command line asked for in a `WM_COPYDATA` (allowing it to come to the front
//! first), and exits. The same window owns the tray icon and its menu, and hears
//! the system's broadcasts — the taskbar coming back after Explorer restarts,
//! waking from sleep — which a message-only window would not. What the UI must
//! act on arrives as a [`DesktopEvent`].

mod activator;
mod autostart;
mod badge;
mod connectivity;
mod icon;
mod notify;
mod tray;

pub use autostart::{refresh as refresh_autostart, set as set_autostart};
pub use badge::Badge;
pub use connectivity::watch_network;
pub use notify::{Notifier, clear as clear_notifications};

use super::DesktopEvent;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW,
    GetMessageW, GetWindowThreadProcessId, MSG, PBT_APMRESUMEAUTOMATIC, PostMessageW,
    RegisterClassW, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW,
    TranslateMessage, WINDOW_STYLE, WM_APP, WM_COPYDATA, WM_POWERBROADCAST, WNDCLASSW,
    WS_EX_TOOLWINDOW,
};
use windows::core::{HSTRING, PCWSTR, w};

/// Held for as long as an instance runs. `Local\` makes it one per session, as
/// the session bus does on Linux.
const MUTEX_NAME: PCWSTR = w!("Local\\dev.lorendb.FilamentMail");

/// The shell window's class, which a later launch looks for.
const CLASS_NAME: &str = "dev.lorendb.FilamentMail.Background";

/// Marks a `WM_COPYDATA` as a request from another launch of Mail.
const COPYDATA_TAG: usize = 0x464D_4C31;

/// What the shell window answers a request it took.
const TAKEN: isize = 1;

/// How long a later launch looks for the running instance's window, which an
/// instance that is starting up may not have yet.
const FIND_WINDOW_FOR: Duration = Duration::from_secs(5);

/// Wakes the shell thread to read its commands.
const WM_COMMANDS: u32 = WM_APP + 2;

/// What a later launch asks the running instance to do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Request {
    /// Show (or open) the main window.
    Activate,
    /// Open the composer: blank for an empty string, else from a `mailto:` link.
    Compose(String),
}

impl Request {
    fn encode(&self) -> Vec<u8> {
        match self {
            Request::Activate => b"activate".to_vec(),
            Request::Compose(url) => format!("compose\n{url}").into_bytes(),
        }
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        match text.split_once('\n') {
            Some(("compose", url)) => Some(Request::Compose(url.to_string())),
            None if text == "activate" => Some(Request::Activate),
            _ => None,
        }
    }

    fn event(self) -> DesktopEvent {
        match self {
            Request::Activate => DesktopEvent::ShowWindow,
            Request::Compose(url) => DesktopEvent::Compose(url),
        }
    }
}

pub enum Claim {
    /// This is the instance; its shell window, if it could be made.
    First(Option<Shell>),
    /// Another instance is running and was asked to show its window.
    AlreadyRunning,
}

/// Claims this session's instance, or hands `compose` (or a request to show the
/// window) to the one already running.
pub fn claim(events: flume::Sender<DesktopEvent>, compose: Option<&str>) -> Claim {
    // The handle stays open for the life of the process: it is the claim.
    let running = unsafe {
        CreateMutexW(None, false, MUTEX_NAME).is_ok() && GetLastError() == ERROR_ALREADY_EXISTS
    };
    let request = match compose {
        Some(url) => Request::Compose(url.to_string()),
        None => Request::Activate,
    };
    // An instance that doesn't answer (stuck, quitting, or another user's in this
    // session) shouldn't keep the app from starting.
    if running && hand_over(CLASS_NAME, &request) {
        return Claim::AlreadyRunning;
    }
    Claim::First(Shell::start(CLASS_NAME, events))
}

/// Finds the running instance's shell window and sends it `request`.
fn hand_over(class: &str, request: &Request) -> bool {
    let class = HSTRING::from(class);
    let deadline = Instant::now() + FIND_WINDOW_FOR;
    loop {
        if let Ok(hwnd) = unsafe { FindWindowW(&class, PCWSTR::null()) } {
            return send(hwnd, request);
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn send(hwnd: HWND, request: &Request) -> bool {
    let bytes = request.encode();
    let data = COPYDATASTRUCT {
        dwData: COPYDATA_TAG,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr() as *mut _,
    };
    let mut answer = 0usize;
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        // This launch was started by the user, so it may bring a window to the
        // front; it passes that on to the instance that will.
        let _ = AllowSetForegroundWindow(pid);
        let sent = SendMessageTimeoutW(
            hwnd,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&data as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            5000,
            Some(&mut answer),
        );
        sent.0 != 0 && answer as isize == TAKEN
    }
}

/// Whether the tray icon shows: unknown until the taskbar answers.
const TRAY_UNKNOWN: u8 = 0;
const TRAY_ABSENT: u8 = 1;
const TRAY_PRESENT: u8 = 2;

enum Command {
    /// Show or remove the tray icon.
    Tray(bool),
    /// The tray icon's tooltip, below the app's name.
    Tooltip(String),
}

/// The shell window, run by a thread of its own.
pub struct Shell {
    /// The window, as a number (window handles are not `Send`).
    hwnd: isize,
    commands: flume::Sender<Command>,
    tray: Arc<AtomicU8>,
}

impl Shell {
    /// Starts the shell thread and waits until its window exists, so a later
    /// launch finds it as soon as the mutex is held.
    fn start(class: &str, events: flume::Sender<DesktopEvent>) -> Option<Self> {
        let (commands, receiver) = flume::unbounded();
        let tray = Arc::new(AtomicU8::new(TRAY_ABSENT));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let class = HSTRING::from(class);
        let tray_state = tray.clone();
        std::thread::Builder::new()
            .name("mail-shell".into())
            .spawn(move || {
                STATE.with(|state| {
                    *state.borrow_mut() = Some(State {
                        events,
                        commands: receiver,
                        tray: None,
                        tray_state,
                        tooltip: String::new(),
                        taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
                    })
                });
                let hwnd = create_window(&class);
                let _ = ready_tx.send(hwnd.map(|h| h.0 as isize));
                if hwnd.is_some() {
                    message_loop();
                }
            })
            .ok()?;
        let hwnd = ready_rx.recv().ok().flatten()?;
        Some(Self {
            hwnd,
            commands,
            tray,
        })
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    fn post(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            let _ = unsafe { PostMessageW(Some(self.hwnd()), WM_COMMANDS, WPARAM(0), LPARAM(0)) };
        }
    }

    /// Shows or removes the tray icon.
    pub fn set_tray(&self, on: bool) {
        self.post(Command::Tray(on));
    }

    /// The tray icon's tooltip, below the app's name.
    pub fn set_tooltip(&self, text: String) {
        self.post(Command::Tooltip(text));
    }

    /// Whether the tray icon shows. `None` until it is known.
    pub fn tray_visible(&self) -> Option<bool> {
        match self.tray.load(Ordering::Acquire) {
            TRAY_PRESENT => Some(true),
            TRAY_ABSENT => Some(false),
            _ => None,
        }
    }

    /// Removes the tray icon before the app ends, waiting until it is gone (an
    /// icon whose process ended stays in the notification area until hovered).
    pub fn remove_tray_now(&self) {
        if self.commands.send(Command::Tray(false)).is_ok() {
            let mut answer = 0usize;
            unsafe {
                SendMessageTimeoutW(
                    self.hwnd(),
                    WM_COMMANDS,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    2000,
                    Some(&mut answer),
                );
            }
        }
    }
}

/// The shell thread's state, used only by its window procedure.
struct State {
    events: flume::Sender<DesktopEvent>,
    commands: flume::Receiver<Command>,
    tray: Option<tray::Tray>,
    tray_state: Arc<AtomicU8>,
    tooltip: String,
    /// Broadcast when the taskbar (re)starts, so the icon is added again.
    taskbar_created: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Runs `f` with the shell's state, unless it is already in use further up the
/// stack (a menu or a cross-process call can bring a message in meanwhile).
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|state| {
        let mut state = state.try_borrow_mut().ok()?;
        state.as_mut().map(f)
    })
}

fn create_window(class: &HSTRING) -> Option<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        // Top-level (so it hears broadcasts) and never shown; a tool window, so
        // it would stay off the taskbar even if something showed it.
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("Filament Mail"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()
    }
}

fn message_loop() {
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn send_event(event: DesktopEvent) {
    if let Some(events) = with_state(|state| state.events.clone()) {
        let _ = events.send(event);
    }
}

unsafe extern "system" fn window_procedure(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            let data = lparam.0 as *const COPYDATASTRUCT;
            if data.is_null() {
                return LRESULT(0);
            }
            let data = unsafe { &*data };
            if data.dwData != COPYDATA_TAG || data.lpData.is_null() || data.cbData > 64 * 1024 {
                return LRESULT(0);
            }
            let bytes = unsafe {
                std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize)
            };
            match Request::decode(bytes) {
                Some(request) => {
                    send_event(request.event());
                    LRESULT(TAKEN)
                }
                None => LRESULT(0),
            }
        }
        tray::WM_TRAY => {
            match tray::callback(wparam, lparam) {
                Some(tray::Click::Open) => send_event(DesktopEvent::ShowWindow),
                Some(tray::Click::Menu(x, y)) => {
                    // No state is held while the menu runs its own message loop.
                    if let Some(event) = tray::show_menu(hwnd, x, y) {
                        send_event(event);
                    }
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_COMMANDS => {
            with_state(|state| {
                while let Ok(command) = state.commands.try_recv() {
                    run_command(state, hwnd, command);
                }
            });
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_APMRESUMEAUTOMATIC {
                send_event(DesktopEvent::Resumed);
            }
            LRESULT(1)
        }
        _ => {
            let taskbar_restarted = msg != 0
                && with_state(|state| {
                    if msg != state.taskbar_created {
                        return false;
                    }
                    if let Some(tray) = &state.tray {
                        let shown = tray.show();
                        state.tray_state.store(
                            if shown { TRAY_PRESENT } else { TRAY_ABSENT },
                            Ordering::Release,
                        );
                    }
                    true
                })
                .unwrap_or(false);
            if taskbar_restarted {
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    }
}

fn run_command(state: &mut State, hwnd: HWND, command: Command) {
    match command {
        Command::Tray(true) => {
            if state.tray.is_none() {
                let tray = tray::Tray::new(hwnd, &state.tooltip);
                state.tray_state.store(TRAY_UNKNOWN, Ordering::Release);
                // Before Explorer's taskbar is up (starting at login) this fails,
                // and `TaskbarCreated` adds it later.
                let shown = tray.show();
                state.tray_state.store(
                    if shown { TRAY_PRESENT } else { TRAY_ABSENT },
                    Ordering::Release,
                );
                state.tray = Some(tray);
            }
        }
        Command::Tray(false) => {
            state.tray = None;
            state.tray_state.store(TRAY_ABSENT, Ordering::Release);
        }
        Command::Tooltip(text) => {
            if let Some(tray) = &mut state.tray {
                tray.set_tooltip(&text);
            }
            state.tooltip = text;
        }
    }
}

/// Copies `text` into a fixed, NUL-terminated UTF-16 buffer, cut short (never
/// inside a surrogate pair) if it doesn't fit.
fn copy_wide(dst: &mut [u16], text: &str) {
    let mut n = 0;
    for c in text.chars() {
        let mut buf = [0u16; 2];
        let units = c.encode_utf16(&mut buf);
        if n + units.len() >= dst.len() {
            break;
        }
        dst[n..n + units.len()].copy_from_slice(units);
        n += units.len();
    }
    if let Some(end) = dst.get_mut(n) {
        *end = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;

    #[test]
    fn requests_survive_the_trip_between_launches() {
        for request in [
            Request::Activate,
            Request::Compose(String::new()),
            Request::Compose("mailto:a@example.com?subject=Hi%0Athere".into()),
        ] {
            assert_eq!(Request::decode(&request.encode()), Some(request));
        }
        assert_eq!(Request::decode(b"bogus"), None);
        assert_eq!(Request::decode(&[0xff, 0xfe]), None);
        assert_eq!(
            Request::Compose("mailto:x".into()).event(),
            DesktopEvent::Compose("mailto:x".into())
        );
    }

    #[test]
    fn wide_text_is_cut_to_fit_with_its_terminator() {
        let mut buf = [0xffffu16; 6];
        copy_wide(&mut buf, "Mail");
        assert_eq!(&buf[..5], &[77, 97, 105, 108, 0]);
        let mut buf = [0xffffu16; 4];
        copy_wide(&mut buf, "ab😀");
        // The emoji takes two units and doesn't fit beside the terminator.
        assert_eq!(buf, [97, 98, 0, 0xffff]);
        let mut buf = [0xffffu16; 5];
        copy_wide(&mut buf, "ab😀");
        assert_eq!(buf, [97, 98, 0xd83d, 0xde00, 0]);
    }

    /// A shell window of a class only this test uses, so a running Mail is never
    /// involved.
    #[test]
    fn a_later_launch_reaches_the_shell_window() {
        let class = format!("dev.lorendb.FilamentMail.Test.{}", std::process::id());
        let (events_tx, events) = flume::unbounded();
        let shell = Shell::start(&class, events_tx).expect("the shell window");

        assert!(hand_over(&class, &Request::Activate));
        assert_eq!(events.try_recv(), Ok(DesktopEvent::ShowWindow));
        assert!(hand_over(
            &class,
            &Request::Compose("mailto:b@example.com".into())
        ));
        assert_eq!(
            events.try_recv(),
            Ok(DesktopEvent::Compose("mailto:b@example.com".into()))
        );

        // Waking from sleep is broadcast to top-level windows.
        unsafe {
            SendMessageW(
                shell.hwnd(),
                WM_POWERBROADCAST,
                Some(WPARAM(PBT_APMRESUMEAUTOMATIC as usize)),
                Some(LPARAM(0)),
            );
        }
        assert_eq!(events.try_recv(), Ok(DesktopEvent::Resumed));

        // Data that isn't a request is refused.
        let junk = [1u8, 2, 3];
        let data = COPYDATASTRUCT {
            dwData: COPYDATA_TAG,
            cbData: junk.len() as u32,
            lpData: junk.as_ptr() as *mut _,
        };
        let answer = unsafe {
            SendMessageW(
                shell.hwnd(),
                WM_COPYDATA,
                Some(WPARAM(0)),
                Some(LPARAM(&data as *const COPYDATASTRUCT as isize)),
            )
        };
        assert_eq!(answer.0, 0);
        assert!(events.try_recv().is_err());
        assert_eq!(shell.tray_visible(), Some(false), "no icon until asked");
    }
}
