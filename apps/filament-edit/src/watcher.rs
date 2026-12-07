//! File-system change notifications for workspace folders and open files.
//!
//! Every directory is watched non-recursively: the set comes from the folder
//! scans (which already skip `.git`, `node_modules`, and friends) plus the
//! parent folder of each open file. Watching a file's folder rather than the
//! file itself keeps working when another editor saves by writing a temporary
//! file and renaming it over the original.

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Paths reported since the last [`FsWatcher::take_changes`].
#[derive(Debug, Default)]
pub struct FsChanges {
    pub paths: HashSet<PathBuf>,
    /// The OS dropped events (queue overflow): everything must be re-read.
    pub rescan: bool,
}

impl FsChanges {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && !self.rescan
    }
}

pub struct FsWatcher {
    watcher: Option<RecommendedWatcher>,
    watched: HashSet<PathBuf>,
    pending: Arc<Mutex<FsChanges>>,
}

impl FsWatcher {
    /// Starts the watcher. The receiver gets a unit message whenever new
    /// changes are pending; drain them with [`FsWatcher::take_changes`].
    pub fn new() -> (Self, UnboundedReceiver<()>) {
        let (tx, rx) = unbounded();
        let pending = Arc::new(Mutex::new(FsChanges::default()));
        let watcher = Self::start(Arc::clone(&pending), tx);
        (
            Self {
                watcher,
                watched: HashSet::new(),
                pending,
            },
            rx,
        )
    }

    fn start(
        pending: Arc<Mutex<FsChanges>>,
        tx: UnboundedSender<()>,
    ) -> Option<RecommendedWatcher> {
        let handler = move |result: notify::Result<Event>| {
            let Ok(event) = result else {
                return;
            };
            let relevant = match event.kind {
                // Reads and opens do not change anything; a writer closing
                // the file marks the end of a save.
                EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
                EventKind::Access(_) => false,
                _ => true,
            };
            if !relevant && !event.need_rescan() {
                return;
            }
            if let Ok(mut changes) = pending.lock() {
                if event.need_rescan() {
                    changes.rescan = true;
                }
                changes.paths.extend(event.paths);
            }
            let _ = tx.unbounded_send(());
        };
        match notify::recommended_watcher(handler) {
            Ok(watcher) => Some(watcher),
            Err(err) => {
                eprintln!("filament-edit: file watching unavailable: {err}");
                None
            }
        }
    }

    #[cfg(test)]
    pub fn is_available(&self) -> bool {
        self.watcher.is_some()
    }

    /// Makes the watched set equal `desired`: new directories are watched and
    /// ones no longer needed are released. Directories that cannot be watched
    /// (deleted, or the OS watch limit is reached) are retried next time.
    pub fn sync(&mut self, desired: HashSet<PathBuf>) {
        let Some(watcher) = self.watcher.as_mut() else {
            return;
        };
        let stale: Vec<PathBuf> = self.watched.difference(&desired).cloned().collect();
        for dir in stale {
            // Fails harmlessly when the directory was already removed.
            let _ = watcher.unwatch(&dir);
            self.watched.remove(&dir);
        }
        for dir in desired {
            if self.watched.contains(&dir) {
                continue;
            }
            if watcher.watch(&dir, RecursiveMode::NonRecursive).is_ok() {
                self.watched.insert(dir);
            }
        }
    }

    pub fn take_changes(&self) -> FsChanges {
        self.pending
            .lock()
            .map(|mut changes| std::mem::take(&mut *changes))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn reports_new_files_in_watched_folder() {
        let dir = std::env::temp_dir().join(format!("filamentedit-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = md_core::files::canonicalize(&dir).unwrap();

        let (mut watcher, _rx) = FsWatcher::new();
        if !watcher.is_available() {
            return;
        }
        watcher.sync(HashSet::from([dir.clone()]));
        let file = dir.join("new.md");
        std::fs::write(&file, "hello").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = HashSet::new();
        while Instant::now() < deadline && !seen.contains(&file) {
            std::thread::sleep(Duration::from_millis(25));
            seen.extend(watcher.take_changes().paths);
        }
        assert!(seen.contains(&file), "watcher never reported {file:?}");

        watcher.sync(HashSet::new());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
