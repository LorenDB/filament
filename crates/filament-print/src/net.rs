//! Resource loading for printed documents.
//!
//! Every fetch a document starts goes through [`Tracker`], so printing can
//! wait for images (and stylesheets and fonts) before painting, up to a
//! deadline. [`LocalFiles`] is a provider for documents on disk.

use base64::Engine as _;
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, Url};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

/// Counts fetches that have not finished.
#[derive(Default)]
pub(crate) struct Tracker {
    pending: Mutex<usize>,
    idle: Condvar,
}

impl Tracker {
    fn begin(&self) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending += 1;
        }
    }

    fn end(&self) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending = pending.saturating_sub(1);
            if *pending == 0 {
                self.idle.notify_all();
            }
        }
    }

    pub(crate) fn pending(&self) -> usize {
        self.pending.lock().map(|p| *p).unwrap_or(0)
    }

    /// Waits until no fetch is running or `deadline` passes. Returns whether
    /// everything finished.
    pub(crate) fn wait_idle(&self, deadline: Instant) -> bool {
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        while *pending > 0 {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            match self.idle.wait_timeout(pending, deadline - now) {
                Ok((guard, _)) => pending = guard,
                Err(_) => return false,
            }
        }
        true
    }
}

/// Wraps the caller's provider so every fetch is counted until its handler
/// is used or dropped.
pub(crate) struct TrackingNet {
    pub inner: Arc<dyn NetProvider>,
    pub tracker: Arc<Tracker>,
}

impl NetProvider for TrackingNet {
    fn fetch(&self, doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        self.tracker.begin();
        let handler = Box::new(TrackedHandler {
            inner: Some(handler),
            tracker: self.tracker.clone(),
        });
        self.inner.fetch(doc_id, request, handler);
    }
}

struct TrackedHandler {
    inner: Option<Box<dyn NetHandler>>,
    tracker: Arc<Tracker>,
}

impl NetHandler for TrackedHandler {
    fn bytes(mut self: Box<Self>, resolved_url: String, bytes: Bytes) {
        // The fetch counts as running until the document has the result:
        // `self` is dropped (ending it) only after the inner handler returns.
        if let Some(inner) = self.inner.take() {
            inner.bytes(resolved_url, bytes);
        }
    }

    fn error(mut self: Box<Self>, url: String, error: String) {
        if let Some(inner) = self.inner.take() {
            inner.error(url, error);
        }
    }
}

impl Drop for TrackedHandler {
    fn drop(&mut self) {
        self.tracker.end();
    }
}

/// Files no larger than this are loaded.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Loads `file:` and `data:` URLs, and refuses everything else, so printing
/// a document on disk never touches the network. Loads run on their own
/// threads.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalFiles;

impl NetProvider for LocalFiles {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url;
        let job = move || {
            let name = url.to_string();
            match load_local(&url) {
                Ok(bytes) => handler.bytes(name, bytes),
                Err(err) => handler.error(name, err),
            }
        };
        // If the thread cannot start, the handler is dropped with the
        // closure, which ends the fetch.
        let _ = std::thread::Builder::new()
            .name("filament-print-file".into())
            .spawn(job);
    }
}

fn load_local(url: &Url) -> Result<Bytes, String> {
    match url.scheme() {
        "data" => decode_data_url(url.as_str()),
        "file" => {
            let path = url
                .to_file_path()
                .map_err(|()| format!("not a local path: {url}"))?;
            let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
            if !meta.is_file() {
                return Err(format!("not a file: {}", path.display()));
            }
            if meta.len() > MAX_FILE_BYTES {
                return Err(format!("too large to print: {}", path.display()));
            }
            std::fs::read(&path)
                .map(Bytes::from)
                .map_err(|e| e.to_string())
        }
        other => Err(format!("{other}: URLs are not loaded when printing")),
    }
}

/// Decodes a `data:` URL's payload (base64 or percent-encoded).
pub(crate) fn decode_data_url(url: &str) -> Result<Bytes, String> {
    let rest = url.strip_prefix("data:").ok_or("not a data: URL")?;
    let (meta, payload) = rest.split_once(',').ok_or("data: URL without a comma")?;
    if meta
        .rsplit(';')
        .next()
        .is_some_and(|last| last.eq_ignore_ascii_case("base64"))
    {
        let cleaned: String = percent_decode(payload)
            .into_iter()
            .map(char::from)
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        let engine = base64::engine::GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            base64::engine::GeneralPurposeConfig::new()
                .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
        );
        engine
            .decode(cleaned.trim_end_matches('='))
            .map(Bytes::from)
            .map_err(|e| e.to_string())
    } else {
        Ok(Bytes::from(percent_decode(payload)))
    }
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// The `file:` URL of a folder, with the trailing slash that makes relative
/// links inside a document resolve into it. `None` for a relative path.
pub fn file_base_url(dir: &Path) -> Option<String> {
    Url::from_directory_path(dir).ok().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn data_urls() {
        assert_eq!(
            decode_data_url("data:text/plain;base64,aGk=").unwrap(),
            Bytes::from_static(b"hi")
        );
        assert_eq!(
            decode_data_url("data:text/plain;base64,aG k").unwrap(),
            Bytes::from_static(b"hi")
        );
        assert_eq!(
            decode_data_url("data:,a%20b").unwrap(),
            Bytes::from_static(b"a b")
        );
        assert!(decode_data_url("data:nocomma").is_err());
    }

    #[test]
    fn base_url_ends_in_a_slash() {
        if cfg!(windows) {
            let url = file_base_url(Path::new(r"C:\tmp\some dir")).unwrap();
            assert_eq!(url, "file:///C:/tmp/some%20dir/");
        } else {
            let url = file_base_url(Path::new("/tmp/some dir")).unwrap();
            assert_eq!(url, "file:///tmp/some%20dir/");
        }
        assert!(file_base_url(Path::new("relative")).is_none());
    }

    struct Recorder(Arc<Mutex<Vec<String>>>);

    impl NetHandler for Recorder {
        fn bytes(self: Box<Self>, url: String, bytes: Bytes) {
            self.0
                .lock()
                .unwrap()
                .push(format!("{url} {}", String::from_utf8_lossy(&bytes)));
        }

        fn error(self: Box<Self>, url: String, error: String) {
            self.0.lock().unwrap().push(format!("{url} error {error}"));
        }
    }

    #[test]
    fn local_files_load_files_and_refuse_the_network() {
        let dir = std::env::temp_dir().join(format!("filament-print-net-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, "on disk").unwrap();

        let log = Arc::new(Mutex::new(Vec::new()));
        let tracker = Arc::new(Tracker::default());
        let net = TrackingNet {
            inner: Arc::new(LocalFiles),
            tracker: tracker.clone(),
        };
        for url in [
            Url::from_file_path(&file).unwrap(),
            Url::parse("https://example.com/pixel.png").unwrap(),
        ] {
            net.fetch(0, Request::get(url), Box::new(Recorder(log.clone())));
        }
        assert!(tracker.wait_idle(Instant::now() + Duration::from_secs(5)));
        assert_eq!(tracker.pending(), 0);
        let mut log = log.lock().unwrap().clone();
        log.sort();
        assert_eq!(log.len(), 2);
        assert!(log[0].ends_with("note.txt on disk"), "{log:?}");
        assert!(
            log[1].starts_with("https://example.com/pixel.png error"),
            "{log:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dropped_handlers_end_their_fetch() {
        struct Drops;
        impl NetProvider for Drops {
            fn fetch(&self, _: usize, _: Request, _handler: Box<dyn NetHandler>) {}
        }
        let tracker = Arc::new(Tracker::default());
        let net = TrackingNet {
            inner: Arc::new(Drops),
            tracker: tracker.clone(),
        };
        let log = Arc::new(Mutex::new(Vec::new()));
        net.fetch(
            0,
            Request::get(Url::parse("data:,x").unwrap()),
            Box::new(Recorder(log)),
        );
        assert_eq!(tracker.pending(), 0);
        assert!(tracker.wait_idle(Instant::now()));
    }
}
