//! Native HTML email rendering (Blitz + vello_cpu), off the UI thread.
//!
//! * [`worker`]: Blitz documents are created and owned by a small pool of
//!   render threads; the UI only exchanges messages with them.
//! * [`tiles`]: documents are rasterized in 512-device-pixel strips covering
//!   the visible part of the view (plus a screen of margin), at the window's
//!   scale factor. There is no height or width cap.
//! * [`net`]: shared fetch pool, byte-bounded LRU cache and image limits.
//! * [`cache`]: the app-side LRU of message views.
//! * [`find`]: Find in message: the worker searches the laid-out text and the
//!   view marks the matches over its tiles.

mod cache;
mod find;
mod net;
mod quotes;
mod tiles;
mod worker;

#[cfg(test)]
mod bench;

pub use cache::{HtmlViewCache, HtmlViewKey};
pub use find::{HtmlSearch, MarkColors, find_ranges};
pub use worker::prewarm;

use blitz_dom::{BaseDocument, DocumentConfig, UserAgentStylesheet};
use blitz_html::DocumentHtmlParser;
use blitz_traits::events::{MouseEventButton, MouseEventButtons};
use filament_ui::{
    FilamentTheme, SCROLLBAR_SIZE, ThemeMode,
    scrollbar::{offset_for_thumb_origin, thumb_drag_origin, thumb_metrics},
};
use gpui::{
    Bounds, ClipboardItem, ContentMask, Context, Corners, CursorStyle, DispatchPhase, EventEmitter,
    Hitbox, HitboxBehavior, Hsla, InteractiveElement, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    RenderImage, ScrollWheelEvent, SharedString, StatefulInteractiveElement, Styled, Task, Window,
    canvas, div, point, px, size,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};
use tiles::LayoutKey;
use worker::{Cmd, CreateArgs, PointerInput, PointerKind, TileImage, ViewEvent, ViewId};

/// Colors the email is rendered against, derived from the app theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HtmlPalette {
    pub dark: bool,
    /// Reading-pane background (the `html` background).
    pub bg: [u8; 3],
    /// Default text color.
    pub fg: [u8; 3],
    /// Default link color.
    pub link: [u8; 3],
    /// Secondary text (placeholder while rendering).
    pub mute: [u8; 3],
}

fn hsla_to_rgb8(c: Hsla) -> [u8; 3] {
    let rgba = c.to_rgb();
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [q(rgba.r), q(rgba.g), q(rgba.b)]
}

impl HtmlPalette {
    pub fn from_theme(theme: &FilamentTheme) -> Self {
        Self {
            dark: theme.mode == ThemeMode::Dark,
            bg: hsla_to_rgb8(theme.bg),
            fg: hsla_to_rgb8(theme.ink),
            link: hsla_to_rgb8(theme.sig),
            mute: hsla_to_rgb8(theme.mute),
        }
    }
}

/// What to do with an email's trailing quoted history (the earlier messages a
/// reply repeats below itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuoteMode {
    /// Leave it alone, and don't look for it (a forward is read in full).
    Off,
    /// Leave it out of the rendering.
    Hide,
    /// Show it, but still report that there is some.
    Show,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HtmlRenderOptions {
    pub palette: HtmlPalette,
    /// Run dark adaptation (only meaningful with a dark palette; skipped for
    /// emails that declare a dark `color-scheme`, and for ones whose own
    /// `prefers-color-scheme: dark` rules already make them dark).
    pub adapt_dark: bool,
    pub allow_remote_images: bool,
    /// Load `cid:` parts from the local database.
    pub load_cid_parts: bool,
    /// User text/UI zoom multiplier (`1.0` = 100%).
    pub zoom: f32,
    pub quotes: QuoteMode,
}

#[cfg(not(target_os = "android"))]
impl HtmlPalette {
    /// Colors for printing: near-black text and blue links on white paper.
    pub fn print() -> Self {
        Self {
            dark: false,
            bg: [0xff, 0xff, 0xff],
            fg: [0x1b, 0x1b, 0x1b],
            link: [0x1c, 0x5f, 0xb0],
            mute: [0x70, 0x70, 0x70],
        }
    }
}

/// Loads a message's images for printing the way its view does: `cid:`
/// parts from the cache when `load_cid_parts`, and remote images only when
/// `allow_remote`. Setting the returned flag stops loads still running.
#[cfg(not(target_os = "android"))]
pub fn print_net_provider(
    message_id: &str,
    allow_remote: bool,
    load_cid_parts: bool,
) -> (Arc<dyn blitz_traits::net::NetProvider>, Arc<AtomicBool>) {
    let cancel = Arc::new(AtomicBool::new(false));
    // Printing waits on its own fetches instead of being woken.
    let ctx = Arc::new(net::DocNet::new(cancel.clone(), Box::new(|| {})));
    let provider = net::EmailNetProvider {
        ctx,
        allow_remote,
        cid_message_id: load_cid_parts.then(|| message_id.to_string()),
    };
    (Arc::new(provider), cancel)
}

fn css_hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// The email's UA stylesheet: no frame of its own (the reader provides the
/// gutter), the reading-pane background, theme text and link colors.
pub fn email_ua_css(p: &HtmlPalette) -> String {
    format!(
        r#"
        html {{
            margin: 0;
            padding: 0;
            background-color: {bg};
            color: {fg};
        }}
        body {{
            margin: 0;
            padding: 0;
            font-family: "Geist", sans-serif;
            font-size: 14px;
            line-height: 1.5;
            overflow-wrap: break-word;
        }}
        img {{ max-width: 100%; height: auto; }}
        a {{ color: {link}; }}
        table {{ border-collapse: collapse; }}
        "#,
        bg = css_hex(p.bg),
        fg = css_hex(p.fg),
        link = css_hex(p.link),
    )
}

fn email_ua_stylesheet(p: &HtmlPalette) -> UserAgentStylesheet {
    UserAgentStylesheet::parse(&email_ua_css(p))
}

/// Parses an email body into a document.
///
/// Email HTML is `text/html`, so it is always parsed as HTML, as browsers and
/// mail clients do. `HtmlDocument::from_html` sniffs the content instead and
/// parses as XML a body whose first line is an XHTML doctype (common in email
/// templates) or whose `<html>` declares the XHTML namespace. Without that
/// namespace none of its elements are HTML, so the head shows and stylesheets
/// are printed as text.
pub(crate) fn parse_email_html(html: &str, config: DocumentConfig) -> BaseDocument {
    use html5ever::tendril::TendrilSink as _;
    let mut doc = BaseDocument::new(config);
    let mut mutator = doc.mutate();
    // Blitz's own options for HTML: `<noscript>` content shows (scripts never
    // run) and the doctype is dropped.
    let opts = html5ever::ParseOpts {
        tree_builder: html5ever::tree_builder::TreeBuilderOpts {
            scripting_enabled: false,
            drop_doctype: true,
            ..Default::default()
        },
        ..Default::default()
    };
    html5ever::parse_document(DocumentHtmlParser::new(&mut mutator), opts).one(html);
    drop(mutator);
    doc
}

fn timing_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FILAMENT_HTML_TIMING").is_some_and(|v| v != "0"))
}

#[derive(Debug, Clone, PartialEq)]
pub enum HtmlViewEvent {
    /// A link was activated (clicked). The URL is absolute when resolvable.
    OpenLink(String),
    /// The pointer moved onto a link (its address) or off every link (`None`).
    Hover(Option<String>),
    /// Right-click inside the email.
    ContextMenu {
        position: Point<Pixels>,
        link: Option<String>,
        selection: Option<String>,
    },
    /// Results of the search given to [`BlitzHtmlView::set_find_marks`] came in
    /// (or moved with a new layout).
    FindResults,
}

/// UI-side tile store, shared with the canvas closures.
#[derive(Clone, Copy)]
struct SentViewport {
    width: f32,
    scale: f32,
    zoom: f32,
    visible: Option<(f32, f32)>,
}

struct TileStore {
    id: ViewId,
    tx: flume::Sender<Cmd>,
    key: Option<LayoutKey>,
    content_h: Option<f32>,
    tiles: BTreeMap<u32, TileImage>,
    /// Tiles of the previous layout, shown until replaced (e.g. while resizing).
    stale: Vec<TileImage>,
    bounds: Bounds<Pixels>,
    sent_viewport: Option<SentViewport>,
    created: Instant,
    first_tile_logged: bool,
    /// How far an email wider than the pane is scrolled sideways, in logical px.
    scroll_x: f32,
    /// Where the sideways thumb was grabbed while it is dragged.
    bar_grab: Option<Pixels>,
    /// Whether the sideways thumb was last painted in its hover color.
    bar_hot: bool,
    /// Find's marks, drawn over the tiles.
    marks: find::Marks,
}

impl TileStore {
    fn has_tiles(&self) -> bool {
        !self.tiles.is_empty() || !self.stale.is_empty()
    }

    /// How far the content can scroll sideways, in logical px.
    fn max_scroll_x(&self) -> f32 {
        match self.key {
            Some(key) if key.raster_w > key.phys_w && self.has_tiles() => {
                (key.raster_w_css() - f32::from(self.bounds.size.width)).max(0.0)
            }
            _ => 0.0,
        }
    }

    /// Scrolls sideways to `x` (clamped); returns whether that moved anything.
    fn set_scroll_x(&mut self, x: f32) -> bool {
        let x = x.clamp(0.0, self.max_scroll_x());
        let moved = (x - self.scroll_x).abs() > 0.01;
        self.scroll_x = x;
        moved
    }

    fn send_viewport(
        &mut self,
        width: f32,
        scale: f32,
        zoom: f32,
        visible: Option<(f32, f32)>,
    ) {
        let changed = match self.sent_viewport {
            None => true,
            Some(prev) => {
                (prev.width - width).abs() > 0.25
                    || (prev.scale - scale).abs() > 0.001
                    || (prev.zoom - zoom).abs() > 0.001
                    || match (prev.visible, visible) {
                        (Some(a), Some(b)) => (a.0 - b.0).abs() > 0.5 || (a.1 - b.1).abs() > 0.5,
                        (None, None) => false,
                        _ => true,
                    }
            }
        };
        if changed {
            self.sent_viewport = Some(SentViewport {
                width,
                scale,
                zoom,
                visible,
            });
            let _ = self.tx.send(Cmd::Viewport {
                id: self.id,
                width,
                scale,
                zoom,
                visible,
            });
        }
    }

    fn all_images(&mut self) -> Vec<Arc<RenderImage>> {
        let mut out: Vec<_> = std::mem::take(&mut self.tiles)
            .into_values()
            .map(|t| t.image)
            .collect();
        out.extend(self.stale.drain(..).map(|t| t.image));
        out
    }
}

fn overlaps(a: &TileImage, y: f32, h: f32) -> bool {
    a.y_css < y + h && y < a.y_css + a.h_css
}

pub struct BlitzHtmlView {
    id: ViewId,
    tx: flume::Sender<Cmd>,
    worker_load: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    store: Rc<RefCell<TileStore>>,
    placeholder: SharedString,
    placeholder_color: Hsla,
    /// The sideways scrollbar's thumb, and its color under the pointer.
    bar_colors: (Hsla, Hsla),
    zoom: f32,
    cursor_style: CursorStyle,
    dragging: bool,
    selected_text: Option<String>,
    /// The email has trailing quoted history (hidden or shown, per its options).
    quoted_history: bool,
    _events: Task<()>,
}

impl EventEmitter<HtmlViewEvent> for BlitzHtmlView {}

const PLACEHOLDER_CHARS: usize = 3000;

impl BlitzHtmlView {
    /// Cheap: hands the HTML to a render worker and returns immediately. The
    /// plain-text `placeholder` is shown until the first tiles arrive.
    pub fn new(
        message_id: &str,
        raw_html: String,
        placeholder: String,
        opts: HtmlRenderOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, worker_load) = worker::assign();
        let cancel = Arc::new(AtomicBool::new(false));
        let (events_tx, events_rx) = flume::unbounded::<ViewEvent>();

        #[cfg(debug_assertions)]
        let raw_html = match std::env::var_os("FILAMENT_DEBUG_HTML_FIXTURE") {
            Some(path) => std::fs::read_to_string(path).unwrap_or(raw_html),
            None => raw_html,
        };

        let _ = tx.send(Cmd::Create(Box::new(CreateArgs {
            id,
            html: raw_html,
            opts,
            message_id: message_id.to_string(),
            events: events_tx,
            cancel: cancel.clone(),
        })));

        let store = Rc::new(RefCell::new(TileStore {
            id,
            tx: tx.clone(),
            key: None,
            content_h: None,
            tiles: BTreeMap::new(),
            stale: Vec::new(),
            bounds: Bounds::default(),
            sent_viewport: None,
            created: Instant::now(),
            first_tile_logged: false,
            scroll_x: 0.0,
            bar_grab: None,
            bar_hot: false,
            marks: find::Marks::default(),
        }));

        let events = cx.spawn(async move |this, cx| {
            while let Ok(first) = events_rx.recv_async().await {
                let mut batch = vec![first];
                batch.extend(events_rx.try_iter());
                if this
                    .update(cx, |view, cx| view.apply_events(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        // Free the GPU atlas entries of whatever tiles are left.
        cx.on_release(|this, cx| {
            for image in this.store.borrow_mut().all_images() {
                cx.drop_image(image, None);
            }
        })
        .detach();

        let mut placeholder = placeholder.trim().to_string();
        if placeholder.is_empty() {
            placeholder = "Rendering HTML…".to_string();
        } else if placeholder.chars().count() > PLACEHOLDER_CHARS {
            placeholder = placeholder.chars().take(PLACEHOLDER_CHARS).collect::<String>() + "…";
        }
        let zoom = opts.zoom.clamp(0.5, 3.0);
        let m = opts.palette.mute;
        let placeholder_color: Hsla = gpui::rgb(u32::from_be_bytes([0, m[0], m[1], m[2]])).into();
        // The bar sits on the email, so it takes the colors of the email's
        // background (light paper for original colors in the dark theme).
        let bar_theme = FilamentTheme::from_mode(if opts.palette.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        });
        let bar_colors = (bar_theme.line2.opacity(0.65), bar_theme.ink.opacity(0.85));

        Self {
            id,
            tx,
            worker_load,
            cancel,
            store,
            placeholder: placeholder.into(),
            placeholder_color,
            bar_colors,
            zoom,
            cursor_style: CursorStyle::Arrow,
            dragging: false,
            selected_text: None,
            quoted_history: false,
            _events: events,
        }
    }

    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let zoom = zoom.clamp(0.5, 3.0);
        if (self.zoom - zoom).abs() > 0.001 {
            self.zoom = zoom;
            self.store.borrow_mut().sent_viewport = None;
            cx.notify();
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.selected_text.clone()
    }

    /// Whether the email has quoted history that its [`QuoteMode`] hides or shows.
    pub fn has_quoted_history(&self) -> bool {
        self.quoted_history
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selected_text = None;
        let _ = self.tx.send(Cmd::ClearSelection { id: self.id });
        cx.notify();
    }

    /// Marks what `search` finds in the email (nothing for `None`), match
    /// `current` stronger than the rest. Cheap when nothing changed.
    pub fn set_find_marks(
        &mut self,
        search: Option<&HtmlSearch>,
        current: Option<usize>,
        colors: MarkColors,
        cx: &mut Context<Self>,
    ) {
        let mut store = self.store.borrow_mut();
        let id = search.map(|s| s.id);
        let mut changed = false;
        if store.marks.sent != id {
            store.marks.sent = id;
            store.marks.found = None;
            let _ = self.tx.send(Cmd::Find {
                id: self.id,
                search: search.cloned(),
            });
            changed = true;
        }
        if store.marks.current != current || store.marks.colors != colors {
            store.marks.current = current;
            store.marks.colors = colors;
            changed = true;
        }
        drop(store);
        if changed {
            cx.notify();
        }
    }

    /// How many matches search `id` found, and how many of them are in the
    /// email's quoted history, once its results are in.
    pub fn find_count(&self, id: u64) -> Option<(usize, usize)> {
        let store = self.store.borrow();
        store.marks.found(id).map(|f| (f.rects.len(), f.quoted))
    }

    /// Where match `index` was drawn in the last frame, in window coordinates.
    pub fn find_match_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        let store = self.store.borrow();
        if store.bounds.size.width <= px(0.0) {
            return None;
        }
        let origin = point(
            store.bounds.origin.x - px(store.scroll_x),
            store.bounds.origin.y,
        );
        find::match_rects_px(&store, index)?
            .into_iter()
            .map(|b| b + origin)
            .reduce(|a, b| a.union(&b))
    }

    /// Scrolls an email wider than the pane sideways so match `index` shows.
    pub fn reveal_find_match(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut store = self.store.borrow_mut();
        let Some(first) = find::match_rects_px(&store, index).and_then(|r| r.first().copied())
        else {
            return;
        };
        let (left, right) = (f32::from(first.left()), f32::from(first.right()));
        let (x, width) = (store.scroll_x, f32::from(store.bounds.size.width));
        let margin = 24.0;
        let to = if left < x {
            left - margin
        } else if right > x + width {
            right - width + margin
        } else {
            return;
        };
        if store.set_scroll_x(to) {
            cx.notify();
        }
    }

    /// Whether the view is currently displayed. Inactive views keep only
    /// their last visible tiles so switching back is instant.
    pub fn set_active(&mut self, active: bool) {
        let _ = self.tx.send(Cmd::SetActive { id: self.id, active });
    }

    fn apply_events(&mut self, batch: Vec<ViewEvent>, cx: &mut Context<Self>) {
        let mut drops: Vec<Arc<RenderImage>> = Vec::new();
        let mut emits: Vec<HtmlViewEvent> = Vec::new();
        let mut clipboard: Option<String> = None;
        {
            let mut store = self.store.borrow_mut();
            for ev in batch {
                match ev {
                    ViewEvent::Layout { key, content_h } => {
                        if store.key != Some(key) {
                            drops.extend(store.stale.drain(..).map(|t| t.image));
                            let current = std::mem::take(&mut store.tiles);
                            store.stale = current.into_values().collect();
                            store.key = Some(key);
                        }
                        store.content_h = Some(content_h);
                        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut store.stale)
                            .into_iter()
                            .partition(|t| t.y_css < content_h);
                        store.stale = keep;
                        drops.extend(gone.into_iter().map(|t| t.image));
                    }
                    ViewEvent::Tile(tile) => {
                        if store.key != Some(tile.key) {
                            drops.push(tile.image);
                            continue;
                        }
                        let (y, h) = (tile.y_css, tile.h_css);
                        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut store.stale)
                            .into_iter()
                            .partition(|t| !overlaps(t, y, h));
                        store.stale = keep;
                        drops.extend(gone.into_iter().map(|t| t.image));
                        if let Some(old) = store.tiles.insert(tile.index, tile) {
                            drops.push(old.image);
                        }
                        if timing_enabled() && !store.first_tile_logged {
                            store.first_tile_logged = true;
                            eprintln!(
                                "[html {}] first tile on UI {:.1} ms after view creation",
                                self.id,
                                store.created.elapsed().as_secs_f64() * 1000.0
                            );
                        }
                    }
                    ViewEvent::Evict(indices) => {
                        for index in indices {
                            if let Some(old) = store.tiles.remove(&index) {
                                drops.push(old.image);
                            }
                        }
                    }
                    ViewEvent::Cursor(cursor) => self.cursor_style = cursor,
                    ViewEvent::Selection(text) => self.selected_text = text,
                    ViewEvent::OpenLink(url) => emits.push(HtmlViewEvent::OpenLink(url)),
                    ViewEvent::Hover(url) => emits.push(HtmlViewEvent::Hover(url)),
                    ViewEvent::ContextMenu {
                        position,
                        link,
                        selection,
                    } => emits.push(HtmlViewEvent::ContextMenu {
                        position,
                        link,
                        selection,
                    }),
                    ViewEvent::Clipboard(text) => clipboard = Some(text),
                    ViewEvent::QuotedHistory => self.quoted_history = true,
                    ViewEvent::FindResults { search, key, found } => {
                        if store.marks.sent == Some(search) {
                            store.marks.found = Some((key, found));
                            emits.push(HtmlViewEvent::FindResults);
                        }
                    }
                }
            }
        }
        for image in drops {
            cx.drop_image(image, None);
        }
        if let Some(text) = clipboard.filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        for ev in emits {
            cx.emit(ev);
        }
        cx.notify();
    }

    /// `pos` relative to the document's top-left, in logical px.
    fn local_pos(&self, pos: Point<Pixels>) -> (f32, f32) {
        let store = self.store.borrow();
        let origin = store.bounds.origin;
        (
            f32::from(pos.x - origin.x) + store.scroll_x,
            f32::from(pos.y - origin.y),
        )
    }

    fn send_pointer(
        &self,
        kind: PointerKind,
        pos: Point<Pixels>,
        button: MouseEventButton,
        buttons: MouseEventButtons,
        mods: Modifiers,
    ) {
        let (x, y) = self.local_pos(pos);
        let _ = self.tx.send(Cmd::Pointer {
            id: self.id,
            input: PointerInput {
                kind,
                x,
                y,
                screen: (f32::from(pos.x), f32::from(pos.y)),
                button,
                buttons,
                mods: to_kb_mods(mods),
            },
        });
    }
}

impl Drop for BlitzHtmlView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.tx.send(Cmd::Drop { id: self.id });
        self.worker_load.fetch_sub(1, Ordering::AcqRel);
    }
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

/// Snap a logical coordinate to the device pixel grid so 1:1 tiles stay sharp.
fn snap(v: Pixels, scale: f32) -> Pixels {
    px((f32::from(v) * scale).round() / scale)
}

/// The sideways scrollbar painted this frame.
struct SideBar {
    track: Bounds<Pixels>,
    thumb: Bounds<Pixels>,
    hitbox: Hitbox,
}

/// Track and thumb of the sideways scrollbar, in window coordinates, or `None`
/// when nothing scrolls sideways. The bar runs along the bottom of the part
/// of the view on screen (`mask`), so it stays in sight on a tall email.
fn side_bar(
    bounds: Bounds<Pixels>,
    mask: Bounds<Pixels>,
    max_scroll: f32,
    scroll_x: f32,
) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
    let thickness = px(SCROLLBAR_SIZE);
    let top = bounds.top().max(mask.top());
    let bottom = bounds.bottom().min(mask.bottom());
    if bottom - top < thickness * 3.0 {
        return None;
    }
    let (thumb_len, thumb_origin) =
        thumb_metrics(bounds.size.width, px(max_scroll), px(-scroll_x))?;
    let track = Bounds {
        origin: point(bounds.left(), bottom - thickness),
        size: size(bounds.size.width, thickness),
    };
    let inset = px(1.0);
    let thumb = Bounds {
        origin: point(track.left() + thumb_origin, track.top() + inset),
        size: size(thumb_len, thickness - inset * 2.0),
    };
    Some((track, thumb))
}

/// Paints the sideways scrollbar's thumb and lets the pointer drag it, or
/// click the track to jump there.
fn paint_side_bar(
    bar: SideBar,
    store: &Rc<RefCell<TileStore>>,
    (color, hot_color): (Hsla, Hsla),
    window: &mut Window,
) {
    let hot = {
        let mut store = store.borrow_mut();
        store.bar_hot = store.bar_grab.is_some() || bar.thumb.contains(&window.mouse_position());
        store.bar_hot
    };
    window.paint_quad(gpui::fill(bar.thumb, if hot { hot_color } else { color }));

    let view = window.current_view();
    let SideBar {
        track,
        thumb,
        hitbox,
    } = bar;
    let (track_len, thumb_len) = (track.size.width, thumb.size.width);
    // The sideways scroll for a thumb `origin` px along the track.
    let scroll_for = move |store: &TileStore, origin: Pixels| {
        -f32::from(offset_for_thumb_origin(
            track_len,
            px(store.max_scroll_x()),
            thumb_len,
            origin,
        ))
    };

    let down = store.clone();
    window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || ev.button != MouseButton::Left
            || !hitbox.is_hovered(window)
        {
            return;
        }
        let (origin, grab) = thumb_drag_origin(
            track.left(),
            thumb.left(),
            thumb_len,
            track_len,
            ev.position.x,
            thumb.contains(&ev.position),
            false,
        );
        let mut store = down.borrow_mut();
        let x = scroll_for(&store, origin);
        store.set_scroll_x(x);
        store.bar_grab = Some(grab);
        cx.stop_propagation();
        cx.notify(view);
    });

    let drag = store.clone();
    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        let mut store = drag.borrow_mut();
        match store.bar_grab {
            Some(_) if ev.pressed_button != Some(MouseButton::Left) => {
                // Released where this view didn't see it.
                store.bar_grab = None;
                cx.notify(view);
            }
            Some(grab) => {
                let travel = (track_len - thumb_len).max(px(0.0));
                let origin = (ev.position.x - track.left() - grab)
                    .max(px(0.0))
                    .min(travel);
                let x = scroll_for(&store, origin);
                if store.set_scroll_x(x) {
                    cx.notify(view);
                }
                // A thumb drag, not a text selection in the email.
                cx.stop_propagation();
            }
            None => {
                if thumb.contains(&ev.position) != store.bar_hot {
                    cx.notify(view);
                }
            }
        }
    });

    let up = store.clone();
    window.on_mouse_event(move |ev: &MouseUpEvent, phase, _window, cx| {
        if phase == DispatchPhase::Capture
            && ev.button == MouseButton::Left
            && up.borrow_mut().bar_grab.take().is_some()
        {
            cx.stop_propagation();
            cx.notify(view);
        }
    });
}

impl Render for BlitzHtmlView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (has_tiles, content_h) = {
            let store = self.store.borrow();
            (store.has_tiles(), store.content_h)
        };
        let prepaint_store = self.store.clone();
        let paint_store = self.store.clone();

        let view_zoom = self.zoom;
        let bar_colors = self.bar_colors;
        let surface = canvas(
            move |bounds, window, _cx| {
                let mut store = prepaint_store.borrow_mut();
                store.bounds = bounds;
                let mask = window.content_mask().bounds;
                let top = f32::from(mask.top() - bounds.top());
                let mut bottom = f32::from(mask.bottom() - bounds.top());
                if store.has_tiles()
                    && let Some(h) = store.content_h
                {
                    bottom = bottom.min(h);
                }
                let visible = (bottom > top.max(0.0)).then_some((top.max(0.0), bottom));
                store.send_viewport(
                    f32::from(bounds.size.width),
                    window.scale_factor(),
                    view_zoom,
                    visible,
                );
                // Keep the sideways scroll in range as the pane or the layout changes.
                let x = store.scroll_x;
                store.set_scroll_x(x);
                side_bar(bounds, mask, store.max_scroll_x(), store.scroll_x).map(
                    |(track, thumb)| SideBar {
                        track,
                        thumb,
                        hitbox: window.insert_hitbox(track, HitboxBehavior::BlockMouseExceptScroll),
                    },
                )
            },
            move |bounds, bar, window, _cx| {
                let store = paint_store.borrow();
                let scale = window.scale_factor();
                let ox = snap(bounds.origin.x - px(store.scroll_x), scale);
                let oy = snap(bounds.origin.y, scale);
                let mask = window.content_mask().bounds;
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for tile in store.stale.iter().chain(store.tiles.values()) {
                        let tile_bounds = Bounds {
                            origin: point(ox, oy + px(tile.y_css)),
                            size: size(px(tile.w_css), px(tile.h_css)),
                        };
                        if !tile_bounds.intersects(&mask) {
                            continue;
                        }
                        let _ = window.paint_image(
                            tile_bounds,
                            Corners::default(),
                            tile.image.clone(),
                            0,
                            false,
                        );
                    }
                    find::paint_marks(&store, point(ox, oy), window);
                });
                drop(store);
                if let Some(bar) = bar {
                    paint_side_bar(bar, &paint_store, bar_colors, window);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut root = div()
            .relative()
            .w_full()
            .min_w_0()
            .cursor(self.cursor_style)
            .id(("html-view", self.id as usize))
            .on_hover({
                let view = cx.entity().downgrade();
                move |hovered: &bool, _w, cx| {
                    if !*hovered {
                        let _ = view.update(cx, |_, cx| cx.emit(HtmlViewEvent::Hover(None)));
                    }
                }
            })
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, window, cx| {
                let delta = ev.delta.pixel_delta(window.line_height());
                let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                // Mostly vertical motion scrolls the conversation as before.
                if dx.abs() <= dy.abs() {
                    return;
                }
                let mut store = this.store.borrow_mut();
                if store.max_scroll_x() <= 0.0 {
                    return;
                }
                // Mostly sideways motion pans an email wider than the pane, and
                // the conversation doesn't turn it into vertical scrolling.
                cx.stop_propagation();
                let x = store.scroll_x - dx;
                if store.set_scroll_x(x) {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _w, _cx| {
                    this.dragging = true;
                    this.send_pointer(
                        PointerKind::Down,
                        ev.position,
                        map_mouse_button(ev.button),
                        MouseEventButtons::Primary,
                        ev.modifiers,
                    );
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _w, cx| {
                    cx.stop_propagation();
                    let (x, y) = this.local_pos(ev.position);
                    let _ = this.tx.send(Cmd::ContextMenu {
                        id: this.id,
                        x,
                        y,
                        position: ev.position,
                    });
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, _cx| {
                let buttons = if ev.pressed_button == Some(MouseButton::Left) {
                    MouseEventButtons::Primary
                } else {
                    if this.dragging {
                        // The button was released outside the view.
                        this.dragging = false;
                        this.send_pointer(
                            PointerKind::Up,
                            ev.position,
                            MouseEventButton::Main,
                            MouseEventButtons::None,
                            ev.modifiers,
                        );
                    }
                    MouseEventButtons::None
                };
                this.send_pointer(
                    PointerKind::Move,
                    ev.position,
                    MouseEventButton::Main,
                    buttons,
                    ev.modifiers,
                );
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _w, _cx| {
                    this.dragging = false;
                    this.send_pointer(
                        PointerKind::Up,
                        ev.position,
                        map_mouse_button(ev.button),
                        MouseEventButtons::None,
                        ev.modifiers,
                    );
                }),
            );

        root = match (has_tiles, content_h) {
            (true, Some(h)) => root.h(px(h)),
            _ => root.child(
                div()
                    .text_color(self.placeholder_color)
                    .text_size(px(14.0 * self.zoom))
                    .line_height(px(21.0 * self.zoom))
                    .child(self.placeholder.clone()),
            ),
        };
        root.child(surface)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_reading_pane() {
        let dark = HtmlPalette::from_theme(&FilamentTheme::dark());
        assert!(dark.dark);
        assert_eq!(dark.bg, [0x0a, 0x0a, 0x0b]);
        assert_eq!(dark.fg, [0xec, 0xeb, 0xe7]);
        assert_eq!(dark.link, [0xff, 0x5b, 0x37]);
        let light = HtmlPalette::from_theme(&FilamentTheme::light());
        assert!(!light.dark);
        assert_eq!(light.bg, [0xf3, 0xf2, 0xee]);
        assert_eq!(light.fg, [0x11, 0x11, 0x11]);
    }

    /// Parses and resolves `html` as the worker does, in the light theme.
    fn styled(html: &str) -> BaseDocument {
        use blitz_traits::shell::{ColorScheme, Viewport};
        let palette = HtmlPalette::from_theme(&FilamentTheme::light());
        let config = DocumentConfig {
            viewport: Some(Viewport::new(600, 400, 1.0, ColorScheme::Light)),
            ua_stylesheets: vec![
                UserAgentStylesheet::default_sheet(),
                email_ua_stylesheet(&palette),
            ],
            ..Default::default()
        };
        let mut doc = parse_email_html(html, config);
        doc.handle_messages();
        doc.resolve(0.0);
        doc
    }

    /// Whether the element with `id` is rendered, and its text color.
    fn shown_and_color(doc: &BaseDocument, id: &str) -> (bool, [u8; 4]) {
        use blitz_dom::{CopyStyleGetters as _, util::ToColorColor as _};
        let node = doc
            .get_element_by_id(id)
            .unwrap_or_else(|| panic!("no #{id}"));
        let style = doc
            .get_node(node)
            .unwrap()
            .primary_styles()
            .expect("styled");
        let color = style.clone_color().as_color_color().components;
        let color = color.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
        (!style.get_box().display.is_none(), color)
    }

    #[test]
    fn xhtml_doctype_is_parsed_as_html() {
        // An XHTML doctype on the first line and no xmlns, as in some templates.
        // Blitz's own sniffing parses this as XML, where none of the elements are
        // HTML: the head shows and the stylesheet is printed as text.
        let html = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">

<!doctype html>
<html lang="en">
<head id="head">
<meta charset="UTF-8">
<title>Sale</title>
<style type="text/css">
  p { color: #ff0000; }
</style>
</head>
<body><p id="p">Black Friday</p></body>
</html>"#;
        let doc = styled(html);
        let root = doc.root_element().element_data().unwrap();
        assert_eq!(root.name.ns, blitz_dom::ns!(html));
        assert!(!shown_and_color(&doc, "head").0, "head should be hidden");
        assert_eq!(shown_and_color(&doc, "p"), (true, [255, 0, 0, 255]));
    }

    #[test]
    fn ua_css_has_no_frame_and_theme_colors() {
        let css = email_ua_css(&HtmlPalette::from_theme(&FilamentTheme::dark()));
        assert!(!css.contains("12px"));
        assert!(css.contains("background-color: #0a0a0b"));
        assert!(css.contains("color: #ecebe7"));
        assert!(css.contains("a { color: #ff5b37; }"));
        assert_eq!(css.matches("padding: 0;").count(), 2);
    }
}
