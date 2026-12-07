//! File-list labeling and change filtering for the sidebar. Folder scanning
//! and path normalization live in `md_core::files`, shared with Filament MCP.
//! Everything here is UI-free so it can be unit-tested.

pub use md_core::files::{FolderScan, normalize_path, scan_folder};
use md_core::files::{is_hidden_name, is_markdown_like, is_skipped_dir_name};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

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
            Self(md_core::files::canonicalize(&dir).unwrap())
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
}
