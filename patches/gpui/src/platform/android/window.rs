use crate::{
    AnyWindowHandle, Bounds, Capslock, Decorations, DevicePixels, DispatchEventResult, GpuSpecs,
    Modifiers, Pixels, PlatformAtlas, PlatformDisplay, PlatformInput, PlatformInputHandler,
    PlatformWindow, Point, PromptButton, PromptLevel, RequestFrameOptions, Scene, Size,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowControls,
    WindowParams,
    platform::blade::{BladeAtlas, BladeContext, BladeRenderer, BladeSurfaceConfig},
    point, px, size,
};
use blade_graphics as gpu;
use futures::channel::oneshot;
use raw_window_handle::{
    AndroidDisplayHandle, AndroidNdkWindowHandle, DisplayHandle, HandleError, HasDisplayHandle,
    HasWindowHandle, RawDisplayHandle, RawWindowHandle, WindowHandle,
};
use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
};

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_release(window: *mut c_void);
}

struct AndroidRawWindow {
    native_window: NonNull<c_void>,
}

impl HasWindowHandle for AndroidRawWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = AndroidNdkWindowHandle::new(self.native_window);
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AndroidNdk(handle)) })
    }
}

impl HasDisplayHandle for AndroidRawWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let handle = AndroidDisplayHandle::new();
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Android(handle)) })
    }
}

#[derive(Default)]
pub(crate) struct WindowCallbacks {
    pub request_frame: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    pub input: Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    pub active_status_change: Option<Box<dyn FnMut(bool)>>,
    pub hover_status_change: Option<Box<dyn FnMut(bool)>>,
    pub resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    pub moved: Option<Box<dyn FnMut()>>,
    pub should_close: Option<Box<dyn FnMut() -> bool>>,
    pub hit_test_window_control: Option<Box<dyn FnMut() -> Option<WindowControlArea>>>,
    pub close: Option<Box<dyn FnOnce()>>,
    pub appearance_changed: Option<Box<dyn FnMut()>>,
}

pub(crate) struct AndroidWindowInner {
    pub handle: AnyWindowHandle,
    gpu_context: BladeContext,
    atlas: Arc<BladeAtlas>,
    renderer: Option<BladeRenderer>,
    native_window: Option<NonNull<c_void>>,
    width_px: u32,
    height_px: u32,
    scale_factor: f32,
    appearance: WindowAppearance,
    display: Rc<super::display::AndroidDisplay>,
    active: bool,
    mouse_position: Point<Pixels>,
    modifiers: Modifiers,
    input_handler: Option<PlatformInputHandler>,
    pub callbacks: WindowCallbacks,
}

impl Drop for AndroidWindowInner {
    fn drop(&mut self) {
        if let Some(mut renderer) = self.renderer.take() {
            renderer.destroy_preserving_atlas();
        }
        if let Some(nw) = self.native_window.take() {
            unsafe {
                ANativeWindow_release(nw.as_ptr());
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct AndroidWindow {
    pub(crate) inner: Rc<RefCell<AndroidWindowInner>>,
}

impl AndroidWindow {
    pub fn new(
        handle: AnyWindowHandle,
        gpu_context: BladeContext,
        display: Rc<super::display::AndroidDisplay>,
        appearance: WindowAppearance,
        initial_surface: Option<(NonNull<c_void>, u32, u32, f32)>,
        _params: WindowParams,
    ) -> anyhow::Result<Self> {
        let atlas = Arc::new(BladeAtlas::new(&gpu_context.gpu));
        let (native_window, width_px, height_px, scale_factor, renderer) =
            if let Some((nw, w, h, scale)) = initial_surface {
                let raw = AndroidRawWindow { native_window: nw };
                let config = BladeSurfaceConfig {
                    size: gpu::Extent {
                        width: w.max(1),
                        height: h.max(1),
                        depth: 1,
                    },
                    transparent: false,
                };
                let renderer =
                    BladeRenderer::new_with_atlas(&gpu_context, Arc::clone(&atlas), &raw, config)?;
                (Some(nw), w.max(1), h.max(1), scale.max(0.5), Some(renderer))
            } else {
                (None, 1080, 1920, 3.0, None)
            };

        let size_dp = size(
            px(width_px as f32 / scale_factor),
            px(height_px as f32 / scale_factor),
        );
        display.update_size(size_dp);

        Ok(Self {
            inner: Rc::new(RefCell::new(AndroidWindowInner {
                handle,
                gpu_context,
                atlas,
                renderer,
                native_window,
                width_px,
                height_px,
                scale_factor,
                appearance,
                display,
                active: true,
                mouse_position: super::touch::OFFSCREEN_MOUSE_POS,
                modifiers: Modifiers::default(),
                input_handler: None,
                callbacks: WindowCallbacks::default(),
            })),
        })
    }

    pub fn has_surface(&self) -> bool {
        self.inner.borrow().renderer.is_some()
    }

    pub fn scale_factor_val(&self) -> f32 {
        self.inner.borrow().scale_factor
    }

    pub fn set_surface(
        &self,
        nw: NonNull<c_void>,
        width_px: u32,
        height_px: u32,
        scale_factor: f32,
    ) {
        let size_dp = {
            let mut state = self.inner.borrow_mut();
            if let Some(mut old_renderer) = state.renderer.take() {
                old_renderer.destroy_preserving_atlas();
            }
            if let Some(old_nw) = state.native_window.take() {
                unsafe {
                    ANativeWindow_release(old_nw.as_ptr());
                }
            }

            let w = width_px.max(1);
            let h = height_px.max(1);
            let scale = scale_factor.max(0.5);
            state.native_window = Some(nw);
            state.width_px = w;
            state.height_px = h;
            state.scale_factor = scale;

            let raw = AndroidRawWindow { native_window: nw };
            let config = BladeSurfaceConfig {
                size: gpu::Extent {
                    width: w,
                    height: h,
                    depth: 1,
                },
                transparent: false,
            };
            match BladeRenderer::new_with_atlas(
                &state.gpu_context,
                Arc::clone(&state.atlas),
                &raw,
                config,
            ) {
                Ok(renderer) => {
                    state.renderer = Some(renderer);
                }
                Err(err) => {
                    log::error!("AndroidWindow: failed to create BladeRenderer: {err:#}");
                }
            }

            let size_dp = size(px(w as f32 / scale), px(h as f32 / scale));
            state.display.update_size(size_dp);
            (size_dp, scale)
        };

        let mut resize_cb = self.inner.borrow_mut().callbacks.resize.take();
        if let Some(ref mut cb) = resize_cb {
            cb(size_dp.0, size_dp.1);
        }
        let mut state = self.inner.borrow_mut();
        if state.callbacks.resize.is_none() {
            state.callbacks.resize = resize_cb;
        }
    }

    pub fn resize_surface(&self, width_px: u32, height_px: u32, scale_factor: f32) {
        let size_dp = {
            let mut state = self.inner.borrow_mut();
            let w = width_px.max(1);
            let h = height_px.max(1);
            let scale = scale_factor.max(0.5);
            state.width_px = w;
            state.height_px = h;
            state.scale_factor = scale;
            if let Some(ref mut renderer) = state.renderer {
                renderer.update_drawable_size(size(DevicePixels(w as i32), DevicePixels(h as i32)));
            }
            let size_dp = size(px(w as f32 / scale), px(h as f32 / scale));
            state.display.update_size(size_dp);
            (size_dp, scale)
        };

        let mut resize_cb = self.inner.borrow_mut().callbacks.resize.take();
        if let Some(ref mut cb) = resize_cb {
            cb(size_dp.0, size_dp.1);
        }
        let mut state = self.inner.borrow_mut();
        if state.callbacks.resize.is_none() {
            state.callbacks.resize = resize_cb;
        }
    }

    pub fn destroy_surface(&self) {
        let mut state = self.inner.borrow_mut();
        if let Some(mut renderer) = state.renderer.take() {
            renderer.destroy_preserving_atlas();
        }
        if let Some(old_nw) = state.native_window.take() {
            unsafe {
                ANativeWindow_release(old_nw.as_ptr());
            }
        }
    }

    pub fn notify_insets_changed(&self) {
        let (size_dp, scale) = {
            let state = self.inner.borrow();
            let scale = state.scale_factor;
            (
                size(
                    px(state.width_px as f32 / scale),
                    px(state.height_px as f32 / scale),
                ),
                scale,
            )
        };
        // Trigger GPUI window resize/refresh so MailApp re-reads safe-area & IME insets.
        let mut resize_cb = self.inner.borrow_mut().callbacks.resize.take();
        if let Some(ref mut cb) = resize_cb {
            cb(size_dp, scale);
        }
        let mut state = self.inner.borrow_mut();
        if state.callbacks.resize.is_none() {
            state.callbacks.resize = resize_cb;
        }
    }

    pub fn set_appearance(&self, appearance: WindowAppearance) {
        {
            let mut state = self.inner.borrow_mut();
            if state.appearance == appearance {
                return;
            }
            state.appearance = appearance;
        }
        let mut cb = self.inner.borrow_mut().callbacks.appearance_changed.take();
        if let Some(ref mut f) = cb {
            f();
        }
        let mut state = self.inner.borrow_mut();
        if state.callbacks.appearance_changed.is_none() {
            state.callbacks.appearance_changed = cb;
        }
    }

    pub fn set_active(&self, active: bool) {
        {
            let mut state = self.inner.borrow_mut();
            if state.active == active {
                return;
            }
            state.active = active;
        }
        let mut cb = self.inner.borrow_mut().callbacks.active_status_change.take();
        if let Some(ref mut f) = cb {
            f(active);
        }
        let mut state = self.inner.borrow_mut();
        if state.callbacks.active_status_change.is_none() {
            state.callbacks.active_status_change = cb;
        }
    }

    pub fn dispatch_input(&self, input: PlatformInput) -> DispatchEventResult {
        match &input {
            PlatformInput::MouseDown(ev) => {
                self.inner.borrow_mut().mouse_position = ev.position;
            }
            PlatformInput::MouseMove(ev) => {
                self.inner.borrow_mut().mouse_position = ev.position;
            }
            PlatformInput::MouseUp(ev) => {
                self.inner.borrow_mut().mouse_position = ev.position;
            }
            PlatformInput::MouseExited(ev) => {
                self.inner.borrow_mut().mouse_position = ev.position;
            }
            PlatformInput::ScrollWheel(ev) => {
                self.inner.borrow_mut().mouse_position = ev.position;
            }
            _ => {}
        }

        let mut cb = self.inner.borrow_mut().callbacks.input.take();
        let res = if let Some(ref mut f) = cb {
            f(input)
        } else {
            DispatchEventResult::default()
        };
        let mut state = self.inner.borrow_mut();
        if state.callbacks.input.is_none() {
            state.callbacks.input = cb;
        }
        res
    }

    pub fn request_frame(&self, force_render: bool) {
        if !self.has_surface() {
            return;
        }
        let mut cb = self.inner.borrow_mut().callbacks.request_frame.take();
        if let Some(ref mut f) = cb {
            f(RequestFrameOptions {
                require_presentation: force_render,
                force_render,
            });
        }
        let mut state = self.inner.borrow_mut();
        if state.callbacks.request_frame.is_none() {
            state.callbacks.request_frame = cb;
        }
    }
}

impl HasWindowHandle for AndroidWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let state = self.inner.borrow();
        let nw = state.native_window.ok_or(HandleError::Unavailable)?;
        let handle = AndroidNdkWindowHandle::new(nw);
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AndroidNdk(handle)) })
    }
}

impl HasDisplayHandle for AndroidWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let handle = AndroidDisplayHandle::new();
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Android(handle)) })
    }
}

impl PlatformWindow for AndroidWindow {
    fn bounds(&self) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.0), px(0.0)),
            size: self.content_size(),
        }
    }

    fn is_maximized(&self) -> bool {
        true
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Fullscreen(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        let state = self.inner.borrow();
        size(
            px(state.width_px as f32 / state.scale_factor),
            px(state.height_px as f32 / state.scale_factor),
        )
    }

    fn resize(&mut self, _size: Size<Pixels>) {}

    fn scale_factor(&self) -> f32 {
        self.inner.borrow().scale_factor
    }

    fn appearance(&self) -> WindowAppearance {
        self.inner.borrow().appearance
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.inner.borrow().display.clone())
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.inner.borrow().mouse_position
    }

    fn modifiers(&self) -> Modifiers {
        self.inner.borrow().modifiers
    }

    fn capslock(&self) -> Capslock {
        Capslock::default()
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.inner.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.inner.borrow_mut().input_handler.take()
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        None
    }

    fn activate(&self) {}

    fn is_active(&self) -> bool {
        self.inner.borrow().active
    }

    fn is_hovered(&self) -> bool {
        false
    }

    fn set_title(&mut self, _title: &str) {}

    fn set_background_appearance(&self, _background_appearance: WindowBackgroundAppearance) {}

    fn minimize(&self) {}

    fn zoom(&self) {}

    fn toggle_fullscreen(&self) {}

    fn is_fullscreen(&self) -> bool {
        true
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.inner.borrow_mut().callbacks.request_frame = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.inner.borrow_mut().callbacks.input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.inner.borrow_mut().callbacks.active_status_change = Some(callback);
    }

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.inner.borrow_mut().callbacks.hover_status_change = Some(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.inner.borrow_mut().callbacks.resize = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.inner.borrow_mut().callbacks.moved = Some(callback);
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.inner.borrow_mut().callbacks.should_close = Some(callback);
    }

    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
        self.inner.borrow_mut().callbacks.hit_test_window_control = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.inner.borrow_mut().callbacks.close = Some(callback);
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.inner.borrow_mut().callbacks.appearance_changed = Some(callback);
    }

    fn draw(&self, scene: &Scene) {
        let mut state = self.inner.borrow_mut();
        if let Some(ref mut renderer) = state.renderer {
            renderer.draw(scene);
        }
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.inner.borrow().atlas.clone()
    }

    fn window_decorations(&self) -> Decorations {
        Decorations::Server
    }

    fn window_controls(&self) -> WindowControls {
        WindowControls {
            window_menu: false,
            maximize: false,
            minimize: false,
            fullscreen: false,
        }
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.inner
            .borrow()
            .renderer
            .as_ref()
            .map(|r| r.gpu_specs())
    }

    fn update_ime_position(&self, _bounds: Bounds<Pixels>) {}
}
