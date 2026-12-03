//! Image attachments shown as pictures: which attachments count as pictures,
//! decoding them safely off the UI thread, the small cache of decoded
//! thumbnails, the reader's picture tiles and the composer's chip thumbnails.
//!
//! Attachments are untrusted. Only PNG, JPEG, GIF (its first frame), WebP and
//! BMP are decoded, recognised by their bytes and not their names; the input,
//! the picture's dimensions and the decoder's allocations are all capped, and
//! anything that fails stays an ordinary file chip. SVG is never rendered.
//! Decoding runs on one worker thread, one picture at a time, so a message full
//! of photos neither blocks the window nor holds many decoded photos at once.

use super::*;
use gpui::{Div, ObjectFit, RenderImage, Stateful, StyledImage, img};
use image::{DynamicImage, Frame, ImageDecoder, ImageFormat, RgbaImage};
use mail_core::Attachment;
use std::collections::BTreeMap;
use std::hash::Hash;
use std::io::Cursor;

/// The largest attachment decoded, in bytes.
pub(super) const MAX_PICTURE_BYTES: u64 = 40 * 1024 * 1024;
/// The widest or tallest picture decoded, in pixels.
const MAX_PICTURE_SIDE: u32 = 16_384;
/// The most memory one decode may take for its pixels.
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;
/// Longest side of a reader tile's thumbnail: a 160 px tile on a 2x screen.
pub(super) const TILE_THUMB_SIDE: u32 = 320;
/// Longest side of a composer chip's thumbnail.
const CHIP_THUMB_SIDE: u32 = 112;
/// Bounds of the thumbnail cache.
const MAX_CACHED_THUMBS: usize = 96;
const MAX_CACHED_THUMB_BYTES: usize = 48 * 1024 * 1024;
/// How long a picture whose bytes are not in the cache waits before it is
/// looked up again.
const MISSING_RETRY: Duration = Duration::from_secs(15);

const PICTURE_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/x-png",
    "image/apng",
    "image/jpeg",
    "image/jpg",
    "image/pjpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/x-bmp",
    "image/x-ms-bmp",
];

const PICTURE_EXTENSIONS: &[&str] = &[
    "png", "apng", "jpg", "jpeg", "jpe", "jfif", "gif", "webp", "bmp",
];

/// Media types that say nothing about the content, so the name decides.
const GENERIC_MIME_TYPES: &[&str] = &[
    "",
    "application/octet-stream",
    "binary/octet-stream",
    "application/binary",
    "application/unknown",
    "application/x-download",
    "application/force-download",
    "application/download",
];

fn has_picture_extension(name: &str) -> bool {
    Path::new(name.trim())
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            PICTURE_EXTENSIONS
                .iter()
                .any(|p| ext.eq_ignore_ascii_case(p))
        })
}

/// Whether an attachment is a picture worth decoding: a raster image type
/// (or a generic type with a picture's name) and not too large. SVG and other
/// `image/` types stay chips.
pub(super) fn is_picture(att: &Attachment) -> bool {
    if att.size_bytes > MAX_PICTURE_BYTES {
        return false;
    }
    let mime = att
        .mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if PICTURE_MIME_TYPES.contains(&mime.as_str()) {
        return true;
    }
    GENERIC_MIME_TYPES.contains(&mime.as_str()) && has_picture_extension(&att.filename)
}

/// Whether a file about to be sent looks like a picture, by its name.
pub(super) fn is_picture_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(has_picture_extension)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DecodeError {
    /// Over one of the size limits.
    TooLarge,
    /// Not one of the formats decoded.
    NotAPicture,
    Invalid(String),
}

/// A decoded picture, ready for GPUI.
pub(super) struct Decoded {
    /// BGRA with straight alpha, as GPUI draws images.
    pub pixels: RgbaImage,
    /// The picture's own size, upright.
    pub source: (u32, u32),
}

fn decode_failure(err: image::ImageError) -> DecodeError {
    match err {
        image::ImageError::Limits(_) => DecodeError::TooLarge,
        other => DecodeError::Invalid(other.to_string()),
    }
}

/// Decodes a picture and scales it down to fit `max_side` (never up), turned
/// upright by its EXIF orientation. Enforces every limit; never panics on bad
/// input.
pub(super) fn decode_picture(bytes: &[u8], max_side: u32) -> Result<Decoded, DecodeError> {
    if bytes.len() as u64 > MAX_PICTURE_BYTES {
        return Err(DecodeError::TooLarge);
    }
    let format = image::guess_format(bytes).map_err(|_| DecodeError::NotAPicture)?;
    if !matches!(
        format,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Gif
            | ImageFormat::WebP
            | ImageFormat::Bmp
    ) {
        return Err(DecodeError::NotAPicture);
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_PICTURE_SIDE);
    limits.max_image_height = Some(MAX_PICTURE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    // `into_decoder` checks the dimensions; the buffer's size is checked here.
    let mut decoder = reader.into_decoder().map_err(decode_failure)?;
    if decoder.total_bytes() > MAX_DECODE_ALLOC {
        return Err(DecodeError::TooLarge);
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).map_err(decode_failure)?;
    picture.apply_orientation(orientation);
    let source = (picture.width(), picture.height());
    if source.0 == 0 || source.1 == 0 {
        return Err(DecodeError::Invalid("empty image".to_string()));
    }
    let max_side = max_side.max(1);
    if source.0 > max_side || source.1 > max_side {
        picture = picture.thumbnail(max_side, max_side);
    }
    let mut pixels = picture.into_rgba8();
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Ok(Decoded { pixels, source })
}

/// A message's attachments with their part indexes.
type IndexedAttachments<'a> = Vec<(usize, &'a Attachment)>;

/// Which picture: an attachment of a cached message, or a file to be sent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum PictureRef {
    Part {
        message_id: String,
        part_index: usize,
    },
    File(PathBuf),
}

/// A picture at one size.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct PictureKey {
    pub picture: PictureRef,
    pub max_side: u32,
}

impl PictureKey {
    pub(super) fn part(message_id: &str, part_index: usize, max_side: u32) -> Self {
        Self {
            picture: PictureRef::Part {
                message_id: message_id.to_string(),
                part_index,
            },
            max_side,
        }
    }
}

/// A decoded picture as the UI keeps it.
#[derive(Clone)]
pub(super) struct Picture {
    pub image: Arc<RenderImage>,
    /// The picture's own size in pixels, upright.
    pub source: (u32, u32),
}

impl Picture {
    fn byte_len(&self) -> usize {
        let size = self.image.size(0);
        size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LoadFailure {
    /// The attachment's bytes are not in the mail cache (yet).
    NotStored,
    /// Unreadable, too large, or not a picture: it stays a chip.
    Unusable,
}

struct LoadJob {
    key: PictureKey,
    /// The attachment's name, to find it when its part index is stale.
    filename: String,
    /// A sample message: the bytes come from the sample inbox.
    demo: bool,
    /// The viewer's picture, decoded before any thumbnail waiting.
    full: bool,
}

pub(super) struct LoadDone {
    pub key: PictureKey,
    pub full: bool,
    pub result: Result<Picture, LoadFailure>,
}

/// Reads the bytes of `job`'s picture: from the sample inbox, the mail cache
/// (opened read-only, and kept open while jobs keep coming) or a file.
fn picture_bytes(job: &LoadJob, db: &mut Option<MailDb>) -> Result<Vec<u8>, LoadFailure> {
    match &job.key.picture {
        PictureRef::Part {
            message_id,
            part_index,
        } => {
            if job.demo {
                return mock::attachment_bytes(message_id, *part_index)
                    .map(|(_, bytes)| bytes)
                    .ok_or(LoadFailure::NotStored);
            }
            if db.is_none() {
                *db = Some(
                    MailDb::open_read_only(&MailDb::db_path())
                        .map_err(|_| LoadFailure::NotStored)?,
                );
            }
            let db = db.as_ref().ok_or(LoadFailure::NotStored)?;
            match db.load_attachment_by_index(message_id, *part_index) {
                Ok(Some((_, _, bytes))) => Ok(bytes),
                Ok(None) => match db.load_attachment_bytes(message_id, &job.filename) {
                    Ok(Some((_, bytes))) => Ok(bytes),
                    Ok(None) => Err(LoadFailure::NotStored),
                    Err(_) => Err(LoadFailure::Unusable),
                },
                Err(_) => Err(LoadFailure::Unusable),
            }
        }
        PictureRef::File(path) => {
            let len = std::fs::metadata(path)
                .map_err(|_| LoadFailure::Unusable)?
                .len();
            if len > MAX_PICTURE_BYTES {
                return Err(LoadFailure::Unusable);
            }
            std::fs::read(path).map_err(|_| LoadFailure::Unusable)
        }
    }
}

fn load_picture(job: &LoadJob, db: &mut Option<MailDb>) -> Result<Picture, LoadFailure> {
    let bytes = picture_bytes(job, db)?;
    let decoded = decode_picture(&bytes, job.key.max_side).map_err(|_| LoadFailure::Unusable)?;
    Ok(Picture {
        image: Arc::new(RenderImage::new(smallvec::smallvec![Frame::new(
            decoded.pixels
        )])),
        source: decoded.source,
    })
}

/// The decoding thread: takes the viewer's picture first, then thumbnails in
/// the order they were asked for. Ends when the app drops its sender.
fn run_picture_worker(jobs: flume::Receiver<LoadJob>, done: flume::Sender<LoadDone>) {
    let mut queue: Vec<LoadJob> = Vec::new();
    let mut db: Option<MailDb> = None;
    loop {
        if queue.is_empty() {
            // Idle: let go of the cache, so the next read sees it fresh.
            db = None;
            match jobs.recv() {
                Ok(job) => queue.push(job),
                Err(_) => return,
            }
        }
        queue.extend(jobs.try_iter());
        let next = queue.iter().position(|j| j.full).unwrap_or(0);
        let job = queue.remove(next);
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load_picture(&job, &mut db)))
                .unwrap_or(Err(LoadFailure::Unusable));
        let reply = LoadDone {
            key: job.key,
            full: job.full,
            result,
        };
        if done.send(reply).is_err() {
            return;
        }
    }
}

/// A least-recently-used map bounded by entry count and by bytes.
pub(super) struct BoundedLru<K, V> {
    max_entries: usize,
    max_bytes: usize,
    bytes: usize,
    tick: u64,
    entries: HashMap<K, (V, usize, u64)>,
    order: BTreeMap<u64, K>,
}

impl<K: Clone + Eq + Hash, V> BoundedLru<K, V> {
    pub(super) fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            max_bytes,
            bytes: 0,
            tick: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    /// The value for `key`, now the most recently used.
    pub(super) fn get(&mut self, key: &K) -> Option<&V> {
        self.tick += 1;
        let tick = self.tick;
        let (_, _, stamp) = self.entries.get_mut(key)?;
        self.order.remove(stamp);
        *stamp = tick;
        self.order.insert(tick, key.clone());
        self.entries.get(key).map(|(v, _, _)| v)
    }

    /// Adds `value` (`bytes` large) as the most recently used. Returns what
    /// left: a value it replaced and the least recently used ones over the
    /// bounds. The newest entry always stays.
    pub(super) fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<V> {
        let mut gone = Vec::new();
        if let Some((old, old_bytes, stamp)) = self.entries.remove(&key) {
            self.order.remove(&stamp);
            self.bytes -= old_bytes;
            gone.push(old);
        }
        self.tick += 1;
        self.bytes += bytes;
        self.order.insert(self.tick, key.clone());
        self.entries.insert(key, (value, bytes, self.tick));
        while self.entries.len() > 1
            && (self.entries.len() > self.max_entries || self.bytes > self.max_bytes)
        {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some((value, bytes, _)) = self.entries.remove(&oldest) {
                self.bytes -= bytes;
                gone.push(value);
            }
        }
        gone
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.bytes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoadState {
    Loading,
    Missing(Instant),
    Failed,
}

/// What to draw for a picture.
#[derive(Clone)]
pub(super) enum PictureState {
    Ready(Picture),
    Loading,
    /// Its bytes are not in the mail cache yet.
    Missing,
    /// It could not be shown: show the file chip instead.
    Failed,
}

/// The decoded thumbnails and the worker that decodes them.
pub(super) struct Pictures {
    cache: BoundedLru<PictureKey, Picture>,
    states: HashMap<PictureKey, LoadState>,
    jobs: Option<flume::Sender<LoadJob>>,
}

impl Default for Pictures {
    fn default() -> Self {
        Self {
            cache: BoundedLru::new(MAX_CACHED_THUMBS, MAX_CACHED_THUMB_BYTES),
            states: HashMap::new(),
            jobs: None,
        }
    }
}

impl Pictures {
    /// Whether a picture is known not to decode.
    fn failed(&self, key: &PictureKey) -> bool {
        self.states.get(key) == Some(&LoadState::Failed)
    }

    /// The picture if it is cached; otherwise its state, asking the worker for
    /// it when nobody has yet.
    fn lookup(
        &mut self,
        key: &PictureKey,
        filename: &str,
        demo: bool,
        cx: &mut Context<MailApp>,
    ) -> PictureState {
        if let Some(picture) = self.cache.get(key) {
            return PictureState::Ready(picture.clone());
        }
        match self.states.get(key) {
            Some(LoadState::Loading) => return PictureState::Loading,
            Some(LoadState::Failed) => return PictureState::Failed,
            Some(LoadState::Missing(since)) if since.elapsed() < MISSING_RETRY => {
                return PictureState::Missing;
            }
            _ => {}
        }
        let was_missing = matches!(self.states.get(key), Some(LoadState::Missing(_)));
        self.send(
            LoadJob {
                key: key.clone(),
                filename: filename.to_string(),
                demo,
                full: false,
            },
            cx,
        );
        self.states.insert(key.clone(), LoadState::Loading);
        if was_missing {
            PictureState::Missing
        } else {
            PictureState::Loading
        }
    }

    /// The cached thumbnail of a picture, without asking for one.
    pub(super) fn cached(&mut self, key: &PictureKey) -> Option<Picture> {
        self.cache.get(key).cloned()
    }

    fn send(&mut self, job: LoadJob, cx: &mut Context<MailApp>) {
        let jobs = self.jobs.get_or_insert_with(|| start_picture_worker(cx));
        if jobs.send(job).is_err() {
            // The worker is gone (it could not start): try a fresh one next time.
            self.jobs = None;
        }
    }

    /// Files a finished thumbnail. Returns images the cache let go of, whose
    /// GPU copies the caller frees.
    fn finish(&mut self, done: LoadDone) -> Vec<Arc<RenderImage>> {
        match done.result {
            Ok(picture) => {
                self.states.remove(&done.key);
                let bytes = picture.byte_len();
                self.cache
                    .insert(done.key, picture, bytes)
                    .into_iter()
                    .map(|p| p.image)
                    .collect()
            }
            Err(LoadFailure::NotStored) => {
                self.states
                    .insert(done.key, LoadState::Missing(Instant::now()));
                Vec::new()
            }
            Err(LoadFailure::Unusable) => {
                self.states.insert(done.key, LoadState::Failed);
                Vec::new()
            }
        }
    }
}

/// Starts the decoding thread and the task that brings its pictures back to
/// the app. Returns where to send jobs.
fn start_picture_worker(cx: &mut Context<MailApp>) -> flume::Sender<LoadJob> {
    let (jobs_tx, jobs_rx) = flume::unbounded::<LoadJob>();
    let (done_tx, done_rx) = flume::unbounded::<LoadDone>();
    let started = std::thread::Builder::new()
        .name("filament-pictures".to_string())
        .spawn(move || run_picture_worker(jobs_rx, done_tx));
    if started.is_err() {
        // `jobs_rx` is gone with the closure, so sends fail and pictures stay chips.
        return jobs_tx;
    }
    cx.spawn(async move |this, cx| {
        while let Ok(first) = done_rx.recv_async().await {
            let mut batch = vec![first];
            batch.extend(done_rx.try_iter());
            if this
                .update(cx, |app, cx| app.apply_pictures(batch, cx))
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
    jobs_tx
}

impl MailApp {
    /// A picture's state, asking for it to be decoded when nobody has yet.
    pub(super) fn picture_state(
        &self,
        key: &PictureKey,
        filename: &str,
        cx: &mut Context<Self>,
    ) -> PictureState {
        let demo = self.demo_mode && matches!(key.picture, PictureRef::Part { .. });
        self.pictures.borrow_mut().lookup(key, filename, demo, cx)
    }

    /// Asks for the viewer's large decode of a picture, ahead of thumbnails.
    pub(super) fn request_full_picture(
        &self,
        key: PictureKey,
        filename: &str,
        cx: &mut Context<Self>,
    ) {
        let job = LoadJob {
            key,
            filename: filename.to_string(),
            demo: self.demo_mode,
            full: true,
        };
        self.pictures.borrow_mut().send(job, cx);
    }

    /// Takes decoded pictures from the worker.
    fn apply_pictures(&mut self, batch: Vec<LoadDone>, cx: &mut Context<Self>) {
        let mut freed = Vec::new();
        for done in batch {
            if done.full {
                if let Some(viewer) = self.image_viewer.as_mut() {
                    freed.extend(viewer.take_full(done));
                }
                continue;
            }
            freed.extend(self.pictures.borrow_mut().finish(done));
        }
        for image in freed {
            cx.drop_image(image, None);
        }
        cx.notify();
    }

    /// Splits a message's attachments (as `visible_attachments_indexed` gives
    /// them) into pictures, shown as tiles, and the rest, shown as chips. A
    /// picture that failed to decode goes back among the chips.
    pub(super) fn split_picture_attachments<'a>(
        &self,
        message_id: &str,
        attachments: IndexedAttachments<'a>,
    ) -> (IndexedAttachments<'a>, IndexedAttachments<'a>) {
        let pictures = self.pictures.borrow();
        attachments.into_iter().partition(|(part_index, att)| {
            is_picture(att)
                && !pictures.failed(&PictureKey::part(message_id, *part_index, TILE_THUMB_SIDE))
        })
    }

    /// How the reader lays tiles out: on a desktop, tiles about 150 px wide
    /// that wrap; on a phone, rows of two or three that share the width.
    /// Returns the tiles to a row (0 to wrap) and a tile's width, which on a
    /// phone is an estimate for the picture box's height.
    fn picture_tile_layout(&self, theme: &FilamentTheme) -> (usize, f32) {
        if !self.mobile_layout {
            return (0, theme.sf(152.0));
        }
        let gap = 8.0;
        // The phone reader's padding (12 px a side) and the window's own edges.
        let room = (self.reader_width - 40.0).max(200.0);
        let three = (room - 2.0 * gap) / 3.0;
        if three >= 100.0 {
            (3, three.floor())
        } else {
            (2, ((room - gap) / 2.0).floor())
        }
    }

    /// A message's pictures as tiles: the picture fitted in its box, the name
    /// and size under it. A click opens the viewer; the right-click menu is
    /// the file chip's.
    pub(super) fn render_picture_tiles(
        &self,
        msg: &Message,
        pictures: &[(usize, &Attachment)],
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (per_row, tile_w) = self.picture_tile_layout(theme);
        let box_h = (tile_w * 0.75).round();
        let mut tiles: Vec<Stateful<Div>> = Vec::with_capacity(pictures.len());
        for (part_index, att) in pictures {
            let part_index = *part_index;
            let key = PictureKey::part(&msg.id, part_index, TILE_THUMB_SIDE);
            let state = self.picture_state(&key, &att.filename, cx);
            let (hover_border, pressed) = (theme.ink, theme.pressed);
            let picture: AnyElement = match state {
                PictureState::Ready(picture) => img(picture.image)
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                PictureState::Loading | PictureState::Failed => div().into_any_element(),
                PictureState::Missing => div()
                    .px(px(8.0))
                    .text_color(theme.mute)
                    .text_size(theme.sz(11.0))
                    .text_center()
                    .child("Not downloaded yet")
                    .into_any_element(),
            };
            let msg_id = msg.id.clone();
            tiles.push(
                div()
                    .id(SharedString::from(format!(
                        "att-pic-{}-{part_index}",
                        msg.id
                    )))
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(theme.line2)
                    .bg(theme.surf)
                    .cursor_pointer()
                    .hover(move |s| s.border_color(hover_border))
                    .active(move |s| s.bg(pressed))
                    .fl_focusable(theme)
                    .context_menu(
                        ContextTarget::Attachment {
                            message_id: msg.id.clone(),
                            part_index,
                            filename: att.filename.clone(),
                        },
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_image_viewer(&msg_id, part_index, window, cx);
                    }))
                    .child(
                        div()
                            .w_full()
                            .h(px(box_h))
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .bg(theme.surf2)
                            .child(picture),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(6.0))
                            .flex()
                            .flex_col()
                            .border_t_1()
                            .border_color(theme.line)
                            .child(
                                div()
                                    .text_color(theme.ink)
                                    .text_size(theme.sz(12.0))
                                    .line_height(theme.sz(16.0))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(att.filename.clone()),
                            )
                            .child(
                                div()
                                    .text_color(theme.mute)
                                    .text_size(theme.sz(11.0))
                                    .line_height(theme.sz(14.0))
                                    .child(att.human_size()),
                            ),
                    ),
            );
        }
        if per_row == 0 {
            return div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .children(tiles.into_iter().map(|tile| tile.w(px(tile_w))))
                .into_any_element();
        }
        // Rows share the width; the last row keeps its tiles the same size.
        let mut rows = div().flex().flex_col().gap(px(8.0));
        let mut tiles = tiles.into_iter().peekable();
        while tiles.peek().is_some() {
            let row_tiles: Vec<_> = tiles.by_ref().take(per_row).collect();
            let spacers = per_row - row_tiles.len();
            rows = rows.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.0))
                    .children(row_tiles.into_iter().map(|tile| tile.flex_1().min_w_0()))
                    .children((0..spacers).map(|_| div().flex_1())),
            );
        }
        rows.into_any_element()
    }

    /// The chip of a file about to be sent: with the picture in place of the
    /// paperclip when the file is a picture that decodes.
    pub(super) fn outgoing_attachment_chip(
        &self,
        id: SharedString,
        path: &Path,
        label: String,
        theme: &FilamentTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let state = if is_picture_path(path) {
            let key = PictureKey {
                picture: PictureRef::File(path.to_path_buf()),
                max_side: CHIP_THUMB_SIDE,
            };
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            self.picture_state(&key, name, cx)
        } else {
            PictureState::Failed
        };
        let thumb = match state {
            PictureState::Ready(picture) => img(picture.image)
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            PictureState::Loading => div().into_any_element(),
            PictureState::Missing | PictureState::Failed => {
                return fl_button_with_icon(
                    id,
                    Icon::Paperclip,
                    label,
                    None,
                    ButtonVariant::Secondary,
                    theme,
                )
                .h(theme.target(32.0));
            }
        };
        let side = theme.sp(40.0);
        filament_ui::fl_button_with_leading(
            id,
            Some(
                div()
                    .flex_shrink_0()
                    .w(side)
                    .h(side)
                    .bg(theme.surf2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(thumb)
                    .into_any_element(),
            ),
            label,
            None,
            ButtonVariant::Secondary,
            theme,
        )
        .h(theme.target(48.0))
        .pl(px(4.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn att(filename: &str, mime: &str) -> Attachment {
        Attachment {
            filename: filename.to_string(),
            mime_type: mime.to_string(),
            size_bytes: 1000,
            ..Default::default()
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 40, 255])
        });
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn pictures_are_raster_types_or_generic_types_with_picture_names() {
        assert!(is_picture(&att("a.png", "image/png")));
        assert!(is_picture(&att("photo", "IMAGE/JPEG; name=photo")));
        assert!(is_picture(&att("x.gif", "image/gif")));
        assert!(is_picture(&att("x.webp", "image/webp")));
        assert!(is_picture(&att("x.bmp", "image/x-ms-bmp")));
        assert!(is_picture(&att("IMG_0042.JPG", "application/octet-stream")));
        assert!(is_picture(&att("scan.jpeg", "")));
        // SVG is never rendered, whatever it is called.
        assert!(!is_picture(&att("logo.svg", "image/svg+xml")));
        assert!(!is_picture(&att("logo.png", "image/svg+xml")));
        assert!(!is_picture(&att("logo.svg", "application/octet-stream")));
        // Other image types and named documents stay chips.
        assert!(!is_picture(&att("scan.tiff", "image/tiff")));
        assert!(!is_picture(&att("IMG_1.HEIC", "image/heic")));
        assert!(!is_picture(&att("notes.png", "application/pdf")));
        assert!(!is_picture(&att("report.pdf", "application/octet-stream")));
        let mut huge = att("big.png", "image/png");
        huge.size_bytes = MAX_PICTURE_BYTES + 1;
        assert!(!is_picture(&huge));

        assert!(is_picture_path(Path::new("/tmp/pasted image.PNG")));
        assert!(is_picture_path(Path::new("photo.jpg")));
        assert!(!is_picture_path(Path::new("drawing.svg")));
        assert!(!is_picture_path(Path::new("archive.png.zip")));
        assert!(!is_picture_path(Path::new("noextension")));
    }

    #[test]
    fn inline_parts_shown_in_the_body_are_not_tiles() {
        let msg = Message {
            raw_html: Some(r#"<p>Hi <img src="cid:logo@x"></p>"#.to_string()),
            attachments: vec![
                Attachment {
                    content_id: Some("logo@x".to_string()),
                    inline: true,
                    ..att("logo.png", "image/png")
                },
                Attachment {
                    content_id: Some("photo@x".to_string()),
                    inline: true,
                    ..att("photo.jpg", "image/jpeg")
                },
                att("notes.pdf", "application/pdf"),
            ],
            ..Default::default()
        };
        let (pictures, rest): (Vec<_>, Vec<_>) = msg
            .visible_attachments_indexed()
            .into_iter()
            .partition(|(_, a)| is_picture(a));
        // The logo is drawn in the body; the unreferenced inline photo is a tile.
        assert_eq!(
            pictures.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
            vec![1]
        );
        assert_eq!(rest.iter().map(|(i, _)| *i).collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn decoding_fits_the_longest_side_and_keeps_the_aspect() {
        let decoded = decode_picture(&png(800, 400), 320).unwrap();
        assert_eq!(decoded.source, (800, 400));
        assert_eq!(decoded.pixels.dimensions(), (320, 160));

        let tall = decode_picture(&png(90, 300), 120).unwrap();
        assert_eq!(tall.pixels.dimensions(), (36, 120));
        // Small pictures are not scaled up.
        let small = decode_picture(&png(40, 30), 320).unwrap();
        assert_eq!(small.pixels.dimensions(), (40, 30));
        assert_eq!(small.source, (40, 30));
        // Red and blue swap places for GPUI: RGBA (1, 2, 40) is BGRA (40, 2, 1).
        assert_eq!(
            &small.pixels.as_raw()[4 * (2 * 40 + 1)..][..4],
            &[40, 2, 1, 255]
        );
    }

    #[test]
    fn decoding_refuses_hostile_input_without_panicking() {
        assert_eq!(
            decode_picture(b"", 320).err(),
            Some(DecodeError::NotAPicture)
        );
        assert_eq!(
            decode_picture(b"definitely not a picture", 320).err(),
            Some(DecodeError::NotAPicture)
        );
        assert_eq!(
            decode_picture(br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#, 320).err(),
            Some(DecodeError::NotAPicture)
        );
        // A truncated PNG.
        let whole = png(64, 64);
        assert!(decode_picture(&whole[..whole.len() / 2], 320).is_err());
        assert!(decode_picture(&whole[..20], 320).is_err());

        // A header claiming 20000 x 20000 pixels is refused before any decoding.
        let mut huge = whole.clone();
        huge[16..20].copy_from_slice(&20_000u32.to_be_bytes());
        huge[20..24].copy_from_slice(&20_000u32.to_be_bytes());
        let ihdr_crc = png_crc(&huge[12..29]);
        huge[29..33].copy_from_slice(&ihdr_crc.to_be_bytes());
        assert_eq!(
            decode_picture(&huge, 320).err(),
            Some(DecodeError::TooLarge)
        );

        // Within the side limit, but over the memory limit: 16000 x 16000 RGBA.
        let mut wide = whole.clone();
        wide[16..20].copy_from_slice(&16_000u32.to_be_bytes());
        wide[20..24].copy_from_slice(&16_000u32.to_be_bytes());
        let ihdr_crc = png_crc(&wide[12..29]);
        wide[29..33].copy_from_slice(&ihdr_crc.to_be_bytes());
        assert_eq!(
            decode_picture(&wide, 320).err(),
            Some(DecodeError::TooLarge)
        );

        let mut oversized = vec![0u8; MAX_PICTURE_BYTES as usize + 1];
        oversized[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        assert_eq!(
            decode_picture(&oversized, 320).err(),
            Some(DecodeError::TooLarge)
        );
    }

    /// The PNG CRC of a chunk's type and data.
    fn png_crc(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in bytes {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    0xedb8_8320 ^ (crc >> 1)
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn a_cached_picture_loads_from_the_mail_cache_by_part_index() {
        use base64::Engine;
        let dir = std::env::temp_dir().join(format!("filament-pictures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mail.db");
        let photo = base64::engine::general_purpose::STANDARD.encode(png(600, 300));
        let raw = format!(
            "Message-ID: <pics@example.com>\r\nFrom: A <a@example.com>\r\nTo: b@example.com\r\n\
             Subject: Photos\r\nDate: Mon, 2 Mar 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n\
             --b1\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n\
             --b1\r\nContent-Type: application/pdf; name=\"notes.pdf\"\r\n\
             Content-Disposition: attachment; filename=\"notes.pdf\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n\
             --b1\r\nContent-Type: image/png; name=\"pier.png\"\r\n\
             Content-Disposition: attachment; filename=\"pier.png\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{photo}\r\n--b1--\r\n"
        );
        let parsed = mail_core::mime::parse_rfc822(
            raw.as_bytes(),
            "acct",
            FolderRole::Inbox,
            "INBOX",
            7,
            true,
            false,
        );
        let mut db = MailDb::open(&path).unwrap();
        db.upsert_parsed_email(&parsed).unwrap();
        drop(db);

        let atts: Vec<_> = parsed.attachments.iter().map(|a| a.meta.clone()).collect();
        let part_index = atts.iter().position(|a| a.filename == "pier.png").unwrap();
        assert!(is_picture(&atts[part_index]));
        assert!(!is_picture(&atts[1 - part_index]));

        let mut ro = Some(MailDb::open_read_only(&path).unwrap());
        let job = |part_index: usize, filename: &str| LoadJob {
            key: PictureKey::part(&parsed.id, part_index, TILE_THUMB_SIDE),
            filename: filename.to_string(),
            demo: false,
            full: false,
        };
        let picture = load_picture(&job(part_index, "pier.png"), &mut ro).unwrap();
        assert_eq!(picture.source, (600, 300));
        let size = picture.image.size(0);
        assert_eq!((size.width.0, size.height.0), (320, 160));
        // A stale part index still finds the picture by its name.
        assert!(load_picture(&job(9, "pier.png"), &mut ro).is_ok());
        // The PDF is no picture, and a part that is not there is not stored.
        assert_eq!(
            load_picture(&job(1 - part_index, "notes.pdf"), &mut ro).err(),
            Some(LoadFailure::Unusable)
        );
        assert_eq!(
            load_picture(&job(9, "gone.png"), &mut ro).err(),
            Some(LoadFailure::NotStored)
        );
        drop(ro);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sample_pictures_decode() {
        for part_index in 1..=3 {
            let (_, bytes) = mock::attachment_bytes("msg-104", part_index).unwrap();
            let decoded = decode_picture(&bytes, TILE_THUMB_SIDE).unwrap();
            let (w, h) = decoded.pixels.dimensions();
            assert_eq!(w.max(h), TILE_THUMB_SIDE);
        }
    }

    #[test]
    fn lru_keeps_within_count_and_bytes() {
        let mut lru: BoundedLru<u32, &str> = BoundedLru::new(3, 100);
        assert!(lru.insert(1, "a", 10).is_empty());
        assert!(lru.insert(2, "b", 10).is_empty());
        assert!(lru.insert(3, "c", 10).is_empty());
        // Using 1 makes 2 the oldest.
        assert_eq!(lru.get(&1), Some(&"a"));
        assert_eq!(lru.insert(4, "d", 10), vec!["b"]);
        assert_eq!(lru.len(), 3);
        assert!(lru.get(&2).is_none());

        // Bytes: an 85-byte entry pushes out the oldest until it fits.
        assert_eq!(lru.insert(5, "e", 85), vec!["c", "a"]);
        assert_eq!(lru.bytes(), 95);
        assert_eq!(lru.len(), 2);

        // Replacing a key hands back the old value and its bytes.
        assert_eq!(lru.insert(5, "E", 20), vec!["e"]);
        assert_eq!(lru.bytes(), 30);

        // One entry over the byte bound still stays: it is the newest.
        assert_eq!(lru.insert(6, "f", 500), vec!["d", "E"]);
        assert_eq!(lru.len(), 1);
        assert_eq!(lru.get(&6), Some(&"f"));
    }
}
