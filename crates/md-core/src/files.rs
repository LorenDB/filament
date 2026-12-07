//! Which files are Markdown documents, and finding them in a folder: what
//! Filament Edit's sidebar lists, and what Filament MCP shares with agents.
//! Also how Edit writes files ([`write_atomic`]).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Directory names that are never descended into: build output and package
/// caches that can hold thousands of folders but no notes worth editing.
const SKIPPED_DIR_NAMES: &[&str] = &["node_modules", "target", "__pycache__"];

/// Deepest folder level shown below a workspace root.
const MAX_SCAN_DEPTH: usize = 16;

/// Most directory entries looked at in one scan, so opening a huge folder
/// (a home directory, say) cannot stall the scan thread or exhaust watches.
const MAX_SCAN_ENTRIES: usize = 20_000;

pub fn is_markdown_like(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "mdown" | "mkd" | "mdx" | "txt"
    )
}

pub fn is_hidden_name(name: &OsStr) -> bool {
    name.to_str().is_some_and(|n| n.starts_with('.'))
}

pub fn is_skipped_dir_name(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|n| SKIPPED_DIR_NAMES.contains(&n))
}

/// Returns an absolute path with symlinks resolved, so one file opened by two
/// different spellings is recognized as the same document, and so paths
/// match the ones the file watcher reports. Paths that do not exist yet (a new
/// file named on the command line) resolve their parent and keep the name.
pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = canonicalize(path) {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let cleaned = lexically_clean(&absolute);
    match (cleaned.parent(), cleaned.file_name()) {
        (Some(parent), Some(name)) => canonicalize(parent)
            .map(|p| p.join(name))
            .unwrap_or(cleaned),
        _ => cleaned,
    }
}

/// `std::fs::canonicalize`, except that on Windows the path keeps its usual
/// spelling (`C:\notes`) instead of the verbatim `\\?\C:\notes`, so it reads
/// as people write it and matches paths from dialogs and the file watcher.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    dunce::canonicalize(path)
}

fn lexically_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Replaces the file at `path` with `bytes` so that a crash, a power cut or
/// a full disk leaves either the old file or the new one, never an empty or
/// half-written one: the bytes go to a temporary file in the same folder,
/// are flushed to disk, and the temporary file is renamed over the original.
///
/// The original's permissions are kept. A symlink is written through: its
/// target gets the new contents and the link stays a link. A file with other
/// hard links, or one owned by someone else whose ownership cannot be kept,
/// is overwritten in place instead (once the new contents are safely in the
/// temporary file), since replacing it would cut the links or change its
/// owner. On error the temporary file is removed and the original is left
/// as it was.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let target = resolve_symlink(path)?;
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let name = target
        .file_name()
        .ok_or_else(|| std::io::Error::other(format!("{} is not a file name", target.display())))?;
    let original = match std::fs::metadata(&target) {
        Ok(meta) => Some(meta),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    // Hidden, so folder listings and the sidebar skip it.
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = dir.join(tmp_name);

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|err| {
            std::io::Error::new(
                err.kind(),
                format!("cannot create a file in {}: {err}", dir.display()),
            )
        })?;
    let result = (|| {
        if let Some(meta) = &original {
            file.set_permissions(meta.permissions())?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        let replace = original
            .as_ref()
            .is_none_or(|meta| keeps_identity(&file, meta));
        drop(file);
        if replace {
            std::fs::rename(&tmp, &target)
        } else {
            overwrite_in_place(&target, bytes)?;
            let _ = std::fs::remove_file(&tmp);
            Ok(())
        }
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    // Make the rename itself durable.
    if let Ok(d) = File::open(&dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Follows `path` while it is a symlink, to the file it finally names
/// (which may not exist yet).
fn resolve_symlink(path: &Path) -> std::io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let link = std::fs::read_link(&current)?;
                current = match current.parent() {
                    Some(parent) if link.is_relative() => parent.join(link),
                    _ => link,
                };
            }
            _ => return Ok(current),
        }
    }
    Err(std::io::Error::other(format!(
        "too many levels of symbolic links at {}",
        path.display()
    )))
}

/// Whether renaming `tmp` over the file described by `original` leaves it
/// the same file to everyone else: it has no other hard links, and the
/// temporary file has (or can be given) its owner and group.
#[cfg(unix)]
fn keeps_identity(tmp: &File, original: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    if original.nlink() > 1 {
        return false;
    }
    let Ok(meta) = tmp.metadata() else {
        return false;
    };
    (meta.uid() == original.uid() && meta.gid() == original.gid())
        || std::os::unix::fs::fchown(tmp, Some(original.uid()), Some(original.gid())).is_ok()
}

#[cfg(not(unix))]
fn keeps_identity(_tmp: &File, _original: &std::fs::Metadata) -> bool {
    true
}

fn overwrite_in_place(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// One visible row of a folder tree, in display (pre-order) sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: PathBuf,
    /// 0 for direct children of the root.
    pub depth: usize,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderScan {
    /// Markdown files, and the folders that (transitively) contain them.
    pub entries: Vec<TreeEntry>,
    /// Every directory that was read, including ones with no Markdown in
    /// them yet: these are the directories to watch for new files.
    pub dirs: HashSet<PathBuf>,
    /// The scan stopped early (too deep or too many entries).
    pub truncated: bool,
    /// The root itself is not a readable directory.
    pub missing: bool,
}

struct ScanState {
    recursive: bool,
    visited: usize,
    dirs: HashSet<PathBuf>,
    truncated: bool,
}

/// Lists the Markdown files under `root`. With `recursive`, subfolders that
/// contain Markdown are included (hidden and build/package folders are
/// skipped, and symlinked folders are not followed, which rules out cycles).
pub fn scan_folder(root: &Path, recursive: bool) -> FolderScan {
    if !root.is_dir() {
        return FolderScan {
            missing: true,
            ..FolderScan::default()
        };
    }
    let mut state = ScanState {
        recursive,
        visited: 0,
        dirs: HashSet::new(),
        truncated: false,
    };
    let entries = scan_dir(root, 0, &mut state);
    FolderScan {
        entries,
        dirs: state.dirs,
        truncated: state.truncated,
        missing: false,
    }
}

fn sort_key(path: &Path) -> (String, String) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    (name.to_lowercase(), name)
}

fn scan_dir(dir: &Path, depth: usize, state: &mut ScanState) -> Vec<TreeEntry> {
    state.dirs.insert(dir.to_path_buf());
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    for entry in read_dir.flatten() {
        if state.visited >= MAX_SCAN_ENTRIES {
            state.truncated = true;
            break;
        }
        state.visited += 1;
        let name = entry.file_name();
        if is_hidden_name(&name) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if state.recursive && !is_skipped_dir_name(&name) {
                subdirs.push(path);
            }
        } else if (file_type.is_file() || (file_type.is_symlink() && path.is_file()))
            && is_markdown_like(&path)
        {
            files.push(path);
        }
    }
    subdirs.sort_by_cached_key(|p| sort_key(p));
    files.sort_by_cached_key(|p| sort_key(p));

    let mut out = Vec::new();
    for subdir in subdirs {
        if depth + 1 >= MAX_SCAN_DEPTH {
            state.truncated = true;
            continue;
        }
        let children = scan_dir(&subdir, depth + 1, state);
        if !children.is_empty() {
            out.push(TreeEntry {
                path: subdir,
                depth,
                is_dir: true,
            });
            out.extend(children);
        }
    }
    out.extend(files.into_iter().map(|path| TreeEntry {
        path,
        depth,
        is_dir: false,
    }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "md-core-files-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(canonicalize(&dir).unwrap())
        }

        fn file(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "# x\n").unwrap();
            path
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(&path).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn rows(scan: &FolderScan, root: &Path) -> Vec<String> {
        scan.entries
            .iter()
            .map(|e| {
                let rel = e.path.strip_prefix(root).unwrap().display().to_string();
                let rel = rel.replace(std::path::MAIN_SEPARATOR, "/");
                format!(
                    "{}{}{}",
                    "  ".repeat(e.depth),
                    rel,
                    if e.is_dir { "/" } else { "" }
                )
            })
            .collect()
    }

    #[test]
    fn recursive_scan_lists_folders_first_and_prunes_folders_without_markdown() {
        let tmp = TempDir::new("tree");
        tmp.file("b.md");
        tmp.file("A.md");
        tmp.file("notes.rs");
        tmp.file("content/posts/hello/index.md");
        tmp.file("content/_index.md");
        tmp.file("static/img/logo.png");
        tmp.dir("empty");
        tmp.file(".git/README.md");
        tmp.file("node_modules/pkg/README.md");
        tmp.file(".hidden.md");

        let scan = scan_folder(&tmp.0, true);
        assert_eq!(
            rows(&scan, &tmp.0),
            vec![
                "content/",
                "  content/posts/",
                "    content/posts/hello/",
                "      content/posts/hello/index.md",
                "  content/_index.md",
                "A.md",
                "b.md",
            ]
        );
        assert!(!scan.truncated);
        assert!(!scan.missing);
        // Folders without Markdown yet are still read, so they get watched.
        assert!(scan.dirs.contains(&tmp.0.join("empty")));
        assert!(scan.dirs.contains(&tmp.0.join("static/img")));
        assert!(!scan.dirs.contains(&tmp.0.join(".git")));
        assert!(!scan.dirs.contains(&tmp.0.join("node_modules")));
    }

    #[test]
    fn flat_scan_lists_only_top_level_files() {
        let tmp = TempDir::new("flat");
        tmp.file("one.md");
        tmp.file("sub/two.md");
        let scan = scan_folder(&tmp.0, false);
        assert_eq!(rows(&scan, &tmp.0), vec!["one.md"]);
        assert_eq!(scan.dirs, HashSet::from([tmp.0.clone()]));
    }

    #[test]
    fn missing_root_is_reported() {
        let tmp = TempDir::new("missing");
        let scan = scan_folder(&tmp.0.join("nope"), true);
        assert!(scan.missing);
        assert!(scan.entries.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_folders_are_not_followed() {
        let tmp = TempDir::new("symlink");
        tmp.file("real/note.md");
        std::os::unix::fs::symlink(&tmp.0, tmp.0.join("real/loop")).unwrap();
        let scan = scan_folder(&tmp.0, true);
        assert_eq!(rows(&scan, &tmp.0), vec!["real/", "  real/note.md"]);
    }

    /// Temporary files `write_atomic` left behind in `dir`.
    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }

    #[test]
    fn write_atomic_creates_and_replaces_files() {
        let tmp = TempDir::new("atomic");
        let path = tmp.0.join("note.md");
        write_atomic(&path, b"first").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        write_atomic(&path, b"second, longer").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second, longer");
        write_atomic(&path, b"").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert!(leftovers(&tmp.0).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new("atomic-perms");
        let path = tmp.0.join("private.md");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&path, b"new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_writes_through_symlinks() {
        let tmp = TempDir::new("atomic-link");
        let target = tmp.file("dotfiles/config.toml");
        let link = tmp.0.join("config.toml");
        std::os::unix::fs::symlink("dotfiles/config.toml", &link).unwrap();
        write_atomic(&link, b"theme = \"dark\"\n").unwrap();
        let link_meta = std::fs::symlink_metadata(&link).unwrap();
        assert!(link_meta.file_type().is_symlink());
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "theme = \"dark\"\n"
        );
        // A dangling link gets its target created.
        let dangling = tmp.0.join("later.md");
        std::os::unix::fs::symlink(tmp.0.join("dotfiles/later.md"), &dangling).unwrap();
        write_atomic(&dangling, b"x").unwrap();
        assert_eq!(
            std::fs::read_to_string(tmp.0.join("dotfiles/later.md")).unwrap(),
            "x"
        );
        assert!(leftovers(&tmp.0.join("dotfiles")).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_keeps_hard_links() {
        let tmp = TempDir::new("atomic-hardlink");
        let path = tmp.file("a.md");
        let other = tmp.0.join("b.md");
        std::fs::hard_link(&path, &other).unwrap();
        write_atomic(&path, b"both").unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "both");
        assert!(leftovers(&tmp.0).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn failed_write_leaves_the_original_intact() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new("atomic-readonly");
        let dir = tmp.dir("locked");
        let path = dir.join("note.md");
        std::fs::write(&path, "precious").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root may write into a read-only folder anyway; the check only
        // means something when it cannot.
        let can_write = std::fs::File::create(dir.join("probe")).is_ok();
        let result = write_atomic(&path, b"replacement");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !can_write {
            assert!(result.is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "precious");
            assert!(leftovers(&dir).is_empty());
        }
        // A missing folder is an error, and nothing is created.
        assert!(write_atomic(&tmp.0.join("nope/note.md"), b"x").is_err());
        assert!(!tmp.0.join("nope").exists());
    }

    #[test]
    fn normalize_path_resolves_relative_and_missing_paths() {
        let tmp = TempDir::new("normalize");
        let file = tmp.file("dir/note.md");
        let dotted = tmp.0.join("dir/../dir/./note.md");
        assert_eq!(normalize_path(&dotted), file);
        let new_file = tmp.0.join("dir/../dir/new.md");
        assert_eq!(normalize_path(&new_file), tmp.0.join("dir/new.md"));
    }
}
