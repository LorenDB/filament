//! Making and renaming files and folders from Filament Edit's sidebar: what
//! a name may be, the `.md` a new document gets, and creating and renaming
//! that never replace something already there. Moving to the Trash is the
//! app's (it goes through the desktop's portal); [`open_entry`] gives the
//! handle that portal takes.

use crate::files::is_markdown_like;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};

/// Longest file name most Linux file systems take, in bytes.
const MAX_NAME_BYTES: usize = 255;

/// Why a name can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Empty,
    /// `.` or `..`.
    Reserved,
    Slash,
    Control,
    /// It starts with a dot, so the sidebar (and most file managers) would
    /// hide it.
    Hidden,
    TooLong,
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NameError::Empty => "Type a name",
            NameError::Reserved => "“.” and “..” can't be used as names",
            NameError::Slash => "A name can't contain “/”",
            NameError::Control => "A name can't contain control characters",
            NameError::Hidden => "A name starting with “.” would be hidden",
            NameError::TooLong => "That name is too long",
        })
    }
}

impl std::error::Error for NameError {}

/// `name` without the spaces around it, if it can name a file or folder.
pub fn check_name(name: &str) -> Result<&str, NameError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(NameError::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameError::Reserved);
    }
    if name.contains('/') {
        return Err(NameError::Slash);
    }
    if name.chars().any(char::is_control) {
        return Err(NameError::Control);
    }
    if name.starts_with('.') {
        return Err(NameError::Hidden);
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(NameError::TooLong);
    }
    Ok(name)
}

/// The file name for a new document called `name`: checked, with `.md`
/// added unless it already ends in an extension Edit lists as Markdown
/// (`.md`, `.markdown`, `.txt`, …), so the sidebar shows it.
pub fn document_name(name: &str) -> Result<String, NameError> {
    let name = check_name(name)?;
    let named = if is_markdown_like(Path::new(name)) {
        name.to_string()
    } else {
        format!("{name}.md")
    };
    if named.len() > MAX_NAME_BYTES {
        return Err(NameError::TooLong);
    }
    Ok(named)
}

/// Creates the empty file `name` in `dir`. Fails with
/// [`io::ErrorKind::AlreadyExists`] rather than touch anything there.
pub fn create_file(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = dir.join(name);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok(path)
}

/// Creates the folder `name` in `dir`; fails if anything has that name.
pub fn create_folder(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = dir.join(name);
    std::fs::create_dir(&path)?;
    Ok(path)
}

/// Renames `from` to `to`, failing with [`io::ErrorKind::AlreadyExists`]
/// instead of replacing something at `to`. Where the file system can, the
/// check and the rename are one step (`RENAME_NOREPLACE`), so nothing can
/// slip in between. A rename that only changes case on a file system that
/// ignores case is allowed: `to` is then `from` itself.
pub fn rename_no_clobber(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_from = CString::new(from.as_os_str().as_bytes())?;
        let c_to = CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: both are valid NUL-terminated paths for the call's duration.
        let rc = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                c_from.as_ptr(),
                libc::AT_FDCWD,
                c_to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EEXIST) if same_entry(from, to) => return std::fs::rename(from, to),
            Some(libc::EEXIST) => return Err(already_exists(to)),
            // The file system has no atomic form: check, then rename.
            Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) => {}
            _ => return Err(err),
        }
    }
    match std::fs::symlink_metadata(to) {
        Ok(_) if !same_entry(from, to) => return Err(already_exists(to)),
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    std::fs::rename(from, to)
}

fn already_exists(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{} already exists", path.display()),
    )
}

/// Whether `a` and `b` name the same directory entry (one inode).
fn same_entry(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }
    // Windows: the spelling the file system keeps, so `Notes.md` and
    // `notes.md` are one file where case is ignored.
    #[cfg(not(unix))]
    {
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => a == b,
        }
    }
}

/// Where `path` is after `from` was renamed to `to`: `to` itself, or the
/// same place under it. `None` when `path` is not `from` or inside it.
pub fn moved_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    Some(if rest.as_os_str().is_empty() {
        to.to_path_buf()
    } else {
        to.join(rest)
    })
}

/// A handle on the file or folder at `path` itself (a symlink, not what it
/// points to), opened only to name it: what the desktop's Trash portal
/// takes to move it to the Trash.
#[cfg(target_os = "linux")]
pub fn open_entry(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "md-core-ops-{tag}-{}-{:?}",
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

    #[test]
    fn names_are_checked() {
        assert_eq!(check_name("  notes  "), Ok("notes"));
        assert_eq!(check_name("Grüße 2026"), Ok("Grüße 2026"));
        assert_eq!(check_name("   "), Err(NameError::Empty));
        assert_eq!(check_name(".."), Err(NameError::Reserved));
        assert_eq!(check_name("a/b"), Err(NameError::Slash));
        assert_eq!(check_name("a\nb"), Err(NameError::Control));
        assert_eq!(check_name(".hidden"), Err(NameError::Hidden));
        assert_eq!(check_name(&"x".repeat(256)), Err(NameError::TooLong));
        assert_eq!(check_name(&"é".repeat(128)), Err(NameError::TooLong));
        assert!(check_name(&"x".repeat(255)).is_ok());
    }

    #[test]
    fn new_documents_get_md_unless_they_have_a_markdown_extension() {
        assert_eq!(document_name("todo").unwrap(), "todo.md");
        assert_eq!(document_name("todo.md").unwrap(), "todo.md");
        assert_eq!(document_name("Notes.MARKDOWN").unwrap(), "Notes.MARKDOWN");
        assert_eq!(document_name("list.txt").unwrap(), "list.txt");
        // A dot that does not start a Markdown extension is part of the name.
        assert_eq!(document_name("v1.2 notes").unwrap(), "v1.2 notes.md");
        assert_eq!(document_name("2026.12.03").unwrap(), "2026.12.03.md");
        assert_eq!(document_name(""), Err(NameError::Empty));
        assert_eq!(document_name(&"x".repeat(253)), Err(NameError::TooLong));
    }

    #[test]
    fn creating_never_replaces_anything() {
        let tmp = TempDir::new("create");
        let path = create_file(&tmp.0, "a.md").unwrap();
        assert_eq!(path, tmp.0.join("a.md"));
        std::fs::write(&path, "keep me").unwrap();
        let err = create_file(&tmp.0, "a.md").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");

        let dir = create_folder(&tmp.0, "posts").unwrap();
        assert!(dir.is_dir());
        assert_eq!(
            create_folder(&tmp.0, "posts").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            create_folder(&tmp.0, "a.md").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn renaming_never_clobbers() {
        let tmp = TempDir::new("rename");
        let a = tmp.0.join("a.md");
        let b = tmp.0.join("b.md");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let err = rename_no_clobber(&a, &b).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "b");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "a");

        let c = tmp.0.join("c.md");
        rename_no_clobber(&a, &c).unwrap();
        assert!(!a.exists());
        assert_eq!(std::fs::read_to_string(&c).unwrap(), "a");

        // Folders too, with what is inside them.
        let dir = tmp.0.join("old");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("x.md"), "x").unwrap();
        let new_dir = tmp.0.join("new");
        rename_no_clobber(&dir, &new_dir).unwrap();
        assert_eq!(std::fs::read_to_string(new_dir.join("x.md")).unwrap(), "x");
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(
            rename_no_clobber(&dir, &new_dir).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            rename_no_clobber(&tmp.0.join("missing.md"), &tmp.0.join("z.md"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn renaming_can_change_only_the_case() {
        let tmp = TempDir::new("case");
        let lower = tmp.0.join("notes.md");
        std::fs::write(&lower, "n").unwrap();
        rename_no_clobber(&lower, &tmp.0.join("Notes.md")).unwrap();
        let names: Vec<_> = std::fs::read_dir(&tmp.0)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["Notes.md"]);
    }

    #[test]
    fn moved_paths_follow_a_renamed_folder() {
        let from = Path::new("/notes/old");
        let to = Path::new("/notes/new");
        assert_eq!(
            moved_path(Path::new("/notes/old/a/b.md"), from, to),
            Some(PathBuf::from("/notes/new/a/b.md"))
        );
        assert_eq!(moved_path(from, from, to), Some(to.to_path_buf()));
        assert_eq!(moved_path(Path::new("/notes/older/b.md"), from, to), None);
        assert_eq!(moved_path(Path::new("/notes/b.md"), from, to), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn entries_open_without_following_links() {
        let tmp = TempDir::new("open");
        let target = tmp.0.join("target.md");
        std::fs::write(&target, "x").unwrap();
        let link = tmp.0.join("link.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let file = open_entry(&link).unwrap();
        let named = std::fs::read_link(format!(
            "/proc/self/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&file)
        ))
        .unwrap();
        assert_eq!(named, link);
        assert!(open_entry(&tmp.0).is_ok());
    }
}
