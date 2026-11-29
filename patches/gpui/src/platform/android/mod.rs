#![allow(missing_docs)]

mod dispatcher;
mod display;
mod platform;
mod text_system;
mod touch;
mod window;

pub(crate) use platform::AndroidPlatform;

pub type PlatformScreenCaptureFrame = ();

use crate::Modifiers;
use async_task::Runnable;
use std::{
    ffi::c_void,
    path::PathBuf,
    ptr::NonNull,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

pub use touch::{ACTION_CANCEL, ACTION_DOWN, ACTION_MOVE, ACTION_UP};

/// System bar and IME safe-area insets reported by Android, in logical dp.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AndroidInsets {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
    pub ime_bottom: f32,
}

/// Platform callbacks provided by the Android JNI host layer.
pub trait AndroidCallbacks: Send + Sync + 'static {
    fn open_url(&self, url: &str);
    fn write_clipboard(&self, text: &str);
    fn read_clipboard(&self) -> Option<String>;
    fn set_soft_keyboard(&self, visible: bool);
    fn set_system_bars_dark(&self, dark: bool);
    fn request_vsync(&self);
    fn finish_activity(&self);
    fn haptic_feedback(&self);
    fn prompt_open_files(
        &self,
        multiple: bool,
        callback: Box<dyn FnOnce(Option<Vec<PathBuf>>) + Send>,
    );
}

pub(crate) enum AndroidEvent {
    Runnable(Runnable),
    SurfaceCreated {
        native_window: NonNull<c_void>,
        width: u32,
        height: u32,
        scale_factor: f32,
    },
    SurfaceResized {
        width: u32,
        height: u32,
        scale_factor: f32,
    },
    SurfaceDestroyed {
        ack: std::sync::mpsc::SyncSender<()>,
    },
    Touch {
        action: u8,
        pointer_id: i32,
        x_px: f32,
        y_px: f32,
        event_time_ms: i64,
    },
    TextInput(String),
    KeyEvent {
        key: String,
        key_char: Option<String>,
        modifiers: Modifiers,
    },
    BackPressed,
    InsetsChanged(AndroidInsets),
    AppearanceChanged(bool),
    AppLifecycle {
        resumed: bool,
    },
    Vsync,
    Quit,
}

// Safety: NonNull<c_void> points to an ANativeWindow owned across thread handoff
// to the GPUI main thread (and released via ANativeWindow_release there).
unsafe impl Send for AndroidEvent {}

struct InitialSurface {
    native_window: NonNull<c_void>,
    width: u32,
    height: u32,
    scale_factor: f32,
}
unsafe impl Send for InitialSurface {}

static CALLBACKS: OnceLock<Arc<dyn AndroidCallbacks>> = OnceLock::new();
static EVENT_SENDER: Mutex<Option<flume::Sender<AndroidEvent>>> = Mutex::new(None);
static INITIAL_SURFACE: Mutex<Option<InitialSurface>> = Mutex::new(None);
static CURRENT_INSETS: Mutex<AndroidInsets> = Mutex::new(AndroidInsets {
    top: 0.0,
    bottom: 0.0,
    left: 0.0,
    right: 0.0,
    ime_bottom: 0.0,
});
static INITIAL_DARK_MODE: AtomicBool = AtomicBool::new(true);

pub fn set_android_callbacks(callbacks: Arc<dyn AndroidCallbacks>) {
    let _ = CALLBACKS.set(callbacks);
}

pub(crate) fn register_event_sender(sender: flume::Sender<AndroidEvent>) {
    *EVENT_SENDER.lock().unwrap() = Some(sender);
}

pub fn set_initial_dark_mode(dark: bool) {
    INITIAL_DARK_MODE.store(dark, Ordering::Relaxed);
}

pub(crate) fn initial_dark_mode() -> bool {
    INITIAL_DARK_MODE.load(Ordering::Relaxed)
}

pub(crate) fn stash_initial_surface(
    native_window: NonNull<c_void>,
    width: u32,
    height: u32,
    scale_factor: f32,
) {
    *INITIAL_SURFACE.lock().unwrap() = Some(InitialSurface {
        native_window,
        width,
        height,
        scale_factor,
    });
}

pub(crate) fn take_initial_surface() -> Option<(NonNull<c_void>, u32, u32, f32)> {
    INITIAL_SURFACE
        .lock()
        .unwrap()
        .take()
        .map(|s| (s.native_window, s.width, s.height, s.scale_factor))
}

pub(crate) fn peek_initial_size_dp() -> Option<(f32, f32)> {
    INITIAL_SURFACE.lock().unwrap().as_ref().map(|s| {
        let scale = s.scale_factor.max(0.5);
        (s.width as f32 / scale, s.height as f32 / scale)
    })
}

/// Sends a newly created `ANativeWindow*` (acquired via `ANativeWindow_fromSurface`)
/// to GPUI. Ownership of the reference transfers to GPUI.
pub unsafe fn send_surface_created(
    native_window: *mut c_void,
    width: u32,
    height: u32,
    scale_factor: f32,
) {
    let Some(nw) = NonNull::new(native_window) else {
        return;
    };
    let sender = EVENT_SENDER.lock().unwrap().clone();
    if let Some(tx) = sender {
        let _ = tx.send(AndroidEvent::SurfaceCreated {
            native_window: nw,
            width,
            height,
            scale_factor,
        });
    } else {
        stash_initial_surface(nw, width, height, scale_factor);
    }
}

pub fn send_surface_resized(width: u32, height: u32, scale_factor: f32) {
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::SurfaceResized {
            width,
            height,
            scale_factor,
        });
    }
}

/// Synchronously tears down the Vulkan swapchain before Android invalidates the
/// `ANativeWindow`.
pub fn send_surface_destroyed() {
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
        if tx
            .send(AndroidEvent::SurfaceDestroyed { ack: ack_tx })
            .is_ok()
        {
            let _ = ack_rx.recv_timeout(std::time::Duration::from_secs(2));
        }
    }
}

pub fn send_touch(action: u8, pointer_id: i32, x_px: f32, y_px: f32, event_time_ms: i64) {
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::Touch {
            action,
            pointer_id,
            x_px,
            y_px,
            event_time_ms,
        });
    }
}

pub fn send_text_input(text: String) {
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::TextInput(text));
    }
}

pub fn send_key_event(key: String, key_char: Option<String>, modifiers: Modifiers) {
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::KeyEvent {
            key,
            key_char,
            modifiers,
        });
    }
}

pub fn send_back_pressed() {
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::BackPressed);
    }
}

pub fn send_insets(insets: AndroidInsets) {
    store_insets(insets);
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::InsetsChanged(insets));
    }
}

pub(crate) fn store_insets(insets: AndroidInsets) {
    *CURRENT_INSETS.lock().unwrap() = insets;
}

pub fn current_insets() -> AndroidInsets {
    *CURRENT_INSETS.lock().unwrap()
}

pub fn send_appearance_changed(dark: bool) {
    INITIAL_DARK_MODE.store(dark, Ordering::Relaxed);
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::AppearanceChanged(dark));
    }
}

pub fn send_app_lifecycle(resumed: bool) {
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::AppLifecycle { resumed });
    }
}

pub fn send_vsync() {
    if let Some(tx) = EVENT_SENDER.lock().unwrap().clone() {
        let _ = tx.send(AndroidEvent::Vsync);
    }
}

pub fn set_soft_keyboard_visible(visible: bool) {
    if let Some(cb) = CALLBACKS.get() {
        cb.set_soft_keyboard(visible);
    }
}

pub fn set_system_bars_dark(dark: bool) {
    if let Some(cb) = CALLBACKS.get() {
        cb.set_system_bars_dark(dark);
    }
}

pub(crate) fn open_url(url: &str) {
    if let Some(cb) = CALLBACKS.get() {
        cb.open_url(url);
    }
}

pub(crate) fn write_clipboard(text: &str) {
    if let Some(cb) = CALLBACKS.get() {
        cb.write_clipboard(text);
    }
}

pub(crate) fn read_clipboard() -> Option<String> {
    CALLBACKS.get().and_then(|cb| cb.read_clipboard())
}

pub(crate) fn request_vsync() {
    if let Some(cb) = CALLBACKS.get() {
        cb.request_vsync();
    }
}

pub(crate) fn finish_activity() {
    if let Some(cb) = CALLBACKS.get() {
        cb.finish_activity();
    }
}

pub(crate) fn haptic_feedback() {
    if let Some(cb) = CALLBACKS.get() {
        cb.haptic_feedback();
    }
}

pub(crate) fn prompt_open_files(
    multiple: bool,
    callback: impl FnOnce(Option<Vec<PathBuf>>) + Send + 'static,
) {
    if let Some(cb) = CALLBACKS.get() {
        cb.prompt_open_files(multiple, Box::new(callback));
    } else {
        callback(None);
    }
}
