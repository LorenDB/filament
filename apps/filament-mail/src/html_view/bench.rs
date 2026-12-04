//! Headless tests of the worker pipeline, plus a before/after benchmark.
//!
//! `cargo test -p filament-mail html_view::bench -- --ignored --nocapture`
//! runs the benchmarks:
//!
//! * a heavy fixture (many large data: images, ~20 000 px tall body), with
//!   timings for the old synchronous pipeline (replicated below) and the new
//!   worker/tiled one;
//! * a typical newsletter opened several times in a row (per-email cost once
//!   the render threads are warm);
//! * the same newsletter with 30 remote photos from a loopback server, with
//!   and without unresponsive tracking-pixel hosts.

use super::{
    HtmlPalette, HtmlRenderOptions, QuoteMode,
    find::{Found, HtmlSearch},
    tiles::{LayoutKey, tiles_for_range, total_px},
    worker::{self, Cmd, CreateArgs, ViewEvent, ViewId},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use filament_ui::FilamentTheme;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1 << 40);

fn opts() -> HtmlRenderOptions {
    HtmlRenderOptions {
        palette: HtmlPalette::from_theme(&FilamentTheme::dark()),
        adapt_dark: false,
        allow_remote_images: false,
        load_cid_parts: false,
        zoom: 1.0,
        quotes: QuoteMode::Off,
    }
}

struct Harness {
    id: ViewId,
    tx: flume::Sender<Cmd>,
    rx: flume::Receiver<ViewEvent>,
    cancel: Arc<AtomicBool>,
    key: Option<LayoutKey>,
    content_h: Option<f32>,
    tiles: HashMap<u32, LayoutKey>,
    tile_pixels: HashMap<u32, [u8; 4]>,
    tile_images: HashMap<u32, Arc<gpui::RenderImage>>,
    links: Vec<String>,
    menus: Vec<Option<String>>,
    /// The worker reported quoted history.
    quoted: bool,
    /// The latest Find results: search, layout, what was found.
    found: Option<(u64, LayoutKey, Found)>,
}

impl Harness {
    fn new(html: String) -> (Self, Duration) {
        Self::new_with_opts(html, opts())
    }

    fn new_with_opts(html: String, render_opts: HtmlRenderOptions) -> (Self, Duration) {
        let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, _load) = worker::assign();
        let (events_tx, rx) = flume::unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        // What the UI thread pays to open a message: one String clone (from
        // the Message) and a channel send.
        let t = Instant::now();
        let html = html.clone();
        let _ = tx.send(Cmd::Create(Box::new(CreateArgs {
            id,
            html,
            opts: render_opts,
            message_id: "bench".to_string(),
            events: events_tx,
            cancel: cancel.clone(),
        })));
        let ui_cost = t.elapsed();
        (
            Self {
                id,
                tx,
                rx,
                cancel,
                key: None,
                content_h: None,
                tiles: HashMap::new(),
                tile_pixels: HashMap::new(),
                tile_images: HashMap::new(),
                links: Vec::new(),
                menus: Vec::new(),
                quoted: false,
                found: None,
            },
            ui_cost,
        )
    }

    fn viewport(&self, width: f32, scale: f32, visible: (f32, f32)) {
        self.viewport_zoom(width, scale, 1.0, visible);
    }

    fn viewport_zoom(&self, width: f32, scale: f32, zoom: f32, visible: (f32, f32)) {
        let _ = self.tx.send(Cmd::Viewport {
            id: self.id,
            width,
            scale,
            zoom,
            visible: Some(visible),
        });
    }

    fn pump(&mut self, timeout: Duration) -> bool {
        match self.rx.recv_timeout(timeout) {
            Ok(ev) => {
                self.apply(ev);
                for ev in self.rx.try_iter().collect::<Vec<_>>() {
                    self.apply(ev);
                }
                true
            }
            Err(_) => false,
        }
    }

    fn apply(&mut self, ev: ViewEvent) {
        match ev {
            ViewEvent::Layout { key, content_h } => {
                if self.key != Some(key) {
                    self.tiles.clear();
                    self.tile_pixels.clear();
                    self.tile_images.clear();
                    self.key = Some(key);
                }
                self.content_h = Some(content_h);
            }
            ViewEvent::Tile(t) => {
                if Some(t.key) == self.key {
                    if let Some(bytes) = t.image.as_bytes(0)
                        && bytes.len() >= 4
                    {
                        // BGRA -> RGBA for the top-left pixel of the tile.
                        self.tile_pixels
                            .insert(t.index, [bytes[2], bytes[1], bytes[0], bytes[3]]);
                    }
                    self.tiles.insert(t.index, t.key);
                    self.tile_images.insert(t.index, t.image);
                }
            }
            ViewEvent::Evict(idx) => {
                for i in idx {
                    self.tiles.remove(&i);
                    self.tile_pixels.remove(&i);
                    self.tile_images.remove(&i);
                }
            }
            ViewEvent::OpenLink(url) => self.links.push(url),
            ViewEvent::ContextMenu { link, .. } => self.menus.push(link),
            ViewEvent::QuotedHistory => self.quoted = true,
            ViewEvent::FindResults { search, key, found } => {
                self.found = Some((search, key, found))
            }
            _ => {}
        }
    }

    /// Waits for Find results of `search` measured in a layout `key` was requested as.
    fn wait_found(&mut self, search: u64, key: LayoutKey, limit: Duration) -> Option<Found> {
        let start = Instant::now();
        loop {
            if let Some((s, k, found)) = &self.found
                && *s == search
                && k.requested() == key.requested()
            {
                return Some(found.clone());
            }
            let left = limit.checked_sub(start.elapsed())?;
            self.pump(left);
        }
    }

    /// Whether every tile intersecting `visible` exists for `key` (as
    /// requested: any fit).
    fn covered(&self, key: LayoutKey, visible: (f32, f32)) -> bool {
        let (Some(k), Some(h)) = (self.key, self.content_h) else {
            return false;
        };
        if k.requested() != key.requested() {
            return false;
        }
        let total = total_px(h, key.scale());
        match tiles_for_range(visible.0, visible.1.min(h), key.scale(), total) {
            Some((a, b)) => (a..=b).all(|i| self.tiles.contains_key(&i)),
            None => true,
        }
    }

    fn wait_covered(&mut self, key: LayoutKey, visible: (f32, f32), limit: Duration) -> Option<Duration> {
        let start = Instant::now();
        while !self.covered(key, visible) {
            let left = limit.checked_sub(start.elapsed())?;
            self.pump(left);
        }
        Some(start.elapsed())
    }

    /// RGBA of device pixel (`x`, `y`) of tile `index`.
    fn pixel(&self, index: u32, x: u32, y: u32) -> [u8; 4] {
        let image = &self.tile_images[&index];
        let width = image.size(0).width.0 as usize;
        let bytes = image.as_bytes(0).unwrap();
        let at = (y as usize * width + x as usize) * 4;
        // BGRA -> RGBA.
        [bytes[at + 2], bytes[at + 1], bytes[at], bytes[at + 3]]
    }

    /// The link a right-click at (`x`, `y`) logical px from the document's
    /// top-left finds.
    fn link_at(&mut self, x: f32, y: f32) -> Option<String> {
        self.menus.clear();
        let _ = self.tx.send(Cmd::ContextMenu {
            id: self.id,
            x,
            y,
            position: gpui::point(gpui::px(1.0), gpui::px(2.0)),
        });
        let start = Instant::now();
        while self.menus.is_empty() && start.elapsed() < Duration::from_secs(30) {
            self.pump(Duration::from_millis(200));
        }
        self.menus.pop().flatten()
    }

    /// Drain events until the worker has been quiet for `quiet`.
    fn settle(&mut self, quiet: Duration, limit: Duration) {
        let start = Instant::now();
        while start.elapsed() < limit && self.pump(quiet) {}
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.tx.send(Cmd::Drop { id: self.id });
    }
}

#[test]
fn worker_lays_out_tiles_and_hit_tests_links() {
    let html = r#"<html><body>
        <p style="margin:0;height:40px"><a href="https://example.com/x?y=1">first link</a></p>
        <div style="height:3000px">tall</div>
        <p><a href="mailto:someone@example.com">mail</a></p>
        </body></html>"#;
    let (mut h, _) = Harness::new(html.to_string());
    let key = LayoutKey::new(600.0, 2.0, 1.0);
    h.viewport(600.0, 2.0, (0.0, 800.0));
    let took = h.wait_covered(key, (0.0, 800.0), Duration::from_secs(60));
    assert!(took.is_some(), "visible tiles never arrived");
    let content_h = h.content_h.unwrap();
    assert!(content_h > 3000.0, "content height {content_h}");
    // Tiles beyond the 8192 device-px cap of the old renderer still exist.
    let far = (content_h - 100.0, content_h);
    h.viewport(600.0, 2.0, far);
    assert!(h.wait_covered(key, far, Duration::from_secs(60)).is_some());

    let _ = h.tx.send(Cmd::ContextMenu {
        id: h.id,
        x: 20.0,
        y: 10.0,
        position: gpui::point(gpui::px(1.0), gpui::px(2.0)),
    });
    let start = Instant::now();
    while h.menus.is_empty() && start.elapsed() < Duration::from_secs(30) {
        h.pump(Duration::from_millis(200));
    }
    assert_eq!(h.menus, vec![Some("https://example.com/x?y=1".to_string())]);

    // Resizing changes the LayoutKey and delivers fresh tiles.
    let key2 = LayoutKey::new(480.0, 2.0, 1.0);
    h.viewport(480.0, 2.0, (0.0, 800.0));
    assert!(h.wait_covered(key2, (0.0, 800.0), Duration::from_secs(60)).is_some());
}

#[test]
fn worker_scales_height_and_hit_coordinates_with_zoom() {
    let html = r#"<html><body style="margin:0">
        <div style="height:200px">spacer</div>
        <p style="margin:0;height:40px"><a href="https://example.com/zoomed">zoomed link</a></p>
        </body></html>"#;
    let (mut h, _) = Harness::new(html.to_string());
    let key = LayoutKey::new(600.0, 1.0, 1.5);
    h.viewport_zoom(600.0, 1.0, 1.5, (0.0, 600.0));
    assert!(h.wait_covered(key, (0.0, 600.0), Duration::from_secs(60)).is_some());
    let content_h = h.content_h.unwrap();
    // 240 CSS px * 1.5 zoom = 360 logical px.
    assert!((content_h - 360.0).abs() < 4.0, "expected ~360px, got {content_h}");
    // Link starts at 200 CSS px = 300 logical px in GPUI coordinates.
    let _ = h.tx.send(Cmd::ContextMenu {
        id: h.id,
        x: 20.0,
        y: 315.0,
        position: gpui::point(gpui::px(1.0), gpui::px(2.0)),
    });
    let start = Instant::now();
    while h.menus.is_empty() && start.elapsed() < Duration::from_secs(30) {
        h.pump(Duration::from_millis(200));
    }
    assert_eq!(h.menus, vec![Some("https://example.com/zoomed".to_string())]);
}

/// A fixed 640 px newsletter: a white 600 px cell and a red 40 px one, with a
/// link, at its right edge.
const WIDE_EMAIL: &str = r#"<html><body style="margin:0;background:#ffffff">
    <table width="640" cellpadding="0" cellspacing="0" style="width:640px">
      <tr>
        <td style="width:600px;height:100px;background:#ffffff">This week's deals</td>
        <td style="width:40px;height:100px;background:#ff0000"><a href="https://example.com/edge"
          style="display:block;height:100px;color:#ff0000">&gt;</a></td>
      </tr>
      <tr><td colspan="2" style="height:400px">Order summary</td></tr>
    </table></body></html>"#;

fn is_red(p: [u8; 4]) -> bool {
    p[0] > 220 && p[1] < 40 && p[2] < 40
}

fn is_white(p: [u8; 4]) -> bool {
    p[0] > 220 && p[1] > 220 && p[2] > 220
}

#[test]
fn worker_shrinks_a_wide_email_to_fit_the_pane() {
    let (mut h, _) = Harness::new(WIDE_EMAIL.to_string());
    let want = LayoutKey::new(360.0, 1.0, 1.0);
    h.viewport(360.0, 1.0, (0.0, 600.0));
    assert!(h.wait_covered(want, (0.0, 600.0), Duration::from_secs(60)).is_some());
    let key = h.key.unwrap();
    // 360 / 640, rounded down.
    assert_eq!(key.fit_milli, 562, "{key:?}");
    assert_eq!(key.requested(), want);
    // Laid out as wide as the table, which no longer overflows: the tiles are
    // as wide as the pane.
    assert!(key.layout_w() >= 640.0, "{key:?}");
    assert_eq!(key.raster_w, key.phys_w);
    // The height the UI gets is scaled too: 500 css px at 0.562.
    let content_h = h.content_h.unwrap();
    assert!((content_h - 281.0).abs() < 4.0, "content height {content_h}");
    // The red cell at the table's right edge is on screen, at the pane's edge.
    assert!(is_red(h.pixel(0, 350, 30)), "{:?}", h.pixel(0, 350, 30));
    assert!(is_white(h.pixel(0, 300, 30)), "{:?}", h.pixel(0, 300, 30));
    // Hit-testing follows the fit: the link is under the pointer where it is painted.
    assert_eq!(h.link_at(350.0, 30.0).as_deref(), Some("https://example.com/edge"));
    assert_eq!(h.link_at(300.0, 30.0), None);

    // A pane wide enough for the table lays it out unshrunk again.
    let wide = LayoutKey::new(800.0, 1.0, 1.0);
    h.viewport(800.0, 1.0, (0.0, 600.0));
    assert!(h.wait_covered(wide, (0.0, 600.0), Duration::from_secs(60)).is_some());
    assert_eq!(h.key, Some(wide));
    let content_h = h.content_h.unwrap();
    assert!((content_h - 500.0).abs() < 4.0, "content height {content_h}");

    // At 2x the fit is the same, and the tiles are sharp.
    let hidpi = LayoutKey::new(360.0, 2.0, 1.0);
    h.viewport(360.0, 2.0, (0.0, 600.0));
    assert!(h.wait_covered(hidpi, (0.0, 600.0), Duration::from_secs(60)).is_some());
    let key = h.key.unwrap();
    assert_eq!((key.fit_milli, key.raster_w, key.phys_w), (562, 720, 720));
    assert!(is_red(h.pixel(0, 700, 60)));
}

#[test]
fn worker_zooms_a_fitted_email_and_scrolls_the_rest_sideways() {
    let (mut h, _) = Harness::new(WIDE_EMAIL.to_string());
    let want = LayoutKey::new(360.0, 1.0, 1.5);
    h.viewport_zoom(360.0, 1.0, 1.5, (0.0, 600.0));
    assert!(h.wait_covered(want, (0.0, 600.0), Duration::from_secs(60)).is_some());
    let key = h.key.unwrap();
    // The user's zoom applies on top of the fit to the pane at 100%.
    assert_eq!(key.fit_milli, 562, "{key:?}");
    assert!((key.zoom() - 0.843).abs() < 0.001, "{key:?}");
    // 640 css px at 0.843: wider than the pane, so the tiles cover all of it.
    assert_eq!(key.raster_w, 540, "{key:?}");
    let content_h = h.content_h.unwrap();
    assert!((content_h - 500.0 * 0.843).abs() < 4.0, "content height {content_h}");
    // The red cell is past the pane's edge, in the part scrolled to sideways,
    // and its link is hit there.
    assert!(is_red(h.pixel(0, 530, 40)), "{:?}", h.pixel(0, 530, 40));
    assert!(is_white(h.pixel(0, 350, 40)), "{:?}", h.pixel(0, 350, 40));
    assert_eq!(h.link_at(530.0, 40.0).as_deref(), Some("https://example.com/edge"));

    // Far too wide to fit readably: shrunk no further than 0.4, the rest scrolls.
    let very_wide = WIDE_EMAIL.replace("640", "2000").replace("600px", "1960px");
    let (mut h, _) = Harness::new(very_wide);
    let want = LayoutKey::new(360.0, 1.0, 1.0);
    h.viewport(360.0, 1.0, (0.0, 600.0));
    assert!(h.wait_covered(want, (0.0, 600.0), Duration::from_secs(60)).is_some());
    let key = h.key.unwrap();
    assert_eq!((key.fit_milli, key.raster_w), (400, 800), "{key:?}");
    assert!(is_red(h.pixel(0, 795, 20)), "{:?}", h.pixel(0, 795, 20));
}

#[test]
fn worker_keeps_a_responsive_email_unshrunk() {
    // Fluid to 600 px, a long URL that wraps, and a big image limited to the pane.
    let html = r#"<html><body style="margin:0">
        <div style="max-width:600px;margin:0 auto">
        <p>Welcome to the spring catalog. Everything in it ships free this week:
          https://example.com/a-very-long-tracking-url-that-has-no-spaces-in-it-at-all-0123456789</p>
        <table width="100%" cellpadding="0" cellspacing="0" style="width:100%">
          <tr><td style="padding:8px">Lamp</td><td align="right">$40</td></tr>
        </table>
        <img width="1200" height="600" alt="">
        </div></body></html>"#;
    for zoom in [1.0, 1.5, 0.8] {
        let (mut h, _) = Harness::new(html.to_string());
        let want = LayoutKey::new(360.0, 1.0, zoom);
        h.viewport_zoom(360.0, 1.0, zoom, (0.0, 600.0));
        assert!(h.wait_covered(want, (0.0, 600.0), Duration::from_secs(60)).is_some());
        // Exactly the key the UI asked for: no fit, tiles as wide as the pane.
        assert_eq!(h.key, Some(want), "zoom {zoom}");
    }
}

#[test]
fn worker_dark_adaptation_respects_opt_out_and_dark_support() {
    let light_html = r#"<html><body style="margin:0;background:#ffffff;color:#111111;height:200px">
        <p style="margin:0">Bright email body</p></body></html>"#;
    let self_dark_html = r#"<html><head><meta name="color-scheme" content="light dark"></head>
        <body style="margin:0;background:#ffffff;color:#111111;height:200px">
        <p style="margin:0">Declares dark support</p></body></html>"#;

    let render_corner = |html: &str, adapt_dark: bool| -> [u8; 4] {
        let mut o = opts();
        o.adapt_dark = adapt_dark;
        let (mut h, _) = Harness::new_with_opts(html.to_string(), o);
        let key = LayoutKey::new(400.0, 1.0, 1.0);
        h.viewport(400.0, 1.0, (0.0, 200.0));
        assert!(h.wait_covered(key, (0.0, 200.0), Duration::from_secs(60)).is_some());
        h.tile_pixels[&0]
    };

    // Dark theme + adapt_dark + light-only email -> adapted to dark background.
    let adapted = render_corner(light_html, true);
    assert!(
        adapted[0] < 40 && adapted[1] < 40 && adapted[2] < 40,
        "expected adapted dark background, got {adapted:?}"
    );

    // Dark theme + Original colors (adapt_dark = false) -> stays white.
    let original = render_corner(light_html, false);
    assert!(
        original[0] > 230 && original[1] > 230 && original[2] > 230,
        "expected original white background, got {original:?}"
    );

    // Dark theme + adapt_dark + email declares dark support -> left untouched.
    let declared = render_corner(self_dark_html, true);
    assert!(
        declared[0] > 230 && declared[1] > 230 && declared[2] > 230,
        "expected self-dark email to skip adaptation, got {declared:?}"
    );

    // A `prefers-color-scheme: dark` rule that leaves the email light is not
    // dark support: still adapted.
    let partial_html = r#"<html><head><style>
        @media (prefers-color-scheme: dark) { .footer { color: #283943 !important; } }
        </style></head>
        <body style="margin:0;background:#ffffff;color:#111111;height:200px">
        <p style="margin:0">Body</p><p class="footer">Footer</p></body></html>"#;
    let partial = render_corner(partial_html, true);
    assert!(
        partial[0] < 40 && partial[1] < 40 && partial[2] < 40,
        "expected a partial dark media query to still be adapted, got {partial:?}"
    );
}

/// A Gmail reply: 100 px of its own, then the quoted message, an 800 px table.
const GMAIL_REPLY: &str = r#"<html><body style="margin:0">
    <div dir="ltr" style="height:100px">Friday works for me.</div>
    <div class="gmail_quote gmail_quote_container"><div dir="ltr" class="gmail_attr">On Mon, Nov 24,
      2025 at 9:12 AM Priya &lt;<a href="mailto:p@example.com">p@example.com</a>&gt; wrote:<br></div>
      <blockquote class="gmail_quote" style="margin:0 0 0 .8ex;padding-left:1ex">
        <table width="800" cellpadding="0" cellspacing="0" style="width:800px">
          <tr><td style="height:400px">Can we meet on Friday?</td></tr>
        </table></blockquote></div>
    </body></html>"#;

#[test]
fn worker_hides_quoted_history_and_shows_it_again() {
    // Lays the reply out `width` px wide with `quotes`: (key, content height, reported).
    let render = |quotes: QuoteMode, width: f32| -> (LayoutKey, f32, bool) {
        let mut o = opts();
        o.quotes = quotes;
        let (mut h, _) = Harness::new_with_opts(GMAIL_REPLY.to_string(), o);
        let want = LayoutKey::new(width, 1.0, 1.0);
        h.viewport(width, 1.0, (0.0, 800.0));
        assert!(h.wait_covered(want, (0.0, 800.0), Duration::from_secs(60)).is_some());
        (h.key.unwrap(), h.content_h.unwrap(), h.quoted)
    };

    // Hidden: only the reply's own 100 px, which fits a narrow pane unshrunk.
    let (key, hidden_h, found) = render(QuoteMode::Hide, 400.0);
    assert!(found, "hidden history is reported");
    assert!((hidden_h - 100.0).abs() < 2.0, "hidden height {hidden_h}");
    assert_eq!(key.fit_milli, 1000, "{key:?}");

    // Shown: the whole message, and its wide table shrinks it to fit the pane.
    let (key, shown_h, found) = render(QuoteMode::Show, 400.0);
    assert!(found, "shown history is reported too");
    assert!(key.fit_milli < 520, "{key:?}");
    assert!(shown_h > hidden_h * 2.0, "shown height {shown_h}");

    // In a pane wide enough for the table, the full height, as without quote handling.
    let (key, shown_h, _) = render(QuoteMode::Show, 1000.0);
    let (off_key, off_h, found) = render(QuoteMode::Off, 1000.0);
    assert!(!found, "Off doesn't look for history");
    assert_eq!(key, off_key);
    assert!(shown_h > 500.0 && (shown_h - off_h).abs() < 0.5, "{shown_h} vs {off_h}");
}

#[test]
fn worker_finds_text_and_measures_it_again_in_a_new_layout() {
    let html = r#"<html><body style="margin:0;font-size:14px;line-height:20px">
        <p style="margin:0">Say foo <b>bar</b> twice: foo bar.</p>
        <div style="height:300px"></div>
        <p style="margin:0">foo bar</p></body></html>"#;
    let (mut h, _) = Harness::new(html.to_string());
    // Asked before the first layout: answered once there is one.
    let search = HtmlSearch::text("foo bar");
    let _ = h.tx.send(Cmd::Find {
        id: h.id,
        search: Some(search.clone()),
    });
    let wide = LayoutKey::new(600.0, 1.0, 1.0);
    h.viewport(600.0, 1.0, (0.0, 600.0));
    let found = h
        .wait_found(search.id, wide, Duration::from_secs(60))
        .expect("results");
    assert_eq!(found.rects.len(), 3, "{found:?}");
    assert!(found.rects.iter().all(|r| r.len() == 1), "{found:?}");
    let last = found.rects[2][0];
    assert!((last.y - 320.0).abs() < 1.0, "{last:?}");

    // Narrower: the first paragraph wraps, and the matches are measured again.
    let narrow = LayoutKey::new(90.0, 1.0, 1.0);
    h.viewport(90.0, 1.0, (0.0, 600.0));
    let again = h
        .wait_found(search.id, narrow, Duration::from_secs(60))
        .expect("new results");
    assert_eq!(again.rects.len(), 3, "{again:?}");
    assert!(again.rects[2][0].y > last.y, "{again:?}");

    // Hidden quoted history isn't marked, but is counted.
    let mut o = opts();
    o.quotes = QuoteMode::Hide;
    let (mut h, _) = Harness::new_with_opts(GMAIL_REPLY.to_string(), o);
    let search = HtmlSearch::text("friday");
    let _ = h.tx.send(Cmd::Find {
        id: h.id,
        search: Some(search.clone()),
    });
    h.viewport(600.0, 1.0, (0.0, 600.0));
    let found = h
        .wait_found(search.id, wide, Duration::from_secs(60))
        .expect("results");
    assert_eq!((found.rects.len(), found.quoted), (1, 1), "{found:?}");
}

// ---------------------------------------------------------------------------
// Benchmark
// ---------------------------------------------------------------------------

fn noisy_png(w: u32, h: u32, seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2654435761).max(1);
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let n = (state & 0x3f) as u8;
        image::Rgba([
            ((x * 255 / w) as u8).wrapping_add(n),
            ((y * 255 / h) as u8).wrapping_add(n / 2),
            (seed as u8).wrapping_mul(40).wrapping_add(n),
            255,
        ])
    });
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

/// ~20 000 px tall newsletter with 24 large inline images.
pub fn heavy_fixture() -> String {
    let mut html = String::from(
        "<html><head><style>.card{padding:16px;border:1px solid #444;margin:12px 0}</style></head><body><div style=\"max-width:900px;margin:0 auto\">",
    );
    for i in 0..24u32 {
        let png = noisy_png(1200, 800, i + 1);
        html.push_str(&format!(
            "<h2>Section {i}</h2><img width=\"1200\" height=\"800\" src=\"data:image/png;base64,{}\">",
            BASE64.encode(&png)
        ));
        for p in 0..6 {
            html.push_str(&format!(
                "<div class=\"card\"><p>Paragraph {p} of section {i}. Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris.</p>\
                 <table width=\"100%\"><tr><td>Item</td><td align=\"right\">{p}</td></tr><tr><td>Total</td><td align=\"right\">{i}</td></tr></table></div>"
            ));
        }
    }
    html.push_str("</div></body></html>");
    html
}

mod old {
    //! The pre-rewrite pipeline, condensed: data: images decoded inline on
    //! the calling thread, whole-document raster clamped to 8192 px.
    use super::super::email_ua_stylesheet;
    use super::super::HtmlPalette;
    use anyrender::ImageRenderer;
    use anyrender_vello_cpu::VelloCpuImageRenderer;
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
    use blitz_dom::{DocumentConfig, UserAgentStylesheet};
    use blitz_html::HtmlDocument;
    use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
    use blitz_traits::shell::{ColorScheme, Viewport};
    use std::sync::Arc;

    struct InlineNet;
    impl NetProvider for InlineNet {
        fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
            let url = request.url.to_string();
            if let Some((meta, payload)) = url.strip_prefix("data:").and_then(|r| r.split_once(','))
                && meta.contains(";base64")
                && let Ok(bytes) = BASE64.decode(payload.trim())
            {
                handler.bytes(url, Bytes::from(bytes));
                return;
            }
            handler.error(url, "blocked".into());
        }
    }

    pub fn open(html: &str, palette: &HtmlPalette) -> HtmlDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(720, 480, 1.0, ColorScheme::Dark)),
            ua_stylesheets: vec![UserAgentStylesheet::default_sheet(), email_ua_stylesheet(palette)],
            net_provider: Some(Arc::new(InlineNet)),
            ..Default::default()
        };
        let mut doc = HtmlDocument::from_html(html, config);
        doc.handle_messages();
        doc.resolve(0.0);
        doc
    }

    /// Returns the rendered height (clamped like the old code).
    pub fn rerasterize(doc: &mut HtmlDocument, logical_w: f32, window_scale: f32) -> f32 {
        doc.handle_messages();
        let lw = logical_w.clamp(240.0, 2000.0);
        let measure = |doc: &HtmlDocument| {
            doc.root_element()
                .scroll_height()
                .max(doc.root_element().final_layout().size.height)
        };
        doc.set_viewport(Viewport::new(lw.round() as u32, 480, 1.0, ColorScheme::Dark));
        doc.resolve(0.0);
        let measured_h = measure(doc).clamp(48.0, 8192.0);
        let mut s = window_scale.clamp(1.0, 2.0);
        while s > 1.0 && (lw * measured_h * s * s > 12_000_000.0 || measured_h * s > 8192.0) {
            s = (s - 0.25).max(1.0);
        }
        if lw * measured_h * s * s > 12_000_000.0 {
            s = ((12_000_000.0 / (lw * measured_h)).sqrt()).clamp(0.5, 1.0);
        }
        let mut pw = (lw * s).round() as u32;
        let mut ph = (measured_h * s).ceil().clamp(1.0, 8192.0) as u32;
        doc.set_viewport(Viewport::new(pw, ph, s, ColorScheme::Dark));
        doc.resolve(0.0);
        let refined = measure(doc).clamp(48.0, 8192.0 / s);
        if (refined - measured_h).abs() > 2.0 {
            pw = (lw * s).round() as u32;
            ph = (refined * s).ceil().clamp(1.0, 8192.0) as u32;
            doc.set_viewport(Viewport::new(pw, ph, s, ColorScheme::Dark));
            doc.resolve(0.0);
        }
        let mut buf = Vec::new();
        let mut renderer = VelloCpuImageRenderer::new(pw, ph);
        renderer.render_to_vec(
            |scene| blitz_paint::paint_scene(scene, doc, s as f64, pw, ph, 0, 0),
            &mut buf,
        );
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2);
            let a = px[3];
            if a > 0 && a < 255 {
                let af = a as f32 / 255.0;
                px[0] = ((px[0] as f32 / af).min(255.0)) as u8;
                px[1] = ((px[1] as f32 / af).min(255.0)) as u8;
                px[2] = ((px[2] as f32 / af).min(255.0)) as u8;
            }
        }
        std::hint::black_box(&buf);
        refined
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

#[test]
#[ignore = "benchmark; run with --ignored --nocapture"]
fn bench_heavy_page() {
    let html = heavy_fixture();
    let width = 820.0;
    let scale = 2.0;
    let screen = 900.0;
    println!("fixture: {:.1} MiB of HTML", html.len() as f64 / (1024.0 * 1024.0));

    // ---- before -----------------------------------------------------------
    let palette = HtmlPalette::from_theme(&FilamentTheme::dark());
    let t = Instant::now();
    let mut doc = old::open(&html, &palette);
    let t_parse = t.elapsed();
    let t2 = Instant::now();
    let h_old = old::rerasterize(&mut doc, width, scale);
    let t_raster = t2.elapsed();
    println!(
        "BEFORE open (UI thread blocked): {} (parse+decode+resolve {}, full raster {}), painted height {h_old:.0} css px",
        ms(t.elapsed()),
        ms(t_parse),
        ms(t_raster)
    );
    let t = Instant::now();
    let _clone = std::hint::black_box(html.clone());
    println!("BEFORE per-frame (every scroll/mouse frame) message clone: {}", ms(t.elapsed()));
    let t = Instant::now();
    old::rerasterize(&mut doc, width + 5.0, scale);
    println!("BEFORE resize frame / image arrival / drag repaint (full re-raster): {}", ms(t.elapsed()));
    drop(doc);

    // ---- after ------------------------------------------------------------
    let key = LayoutKey::new(width, scale, 1.0);
    let t = Instant::now();
    let (mut h, ui_cost) = Harness::new(html.clone());
    h.viewport(width, scale, (0.0, screen));
    let first = h
        .wait_covered(key, (0.0, screen), Duration::from_secs(600))
        .expect("first screen");
    println!(
        "AFTER open: UI thread {} ; first screen of tiles on worker after {} ; content height {:.0} css px",
        ms(ui_cost),
        ms(t.elapsed().max(first)),
        h.content_h.unwrap_or_default()
    );
    let t = Instant::now();
    h.settle(Duration::from_millis(400), Duration::from_secs(600));
    println!("AFTER settle (images applied, margin tiles prefetched): {}", ms(t.elapsed()));

    // Scroll one screen at a time (prefetched margin).
    let mut worst = Duration::ZERO;
    let mut total = Duration::ZERO;
    let steps = 6;
    for i in 1..=steps {
        let top = i as f32 * screen * 0.5;
        let vis = (top, top + screen);
        h.viewport(width, scale, vis);
        let d = h.wait_covered(key, vis, Duration::from_secs(120)).expect("scroll");
        worst = worst.max(d);
        total += d;
    }
    println!(
        "AFTER scroll by half a screen x{steps}: wait for visible tiles avg {} worst {}",
        ms(total / steps),
        ms(worst)
    );
    // Jump far (cold tiles).
    let content_h = h.content_h.unwrap_or_default();
    let vis = (content_h - screen - 10.0, content_h - 10.0);
    let t = Instant::now();
    h.viewport(width, scale, vis);
    h.wait_covered(key, vis, Duration::from_secs(120)).expect("jump");
    println!("AFTER jump to the bottom (cold tiles): {}", ms(t.elapsed()));
    // Resize.
    let key2 = LayoutKey::new(width + 5.0, scale, 1.0);
    let t = Instant::now();
    h.viewport(width + 5.0, scale, vis);
    h.wait_covered(key2, vis, Duration::from_secs(120)).expect("resize");
    println!(
        "AFTER resize: new tiles after {} (UI keeps showing stale tiles meanwhile)",
        ms(t.elapsed())
    );
    let t = Instant::now();
    let _ = h.tx.send(Cmd::Viewport {
        id: h.id,
        width: width + 5.0,
        scale,
        zoom: 1.0,
        visible: Some((vis.0 + 1.0, vis.1 + 1.0)),
    });
    println!("AFTER per-frame UI cost of a scroll (viewport message): {}", ms(t.elapsed()));
}

/// A typical marketing newsletter: nested layout tables, several font stacks,
/// emoji and a little non-Latin text, no images.
fn newsletter_html(seed: usize) -> String {
    let mut rows = String::new();
    for i in 0..40 {
        rows.push_str(&format!(
            r#"<tr><td style="padding:16px 24px;font-family:'Helvetica Neue',Helvetica,Arial,sans-serif;font-size:15px;line-height:22px;color:#333">
            <h2 style="font-family:Georgia,'Times New Roman',serif;font-size:22px;margin:0 0 8px">Story {seed}-{i}: something happened 🎉</h2>
            <p style="margin:0 0 12px">Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat. Café — naïve “quotes” ✓ → ★</p>
            <table role="presentation" width="100%"><tr>
              <td width="50%" style="font-family:'Segoe UI',Roboto,Ubuntu,sans-serif;font-size:13px;color:#666">Ελληνικά · Русский · 日本語 {i}</td>
              <td width="50%" align="right"><a href="https://example.com/{seed}/{i}" style="background:#0a66c2;color:#fff;padding:8px 14px;border-radius:4px;text-decoration:none;font-family:Arial,sans-serif;font-weight:bold">Read more</a></td>
            </tr></table></td></tr>"#
        ));
    }
    format!(
        r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">
<html><head><meta charset="utf-8"><style>
  body {{ margin:0; background:#f4f4f4; }}
  .wrap {{ max-width:600px; margin:0 auto; background:#fff; }}
  @media (max-width:600px) {{ .wrap {{ width:100% !important; }} }}
</style></head><body>
<table role="presentation" class="wrap" width="600" align="center" cellpadding="0" cellspacing="0">
<tr><td style="padding:24px;font-family:Verdana,Geneva,sans-serif;font-size:28px;font-weight:bold">Weekly digest</td></tr>
{rows}
<tr><td style="padding:24px;font-family:Tahoma,sans-serif;font-size:11px;color:#999">You are receiving this because you signed up. Unsubscribe.</td></tr>
</table></body></html>"#
    )
}

#[test]
#[ignore = "benchmark; run with --ignored --nocapture"]
fn bench_newsletter_open() {
    let key = LayoutKey::new(820.0, 2.0, 1.0);
    let visible = (0.0, 900.0);
    for n in 0..6 {
        let html = newsletter_html(n);
        let bytes = html.len();
        let t = Instant::now();
        let (mut h, _) = Harness::new(html);
        h.viewport(820.0, 2.0, visible);
        let first = h
            .wait_covered(key, visible, Duration::from_secs(120))
            .expect("tiles never arrived");
        h.settle(Duration::from_millis(400), Duration::from_secs(30));
        println!(
            "newsletter #{n} ({} KiB): first screen {} (total incl. settle {})",
            bytes / 1024,
            ms(first),
            ms(t.elapsed()),
        );
    }
}

/// Loopback image server: every request sleeps `latency`, then answers with a
/// PNG. Paths ending in `/slow` sleep `slow` instead (a stalled tracker host).
fn image_server(latency: Duration, slow: Duration) -> u16 {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let png = Arc::new(noisy_png(600, 300, 7));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let png = png.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                std::thread::sleep(if path.ends_with("/slow") { slow } else { latency });
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    png.len()
                );
                let _ = stream.write_all(&png);
            });
        }
    });
    port
}

#[test]
#[ignore = "benchmark; run with --ignored --nocapture"]
fn bench_newsletter_remote_images() {
    let key = LayoutKey::new(820.0, 2.0, 1.0);
    let visible = (0.0, 900.0);
    let port = image_server(Duration::from_millis(250), Duration::from_secs(8));
    // Trackers live on their own host, as in real newsletters.
    let tracker_port = image_server(Duration::from_millis(250), Duration::from_secs(8));
    for (label, trackers) in [("no stalled hosts", 0), ("6 stalled trackers", 6)] {
        let mut imgs = String::new();
        for i in 0..trackers {
            imgs.push_str(&format!(
                r#"<img src="http://127.0.0.1:{tracker_port}/t{i}/slow" width="1" height="1">"#
            ));
        }
        for i in 0..30 {
            imgs.push_str(&format!(
                r#"<p><img src="http://127.0.0.1:{port}/c{trackers}/img{i}.png" style="display:block;width:100%"></p>"#
            ));
        }
        let html = newsletter_html(100 + trackers).replace(
            "<tr><td style=\"padding:24px;font-family:Verdana",
            &format!("<tr><td>{imgs}</td></tr><tr><td style=\"padding:24px;font-family:Verdana"),
        );
        let mut o = opts();
        o.allow_remote_images = true;
        o.adapt_dark = true;
        let t = Instant::now();
        let (mut h, _) = Harness::new_with_opts(html, o);
        h.viewport(820.0, 2.0, visible);
        let first = h
            .wait_covered(key, visible, Duration::from_secs(120))
            .expect("tiles never arrived");
        // All 30 photos laid out (each ~276 css px tall).
        while h.content_h.unwrap_or(0.0) < 15_000.0 && t.elapsed() < Duration::from_secs(60) {
            h.pump(Duration::from_millis(50));
        }
        let images_in = t.elapsed();
        let images_visible = h.wait_covered(key, visible, Duration::from_secs(60));
        println!(
            "remote images, {label}: first screen {} ; all images laid out {} ; repainted +{}",
            ms(first),
            ms(images_in),
            images_visible.map(ms).unwrap_or_else(|| "never".into()),
        );
    }
}
