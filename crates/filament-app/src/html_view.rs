use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use atomic_refcell::AtomicRefCell;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use blitz_dom::{Document, DocumentConfig, UserAgentStylesheet};
use blitz_html::HtmlDocument;
use blitz_traits::{
    events::{
        BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, Point as BlitzPoint,
        PointerCoords, PointerDetails, UiEvent,
    },
    navigation::{NavigationOptions, NavigationProvider},
    net::{Bytes, NetHandler, NetProvider, Request},
    shell::{ClipboardError, ColorScheme, ShellProvider, Viewport},
};
use gpui::{
    Bounds, ClipboardItem, Context, Corners, CursorStyle, InteractiveElement, IntoElement,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Render, RenderImage, Styled, Window, canvas, div, point, px,
};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::{
    cell::RefCell,
    collections::HashMap,
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HtmlRenderOptions {
    pub paper_bg: bool,
    pub allow_remote_images: bool,
}

struct EmailShellProvider {
    dirty: Arc<AtomicBool>,
    clipboard_out: Arc<Mutex<Option<String>>>,
}

impl ShellProvider for EmailShellProvider {
    fn request_redraw(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    fn set_clipboard_text(&self, text: String) -> Result<(), ClipboardError> {
        if let Ok(mut guard) = self.clipboard_out.lock() {
            *guard = Some(text);
        }
        Ok(())
    }
}

struct EmailNavProvider;

impl NavigationProvider for EmailNavProvider {
    fn navigate_to(&self, options: NavigationOptions) {
        let url_str = options.url.as_str();
        if url_str.starts_with("http://")
            || url_str.starts_with("https://")
            || url_str.starts_with("mailto:")
        {
            let _ = Command::new("xdg-open")
                .arg(url_str)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
    }
}

struct EmailNetProvider {
    allow_remote: bool,
    inline_blobs: Arc<HashMap<String, Vec<u8>>>,
    dirty: Arc<AtomicBool>,
    pending_fetches: Arc<AtomicUsize>,
    agent: ureq::Agent,
}

impl EmailNetProvider {
    fn lookup_cid(&self, cid_url: &str) -> Option<Vec<u8>> {
        let raw_cid = cid_url
            .strip_prefix("cid:")
            .unwrap_or(cid_url)
            .trim()
            .trim_matches(|c| c == '<' || c == '>');
        if let Some(bytes) = self.inline_blobs.get(raw_cid) {
            return Some(bytes.clone());
        }
        let cid_lower = raw_cid.to_ascii_lowercase();
        let cid_head = cid_lower.split('@').next().unwrap_or(&cid_lower);
        for (k, bytes) in self.inline_blobs.iter() {
            let k_lower = k.to_ascii_lowercase();
            if k_lower == cid_lower || (!cid_head.is_empty() && k_lower.contains(cid_head)) {
                return Some(bytes.clone());
            }
        }
        None
    }
}

impl NetProvider for EmailNetProvider {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url_str = request.url.to_string();
        match request.url.scheme() {
            "data" => {
                if let Some((meta, payload)) =
                    url_str.strip_prefix("data:").and_then(|r| r.split_once(','))
                {
                    if meta.contains(";base64") {
                        match BASE64.decode(payload.trim()) {
                            Ok(bytes) => {
                                handler.bytes(url_str, Bytes::from(bytes));
                                self.dirty.store(true, Ordering::Release);
                                return;
                            }
                            Err(err) => {
                                handler.error(url_str, format!("Invalid base64 data URI: {err}"));
                                return;
                            }
                        }
                    } else {
                        let raw_bytes = payload.as_bytes().to_vec();
                        handler.bytes(url_str, Bytes::from(raw_bytes));
                        self.dirty.store(true, Ordering::Release);
                        return;
                    }
                }
                handler.error(url_str, "Malformed data URI".to_string());
            }
            "cid" => {
                if let Some(bytes) = self.lookup_cid(&url_str) {
                    handler.bytes(url_str, Bytes::from(bytes));
                    self.dirty.store(true, Ordering::Release);
                } else {
                    handler.error(url_str, "Inline CID attachment not found".to_string());
                }
            }
            "http" | "https" => {
                if !self.allow_remote {
                    handler.error(url_str, "Remote image loading is blocked".to_string());
                    return;
                }
                let agent = self.agent.clone();
                let dirty = self.dirty.clone();
                let pending = self.pending_fetches.clone();
                pending.fetch_add(1, Ordering::AcqRel);
                std::thread::spawn(move || {
                    let result = agent
                        .get(&url_str)
                        .header(
                            "User-Agent",
                            "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0",
                        )
                        .call()
                        .map_err(|e| e.to_string())
                        .and_then(|resp| {
                            let mut body = resp.into_body();
                            body.with_config()
                                .limit(8 * 1024 * 1024)
                                .read_to_vec()
                                .map_err(|e| e.to_string())
                        });
                    match result {
                        Ok(bytes) => {
                            handler.bytes(url_str, Bytes::from(bytes));
                        }
                        Err(err) => {
                            handler.error(url_str, err);
                        }
                    }
                    pending.fetch_sub(1, Ordering::AcqRel);
                    dirty.store(true, Ordering::Release);
                });
            }
            _ => {
                handler.error(url_str, "Unsupported URI scheme".to_string());
            }
        }
    }
}

fn email_ua_stylesheet(paper_bg: bool) -> UserAgentStylesheet {
    let css = if paper_bg {
        r#"
        html, body {
            margin: 0;
            padding: 12px 16px;
            background-color: #fbfaf7;
            color: #111111;
            font-family: sans-serif;
            font-size: 14px;
            line-height: 1.5;
            overflow-wrap: break-word;
        }
        img { max-width: 100%; height: auto; }
        a { color: #c23211; }
        table { border-collapse: collapse; }
        "#
    } else {
        r#"
        html, body {
            margin: 0;
            padding: 12px 16px;
            background-color: #111214;
            color: #ecebe7;
            font-family: sans-serif;
            font-size: 14px;
            line-height: 1.5;
            overflow-wrap: break-word;
        }
        img { max-width: 100%; height: auto; }
        a { color: #ff5b37; }
        table { border-collapse: collapse; }
        "#
    };
    UserAgentStylesheet::parse(css)
}

fn to_kb_mods(mods: Modifiers) -> keyboard_types::Modifiers {
    let mut out = keyboard_types::Modifiers::empty();
    if mods.shift {
        out.insert(keyboard_types::Modifiers::SHIFT);
    }
    if mods.control {
        out.insert(keyboard_types::Modifiers::CONTROL);
    }
    if mods.alt {
        out.insert(keyboard_types::Modifiers::ALT);
    }
    if mods.platform {
        out.insert(keyboard_types::Modifiers::META);
    }
    out
}

fn map_mouse_button(button: MouseButton) -> MouseEventButton {
    match button {
        MouseButton::Left => MouseEventButton::Main,
        MouseButton::Middle => MouseEventButton::Auxiliary,
        MouseButton::Right => MouseEventButton::Secondary,
        MouseButton::Navigate(gpui::NavigationDirection::Back) => MouseEventButton::Fourth,
        MouseButton::Navigate(gpui::NavigationDirection::Forward) => MouseEventButton::Fifth,
    }
}

fn map_gpui_cursor(doc: &blitz_dom::BaseDocument) -> CursorStyle {
    match doc.get_cursor().map(|c| format!("{c:?}")).as_deref() {
        Some("Pointer") => CursorStyle::PointingHand,
        Some("Text") | Some("VerticalText") => CursorStyle::IBeam,
        _ => CursorStyle::Arrow,
    }
}

struct BlitzInner {
    doc: HtmlDocument,
    opts: HtmlRenderOptions,
    dirty: Arc<AtomicBool>,
    pending_fetches: Arc<AtomicUsize>,
    clipboard_out: Arc<Mutex<Option<String>>>,
    last_width: f32,
    last_scale: f32,
    content_height: f32,
    last_bounds: Bounds<Pixels>,
    cached_image: Option<Arc<RenderImage>>,
    pending_drop: Option<Arc<RenderImage>>,
    active_pointers: Arc<AtomicRefCell<Vec<BlitzPointerEvent>>>,
    pixel_scratch: Vec<u8>,
}

impl BlitzInner {
    fn color_scheme(&self) -> ColorScheme {
        if self.opts.paper_bg {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        }
    }

    fn rerasterize(&mut self, logical_w: f32, window_scale: f32) -> f32 {
        self.doc.handle_messages();

        let color_scheme = self.color_scheme();
        let lw = logical_w.clamp(240.0, 2000.0);
        let probe_scale = 1.0f32;
        self.doc.set_viewport(Viewport::new(
            lw.round().max(1.0) as u32,
            480,
            probe_scale,
            color_scheme,
        ));
        self.doc.resolve(0.0);

        let measured_h = self
            .doc
            .root_element()
            .scroll_height()
            .max(self.doc.root_element().final_layout().size.height)
            .clamp(48.0, 8192.0);

        let mut render_scale = window_scale.clamp(1.0, 2.0);
        while render_scale > 1.0
            && (lw * measured_h * render_scale * render_scale > 12_000_000.0
                || measured_h * render_scale > 8192.0)
        {
            render_scale = (render_scale - 0.25).max(1.0);
        }
        if lw * measured_h * render_scale * render_scale > 12_000_000.0 {
            render_scale = ((12_000_000.0 / (lw * measured_h)).sqrt()).clamp(0.5, 1.0);
        }

        let mut phys_w = (lw * render_scale).round().max(1.0) as u32;
        let mut phys_h = (measured_h * render_scale).ceil().clamp(1.0, 8192.0) as u32;

        self.doc.set_viewport(Viewport::new(
            phys_w,
            phys_h,
            render_scale,
            color_scheme,
        ));
        self.doc.resolve(0.0);

        let refined_h = self
            .doc
            .root_element()
            .scroll_height()
            .max(self.doc.root_element().final_layout().size.height)
            .clamp(48.0, 8192.0 / render_scale);

        if (refined_h - measured_h).abs() > 2.0 {
            phys_w = (lw * render_scale).round().max(1.0) as u32;
            phys_h = (refined_h * render_scale).ceil().clamp(1.0, 8192.0) as u32;
            self.doc.set_viewport(Viewport::new(
                phys_w,
                phys_h,
                render_scale,
                color_scheme,
            ));
            self.doc.resolve(0.0);
        }

        let mut renderer = VelloCpuImageRenderer::new(phys_w, phys_h);
        renderer.render_to_vec(
            |scene| {
                blitz_paint::paint_scene(
                    scene,
                    &mut self.doc,
                    render_scale as f64,
                    phys_w,
                    phys_h,
                    0,
                    0,
                );
            },
            &mut self.pixel_scratch,
        );

        for px_bytes in self.pixel_scratch.chunks_exact_mut(4) {
            px_bytes.swap(0, 2);
            let a = px_bytes[3];
            if a > 0 && a < 255 {
                let af = a as f32 / 255.0;
                px_bytes[0] = ((px_bytes[0] as f32 / af).min(255.0)) as u8;
                px_bytes[1] = ((px_bytes[1] as f32 / af).min(255.0)) as u8;
                px_bytes[2] = ((px_bytes[2] as f32 / af).min(255.0)) as u8;
            }
        }

        let buf = std::mem::take(&mut self.pixel_scratch);
        if let Some(rgba_img) = RgbaImage::from_raw(phys_w, phys_h, buf) {
            let new_img = Arc::new(RenderImage::new(smallvec![Frame::new(rgba_img)]));
            if let Some(prev) = self.cached_image.replace(new_img) {
                self.pending_drop = Some(prev);
            }
        }

        self.last_width = lw;
        self.last_scale = window_scale;
        self.content_height = refined_h;
        self.dirty.store(false, Ordering::Release);
        refined_h
    }
}

pub struct BlitzHtmlView {
    inner: Rc<RefCell<BlitzInner>>,
    dragging: bool,
    cursor_style: CursorStyle,
}

impl BlitzHtmlView {
    pub fn new(
        raw_html: &str,
        inline_blobs: HashMap<String, Vec<u8>>,
        opts: HtmlRenderOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        let dirty = Arc::new(AtomicBool::new(true));
        let pending_fetches = Arc::new(AtomicUsize::new(0));
        let clipboard_out = Arc::new(Mutex::new(None));

        let shell_provider = Arc::new(EmailShellProvider {
            dirty: dirty.clone(),
            clipboard_out: clipboard_out.clone(),
        });
        let nav_provider = Arc::new(EmailNavProvider);

        let agent_cfg = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(8)))
            .build();
        let net_provider = Arc::new(EmailNetProvider {
            allow_remote: opts.allow_remote_images,
            inline_blobs: Arc::new(inline_blobs),
            dirty: dirty.clone(),
            pending_fetches: pending_fetches.clone(),
            agent: agent_cfg.into(),
        });

        let color_scheme = if opts.paper_bg {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        };

        let config = DocumentConfig {
            viewport: Some(Viewport::new(720, 480, 1.0, color_scheme)),
            ua_stylesheets: vec![
                UserAgentStylesheet::default_sheet(),
                email_ua_stylesheet(opts.paper_bg),
            ],
            net_provider: Some(net_provider),
            navigation_provider: Some(nav_provider),
            shell_provider: Some(shell_provider),
            ..Default::default()
        };

        let mut doc = HtmlDocument::from_html(raw_html, config);
        doc.handle_messages();
        doc.resolve(0.0);

        let initial_h = doc
            .root_element()
            .scroll_height()
            .max(doc.root_element().final_layout().size.height)
            .clamp(48.0, 8192.0);

        let inner = Rc::new(RefCell::new(BlitzInner {
            doc,
            opts,
            dirty: dirty.clone(),
            pending_fetches: pending_fetches.clone(),
            clipboard_out,
            last_width: 0.0,
            last_scale: 0.0,
            content_height: initial_h,
            last_bounds: Bounds::default(),
            cached_image: None,
            pending_drop: None,
            active_pointers: Arc::new(AtomicRefCell::new(Vec::new())),
            pixel_scratch: Vec::new(),
        }));

        if opts.allow_remote_images || pending_fetches.load(Ordering::Acquire) > 0 {
            let dirty_poll = dirty.clone();
            let pending_poll = pending_fetches.clone();
            cx.spawn(async move |this, cx| {
                for _ in 0..120 {
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                    let is_dirty = dirty_poll.load(Ordering::Acquire);
                    let remaining = pending_poll.load(Ordering::Acquire);
                    if is_dirty {
                        let ok = this.update(cx, |_this, cx| cx.notify()).is_ok();
                        if !ok {
                            break;
                        }
                    }
                    if remaining == 0 && !dirty_poll.load(Ordering::Acquire) {
                        break;
                    }
                }
            })
            .detach();
        }

        Self {
            inner,
            dragging: false,
            cursor_style: CursorStyle::Arrow,
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.inner.borrow().doc.get_selected_text()
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.doc.clear_text_selection();
            inner.dirty.store(true, Ordering::Release);
        }
        cx.notify();
    }

    fn make_pointer_event(
        &self,
        pos: gpui::Point<Pixels>,
        button: MouseEventButton,
        buttons: MouseEventButtons,
        mods: Modifiers,
    ) -> BlitzPointerEvent {
        let inner = self.inner.borrow();
        let origin = inner.last_bounds.origin;
        let lx = f32::from(pos.x - origin.x);
        let ly = f32::from(pos.y - origin.y);
        BlitzPointerEvent {
            id: BlitzPointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: lx,
                page_y: ly,
                screen_x: f32::from(pos.x),
                screen_y: f32::from(pos.y),
                client_x: lx,
                client_y: ly,
            },
            button,
            buttons,
            mods: to_kb_mods(mods),
            details: PointerDetails::default(),
            element: BlitzPoint { x: 0.0, y: 0.0 },
            active_pointers: inner.active_pointers.clone(),
        }
    }

    fn flush_clipboard(&self, cx: &mut Context<Self>) {
        let text = {
            let inner = self.inner.borrow();
            inner
                .clipboard_out
                .lock()
                .ok()
                .and_then(|mut g| g.take())
        };
        if let Some(t) = text
            && !t.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
        }
    }
}

impl Render for BlitzHtmlView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity().clone();
        let inner_ref = self.inner.clone();
        let inner_paint = self.inner.clone();
        let height = self.inner.borrow().content_height;

        div()
            .w_full()
            .min_w_0()
            .h(px(height))
            .cursor(self.cursor_style)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                    this.dragging = true;
                    let pe = this.make_pointer_event(
                        ev.position,
                        map_mouse_button(ev.button),
                        MouseEventButtons::Primary,
                        ev.modifiers,
                    );
                    {
                        let mut inner = this.inner.borrow_mut();
                        inner.doc.handle_ui_event(UiEvent::PointerDown(pe));
                        inner.dirty.store(true, Ordering::Release);
                    }
                    this.flush_clipboard(cx);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| {
                let buttons = if ev.pressed_button == Some(MouseButton::Left) {
                    MouseEventButtons::Primary
                } else {
                    if this.dragging {
                        this.dragging = false;
                    }
                    MouseEventButtons::None
                };
                let pe = this.make_pointer_event(
                    ev.position,
                    MouseEventButton::Main,
                    buttons,
                    ev.modifiers,
                );
                let next_cursor = {
                    let mut inner = this.inner.borrow_mut();
                    inner.doc.handle_ui_event(UiEvent::PointerMove(pe));
                    if this.dragging {
                        inner.dirty.store(true, Ordering::Release);
                    }
                    map_gpui_cursor(&inner.doc)
                };
                if this.dragging || next_cursor != this.cursor_style {
                    this.cursor_style = next_cursor;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _w, cx| {
                    this.dragging = false;
                    let pe = this.make_pointer_event(
                        ev.position,
                        map_mouse_button(ev.button),
                        MouseEventButtons::None,
                        ev.modifiers,
                    );
                    {
                        let mut inner = this.inner.borrow_mut();
                        inner.doc.handle_ui_event(UiEvent::PointerUp(pe));
                        inner.dirty.store(true, Ordering::Release);
                    }
                    this.flush_clipboard(cx);
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    move |bounds, _window, _cx| {
                        inner_ref.borrow_mut().last_bounds = bounds;
                        bounds
                    },
                    move |bounds, _, window, cx| {
                        let mut inner = inner_paint.borrow_mut();
                        if let Some(old_img) = inner.pending_drop.take() {
                            let _ = window.drop_image(old_img);
                        }

                        let lw = f32::from(bounds.size.width).max(240.0);
                        let scale = window.scale_factor();
                        let prev_h = inner.content_height;
                        let needs_redraw = inner.cached_image.is_none()
                            || inner.dirty.load(Ordering::Acquire)
                            || (lw - inner.last_width).abs() > 4.0
                            || (scale - inner.last_scale).abs() > 0.01;

                        if needs_redraw {
                            let new_h = inner.rerasterize(lw, scale);
                            if (new_h - prev_h).abs() > 2.0 {
                                let ent = entity.clone();
                                window.defer(cx, move |_win, app| {
                                    let _ = ent.update(app, |_v, cx| cx.notify());
                                });
                            }
                        }

                        if let Some(old_img) = inner.pending_drop.take() {
                            let _ = window.drop_image(old_img);
                        }

                        if let Some(img) = inner.cached_image.clone() {
                            let _ = window.paint_image(
                                Bounds {
                                    origin: point(bounds.origin.x, bounds.origin.y),
                                    size: bounds.size,
                                },
                                Corners::default(),
                                img,
                                0,
                                false,
                            );
                        }
                    },
                )
                .size_full(),
            )
    }
}
