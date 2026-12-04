//! Why the mail cache could not be opened, in plain words.
//!
//! [`crate::MailDb::open`] fails in SQLite's or the file system's words ("file is
//! not a database", "database is locked", "Permission denied"). [`classify`]
//! sorts such an error into a [`CacheProblemKind`] with a title and a sentence
//! for the person, and keeps the technical text for a "Details" disclosure.
//! Nothing here suggests deleting the cache: the app never does that on its own.

use crate::storage::NewerCache;
use rusqlite::ErrorCode;
use std::io::ErrorKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheProblemKind {
    /// A newer Filament Mail migrated it past what this build reads.
    Newer,
    /// Another program holds it (another Filament Mail, a backup tool).
    Busy,
    /// Not an SQLite database, or a damaged one.
    Damaged,
    /// No room left on the disk.
    DiskFull,
    /// The folder or the file can't be written: permissions, a read-only disk.
    NoAccess,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheProblem {
    pub kind: CacheProblemKind,
    /// The technical text, as the error reported it.
    pub detail: String,
}

impl CacheProblem {
    /// A problem that came back as text only (the opening thread crashed).
    pub fn unknown(detail: impl Into<String>) -> Self {
        Self {
            kind: CacheProblemKind::Unknown,
            detail: detail.into(),
        }
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            CacheProblemKind::Newer => "This cache was written by a newer Filament Mail",
            CacheProblemKind::Busy => "Another program is using the mail cache",
            CacheProblemKind::Damaged => "The mail cache can't be read",
            CacheProblemKind::DiskFull => "The disk is full",
            CacheProblemKind::NoAccess => "Filament Mail can't write its mail cache",
            CacheProblemKind::Unknown => "The mail cache couldn't be opened",
        }
    }

    /// One or two sentences on what it means and what to do.
    pub fn explanation(&self) -> &'static str {
        match self.kind {
            CacheProblemKind::Newer => {
                "This version can't read the changes a newer one made, so it has left \
                 the cache as it is. Update Filament Mail, or go back to the newer version."
            }
            CacheProblemKind::Busy => {
                "Another Filament Mail or another program has it open. Close it, then try again."
            }
            CacheProblemKind::Damaged => {
                "The file in the data folder is damaged, or isn't a mail cache. \
                 Filament Mail hasn't changed it. Moving it out of the folder lets \
                 Filament Mail start a new cache and download your mail again."
            }
            CacheProblemKind::DiskFull => {
                "Filament Mail needs room to open and update its mail cache. \
                 Free some space, then try again."
            }
            CacheProblemKind::NoAccess => {
                "Its data folder can't be written to: check the folder's permissions, \
                 or whether the disk is read-only, then try again."
            }
            CacheProblemKind::Unknown => {
                "Something went wrong opening it. The details say what; try again, \
                 and report it if it keeps happening."
            }
        }
    }
}

/// What kind of problem a failed [`crate::MailDb::open`] is.
pub fn classify(err: &anyhow::Error) -> CacheProblem {
    let kind = err
        .chain()
        .find_map(|cause| {
            if cause.downcast_ref::<NewerCache>().is_some() {
                return Some(CacheProblemKind::Newer);
            }
            if let Some(rusqlite::Error::SqliteFailure(failure, _)) =
                cause.downcast_ref::<rusqlite::Error>()
            {
                return Some(match failure.code {
                    ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => CacheProblemKind::Busy,
                    ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt => {
                        CacheProblemKind::Damaged
                    }
                    ErrorCode::DiskFull => CacheProblemKind::DiskFull,
                    ErrorCode::ReadOnly | ErrorCode::PermissionDenied | ErrorCode::CannotOpen => {
                        CacheProblemKind::NoAccess
                    }
                    _ => CacheProblemKind::Unknown,
                });
            }
            let io = cause.downcast_ref::<std::io::Error>()?;
            Some(match io.kind() {
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
                    CacheProblemKind::NoAccess
                }
                ErrorKind::StorageFull => CacheProblemKind::DiskFull,
                _ => CacheProblemKind::Unknown,
            })
        })
        .unwrap_or(CacheProblemKind::Unknown);
    CacheProblem {
        kind,
        detail: format!("{err:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MailDb;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "filament-cache-problem-{tag}-{}",
                std::process::id()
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

    fn open_problem(path: &std::path::Path) -> CacheProblem {
        classify(&MailDb::open(path).err().expect("the open fails"))
    }

    #[test]
    fn a_file_that_is_not_a_database_is_damaged_and_left_alone() {
        let tmp = TempDir::new("garbage");
        let path = tmp.0.join("mail.db");
        let garbage = b"these are not the bytes of an SQLite database, not even close.".repeat(100);
        std::fs::write(&path, &garbage).unwrap();
        let problem = open_problem(&path);
        assert_eq!(
            problem.kind,
            CacheProblemKind::Damaged,
            "{}",
            problem.detail
        );
        assert!(
            problem.detail.contains("not a database"),
            "{}",
            problem.detail
        );
        assert_eq!(std::fs::read(&path).unwrap(), garbage, "untouched");
    }

    #[test]
    fn a_cache_from_a_newer_build_is_refused_without_a_write() {
        let tmp = TempDir::new("newer");
        let path = tmp.0.join("mail.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE future (x); PRAGMA user_version = 99;")
                .unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let problem = open_problem(&path);
        assert_eq!(problem.kind, CacheProblemKind::Newer);
        assert!(
            problem.detail.contains("schema version 99"),
            "{}",
            problem.detail
        );
        assert_eq!(
            problem.title(),
            "This cache was written by a newer Filament Mail"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before, "untouched");
        let conn = rusqlite::Connection::open(&path).unwrap();
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'messages'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0, "no tables of this build's were added");
    }

    fn sqlite(code: std::ffi::c_int) -> anyhow::Error {
        anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        ))
    }

    #[test]
    fn sqlite_and_file_system_errors_say_what_to_fix() {
        // Another program held the write lock past the busy timeout.
        assert_eq!(
            classify(&sqlite(rusqlite::ffi::SQLITE_BUSY)).kind,
            CacheProblemKind::Busy
        );
        assert_eq!(
            classify(&sqlite(rusqlite::ffi::SQLITE_CORRUPT)).kind,
            CacheProblemKind::Damaged
        );
        assert_eq!(
            classify(&sqlite(rusqlite::ffi::SQLITE_READONLY)).kind,
            CacheProblemKind::NoAccess
        );
        assert_eq!(
            classify(&sqlite(rusqlite::ffi::SQLITE_CANTOPEN)).kind,
            CacheProblemKind::NoAccess
        );
        let full = anyhow::Error::new(std::io::Error::from(ErrorKind::StorageFull));
        assert_eq!(classify(&full).kind, CacheProblemKind::DiskFull);
        let denied = anyhow::Error::new(std::io::Error::from(ErrorKind::PermissionDenied))
            .context("creating the data folder");
        assert_eq!(classify(&denied).kind, CacheProblemKind::NoAccess);
        let sqlite_full = sqlite(rusqlite::ffi::SQLITE_FULL)
            .context("schema migration 8 (search recipients and attachment names)");
        let problem = classify(&sqlite_full);
        assert_eq!(problem.kind, CacheProblemKind::DiskFull);
        assert!(
            problem.detail.starts_with("schema migration 8"),
            "{}",
            problem.detail
        );
        let odd = anyhow::anyhow!("something else");
        assert_eq!(classify(&odd).kind, CacheProblemKind::Unknown);
        assert_eq!(
            CacheProblem::unknown("crashed").kind,
            CacheProblemKind::Unknown
        );
    }
}
