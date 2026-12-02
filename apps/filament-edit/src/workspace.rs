//! Folder scanning, path normalization, and file-list labeling for the
//! sidebar. Everything here is UI-free so it can be unit-tested.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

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

fn is_hidden_name(name: &OsStr) -> bool {
    name.to_str().is_some_and(|n| n.starts_with('.'))
}

fn is_skipped_dir_name(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|n| SKIPPED_DIR_NAMES.contains(&n))
}

/// Returns an absolute path with symlinks resolved, so one file opened by two
/// different spellings is recognized as the same document, and so paths
/// match the ones the file watcher reports. Paths that do not exist yet (a new
/// file named on the command line) resolve their parent and keep the name.
pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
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
        (Some(parent), Some(name)) => std::fs::canonicalize(parent)
            .map(|p| p.join(name))
            .unwrap_or(cleaned),
        _ => cleaned,
    }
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

/// Whether a file-system change at `path` can alter the tree shown for
/// `root`, so a rescan is worthwhile. Editor swap files, hidden files, and
/// non-Markdown files are ignored; `known_dirs` lets a removed folder (which
/// can no longer be inspected) still count.
pub fn change_affects_folder(
    root: &Path,
    recursive: bool,
    known_dirs: &HashSet<PathBuf>,
    path: &Path,
) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let components: Vec<&OsStr> = rel.components().map(Component::as_os_str).collect();
    if components.is_empty() {
        return true;
    }
    if !recursive && components.len() > 1 {
        return false;
    }
    let last = components.len() - 1;
    for (i, name) in components.iter().enumerate() {
        if is_hidden_name(name) || (i < last && is_skipped_dir_name(name)) {
            return false;
        }
    }
    if path.is_dir() {
        return recursive && !is_skipped_dir_name(components[last]);
    }
    is_markdown_like(path) || known_dirs.contains(path)
}

/// For each path, the shortest run of trailing parent folders that tells it
/// apart from other paths with the same file name (`None` when the name is
/// already unique). Hugo page bundles, for one, are all `index.md`.
pub fn disambiguators(paths: &[Option<&Path>]) -> Vec<Option<String>> {
    let mut by_name: HashMap<&OsStr, Vec<usize>> = HashMap::new();
    for (i, path) in paths.iter().enumerate() {
        if let Some(name) = path.and_then(Path::file_name) {
            by_name.entry(name).or_default().push(i);
        }
    }
    let mut out = vec![None; paths.len()];
    for group in by_name.values().filter(|g| g.len() > 1) {
        let parents: Vec<Vec<String>> = group
            .iter()
            .map(|&i| {
                let mut comps: Vec<String> = paths[i]
                    .and_then(Path::parent)
                    .map(|p| {
                        p.components()
                            .filter_map(|c| match c {
                                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                comps.reverse();
                comps
            })
            .collect();
        let deepest = parents.iter().map(Vec::len).max().unwrap_or(0).max(1);
        let suffix = |comps: &[String], k: usize| -> String {
            let mut parts: Vec<&str> = comps.iter().take(k).map(String::as_str).collect();
            parts.reverse();
            parts.join("/")
        };
        let mut chosen = deepest;
        for k in 1..=deepest {
            let labels: HashSet<String> = parents.iter().map(|c| suffix(c, k)).collect();
            if labels.len() == parents.len() {
                chosen = k;
                break;
            }
        }
        for (slot, comps) in group.iter().zip(&parents) {
            let label = suffix(comps, chosen);
            out[*slot] = (!label.is_empty()).then_some(label);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "filamentedit-ws-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(std::fs::canonicalize(&dir).unwrap())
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

    #[test]
    fn change_relevance_ignores_noise() {
        let tmp = TempDir::new("relevance");
        let root = tmp.0.clone();
        let sub = tmp.dir("posts");
        tmp.file("posts/a.md");
        tmp.file("posts/a.md.swp");
        let known = HashSet::from([root.clone(), sub.clone()]);

        assert!(change_affects_folder(
            &root,
            true,
            &known,
            &root.join("posts/a.md")
        ));
        assert!(change_affects_folder(&root, true, &known, &sub));
        assert!(!change_affects_folder(
            &root,
            true,
            &known,
            &root.join("posts/a.md.swp")
        ));
        assert!(!change_affects_folder(
            &root,
            true,
            &known,
            &root.join("posts/.a.md.swp")
        ));
        assert!(!change_affects_folder(
            &root,
            true,
            &known,
            &root.join(".git/index")
        ));
        assert!(!change_affects_folder(
            &root,
            true,
            &known,
            &root.join("node_modules/x/a.md")
        ));
        assert!(!change_affects_folder(
            &root,
            true,
            &known,
            Path::new("/elsewhere/a.md")
        ));
        // A deleted file or folder can no longer be inspected.
        assert!(change_affects_folder(
            &root,
            true,
            &known,
            &root.join("gone.md")
        ));
        let gone_dir = root.join("old");
        let known_with_old = HashSet::from([root.clone(), gone_dir.clone()]);
        assert!(change_affects_folder(
            &root,
            true,
            &known_with_old,
            &gone_dir
        ));
        // Flat folders only care about their own files.
        assert!(change_affects_folder(
            &root,
            false,
            &known,
            &root.join("new.md")
        ));
        assert!(!change_affects_folder(
            &root,
            false,
            &known,
            &root.join("posts/a.md")
        ));
        assert!(!change_affects_folder(&root, false, &known, &sub));
    }

    #[test]
    fn disambiguators_add_just_enough_parent_folders() {
        let a = PathBuf::from("/site/content/posts/hello/index.md");
        let b = PathBuf::from("/site/content/posts/world/index.md");
        let c = PathBuf::from("/notes/todo.md");
        let d = PathBuf::from("/a/x/readme.md");
        let e = PathBuf::from("/b/x/readme.md");
        let paths = [
            Some(a.as_path()),
            Some(b.as_path()),
            Some(c.as_path()),
            None,
            Some(d.as_path()),
            Some(e.as_path()),
        ];
        assert_eq!(
            disambiguators(&paths),
            vec![
                Some("hello".to_string()),
                Some("world".to_string()),
                None,
                None,
                Some("a/x".to_string()),
                Some("b/x".to_string()),
            ]
        );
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
