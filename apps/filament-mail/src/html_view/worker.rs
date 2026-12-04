//! Document workers: Blitz documents live (and are created) on a small pool of
//! render threads, never on the UI thread.
//!
//! Each view is pinned to one worker for its whole life (Blitz documents are
//! not `Send`). The UI sends [`Cmd`]s (width/scale/visible range, pointer
//! input, ...) and receives [`ViewEvent`]s (content height, rendered tiles,
//! cursor, selection, links). Workers block on their command channel; network
//! completions wake them explicitly, so nothing polls.

use super::{
    HtmlRenderOptions, QuoteMode, email_ua_stylesheet,
    find::{self, Found, HtmlSearch, QuoteText},
    net::{DocNet, EmailNetProvider},
    quotes,
    tiles::{
        LayoutKey, TILE_PX, TileGeom, expand_range, tile_count, tile_geom, tile_intersects,
        tiles_for_range, total_px,
    },
};
use crate::html_dark;
use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use atomic_refcell::AtomicRefCell;
use blitz_dom::{
    BaseDocument, Document, DocumentConfig, FontContext, UserAgentStylesheet, local_name,
};
use blitz_traits::{
    events::{
        BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, Point as BlitzPoint,
        PointerCoords, PointerDetails, UiEvent,
    },
    navigation::{NavigationOptions, NavigationProvider},
    net::Url,
    shell::{ClipboardError, ColorScheme, ShellProvider, Viewport},
};
use fontique::{Blob, Collection, CollectionOptions, SourceCache};
use gpui::{CursorStyle, Pixels, Point, RenderImage};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

pub type ViewId = u64;

/// Resource-triggered relayouts happen at most this often.
const RESOURCE_COALESCE: Duration = Duration::from_millis(200);
/// Selection / interaction repaints happen at most this often (~frame rate).
const PAINT_THROTTLE: Duration = Duration::from_millis(16);
/// The first layout waits up to this long for data:/cid: images so they don't
/// cause an immediate second layout.
const FIRST_LAYOUT_WAIT: Duration = Duration::from_millis(120);
/// Minimum layout viewport height (matches the old probe height, so
/// `height: 100%` emails get a sensible minimum).
const MIN_VIEWPORT_H: f32 = 480.0;
const MIN_CONTENT_H: f32 = 16.0;
/// Extra CSS px around the pointer that a selection change may repaint.
const SELECTION_SLOP: f32 = 48.0;
/// Tiles kept around the visible range of an active view, in screens.
const KEEP_SCREENS: f32 = 3.0;
/// Tiles pre-rendered around the visible range, in screens.
const MARGIN_SCREENS: f32 = 1.0;
/// Smallest fit for an email wider than the pane: much smaller text is
/// unreadable, so what still overflows scrolls sideways instead.
const MIN_FIT: f32 = 0.4;
/// Overflow, in CSS px, that still counts as fitting.
const FIT_SLOP: f32 = 0.5;
/// Widest tiles for content that scrolls sideways, in pane widths.
const MAX_RASTER_PANES: u32 = 4;

pub struct CreateArgs {
    pub id: ViewId,
    pub html: String,
    pub opts: HtmlRenderOptions,
    pub message_id: String,
    pub events: flume::Sender<ViewEvent>,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind {
    Down,
    Move,
    Up,
}

#[derive(Debug, Clone, Copy)]
pub struct PointerInput {
    pub kind: PointerKind,
    /// Position relative to the document's top-left, in CSS px.
    pub x: f32,
    pub y: f32,
    pub screen: (f32, f32),
    pub button: MouseEventButton,
    pub buttons: MouseEventButtons,
    pub mods: keyboard_types::Modifiers,
}

pub enum Cmd {
    Create(Box<CreateArgs>),
    Viewport {
        id: ViewId,
        width: f32,
        scale: f32,
        zoom: f32,
        visible: Option<(f32, f32)>,
    },
    Pointer {
        id: ViewId,
        input: PointerInput,
    },
    ContextMenu {
        id: ViewId,
        x: f32,
        y: f32,
        position: Point<Pixels>,
    },
    ClearSelection {
        id: ViewId,
    },
    /// Search the text for this (`None`: stop); results come back as
    /// [`ViewEvent::FindResults`], again whenever the layout moves them.
    Find {
        id: ViewId,
        search: Option<HtmlSearch>,
    },
    SetActive {
        id: ViewId,
        active: bool,
    },
    Wake {
        id: ViewId,
    },
    Drop {
        id: ViewId,
    },
}

pub struct TileImage {
    pub key: LayoutKey,
    pub index: u32,
    pub y_css: f32,
    pub w_css: f32,
    pub h_css: f32,
    pub image: Arc<RenderImage>,
}

pub enum ViewEvent {
    /// New layout: tiles of a different key are stale; content height changed.
    Layout { key: LayoutKey, content_h: f32 },
    Tile(TileImage),
    Evict(Vec<u32>),
    Cursor(CursorStyle),
    Selection(Option<String>),
    /// The link under the pointer changed (`None`: no link).
    Hover(Option<String>),
    OpenLink(String),
    ContextMenu {
        position: Point<Pixels>,
        link: Option<String>,
        selection: Option<String>,
    },
    Clipboard(String),
    /// The email has trailing quoted history; with [`QuoteMode::Hide`] it was
    /// left out. Sent once, before the first layout.
    QuotedHistory,
    /// What search `search` found, measured in layout `key`.
    FindResults {
        search: u64,
        key: LayoutKey,
        found: Found,
    },
}

// ---------------------------------------------------------------------------
// Pool
// ---------------------------------------------------------------------------

struct Worker {
    tx: flume::Sender<Cmd>,
    load: Arc<AtomicUsize>,
}

fn workers() -> &'static [Worker] {
    static POOL: OnceLock<Vec<Worker>> = OnceLock::new();
    POOL.get_or_init(|| {
        let n = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(1, 3))
            .unwrap_or(2);
        (0..n)
            .map(|i| {
                let (tx, rx) = flume::unbounded::<Cmd>();
                let wake_tx = tx.clone();
                let _ = std::thread::Builder::new()
                    .name(format!("html-render-{i}"))
                    .spawn(move || worker_main(rx, wake_tx));
                Worker {
                    tx,
                    load: Arc::new(AtomicUsize::new(0)),
                }
            })
            .collect()
    })
}

/// Pick the least-loaded worker. The returned counter must be decremented
/// when the view goes away.
pub fn assign() -> (flume::Sender<Cmd>, Arc<AtomicUsize>) {
    let pool = workers();
    let w = pool
        .iter()
        .min_by_key(|w| w.load.load(Ordering::Acquire))
        .expect("render pool is never empty");
    w.load.fetch_add(1, Ordering::AcqRel);
    (w.tx.clone(), w.load.clone())
}

/// Starts the render threads and loads their fonts ahead of the first email.
pub fn prewarm() {
    workers();
}

fn worker_main(rx: flume::Receiver<Cmd>, self_tx: flume::Sender<Cmd>) {
    // Font setup is the bulk of a first document's cost; pay it before one exists.
    drop(document_fonts());
    let mut docs: HashMap<ViewId, DocSlot> = HashMap::new();
    loop {
        let deadline = docs.values().filter_map(DocSlot::deadline).min();
        let first = match deadline {
            Some(d) => match rx.recv_deadline(d) {
                Ok(cmd) => Some(cmd),
                Err(flume::RecvTimeoutError::Timeout) => None,
                Err(flume::RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => return,
            },
        };
        if let Some(cmd) = first {
            handle_cmd(&mut docs, cmd, &self_tx);
        }
        while let Ok(cmd) = rx.try_recv() {
            handle_cmd(&mut docs, cmd, &self_tx);
        }
        docs.retain(|_, d| !d.net.cancelled());

        // Do work in small units (one layout or one tile) and go back to the
        // channel as soon as anything new arrives, so scrolling/resizing always
        // works with the latest viewport.
        'work: loop {
            let now = Instant::now();
            for allow_margin in [false, true] {
                if docs.values_mut().any(|d| d.step(now, allow_margin)) {
                    if !rx.is_empty() {
                        break 'work;
                    }
                    continue 'work;
                }
            }
            break;
        }
    }
}

fn handle_cmd(docs: &mut HashMap<ViewId, DocSlot>, cmd: Cmd, self_tx: &flume::Sender<Cmd>) {
    let now = Instant::now();
    match cmd {
        Cmd::Create(args) => {
            let id = args.id;
            if args.cancel.load(Ordering::Acquire) {
                return;
            }
            docs.insert(id, DocSlot::new(*args, self_tx.clone()));
        }
        Cmd::Viewport {
            id,
            width,
            scale,
            zoom,
            visible,
        } => {
            if let Some(d) = docs.get_mut(&id) {
                d.want = Some((width.max(1.0), scale.max(0.1), zoom.clamp(0.5, 3.0)));
                if visible.is_some() {
                    d.last_visible = visible;
                }
                d.visible = visible;
            }
        }
        Cmd::Pointer { id, input } => {
            if let Some(d) = docs.get_mut(&id) {
                d.pointer(input, now);
            }
        }
        Cmd::ContextMenu { id, x, y, position } => {
            if let Some(d) = docs.get_mut(&id) {
                d.context_menu(x, y, position);
            }
        }
        Cmd::ClearSelection { id } => {
            if let Some(d) = docs.get_mut(&id) {
                d.clear_selection(now);
            }
        }
        Cmd::Find { id, search } => {
            if let Some(d) = docs.get_mut(&id) {
                d.set_search(search);
            }
        }
        Cmd::SetActive { id, active } => {
            if let Some(d) = docs.get_mut(&id) {
                d.active = active;
                if !active {
                    // Converted-image caches can be large; rebuild on demand.
                    d.renderer = None;
                    d.evict();
                }
            }
        }
        Cmd::Wake { id } => {
            if let Some(d) = docs.get_mut(&id) {
                d.on_wake(now);
            }
        }
        Cmd::Drop { id } => {
            docs.remove(&id);
        }
    }
}

/// A copy of this render thread's system font collection, for one document.
///
/// Left to itself, Blitz builds a new collection for every document: it loads a
/// fresh fontconfig configuration, builds its font list and family-name map, and
/// starts with empty font file and fallback caches, for every email opened. Here
/// that happens once per render thread. Copies share the system font list and
/// the loaded font files; fonts an email registers (`@font-face`) stay in its
/// own copy.
pub(super) fn document_fonts() -> FontContext {
    thread_local! {
        static FONTS: FontContext = {
            let mut collection = Collection::new(CollectionOptions {
                shared: false,
                system_fonts: true,
            });
            collection.register_fonts(Blob::new(Arc::new(blitz_dom::BULLET_FONT)), None);
            for bytes in filament_ui::BUNDLED_FONTS {
                collection.register_fonts(Blob::new(Arc::new(*bytes)), None);
            }
            FontContext {
                source_cache: SourceCache::new_shared(),
                collection,
            }
        };
    }
    FONTS.with(FontContext::clone)
}

// ---------------------------------------------------------------------------
// Providers
// ---------------------------------------------------------------------------

struct EmailShellProvider {
    events: flume::Sender<ViewEvent>,
}

impl ShellProvider for EmailShellProvider {
    // Redraws are driven by the worker itself (and by explicit wakes from the
    // net provider), so Blitz's redraw requests carry no information here.
    fn request_redraw(&self) {}

    fn set_clipboard_text(&self, text: String) -> Result<(), ClipboardError> {
        let _ = self.events.send(ViewEvent::Clipboard(text));
        Ok(())
    }
}

struct EmailNavProvider {
    events: flume::Sender<ViewEvent>,
}

impl NavigationProvider for EmailNavProvider {
    fn navigate_to(&self, options: NavigationOptions) {
        let _ = self
            .events
            .send(ViewEvent::OpenLink(options.url.as_str().to_string()));
    }
}

// ---------------------------------------------------------------------------
// Per-document state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Damage {
    None,
    Range(f32, f32),
    Full,
}

impl Damage {
    fn union(self, other: Damage) -> Damage {
        match (self, other) {
            (Damage::Full, _) | (_, Damage::Full) => Damage::Full,
            (Damage::None, d) | (d, Damage::None) => d,
            (Damage::Range(a0, a1), Damage::Range(b0, b1)) => Damage::Range(a0.min(b0), a1.max(b1)),
        }
    }
}

struct DocSlot {
    doc: BaseDocument,
    events: flume::Sender<ViewEvent>,
    net: Arc<DocNet>,
    opts: HtmlRenderOptions,
    /// Dark adaptation still to run (once, after the first resolve), with how
    /// the email handles dark mode itself.
    adapt_pending: Option<html_dark::DarkSupport>,
    created: Instant,
    active: bool,

    want: Option<(f32, f32, f32)>,
    visible: Option<(f32, f32)>,
    last_visible: Option<(f32, f32)>,

    key: Option<LayoutKey>,
    viewport_h: f32,
    content_h: f32,

    seen_arrivals: u64,
    resource_due: Option<Instant>,
    last_resource_pass: Instant,
    damage: Damage,
    paint_due: Option<Instant>,
    last_paint_pass: Instant,

    /// Bumped whenever rendering may have changed; a tile is current iff its
    /// entry in `sent` equals this.
    paint_gen: u64,
    /// Tiles the UI currently holds for `key`, with the generation they show.
    sent: BTreeMap<u32, u64>,
    renderer: Option<(u32, VelloCpuImageRenderer)>,

    pointers: Arc<AtomicRefCell<Vec<BlitzPointerEvent>>>,
    sel_anchor: Option<f32>,
    sel_extent: Option<(f32, f32)>,
    cursor: CursorStyle,
    last_selection: Option<String>,
    last_hover: Option<String>,
    timing: bool,

    /// Find: what to look for, the email's quoted history, and the results last
    /// sent (so a relayout that moves nothing sends nothing).
    search: Option<HtmlSearch>,
    quote: QuoteText,
    found_sent: Option<(u64, LayoutKey, Found)>,
}

impl DocSlot {
    fn new(args: CreateArgs, self_tx: flume::Sender<Cmd>) -> Self {
        let started = Instant::now();
        let id = args.id;
        let wake: Box<dyn Fn() + Send + Sync> = Box::new(move || {
            let _ = self_tx.send(Cmd::Wake { id });
        });
        let net = Arc::new(DocNet::new(args.cancel.clone(), wake));
        let net_provider = Arc::new(EmailNetProvider {
            ctx: net.clone(),
            allow_remote: args.opts.allow_remote_images,
            cid_message_id: args.opts.load_cid_parts.then(|| args.message_id.clone()),
        });
        let scheme = color_scheme(&args.opts);
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, MIN_VIEWPORT_H as u32, 1.0, scheme)),
            ua_stylesheets: vec![
                UserAgentStylesheet::default_sheet(),
                email_ua_stylesheet(&args.opts.palette),
            ],
            net_provider: Some(net_provider),
            navigation_provider: Some(Arc::new(EmailNavProvider {
                events: args.events.clone(),
            })),
            shell_provider: Some(Arc::new(EmailShellProvider {
                events: args.events.clone(),
            })),
            font_ctx: Some(document_fonts()),
            ..Default::default()
        };
        let adapt_pending = args
            .opts
            .adapt_dark
            .then(|| html_dark::dark_support(&args.html));
        let mut doc = super::parse_email_html(&args.html, config);
        let quote = match args.opts.quotes {
            QuoteMode::Off => None,
            QuoteMode::Hide => quotes::hide_quoted_history(&mut doc).map(QuoteText::Hidden),
            QuoteMode::Show => quotes::quoted_history(&doc)
                .map(|roots| QuoteText::Shown(roots.into_iter().collect())),
        };
        if quote.is_some() {
            let _ = args.events.send(ViewEvent::QuotedHistory);
        }
        let timing = super::timing_enabled();
        if timing {
            eprintln!(
                "[html {id}] parsed {} KiB in {:.1} ms",
                args.html.len() / 1024,
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        let now = Instant::now();
        Self {
            doc,
            events: args.events,
            net,
            opts: args.opts,
            adapt_pending,
            created: started,
            active: true,
            want: None,
            visible: None,
            last_visible: None,
            key: None,
            viewport_h: MIN_VIEWPORT_H,
            content_h: MIN_CONTENT_H,
            seen_arrivals: 0,
            resource_due: None,
            last_resource_pass: now,
            damage: Damage::None,
            paint_due: None,
            last_paint_pass: now,
            paint_gen: 0,
            sent: BTreeMap::new(),
            renderer: None,
            pointers: Arc::new(AtomicRefCell::new(Vec::new())),
            sel_anchor: None,
            sel_extent: None,
            cursor: CursorStyle::Arrow,
            last_selection: None,
            last_hover: None,
            timing,
            search: None,
            quote: quote.unwrap_or(QuoteText::None),
            found_sent: None,
        }
    }

    fn send(&self, ev: ViewEvent) {
        let _ = self.events.send(ev);
    }

    fn deadline(&self) -> Option<Instant> {
        if self.key.is_none() {
            if self.want.is_some() && self.net.pending_local.load(Ordering::Acquire) > 0 {
                let d = self.created + FIRST_LAYOUT_WAIT;
                if d > Instant::now() {
                    return Some(d);
                }
            }
            return None;
        }
        [self.resource_due, self.paint_due].into_iter().flatten().min()
    }

    fn on_wake(&mut self, now: Instant) {
        if self.key.is_none() {
            // The first layout re-checks readiness on every loop iteration.
            return;
        }
        if self.net.arrivals.load(Ordering::Acquire) != self.seen_arrivals
            && self.resource_due.is_none()
        {
            self.resource_due = Some((self.last_resource_pass + RESOURCE_COALESCE).max(now));
        }
    }

    /// One unit of work. Returns true if anything was done.
    fn step(&mut self, now: Instant, allow_margin: bool) -> bool {
        if self.net.cancelled() {
            return false;
        }
        let Some((width, scale, zoom)) = self.want else {
            return false;
        };
        let want = LayoutKey::new(width, scale, zoom);
        if self.key.map(LayoutKey::requested) != Some(want) {
            if self.key.is_none() && !self.ready_for_first_layout(now) {
                return false;
            }
            self.layout(want, now);
            return true;
        }
        if let Some(due) = self.resource_due
            && now >= due
        {
            self.resource_pass(now);
            return true;
        }
        if let Some(due) = self.paint_due
            && now >= due
        {
            self.paint_pass(now);
            return true;
        }
        if self.active
            && let Some(index) = self.next_tile(allow_margin)
        {
            self.render_tile(index);
            return true;
        }
        if allow_margin {
            self.evict();
        }
        false
    }

    fn ready_for_first_layout(&mut self, now: Instant) -> bool {
        // Ingest finished loads so render-blocking stylesheets can clear.
        self.doc.handle_messages();
        if self.doc.has_pending_critical_resources() {
            return false;
        }
        self.net.pending_local.load(Ordering::Acquire) == 0
            || now >= self.created + FIRST_LAYOUT_WAIT
    }

    fn measure(&self) -> f32 {
        let root = self.doc.root_element();
        root.scroll_height()
            .max(root.final_layout().size.height)
            .max(MIN_CONTENT_H)
    }

    /// Width of the content in CSS px, overflow included.
    fn content_w(&self) -> f32 {
        let root = self.doc.root_element();
        root.scroll_width().max(root.final_layout().size.width)
    }

    /// Whether the current layout, at `key`, has no content past its width.
    fn fits(&self, key: LayoutKey) -> bool {
        self.content_w() <= key.layout_w() + FIT_SLOP
    }

    /// Lays out at `key`'s width, scale and zoom with a viewport `vh` CSS px tall.
    fn resolve_at(&mut self, key: LayoutKey, vh: f32) {
        let scale = key.scale();
        let zoom = key.zoom();
        let mut vp = Viewport::new(
            key.phys_w,
            (vh * scale * zoom).ceil().max(1.0) as u32,
            scale,
            color_scheme(&self.opts),
        );
        vp.set_zoom(zoom);
        self.doc.set_viewport(vp);
        self.doc.resolve(0.0);
    }

    /// Resolve with the viewport height converged on the content height (the
    /// way webmail sizes an email iframe), so `height: 100%` / `vh` content
    /// neither collapses nor clips.
    fn resolve_converged(&mut self, key: LayoutKey) -> f32 {
        let mut vh = self.viewport_h.max(MIN_VIEWPORT_H);
        let mut h = MIN_CONTENT_H;
        for _ in 0..3 {
            self.resolve_at(key, vh);
            h = self.measure();
            let target = h.max(MIN_VIEWPORT_H);
            if (target - vh).abs() <= 2.0 {
                break;
            }
            vh = target;
        }
        self.viewport_h = vh;
        h * key.zoom()
    }

    /// Lays the document out for `want` (the pane, the window's scale and the
    /// user's zoom) and returns the key it was laid out at.
    ///
    /// An email wider than the pane at 100% (a fixed 600-800 px newsletter or
    /// receipt on a phone or in a narrow pane) is laid out as wide as its
    /// content and shrunk to fit, as a phone browser shows a desktop page. The
    /// user's zoom applies on top of the fit, so zooming in enlarges a fitted
    /// email like any other; whatever then overflows scrolls sideways. An
    /// email that fits keeps a fit of 1 and lays out exactly as it would
    /// without this.
    fn layout_fitted(&mut self, want: LayoutKey) -> LayoutKey {
        let vh = self.viewport_h.max(MIN_VIEWPORT_H);
        self.resolve_at(want, vh);
        // The fit is measured at 100%.
        let mut fitted = LayoutKey {
            zoom_milli: 1000,
            ..want
        };
        // Zoomed in, an email that fits the zoomed pane fits it at 100% too.
        if !(want.zoom_milli >= 1000 && self.fits(want)) {
            if want.zoom_milli != 1000 {
                self.resolve_at(fitted, vh);
            }
            // The fit only ever shrinks, so this can't oscillate. Content as
            // wide as its layout (`width: 120%`) never fits: it keeps the
            // second fit and scrolls sideways.
            for _ in 0..2 {
                if self.fits(fitted) {
                    break;
                }
                let pane = fitted.requested().layout_w();
                let next = fitted.with_fit((pane / self.content_w()).max(MIN_FIT));
                if next.fit_milli >= fitted.fit_milli {
                    break;
                }
                fitted = next;
                self.resolve_at(fitted, vh);
            }
        }
        let key = LayoutKey {
            fit_milli: fitted.fit_milli,
            ..want
        };
        self.content_h = self.resolve_converged(key);
        key.with_raster_w(self.raster_w_for(key))
    }

    /// Tile width for the current layout at `key`: the pane's, or the
    /// content's (up to a limit) when it overflows the pane.
    fn raster_w_for(&self, key: LayoutKey) -> u32 {
        if self.fits(key) {
            return key.phys_w;
        }
        // `phys_w` is at most `u16::MAX`, the renderer's limit.
        let max = key
            .phys_w
            .saturating_mul(MAX_RASTER_PANES)
            .min(u16::MAX as u32);
        ((self.content_w() * key.zoom() * key.scale()).ceil() as u32).clamp(key.phys_w, max)
    }

    fn layout(&mut self, want: LayoutKey, now: Instant) {
        let started = Instant::now();
        let first = self.key.is_none();
        let arrivals = self.net.arrivals.load(Ordering::Acquire);
        let _ = self.net.take_arrived();
        // Sets `content_h`.
        let key = self.layout_fitted(want);
        if first && let Some(support) = self.adapt_pending.take() {
            let p = &self.opts.palette;
            let palette = html_dark::DarkPalette {
                bg: p.bg,
                fg: p.fg,
                link: p.link,
            };
            if html_dark::adapt_for_dark(&mut self.doc, &palette, support) {
                self.content_h = self.resolve_converged(key);
            }
        }
        self.seen_arrivals = arrivals;
        self.resource_due = None;
        self.last_resource_pass = now;
        if self.key != Some(key) {
            self.sent.clear();
            self.key = Some(key);
        }
        self.paint_gen += 1;
        self.damage = Damage::None;
        self.paint_due = None;
        self.send(ViewEvent::Layout {
            key,
            content_h: self.content_h,
        });
        self.run_search();
        if self.timing {
            eprintln!(
                "[html] layout {}x{:.0} css @{}x fit {} in {:.1} ms ({} since create)",
                key.phys_w as f32 / key.scale(),
                self.content_h,
                key.scale(),
                key.fit(),
                started.elapsed().as_secs_f64() * 1000.0,
                fmt_ms(self.created.elapsed()),
            );
        }
    }

    fn resource_pass(&mut self, now: Instant) {
        let Some(key) = self.key else { return };
        let started = Instant::now();
        self.resource_due = None;
        self.last_resource_pass = now;
        self.seen_arrivals = self.net.arrivals.load(Ordering::Acquire);
        let urls = self.net.take_arrived();
        let before = self.content_h;
        self.content_h = self.resolve_converged(key);
        if self.raster_w_for(key) != key.raster_w {
            // What loaded changed how wide the email is: fit it again.
            self.layout(key.requested(), now);
            return;
        }
        let damage = if (self.content_h - before).abs() > 0.5 {
            self.send(ViewEvent::Layout {
                key,
                content_h: self.content_h,
            });
            Damage::Full
        } else {
            self.image_damage(&urls)
        };
        self.apply_damage(damage);
        // What loaded may have moved text (an image's box, a web font).
        self.run_search();
        if self.timing {
            eprintln!(
                "[html] {} resource(s) applied in {:.1} ms, damage {damage:?}",
                urls.len(),
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    /// Damage for newly loaded resources when the content height didn't
    /// change: the union of the `<img>` boxes using them, or everything if any
    /// resource isn't a plain `<img>` (stylesheets, fonts, backgrounds).
    fn image_damage(&self, urls: &[String]) -> Damage {
        if urls.is_empty() {
            return Damage::Full;
        }
        let wanted: HashSet<&str> = urls.iter().map(String::as_str).collect();
        let mut matched: HashSet<&str> = HashSet::new();
        let mut damage = Damage::None;
        let base = self.doc.url();
        for id in self.doc.query_selector_all("img").unwrap_or_default() {
            let Some(node) = self.doc.get_node(id) else {
                continue;
            };
            let Some(src) = node.attr(local_name!("src")) else {
                continue;
            };
            let resolved = base.join(src.trim()).map(|u| u.to_string());
            let Some(hit) = wanted
                .iter()
                .copied()
                .find(|u| resolved.as_deref().is_ok_and(|r| r == *u) || *u == src)
            else {
                continue;
            };
            matched.insert(hit);
            let zoom = self.key.map_or(1.0, LayoutKey::zoom);
            if let Some(rect) = self.doc.get_client_bounding_rect(id) {
                damage = damage.union(Damage::Range(
                    rect.y as f32 * zoom - 1.0,
                    ((rect.y + rect.height) as f32 * zoom) + 1.0,
                ));
            }
        }
        if matched.len() < wanted.len() || damage == Damage::None {
            Damage::Full
        } else {
            damage
        }
    }

    fn paint_pass(&mut self, now: Instant) {
        let Some(key) = self.key else { return };
        self.paint_due = None;
        self.last_paint_pass = now;
        let before = self.content_h;
        // Interaction may have changed styles (hover, <details>, ...).
        self.content_h = self.resolve_converged(key);
        let damage = std::mem::replace(&mut self.damage, Damage::None);
        let damage = if (self.content_h - before).abs() > 0.5 {
            self.send(ViewEvent::Layout {
                key,
                content_h: self.content_h,
            });
            self.run_search();
            Damage::Full
        } else {
            damage
        };
        self.apply_damage(damage);
    }

    fn set_search(&mut self, search: Option<HtmlSearch>) {
        self.search = search;
        self.found_sent = None;
        self.run_search();
    }

    /// Searches the current layout and sends the results if they changed. Before
    /// the first layout there is nothing to measure; that layout runs it.
    fn run_search(&mut self) {
        let (Some(search), Some(key)) = (&self.search, self.key) else {
            return;
        };
        let started = Instant::now();
        let found = find::search(&self.doc, search, &self.quote);
        if self
            .found_sent
            .as_ref()
            .is_some_and(|(id, k, f)| *id == search.id && *k == key && *f == found)
        {
            return;
        }
        if self.timing {
            eprintln!(
                "[html] find: {} match(es) in {:.2} ms",
                found.rects.len(),
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
        self.found_sent = Some((search.id, key, found.clone()));
        self.send(ViewEvent::FindResults {
            search: search.id,
            key,
            found,
        });
    }

    fn apply_damage(&mut self, damage: Damage) {
        let Some(key) = self.key else { return };
        match damage {
            Damage::None => {}
            Damage::Full => self.paint_gen += 1,
            Damage::Range(top, bottom) => {
                let old = self.paint_gen;
                self.paint_gen += 1;
                let new = self.paint_gen;
                let scale = key.scale();
                let total = total_px(self.content_h, scale);
                for (index, generation) in self.sent.iter_mut() {
                    let untouched = tile_geom(*index, total)
                        .is_some_and(|g| !tile_intersects(g, scale, top, bottom));
                    if *generation == old && untouched {
                        *generation = new;
                    }
                }
            }
        }
    }

    fn schedule_paint(&mut self, damage: Damage, now: Instant) {
        self.damage = self.damage.union(damage);
        if self.paint_due.is_none() {
            self.paint_due = Some((self.last_paint_pass + PAINT_THROTTLE).max(now));
        }
    }

    fn visible_clamped(&self) -> Option<(f32, f32)> {
        let (top, bottom) = self.visible?;
        let top = top.max(0.0);
        let bottom = bottom.min(self.content_h);
        (bottom > top).then_some((top, bottom))
    }

    fn next_tile(&self, allow_margin: bool) -> Option<u32> {
        let key = self.key?;
        let scale = key.scale();
        let total = total_px(self.content_h, scale);
        let visible = self.visible_clamped()?;
        let range = if allow_margin {
            expand_range(visible, MARGIN_SCREENS, self.content_h)
        } else {
            visible
        };
        let (first, last) = tiles_for_range(range.0, range.1, scale, total)?;
        let stale = |i: &u32| self.sent.get(i) != Some(&self.paint_gen);
        if !allow_margin {
            // On screen: top down, the order the email is read in.
            return (first..=last).find(stale);
        }
        let center = (visible.0 + visible.1) * 0.5 * scale / TILE_PX as f32;
        (first..=last).filter(stale).min_by(|a, b| {
            let da = (*a as f32 + 0.5 - center).abs();
            let db = (*b as f32 + 0.5 - center).abs();
            da.total_cmp(&db)
        })
    }

    fn render_tile(&mut self, index: u32) {
        let Some(key) = self.key else { return };
        let scale = key.scale();
        let total = total_px(self.content_h, scale);
        let Some(geom) = tile_geom(index, total) else {
            return;
        };
        let started = Instant::now();
        let image = self.raster(key, geom);
        self.sent.insert(index, self.paint_gen);
        if let Some(image) = image {
            self.send(ViewEvent::Tile(TileImage {
                key,
                index,
                y_css: geom.y_css(scale),
                w_css: key.raster_w_css(),
                h_css: geom.h_css(scale),
                image,
            }));
        }
        if self.timing {
            eprintln!(
                "[html] tile {index} ({}x{} px) in {:.1} ms ({} since create)",
                key.raster_w,
                geom.h_px,
                started.elapsed().as_secs_f64() * 1000.0,
                fmt_ms(self.created.elapsed()),
            );
        }
    }

    fn raster(&mut self, key: LayoutKey, geom: TileGeom) -> Option<Arc<RenderImage>> {
        let total_scale = key.scale() * key.zoom();
        let width = key.raster_w;
        if !matches!(&self.renderer, Some((w, _)) if *w == width) {
            self.renderer = Some((width, VelloCpuImageRenderer::new(width, TILE_PX)));
        }
        let (_, renderer) = self.renderer.as_mut()?;
        renderer.reset();
        let doc = &mut self.doc;
        doc.set_viewport_scroll(blitz_dom::Point {
            x: 0.0,
            y: geom.y_px as f64 / total_scale as f64,
        });
        let mut buf = Vec::new();
        renderer.render_to_vec(
            |scene| {
                blitz_paint::paint_scene(scene, doc, total_scale as f64, width, TILE_PX, 0, 0);
            },
            &mut buf,
        );
        // Events and hit-testing assume an unscrolled viewport.
        doc.set_viewport_scroll(blitz_dom::Point { x: 0.0, y: 0.0 });
        buf.truncate(width as usize * geom.h_px as usize * 4);
        rgba_premul_to_bgra(&mut buf);
        let img = RgbaImage::from_raw(width, geom.h_px, buf)?;
        Some(Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
    }

    /// Drop tiles far from the visible range (or, for an inactive view, all
    /// but the visible ones) and tell the UI.
    fn evict(&mut self) {
        let Some(key) = self.key else { return };
        let scale = key.scale();
        let total = total_px(self.content_h, scale);
        let count = tile_count(total);
        let keep = match (self.last_visible, self.active) {
            (Some(v), true) => Some(expand_range(v, KEEP_SCREENS, self.content_h)),
            (Some(v), false) => Some((v.0.max(0.0), v.1.min(self.content_h))),
            (None, true) => None,
            (None, false) => Some((0.0, 0.0)),
        };
        let mut evicted = Vec::new();
        self.sent.retain(|index, _| {
            let keep_it = *index < count
                && keep.is_none_or(|(top, bottom)| {
                    tile_geom(*index, total).is_some_and(|g| tile_intersects(g, scale, top, bottom))
                });
            if !keep_it {
                evicted.push(*index);
            }
            keep_it
        });
        if !evicted.is_empty() {
            self.send(ViewEvent::Evict(evicted));
        }
    }

    fn pointer(&mut self, input: PointerInput, now: Instant) {
        let Some(key) = self.key else {
            return;
        };
        let zoom = key.zoom();
        let x = input.x / zoom;
        let y = input.y / zoom;
        let event = BlitzPointerEvent {
            id: BlitzPointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: x,
                page_y: y,
                screen_x: input.screen.0,
                screen_y: input.screen.1,
                client_x: x,
                client_y: y,
            },
            button: input.button,
            buttons: input.buttons,
            mods: input.mods,
            details: PointerDetails::default(),
            element: BlitzPoint { x: 0.0, y: 0.0 },
            active_pointers: self.pointers.clone(),
        };
        self.doc.handle_ui_event(match input.kind {
            PointerKind::Down => UiEvent::PointerDown(event),
            PointerKind::Move => UiEvent::PointerMove(event),
            PointerKind::Up => UiEvent::PointerUp(event),
        });

        let cursor = map_cursor(&self.doc);
        if cursor != self.cursor {
            self.cursor = cursor;
            self.send(ViewEvent::Cursor(cursor));
        }
        if input.kind == PointerKind::Move {
            let hover = self.link_at(x, y);
            if hover != self.last_hover {
                self.last_hover = hover.clone();
                self.send(ViewEvent::Hover(hover));
            }
        }

        let y = input.y;
        let slop = |(a, b): (f32, f32)| Damage::Range(a - SELECTION_SLOP, b + SELECTION_SLOP);
        match input.kind {
            PointerKind::Down if input.button == MouseEventButton::Main => {
                // A click clears (or starts) a selection, and may activate
                // something: repaint what's on screen plus the old selection.
                let old = self.sel_extent.take().map_or(Damage::None, slop);
                let screen = self.visible_clamped().map_or(Damage::Full, |(a, b)| Damage::Range(a, b));
                self.sel_anchor = Some(y);
                self.schedule_paint(old.union(screen).union(slop((y, y))), now);
                self.publish_selection();
            }
            PointerKind::Move if input.buttons.contains(MouseEventButtons::Primary) => {
                if let Some(anchor) = self.sel_anchor {
                    let new = (anchor.min(y), anchor.max(y));
                    let old = self.sel_extent.replace(new).map_or(Damage::None, slop);
                    self.schedule_paint(old.union(slop(new)), now);
                }
            }
            PointerKind::Up => {
                if let Some(anchor) = self.sel_anchor.take() {
                    let new = (anchor.min(y), anchor.max(y));
                    let old = self.sel_extent.replace(new).map_or(Damage::None, slop);
                    self.schedule_paint(old.union(slop(new)), now);
                }
                self.publish_selection();
            }
            _ => {}
        }
    }

    fn publish_selection(&mut self) {
        let text = self.doc.get_selected_text().filter(|s| !s.is_empty());
        if text != self.last_selection {
            self.last_selection = text.clone();
            self.send(ViewEvent::Selection(text));
        }
    }

    fn clear_selection(&mut self, now: Instant) {
        if self.doc.has_text_selection() {
            self.doc.clear_text_selection();
            let damage = self.sel_extent.take().map_or(Damage::Full, |(a, b)| {
                Damage::Range(a - SELECTION_SLOP, b + SELECTION_SLOP)
            });
            if self.key.is_some() {
                self.schedule_paint(damage, now);
            }
        }
        self.sel_anchor = None;
        self.publish_selection();
    }

    fn context_menu(&mut self, x: f32, y: f32, position: Point<Pixels>) {
        let link = self.key.and_then(|key| {
            let zoom = key.zoom();
            self.link_at(x / zoom, y / zoom)
        });
        let selection = self.doc.get_selected_text().filter(|s| !s.is_empty());
        self.send(ViewEvent::ContextMenu {
            position,
            link,
            selection,
        });
    }

    /// Absolute URL of the `<a href>` under (x, y), if any.
    fn link_at(&self, x: f32, y: f32) -> Option<String> {
        let hit = self.doc.hit(x, y)?;
        let mut current = Some(hit.node_id);
        while let Some(id) = current {
            let node = self.doc.get_node(id)?;
            if node.data.is_element_with_tag_name(&local_name!("a"))
                && let Some(href) = node.attr(local_name!("href"))
            {
                let href = href.trim();
                return self
                    .doc
                    .url()
                    .join(href)
                    .or_else(|_| Url::parse(href))
                    .ok()
                    .map(|u| u.to_string());
            }
            current = node.parent;
        }
        None
    }
}

fn color_scheme(opts: &HtmlRenderOptions) -> ColorScheme {
    if opts.palette.dark {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    }
}

fn map_cursor(doc: &blitz_dom::BaseDocument) -> CursorStyle {
    match doc.get_cursor().map(|c| format!("{c:?}")).as_deref() {
        Some("Pointer") => CursorStyle::PointingHand,
        Some("Text") | Some("VerticalText") => CursorStyle::IBeam,
        _ => CursorStyle::Arrow,
    }
}

fn fmt_ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

/// vello_cpu produces premultiplied RGBA; GPUI wants straight-alpha BGRA.
pub fn rgba_premul_to_bgra(buf: &mut [u8]) {
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
        let a = px[3];
        if a != 255 && a != 0 {
            let af = a as u16;
            for c in &mut px[..3] {
                *c = ((*c as u16 * 255 + af / 2) / af).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_union() {
        assert_eq!(Damage::None.union(Damage::Range(1.0, 2.0)), Damage::Range(1.0, 2.0));
        assert_eq!(
            Damage::Range(5.0, 6.0).union(Damage::Range(1.0, 2.0)),
            Damage::Range(1.0, 6.0)
        );
        assert_eq!(Damage::Range(5.0, 6.0).union(Damage::Full), Damage::Full);
        assert_eq!(Damage::None.union(Damage::None), Damage::None);
    }

    #[test]
    fn premultiplied_to_bgra() {
        let mut px = [10, 20, 30, 255, 64, 32, 0, 128, 0, 0, 0, 0];
        rgba_premul_to_bgra(&mut px);
        assert_eq!(&px[0..4], &[30, 20, 10, 255]);
        assert_eq!(&px[4..8], &[0, 64, 128, 128]);
        assert_eq!(&px[8..12], &[0, 0, 0, 0]);
    }
}
