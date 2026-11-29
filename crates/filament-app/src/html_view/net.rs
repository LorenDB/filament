//! Resource loading for HTML email: data:, cid: and (when allowed) http(s).
//!
//! All decoding and fetching happens on two small shared pools so neither the
//! UI thread nor the document workers ever block on I/O or image decoding:
//!
//! * a *local* pool (data: URIs, cid: parts from SQLite, cache hits), and
//! * a *remote* pool of [`REMOTE_THREADS`] fetchers sharing a single `ureq`
//!   agent, with at most [`PER_HOST`] requests to one host at a time, so a
//!   slow or unresponsive host (often a tracking pixel's) only ever holds its
//!   own slots while images from other hosts keep loading.
//!
//! Remote responses (and cid parts) are kept in a byte-bounded LRU keyed by
//! URL so re-renders (theme toggles, "Load images", going back to a thread)
//! don't refetch. Every image is size-checked from its header before Blitz
//! decodes it; oversized images are downscaled and absurd ones refused.

use base64::{
    Engine as _,
    alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, Url};
use mail_core::MailDb;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    io::Cursor,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

/// Remote requests in flight app-wide.
pub const REMOTE_THREADS: usize = 16;
/// Remote requests in flight to one host (what browsers allow over HTTP/1.1).
pub const PER_HOST: usize = 6;
/// A host that hasn't accepted the connection by then is given up on.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
pub const LOCAL_THREADS: usize = 2;
pub const CACHE_BYTES: usize = 64 * 1024 * 1024;
const REMOTE_BODY_LIMIT: u64 = 8 * 1024 * 1024;
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";

/// Images above this many pixels (or with a side above [`MAX_SIDE`]) are
/// downscaled before Blitz sees them.
pub const MAX_PIXELS: u64 = 16_000_000;
pub const MAX_SIDE: u32 = 4096;
/// Images above this are refused outright (decompression bombs, broken headers).
pub const REFUSE_PIXELS: u64 = 64_000_000;
pub const REFUSE_SIDE: u32 = 30_000;
/// Encoded payloads above this are refused without inspection.
pub const MAX_ENCODED_BYTES: usize = 32 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Per-document context
// ---------------------------------------------------------------------------

/// Shared between a document's net provider (called on the worker thread and
/// on pool threads) and the worker that owns the document.
pub struct DocNet {
    /// Set when the owning view is dropped; checked before network requests and
    /// before handing bytes to Blitz.
    pub cancel: Arc<AtomicBool>,
    /// data:/cid: loads that have not completed yet. The first layout waits
    /// (briefly) for these so inline images don't cause an immediate relayout.
    pub pending_local: AtomicUsize,
    /// Successful deliveries since the worker last looked.
    pub arrivals: AtomicU64,
    /// URLs delivered since the worker last drained this list.
    pub arrived: Mutex<Vec<String>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl DocNet {
    pub fn new(cancel: Arc<AtomicBool>, wake: Box<dyn Fn() + Send + Sync>) -> Self {
        Self {
            cancel,
            pending_local: AtomicUsize::new(0),
            arrivals: AtomicU64::new(0),
            arrived: Mutex::new(Vec::new()),
            wake,
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub fn take_arrived(&self) -> Vec<String> {
        self.arrived
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    fn wake(&self) {
        if !self.cancelled() {
            (self.wake)();
        }
    }
}

/// Hand a result to Blitz unless the view is gone. Does not wake the worker.
fn deliver(ctx: &DocNet, handler: Box<dyn NetHandler>, url: String, result: Result<Bytes, String>) {
    if ctx.cancelled() {
        return;
    }
    match result {
        Ok(bytes) => {
            if let Ok(mut arrived) = ctx.arrived.lock() {
                arrived.push(url.clone());
            }
            handler.bytes(url, bytes);
            ctx.arrivals.fetch_add(1, Ordering::AcqRel);
        }
        Err(err) => handler.error(url, err),
    }
}

pub struct EmailNetProvider {
    pub ctx: Arc<DocNet>,
    pub allow_remote: bool,
    /// Message whose `cid:` parts may be loaded from the local database.
    /// `None` in demo mode or when no database is available.
    pub cid_message_id: Option<String>,
}

impl NetProvider for EmailNetProvider {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        match request.url.scheme() {
            "data" => {
                let ctx = self.ctx.clone();
                ctx.pending_local.fetch_add(1, Ordering::AcqRel);
                local_pool().spawn(Box::new(move || {
                    if !ctx.cancelled() {
                        let result = decode_data_url(&url).and_then(constrain_image);
                        deliver(&ctx, handler, url, result);
                    }
                    ctx.pending_local.fetch_sub(1, Ordering::AcqRel);
                    ctx.wake();
                }));
            }
            "cid" => {
                let Some(message_id) = self.cid_message_id.clone() else {
                    handler.error(url, "Inline CID attachment not found".to_string());
                    return;
                };
                let ctx = self.ctx.clone();
                ctx.pending_local.fetch_add(1, Ordering::AcqRel);
                local_pool().spawn(Box::new(move || {
                    if !ctx.cancelled() {
                        let cid = cid_from_url(&url);
                        let result = load_cid_cached(&message_id, &cid);
                        deliver(&ctx, handler, url, result);
                    }
                    ctx.pending_local.fetch_sub(1, Ordering::AcqRel);
                    ctx.wake();
                }));
            }
            "http" | "https" => {
                if !self.allow_remote {
                    handler.error(url, "Remote image loading is blocked".to_string());
                    return;
                }
                fetch_remote(url, handler, self.ctx.clone());
            }
            _ => handler.error(url, "Unsupported URI scheme".to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Pools
// ---------------------------------------------------------------------------

type Job = Box<dyn FnOnce() + Send>;

struct Pool {
    tx: flume::Sender<Job>,
}

impl Pool {
    fn new(threads: usize, name: &str) -> Self {
        let (tx, rx) = flume::unbounded::<Job>();
        for i in 0..threads {
            let rx = rx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("{name}-{i}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        job();
                    }
                });
        }
        Self { tx }
    }

    fn spawn(&self, job: Job) {
        let _ = self.tx.send(job);
    }
}

fn local_pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| Pool::new(LOCAL_THREADS, "html-local"))
}

/// Remote fetch queue: requests start oldest first, skipping any whose host is
/// already at [`PER_HOST`].
#[derive(Default)]
struct FetchQueue {
    waiting: VecDeque<(String, String)>,
    per_host: HashMap<String, usize>,
}

impl FetchQueue {
    /// Takes the oldest request whose host has a free slot, and counts it.
    fn take(&mut self) -> Option<(String, String)> {
        let pos = self
            .waiting
            .iter()
            .position(|(host, _)| self.per_host.get(host).copied().unwrap_or(0) < PER_HOST)?;
        let (host, url) = self.waiting.remove(pos)?;
        *self.per_host.entry(host.clone()).or_default() += 1;
        Some((host, url))
    }

    fn finish(&mut self, host: &str) {
        if let Some(n) = self.per_host.get_mut(host) {
            *n -= 1;
            if *n == 0 {
                self.per_host.remove(host);
            }
        }
    }
}

struct RemotePool {
    queue: Mutex<FetchQueue>,
    ready: Condvar,
}

fn remote_pool() -> &'static RemotePool {
    static POOL: OnceLock<RemotePool> = OnceLock::new();
    let mut created = false;
    let pool = POOL.get_or_init(|| {
        created = true;
        RemotePool {
            queue: Mutex::new(FetchQueue::default()),
            ready: Condvar::new(),
        }
    });
    if created {
        for i in 0..REMOTE_THREADS {
            let _ = std::thread::Builder::new()
                .name(format!("html-fetch-{i}"))
                .spawn(move || pool.run());
        }
    }
    pool
}

impl RemotePool {
    fn push(&self, url: String) {
        let host = url_host(&url);
        if let Ok(mut q) = self.queue.lock() {
            q.waiting.push_back((host, url));
        }
        self.ready.notify_one();
    }

    fn run(&self) {
        loop {
            let Ok(mut q) = self.queue.lock() else { return };
            let (host, url) = loop {
                if let Some(job) = q.take() {
                    break job;
                }
                q = match self.ready.wait(q) {
                    Ok(q) => q,
                    Err(_) => return,
                };
            };
            drop(q);
            run_remote(url);
            if let Ok(mut q) = self.queue.lock() {
                q.finish(&host);
            }
            // A slot on `host` opened: a request held back for it may start.
            self.ready.notify_all();
        }
    }
}

/// The host (and port) a URL connects to; the whole URL if it has none.
fn url_host(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| Some(format!("{}:{}", u.host_str()?, u.port_or_known_default()?)))
        .unwrap_or_else(|| url.to_string())
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .build()
            .into()
    })
}

fn cache() -> &'static Mutex<ByteLru> {
    static CACHE: OnceLock<Mutex<ByteLru>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ByteLru::new(CACHE_BYTES)))
}

fn cache_get(key: &str) -> Option<Bytes> {
    cache().lock().ok()?.get(key)
}

fn cache_put(key: String, value: Bytes) {
    if let Ok(mut c) = cache().lock() {
        c.insert(key, value);
    }
}

// ---------------------------------------------------------------------------
// Remote
// ---------------------------------------------------------------------------

struct Waiter {
    handler: Box<dyn NetHandler>,
    ctx: Arc<DocNet>,
}

fn inflight() -> &'static Mutex<HashMap<String, Vec<Waiter>>> {
    static INFLIGHT: OnceLock<Mutex<HashMap<String, Vec<Waiter>>>> = OnceLock::new();
    INFLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn fetch_remote(url: String, handler: Box<dyn NetHandler>, ctx: Arc<DocNet>) {
    if let Some(bytes) = cache_get(&url) {
        // Deliver off-thread: Blitz decodes images inside `handler.bytes`.
        local_pool().spawn(Box::new(move || {
            deliver(&ctx, handler, url, Ok(bytes));
            ctx.wake();
        }));
        return;
    }
    {
        let Ok(mut map) = inflight().lock() else {
            handler.error(url, "fetch state poisoned".to_string());
            return;
        };
        if let Some(waiters) = map.get_mut(&url) {
            waiters.push(Waiter { handler, ctx });
            return;
        }
        map.insert(url.clone(), vec![Waiter { handler, ctx }]);
    }
    remote_pool().push(url);
}

fn run_remote(url: String) {
    let all_cancelled = inflight()
        .lock()
        .ok()
        .and_then(|m| m.get(&url).map(|w| w.iter().all(|w| w.ctx.cancelled())))
        .unwrap_or(true);
    let result = if all_cancelled {
        None
    } else {
        Some(http_get(&url).and_then(constrain_image))
    };
    if let Some(Ok(bytes)) = &result {
        cache_put(url.clone(), bytes.clone());
    }
    let waiters = inflight()
        .lock()
        .ok()
        .and_then(|mut m| m.remove(&url))
        .unwrap_or_default();
    match result {
        Some(result) => {
            for w in waiters {
                deliver(&w.ctx, w.handler, url.clone(), result.clone());
                w.ctx.wake();
            }
        }
        None => {
            // Skipped because every requester was gone; anyone who joined in
            // the meantime gets a fresh request.
            for w in waiters.into_iter().filter(|w| !w.ctx.cancelled()) {
                fetch_remote(url.clone(), w.handler, w.ctx);
            }
        }
    }
}

fn http_get(url: &str) -> Result<Bytes, String> {
    let resp = agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    let bytes = resp
        .into_body()
        .with_config()
        .limit(REMOTE_BODY_LIMIT)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    Ok(Bytes::from(bytes))
}

// ---------------------------------------------------------------------------
// data: and cid:
// ---------------------------------------------------------------------------

fn lenient_base64() -> GeneralPurpose {
    GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    )
}

pub fn decode_data_url(url: &str) -> Result<Bytes, String> {
    let rest = url.strip_prefix("data:").ok_or("Malformed data URI")?;
    let (meta, payload) = rest.split_once(',').ok_or("Malformed data URI")?;
    let payload = percent_decode(payload);
    if meta.to_ascii_lowercase().contains(";base64") {
        let cleaned: Vec<u8> = payload
            .into_iter()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        lenient_base64()
            .decode(&cleaned)
            .map(Bytes::from)
            .map_err(|e| format!("Invalid base64 data URI: {e}"))
    } else {
        Ok(Bytes::from(payload))
    }
}

/// `cid:part1.abc%40example.com` -> `part1.abc@example.com` (RFC 2392 URLs are
/// percent-encoded; some senders also wrap the id in angle brackets).
pub fn cid_from_url(url: &str) -> String {
    let raw = url.strip_prefix("cid:").unwrap_or(url);
    let decoded = String::from_utf8_lossy(&percent_decode(raw)).into_owned();
    decoded
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_string()
}

pub fn percent_decode(input: &str) -> Vec<u8> {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len() + 0
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

thread_local! {
    static LOCAL_DB: RefCell<Option<MailDb>> = const { RefCell::new(None) };
}

fn load_cid_cached(message_id: &str, cid: &str) -> Result<Bytes, String> {
    let key = format!("cid:{message_id}\u{0}{cid}");
    if let Some(bytes) = cache_get(&key) {
        return Ok(bytes);
    }
    let bytes = LOCAL_DB.with(|slot| -> Result<Bytes, String> {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(MailDb::open_default().map_err(|e| e.to_string())?);
        }
        let db = slot.as_ref().ok_or("database unavailable")?;
        match db.load_attachment_bytes(message_id, cid) {
            Ok(Some((_mime, data))) => Ok(Bytes::from(data)),
            Ok(None) => Err("Inline CID attachment not found".to_string()),
            Err(e) => Err(e.to_string()),
        }
    })?;
    let bytes = constrain_image(bytes)?;
    cache_put(key, bytes.clone());
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Image limits
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageAction {
    Keep,
    Downscale { width: u32, height: u32 },
    Refuse,
}

pub fn image_action(width: u32, height: u32) -> ImageAction {
    if width == 0 || height == 0 {
        return ImageAction::Refuse;
    }
    let pixels = width as u64 * height as u64;
    let side = width.max(height);
    if pixels > REFUSE_PIXELS || side > REFUSE_SIDE {
        return ImageAction::Refuse;
    }
    if pixels <= MAX_PIXELS && side <= MAX_SIDE {
        return ImageAction::Keep;
    }
    let by_side = MAX_SIDE as f64 / side as f64;
    let by_area = (MAX_PIXELS as f64 / pixels as f64).sqrt();
    let s = by_side.min(by_area);
    ImageAction::Downscale {
        width: ((width as f64 * s).floor() as u32).max(1),
        height: ((height as f64 * s).floor() as u32).max(1),
    }
}

/// Inspect an encoded payload's header and enforce the image limits. Payloads
/// that aren't a known raster format (CSS, fonts, SVG) pass through untouched.
pub fn constrain_image(bytes: Bytes) -> Result<Bytes, String> {
    if bytes.len() > MAX_ENCODED_BYTES {
        return Err(format!("resource too large ({} bytes)", bytes.len()));
    }
    let Ok(reader) = image::ImageReader::new(Cursor::new(&bytes[..])).with_guessed_format() else {
        return Ok(bytes);
    };
    if reader.format().is_none() {
        return Ok(bytes);
    }
    let Ok((w, h)) = reader.into_dimensions() else {
        // Let Blitz report the decode error (or try its SVG path).
        return Ok(bytes);
    };
    match image_action(w, h) {
        ImageAction::Keep => Ok(bytes),
        ImageAction::Refuse => Err(format!("image dimensions refused ({w}x{h})")),
        ImageAction::Downscale { width, height } => {
            let img = image::ImageReader::new(Cursor::new(&bytes[..]))
                .with_guessed_format()
                .map_err(|e| e.to_string())?
                .decode()
                .map_err(|e| e.to_string())?;
            let small = img.thumbnail_exact(width, height);
            let mut out = Vec::new();
            let encoder = image::codecs::png::PngEncoder::new_with_quality(
                &mut out,
                image::codecs::png::CompressionType::Fast,
                image::codecs::png::FilterType::NoFilter,
            );
            small.write_with_encoder(encoder).map_err(|e| e.to_string())?;
            Ok(Bytes::from(out))
        }
    }
}

// ---------------------------------------------------------------------------
// Byte-bounded LRU
// ---------------------------------------------------------------------------

pub struct ByteLru {
    cap: usize,
    used: usize,
    tick: u64,
    map: HashMap<String, (Bytes, u64)>,
    order: BTreeMap<u64, String>,
}

impl ByteLru {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            used: 0,
            tick: 0,
            map: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    pub fn used_bytes(&self) -> usize {
        self.used
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn get(&mut self, key: &str) -> Option<Bytes> {
        let (bytes, stamp) = self.map.get_mut(key)?;
        self.order.remove(stamp);
        self.tick += 1;
        *stamp = self.tick;
        self.order.insert(self.tick, key.to_string());
        Some(bytes.clone())
    }

    pub fn insert(&mut self, key: String, value: Bytes) {
        if let Some((old, stamp)) = self.map.remove(&key) {
            self.used -= old.len();
            self.order.remove(&stamp);
        }
        // Don't let a single huge entry flush the whole cache.
        if value.len() > self.cap / 4 {
            return;
        }
        self.tick += 1;
        self.used += value.len();
        self.order.insert(self.tick, key.clone());
        self.map.insert(key, (value, self.tick));
        while self.used > self.cap {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some((bytes, _)) = self.map.remove(&oldest) {
                self.used -= bytes.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(n: usize) -> Bytes {
        Bytes::from(vec![0u8; n])
    }

    #[test]
    fn lru_evicts_least_recently_used_by_bytes() {
        let mut lru = ByteLru::new(100);
        lru.insert("a".into(), b(20));
        lru.insert("b".into(), b(20));
        lru.insert("c".into(), b(20));
        assert_eq!(lru.used_bytes(), 60);
        // Touch "a" so "b" becomes the oldest.
        assert!(lru.get("a").is_some());
        lru.insert("d".into(), b(20));
        lru.insert("e".into(), b(20));
        assert_eq!(lru.used_bytes(), 100);
        lru.insert("f".into(), b(20));
        assert!(lru.get("b").is_none());
        assert!(lru.get("a").is_some());
        assert!(lru.get("f").is_some());
        assert!(lru.used_bytes() <= 100);
        assert_eq!(lru.len(), 5);
    }

    #[test]
    fn lru_replaces_and_skips_oversized() {
        let mut lru = ByteLru::new(100);
        lru.insert("a".into(), b(10));
        lru.insert("a".into(), b(15));
        assert_eq!(lru.used_bytes(), 15);
        assert_eq!(lru.len(), 1);
        // > cap / 4 is never cached (and removes any stale entry).
        lru.insert("a".into(), b(26));
        assert_eq!(lru.used_bytes(), 0);
        assert!(lru.get("a").is_none());
    }

    #[test]
    fn image_limits() {
        assert_eq!(image_action(600, 400), ImageAction::Keep);
        assert_eq!(image_action(4096, 3900), ImageAction::Keep);
        assert_eq!(image_action(0, 10), ImageAction::Refuse);
        assert_eq!(image_action(40_000, 10), ImageAction::Refuse);
        assert_eq!(image_action(10_000, 10_000), ImageAction::Refuse);
        // Too tall: fit the long side.
        match image_action(1000, 8000) {
            ImageAction::Downscale { width, height } => {
                assert_eq!(height, 4096);
                assert_eq!(width, 512);
            }
            other => panic!("unexpected {other:?}"),
        }
        // Too many pixels with sides under the cap can't happen (4096^2 < 16M + ε),
        // so check a wide one is bounded by both rules.
        match image_action(6000, 4000) {
            ImageAction::Downscale { width, height } => {
                assert!(width <= MAX_SIDE && height <= MAX_SIDE);
                assert!(width as u64 * height as u64 <= MAX_PIXELS);
                assert!((width as f64 / height as f64 - 1.5).abs() < 0.01);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn constrain_downscales_large_png() {
        let img = image::RgbaImage::from_pixel(5000, 100, image::Rgba([10, 20, 30, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let out = constrain_image(Bytes::from(png)).unwrap();
        let dims = image::ImageReader::new(Cursor::new(&out[..]))
            .with_guessed_format()
            .unwrap()
            .into_dimensions()
            .unwrap();
        assert_eq!(dims.0, 4096);
        assert_eq!(dims.1, 81);
        // Non-images pass through untouched.
        let css = Bytes::from_static(b"body { color: red }");
        assert_eq!(constrain_image(css.clone()).unwrap(), css);
    }

    #[test]
    fn fetch_queue_caps_each_host_and_lets_other_hosts_pass() {
        let mut q = FetchQueue::default();
        for i in 0..PER_HOST + 2 {
            q.waiting
                .push_back((url_host("https://slow.example/p"), format!("https://slow.example/{i}")));
        }
        q.waiting
            .push_back((url_host("https://cdn.example/a.png"), "https://cdn.example/a.png".into()));
        for _ in 0..PER_HOST {
            assert!(q.take().unwrap().1.starts_with("https://slow.example/"));
        }
        // The slow host is full: the later request to another host goes first.
        assert_eq!(q.take().unwrap().1, "https://cdn.example/a.png");
        assert!(q.take().is_none());
        q.finish(&url_host("https://slow.example/"));
        assert_eq!(q.take().unwrap().1, format!("https://slow.example/{PER_HOST}"));
        assert!(q.take().is_none());
    }

    #[test]
    fn url_host_includes_the_port() {
        assert_eq!(url_host("https://a.example/x.png"), "a.example:443");
        assert_eq!(url_host("http://a.example/x.png"), "a.example:80");
        assert_eq!(url_host("http://127.0.0.1:8080/x"), "127.0.0.1:8080");
    }

    #[test]
    fn data_and_cid_urls() {
        assert_eq!(&decode_data_url("data:text/plain,hi%20there").unwrap()[..], b"hi there");
        assert_eq!(&decode_data_url("data:image/png;base64,aGVs bG8=").unwrap()[..], b"hello");
        assert_eq!(&decode_data_url("data:image/png;base64,aGVsbG8").unwrap()[..], b"hello");
        assert!(decode_data_url("data:nocomma").is_err());
        assert_eq!(cid_from_url("cid:part1.abc%40example.com"), "part1.abc@example.com");
        assert_eq!(cid_from_url("cid:%3Cimg01@x%3E"), "img01@x");
        assert_eq!(cid_from_url("cid:logo"), "logo");
        assert_eq!(percent_decode("100%"), b"100%");
        assert_eq!(percent_decode("%zz%41"), b"%zzA");
    }
}
