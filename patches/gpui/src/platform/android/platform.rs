use super::{
    AndroidEvent, AndroidInsets, dispatcher::AndroidDispatcher, display::AndroidDisplay,
    text_system::AndroidTextSystem, touch::TouchRecognizer, window::AndroidWindow,
};
use crate::{
    Action, AnyWindowHandle, BackgroundExecutor, ClipboardItem, CursorStyle, DummyKeyboardMapper,
    ForegroundExecutor, KeyDownEvent, Keymap, Keystroke, Menu, MenuItem, Modifiers,
    PathPromptOptions, Platform, PlatformDisplay, PlatformInput, PlatformKeyboardLayout,
    PlatformKeyboardMapper, PlatformTextSystem, PlatformWindow, Task, WindowAppearance,
    WindowParams, px, size,
};
use anyhow::Result;
use futures::channel::oneshot;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

struct AndroidKeyboardLayout;

impl PlatformKeyboardLayout for AndroidKeyboardLayout {
    fn id(&self) -> &str {
        "android"
    }

    fn name(&self) -> &str {
        "Android"
    }
}

pub(crate) struct AndroidPlatform {
    event_tx: flume::Sender<AndroidEvent>,
    event_rx: flume::Receiver<AndroidEvent>,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<AndroidTextSystem>,
    display: Rc<AndroidDisplay>,
    appearance: RefCell<WindowAppearance>,
    window: RefCell<Option<AndroidWindow>>,
    quit_callback: RefCell<Option<Box<dyn FnMut()>>>,
}

impl AndroidPlatform {
    pub fn new() -> Self {
        let (event_tx, event_rx) = flume::unbounded::<AndroidEvent>();
        super::register_event_sender(event_tx.clone());

        let dispatcher = Arc::new(AndroidDispatcher::new(event_tx.clone()));
        let background_executor = BackgroundExecutor::new(dispatcher.clone());
        let foreground_executor = ForegroundExecutor::new(dispatcher);
        let text_system = Arc::new(AndroidTextSystem::new());

        let initial_dark = super::initial_dark_mode();
        let appearance = if initial_dark {
            WindowAppearance::Dark
        } else {
            WindowAppearance::Light
        };

        let (w_dp, h_dp) = super::peek_initial_size_dp().unwrap_or((412.0, 915.0));
        let display = Rc::new(AndroidDisplay::new(size(px(w_dp), px(h_dp))));

        Self {
            event_tx,
            event_rx,
            background_executor,
            foreground_executor,
            text_system,
            display,
            appearance: RefCell::new(appearance),
            window: RefCell::new(None),
            quit_callback: RefCell::new(None),
        }
    }

    fn handle_event(
        &self,
        event: AndroidEvent,
        touch: &mut TouchRecognizer,
        frame_needed: &mut bool,
        force_render: &mut bool,
        quit: &mut bool,
    ) {
        match event {
            AndroidEvent::Runnable(runnable) => {
                runnable.run();
                *frame_needed = true;
            }
            AndroidEvent::SurfaceCreated {
                native_window,
                width,
                height,
                scale_factor,
            } => {
                if let Some(win) = self.window.borrow().clone() {
                    win.set_surface(native_window, width, height, scale_factor);
                } else {
                    // Surface arrived before open_window; stash it back as initial surface.
                    super::stash_initial_surface(native_window, width, height, scale_factor);
                }
                *force_render = true;
                *frame_needed = true;
            }
            AndroidEvent::SurfaceResized {
                width,
                height,
                scale_factor,
            } => {
                if let Some(win) = self.window.borrow().clone() {
                    win.resize_surface(width, height, scale_factor);
                }
                *force_render = true;
                *frame_needed = true;
            }
            AndroidEvent::SurfaceDestroyed { ack } => {
                if let Some(win) = self.window.borrow().clone() {
                    win.destroy_surface();
                }
                let _ = ack.send(());
            }
            AndroidEvent::Touch {
                action,
                pointer_id,
                x_px,
                y_px,
                event_time_ms,
            } => {
                if let Some(win) = self.window.borrow().clone() {
                    let scale = win.scale_factor_val();
                    let inputs = touch.on_touch(
                        action,
                        pointer_id,
                        x_px / scale,
                        y_px / scale,
                        event_time_ms,
                    );
                    if !inputs.is_empty() {
                        for input in inputs {
                            win.dispatch_input(input);
                        }
                        *frame_needed = true;
                    }
                    if touch.is_flinging() {
                        super::request_vsync();
                    }
                }
            }
            AndroidEvent::TextInput(text) => {
                if let Some(win) = self.window.borrow().clone() {
                    for ch in text.chars() {
                        let (key, key_char) = if ch == '\n' || ch == '\r' {
                            ("enter".to_string(), None)
                        } else if ch == '\t' {
                            ("tab".to_string(), None)
                        } else if ch == '\x08' {
                            ("backspace".to_string(), None)
                        } else {
                            let s = ch.to_string();
                            (s.to_lowercase(), Some(s))
                        };
                        win.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: Keystroke {
                                modifiers: Modifiers::default(),
                                key,
                                key_char,
                            },
                            is_held: false,
                        }));
                    }
                    *frame_needed = true;
                }
            }
            AndroidEvent::KeyEvent {
                key,
                key_char,
                modifiers,
            } => {
                if let Some(win) = self.window.borrow().clone() {
                    win.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers,
                            key,
                            key_char,
                        },
                        is_held: false,
                    }));
                    *frame_needed = true;
                }
            }
            AndroidEvent::BackPressed => {
                if let Some(win) = self.window.borrow().clone() {
                    let res = win.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers: Modifiers::default(),
                            key: "escape".to_string(),
                            key_char: None,
                        },
                        is_held: false,
                    }));
                    *frame_needed = true;
                    // If the app did not consume Back (propagate remained true), let Android
                    // move the task to background.
                    if res.propagate {
                        super::finish_activity();
                    }
                }
            }
            AndroidEvent::InsetsChanged(insets) => {
                super::store_insets(insets);
                if let Some(win) = self.window.borrow().clone() {
                    win.notify_insets_changed();
                }
                *frame_needed = true;
            }
            AndroidEvent::AppearanceChanged(dark) => {
                let app_appearance = if dark {
                    WindowAppearance::Dark
                } else {
                    WindowAppearance::Light
                };
                *self.appearance.borrow_mut() = app_appearance;
                if let Some(win) = self.window.borrow().clone() {
                    win.set_appearance(app_appearance);
                }
                *frame_needed = true;
            }
            AndroidEvent::AppLifecycle { resumed } => {
                if let Some(win) = self.window.borrow().clone() {
                    win.set_active(resumed);
                }
                if resumed {
                    *force_render = true;
                    *frame_needed = true;
                }
            }
            AndroidEvent::Vsync => {
                *frame_needed = true;
            }
            AndroidEvent::Quit => {
                *quit = true;
            }
        }
    }
}

impl Platform for AndroidPlatform {
    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        on_finish_launching();

        let mut touch = TouchRecognizer::default();
        let mut frame_needed = true;
        let mut force_render = true;
        let mut quit = false;
        let mut last_frame = Instant::now();

        while !quit {
            // Drain all immediately queued events before rendering a frame.
            while let Ok(ev) = self.event_rx.try_recv() {
                self.handle_event(
                    ev,
                    &mut touch,
                    &mut frame_needed,
                    &mut force_render,
                    &mut quit,
                );
                if quit {
                    break;
                }
            }
            if quit {
                break;
            }

            // Check long press timer.
            let long_press_inputs = touch.check_long_press();
            if !long_press_inputs.is_empty() {
                if let Some(win) = self.window.borrow().clone() {
                    for input in long_press_inputs {
                        win.dispatch_input(input);
                    }
                    frame_needed = true;
                }
            }

            // Advance momentum fling if active.
            if touch.is_flinging() {
                let fling_inputs = touch.tick_fling();
                if !fling_inputs.is_empty() {
                    if let Some(win) = self.window.borrow().clone() {
                        for input in fling_inputs {
                            win.dispatch_input(input);
                        }
                        frame_needed = true;
                    }
                }
            }

            if frame_needed || force_render {
                if let Some(win) = self.window.borrow().clone() {
                    if win.has_surface() {
                        win.request_frame(force_render);
                        last_frame = Instant::now();
                        frame_needed = false;
                        force_render = false;
                    }
                }
            }

            if touch.is_flinging() {
                super::request_vsync();
            }

            // Compute next wake deadline so we sleep cleanly at 0% CPU when idle.
            let next_deadline: Option<Instant> = if touch.is_flinging() {
                Some(last_frame + Duration::from_millis(8))
            } else {
                touch.long_press_deadline()
            };

            let received = match next_deadline {
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        self.event_rx.try_recv().ok()
                    } else {
                        self.event_rx.recv_timeout(wait).ok()
                    }
                }
                None => self.event_rx.recv().ok(),
            };

            if let Some(ev) = received {
                self.handle_event(
                    ev,
                    &mut touch,
                    &mut frame_needed,
                    &mut force_render,
                    &mut quit,
                );
            }
        }

        if let Some(mut cb) = self.quit_callback.borrow_mut().take() {
            cb();
        }
    }

    fn quit(&self) {
        let _ = self.event_tx.send(AndroidEvent::Quit);
        super::finish_activity();
    }

    fn restart(&self, _binary_path: Option<PathBuf>) {}

    fn activate(&self, _ignoring_other_apps: bool) {}

    fn hide(&self) {
        super::finish_activity();
    }

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![self.display.clone()]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.display.clone())
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.window.borrow().as_ref().map(|w| w.inner.borrow().handle)
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        let gpu_context = crate::platform::blade::BladeContext::new()?;
        let initial_surface = super::take_initial_surface();
        let window = AndroidWindow::new(
            handle,
            gpu_context,
            self.display.clone(),
            *self.appearance.borrow(),
            initial_surface,
            options,
        )?;
        *self.window.borrow_mut() = Some(window.clone());
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        *self.appearance.borrow()
    }

    fn open_url(&self, url: &str) {
        super::open_url(url);
    }

    fn on_open_urls(&self, _callback: Box<dyn FnMut(Vec<String>)>) {}

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        let (tx, rx) = oneshot::channel();
        super::prompt_open_files(options.multiple, move |paths| {
            let _ = tx.send(Ok(paths));
        });
        rx
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        _suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Ok(None));
        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, path: &Path) {
        super::open_url(&path.to_string_lossy());
    }

    fn open_with_system(&self, path: &Path) {
        super::open_url(&path.to_string_lossy());
    }

    fn on_quit(&self, callback: Box<dyn FnMut()>) {
        *self.quit_callback.borrow_mut() = Some(callback);
    }

    fn on_reopen(&self, _callback: Box<dyn FnMut()>) {}

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {}

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}

    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn compositor_name(&self) -> &'static str {
        "Android"
    }

    fn app_path(&self) -> Result<PathBuf> {
        Ok(PathBuf::from("/"))
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        Err(anyhow::anyhow!("not supported on Android"))
    }

    fn set_cursor_style(&self, _style: CursorStyle) {}

    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Some(text) = item.text() {
            super::write_clipboard(&text);
        }
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        super::read_clipboard().map(ClipboardItem::new_string)
    }

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<Result<()>> {
        Task::ready(Err(anyhow::anyhow!("use mail-core secrets on Android")))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(AndroidKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, _callback: Box<dyn FnMut()>) {}
}

#[allow(dead_code)]
fn _insets_type_check(_: AndroidInsets) {}
