//! Copies of unsaved text, so that a crash, a power cut or a killed process
//! costs at most the last moments of typing.
//!
//! Each running Edit keeps its copies in a folder of its own under the
//! recovery folder (`$XDG_STATE_HOME/filamentedit/recovery/<instance>/`),
//! holding a lock on it while it runs: one `<key>.md` file per document with
//! unsaved changes, a `<key>.base.md` with the file's contents those changes
//! are based on, and an `index.toml` saying which file each one is for and
//! when it was taken. A folder whose lock is free belongs to an Edit that
//! did not close normally, and is offered back by the next one
//! ([`find_orphans`]). Closing normally removes the folder.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const INDEX_FILE: &str = "index.toml";
const LOCK_FILE: &str = "lock";
const TEXT_SUFFIX: &str = ".md";
const BASE_SUFFIX: &str = ".base.md";

/// `recovery` in [`crate::config::state_dir`].
pub fn recovery_dir() -> Option<PathBuf> {
    Some(crate::config::state_dir()?.join("recovery"))
}

/// A stable 64-bit FNV-1a hash of `text`, to tell versions of a file apart
/// (not a cryptographic hash).
pub fn content_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// A key no other snapshot has, for the document numbered `n` by the
/// instance whose folder is `instance_dir` ([`RecoveryStore::dir`]).
pub fn new_key(instance_dir: &Path, n: u64) -> String {
    let instance = instance_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("{instance}-{n}")
}

fn hash_hex(text: &str) -> String {
    format!("{:016x}", content_hash(text))
}

/// What a snapshot is of, as recorded in the index.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecoveryEntry {
    pub key: String,
    /// The document's file; `None` for an untitled document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// An untitled document's number ("Untitled-2.md").
    #[serde(default)]
    pub untitled_index: usize,
    /// When the snapshot was taken, in seconds since the Unix epoch.
    #[serde(default)]
    pub saved_at: i64,
    /// [`content_hash`] of the snapshot's text, in hex.
    #[serde(default)]
    pub text_hash: String,
    /// [`content_hash`] of the file's contents the unsaved changes are based
    /// on (the file as it was last loaded or saved), in hex.
    #[serde(default)]
    pub base_hash: String,
    /// The file did not exist yet when the snapshot was taken.
    #[serde(default)]
    pub not_created: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Index {
    #[serde(default)]
    entries: Vec<RecoveryEntry>,
}

/// One document's unsaved state, to be stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub key: String,
    pub path: Option<PathBuf>,
    pub untitled_index: usize,
    /// The text in the editor.
    pub text: String,
    /// The file's contents as last loaded or saved (empty for an untitled
    /// document).
    pub base: String,
    pub not_created: bool,
}

/// A snapshot found after a crash.
#[derive(Debug, Clone, PartialEq)]
pub struct Recovered {
    pub entry: RecoveryEntry,
    pub text: String,
    /// The file's contents the text was based on: when the file no longer
    /// holds this, it changed since the snapshot was taken.
    pub base: String,
}

/// This instance's snapshots.
pub struct RecoveryStore {
    dir: PathBuf,
    /// Held while this instance runs, so no other one adopts its snapshots.
    _lock: Option<File>,
    entries: Vec<RecoveryEntry>,
}

impl RecoveryStore {
    /// Creates this instance's folder under `root`, and locks it.
    pub fn create(root: &Path) -> std::io::Result<Self> {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or_default();
        let dir = root.join(format!("{millis}-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(LOCK_FILE))?;
        // Where locks are not supported, snapshots go unprotected rather than
        // not at all.
        let lock = lock.try_lock().is_ok().then_some(lock);
        Ok(Self {
            dir,
            _lock: lock,
            entries: Vec::new(),
        })
    }

    /// This instance's folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn entries(&self) -> &[RecoveryEntry] {
        &self.entries
    }

    /// Stores (or replaces) the snapshot under `snapshot.key`.
    pub fn put(&mut self, snapshot: &Snapshot) -> std::io::Result<()> {
        if !valid_key(&snapshot.key) {
            return Err(std::io::Error::other(format!(
                "invalid recovery key {:?}",
                snapshot.key
            )));
        }
        let entry = RecoveryEntry {
            key: snapshot.key.clone(),
            path: snapshot.path.clone(),
            untitled_index: snapshot.untitled_index,
            saved_at: unix_now(),
            text_hash: hash_hex(&snapshot.text),
            base_hash: hash_hex(&snapshot.base),
            not_created: snapshot.not_created,
        };
        let previous = self.entries.iter().position(|e| e.key == entry.key);
        let base_changed = previous.is_none_or(|i| self.entries[i].base_hash != entry.base_hash);
        // The text first: until the index lists it, a text file is still
        // offered back (as an untitled document).
        crate::files::write_atomic(&self.text_path(&entry.key), snapshot.text.as_bytes())?;
        if base_changed {
            let base_path = self.base_path(&entry.key);
            if snapshot.base.is_empty() {
                remove_if_present(&base_path)?;
            } else {
                crate::files::write_atomic(&base_path, snapshot.base.as_bytes())?;
            }
        }
        match previous {
            Some(i) => self.entries[i] = entry,
            None => self.entries.push(entry),
        }
        self.write_index()
    }

    /// Forgets the snapshot under `key`.
    pub fn remove(&mut self, key: &str) -> std::io::Result<()> {
        let Some(i) = self.entries.iter().position(|e| e.key == key) else {
            return Ok(());
        };
        let entry = self.entries.remove(i);
        remove_if_present(&self.text_path(&entry.key))?;
        remove_if_present(&self.base_path(&entry.key))?;
        self.write_index()
    }

    /// Removes this instance's folder and every snapshot in it, for a normal
    /// exit (everything was saved, or the person chose to discard it).
    pub fn discard(self) -> std::io::Result<()> {
        match remove_locked_dir(&self.dir, self._lock) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }

    fn text_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}{TEXT_SUFFIX}"))
    }

    fn base_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}{BASE_SUFFIX}"))
    }

    fn write_index(&self) -> std::io::Result<()> {
        let index = Index {
            entries: self.entries.clone(),
        };
        let raw = toml::to_string_pretty(&index).map_err(std::io::Error::other)?;
        crate::files::write_atomic(&self.dir.join(INDEX_FILE), raw.as_bytes())
    }
}

/// Snapshots left behind by instances that are no longer running.
#[derive(Default)]
pub struct Orphans {
    /// Their folders, each locked while this is held.
    dirs: Vec<(PathBuf, Option<File>)>,
    /// One per document: when several were left for the same file, the
    /// newest.
    pub recovered: Vec<Recovered>,
}

impl Orphans {
    /// Deletes the orphaned folders, once their snapshots are safe
    /// elsewhere.
    pub fn remove(self) {
        for (dir, lock) in self.dirs {
            let _ = remove_locked_dir(&dir, lock);
        }
    }
}

/// Removes an instance's folder: its snapshots while `lock` is still held,
/// then the lock file and the folder. Windows can't delete a folder while a
/// file in it is open.
fn remove_locked_dir(dir: &Path, lock: Option<File>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        if entry.file_name() == LOCK_FILE {
            continue;
        }
        let path = entry.path();
        let _ = if entry.file_type().is_ok_and(|t| t.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
    }
    drop(lock);
    std::fs::remove_dir_all(dir)
}

/// Finds the snapshots under `root` that no running instance holds, other
/// than those in `own` (this instance's folder).
pub fn find_orphans(root: &Path, own: Option<&Path>) -> Orphans {
    let mut orphans = Orphans::default();
    let Ok(read_dir) = std::fs::read_dir(root) else {
        return orphans;
    };
    let mut dirs: Vec<PathBuf> = read_dir
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| Some(p.as_path()) != own)
        .collect();
    // Instance folders are named for when they started: oldest first.
    dirs.sort();
    for dir in dirs {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(LOCK_FILE));
        let lock = match lock {
            Ok(file) => match file.try_lock() {
                Ok(()) => Some(file),
                // Its instance is still running.
                Err(std::fs::TryLockError::WouldBlock) => continue,
                Err(std::fs::TryLockError::Error(_)) => None,
            },
            Err(_) => None,
        };
        orphans.recovered.extend(load_dir(&dir));
        orphans.dirs.push((dir, lock));
    }
    // Keep the newest snapshot of each file (and of each untitled document,
    // which an instance that adopted it before crashing too may hold).
    let recovered = &orphans.recovered;
    let mut newest_first: Vec<usize> = (0..recovered.len()).collect();
    newest_first.sort_by_key(|&i| std::cmp::Reverse((recovered[i].entry.saved_at, i)));
    let mut keep = vec![false; recovered.len()];
    let mut seen_paths = HashSet::new();
    let mut seen_keys = HashSet::new();
    for i in newest_first {
        let entry = &recovered[i].entry;
        keep[i] = match &entry.path {
            Some(path) => seen_paths.insert(path.clone()),
            None => seen_keys.insert(entry.key.clone()),
        };
    }
    let mut keep = keep.into_iter();
    orphans.recovered.retain(|_| keep.next().unwrap_or(false));
    orphans
}

fn load_dir(dir: &Path) -> Vec<Recovered> {
    let index: Index = std::fs::read_to_string(dir.join(INDEX_FILE))
        .ok()
        .and_then(|raw| toml::from_str(&raw).ok())
        .unwrap_or_default();
    let mut out = Vec::new();
    let mut listed = HashSet::new();
    for entry in index.entries {
        if !valid_key(&entry.key) || !listed.insert(entry.key.clone()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(dir.join(format!("{}{TEXT_SUFFIX}", entry.key)))
        else {
            continue;
        };
        let base = std::fs::read_to_string(dir.join(format!("{}{BASE_SUFFIX}", entry.key)))
            .unwrap_or_default();
        out.push(Recovered { entry, text, base });
    }
    // Text written just before a crash, before the index listed it: what it
    // was for is unknown, so it comes back as an untitled document.
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut unlisted: Vec<(String, PathBuf)> = read_dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let key = name.strip_suffix(TEXT_SUFFIX)?;
            (!name.ends_with(BASE_SUFFIX) && valid_key(key) && !listed.contains(key))
                .then(|| (key.to_string(), e.path()))
        })
        .collect();
    unlisted.sort();
    for (key, path) in unlisted {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let saved_at = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        out.push(Recovered {
            entry: RecoveryEntry {
                key,
                path: None,
                untitled_index: 0,
                saved_at,
                text_hash: hash_hex(&text),
                base_hash: hash_hex(""),
                not_created: false,
            },
            text,
            base: String::new(),
        });
    }
    out
}

/// Keys become file names: only plain ones are accepted from disk.
fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 96
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "md-core-recovery-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn snapshot(key: &str, path: Option<&str>, text: &str, base: &str) -> Snapshot {
        Snapshot {
            key: key.to_string(),
            path: path.map(PathBuf::from),
            untitled_index: if path.is_none() { 1 } else { 0 },
            text: text.to_string(),
            base: base.to_string(),
            not_created: false,
        }
    }

    fn texts(orphans: &Orphans) -> Vec<(Option<PathBuf>, String, String)> {
        orphans
            .recovered
            .iter()
            .map(|r| (r.entry.path.clone(), r.text.clone(), r.base.clone()))
            .collect()
    }

    #[test]
    fn crashed_instance_snapshots_are_found() {
        let tmp = TempDir::new("crash");
        let mut store = RecoveryStore::create(&tmp.0).unwrap();
        let a = new_key(store.dir(), 1);
        let b = new_key(store.dir(), 2);
        store
            .put(&snapshot(&a, Some("/notes/a.md"), "draft 1", "on disk"))
            .unwrap();
        store
            .put(&snapshot(&a, Some("/notes/a.md"), "draft 2", "on disk"))
            .unwrap();
        store.put(&snapshot(&b, None, "scratch", "")).unwrap();
        assert_eq!(store.entries().len(), 2);
        // Dropped without `discard`: the process died.
        drop(store);

        let orphans = find_orphans(&tmp.0, None);
        assert_eq!(
            texts(&orphans),
            vec![
                (
                    Some(PathBuf::from("/notes/a.md")),
                    "draft 2".to_string(),
                    "on disk".to_string()
                ),
                (None, "scratch".to_string(), String::new()),
            ]
        );
        assert_eq!(orphans.recovered[0].entry.key, a);
        assert_eq!(orphans.recovered[0].entry.base_hash, hash_hex("on disk"));
        assert_eq!(orphans.recovered[1].entry.untitled_index, 1);
        orphans.remove();
        assert!(find_orphans(&tmp.0, None).recovered.is_empty());
        assert_eq!(std::fs::read_dir(&tmp.0).unwrap().count(), 0);
    }

    #[test]
    fn running_instances_are_left_alone() {
        let tmp = TempDir::new("live");
        let mut running = RecoveryStore::create(&tmp.0).unwrap();
        let key = new_key(running.dir(), 1);
        running.put(&snapshot(&key, None, "mine", "")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let me = RecoveryStore::create(&tmp.0).unwrap();
        assert!(find_orphans(&tmp.0, Some(me.dir())).recovered.is_empty());
        drop(running);
        assert_eq!(find_orphans(&tmp.0, Some(me.dir())).recovered.len(), 1);
    }

    #[test]
    fn removed_and_discarded_snapshots_are_gone() {
        let tmp = TempDir::new("remove");
        let mut store = RecoveryStore::create(&tmp.0).unwrap();
        let a = new_key(store.dir(), 1);
        let b = new_key(store.dir(), 2);
        store.put(&snapshot(&a, Some("/a.md"), "x", "y")).unwrap();
        store.put(&snapshot(&b, Some("/b.md"), "x", "y")).unwrap();
        store.remove(&a).unwrap();
        store.remove("never-stored").unwrap();
        let dir = store.dir().to_path_buf();
        assert!(!dir.join(format!("{a}.md")).exists());
        assert!(!dir.join(format!("{a}.base.md")).exists());
        drop(store);
        let orphans = find_orphans(&tmp.0, None);
        assert_eq!(orphans.recovered.len(), 1);
        assert_eq!(orphans.recovered[0].entry.key, b);
        orphans.remove();

        let mut store = RecoveryStore::create(&tmp.0).unwrap();
        let c = new_key(store.dir(), 1);
        store.put(&snapshot(&c, None, "gone", "")).unwrap();
        store.discard().unwrap();
        assert!(find_orphans(&tmp.0, None).recovered.is_empty());
        assert_eq!(std::fs::read_dir(&tmp.0).unwrap().count(), 0);
    }

    #[test]
    fn unindexed_text_comes_back_untitled_and_bad_keys_are_ignored() {
        let tmp = TempDir::new("unindexed");
        let dir = tmp.0.join("1-1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("1-1-7.md"), "typed just before the crash").unwrap();
        std::fs::write(dir.join("empty.md"), "").unwrap();
        std::fs::write(tmp.0.join("secret.md"), "outside").unwrap();
        std::fs::write(
            dir.join(INDEX_FILE),
            "[[entries]]\nkey = \"../../secret\"\npath = \"/x.md\"\n",
        )
        .unwrap();
        let orphans = find_orphans(&tmp.0, None);
        assert_eq!(
            texts(&orphans),
            vec![(
                None,
                "typed just before the crash".to_string(),
                String::new()
            )]
        );
    }

    #[test]
    fn newest_snapshot_of_a_file_wins() {
        let tmp = TempDir::new("newest");
        for (name, text, at) in [("1-1", "older", 100), ("2-2", "newer", 200)] {
            let dir = tmp.0.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("k.md"), text).unwrap();
            std::fs::write(
                dir.join(INDEX_FILE),
                format!("[[entries]]\nkey = \"k\"\npath = \"/a.md\"\nsaved_at = {at}\n"),
            )
            .unwrap();
        }
        let orphans = find_orphans(&tmp.0, None);
        assert_eq!(orphans.recovered.len(), 1);
        assert_eq!(orphans.recovered[0].text, "newer");
        orphans.remove();
        assert_eq!(std::fs::read_dir(&tmp.0).unwrap().count(), 0);
    }

    #[test]
    fn hash_is_stable() {
        assert_eq!(content_hash(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(content_hash("a"), 0xaf63_dc4c_8601_ec8c);
        assert_ne!(content_hash("ab"), content_hash("ba"));
    }
}
