//! Find in files: one query, with the find bar's options ([`crate::find`]),
//! over many files at once. Each match comes back with its line number and
//! a one-line snippet around it, grouped by file.
//!
//! Files are read as Edit reads them (CRLF as LF), so a match's byte range
//! is where the editor has it. An open document's text can be searched in
//! place of its file ([`SearchSource::text`]), so unsaved changes are found.
//! Files over a size limit, binary files and text that is not UTF-8 are
//! skipped and counted; the search stops at a match limit, and whenever its
//! cancel flag is raised (a newer query superseded it).

use crate::find::{FindError, FindOptions, Finder};
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Most matches one search reports.
pub const MAX_MATCHES: usize = 2_000;
/// Files larger than this are skipped.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Most characters a snippet keeps before its match.
const SNIPPET_LEAD_CHARS: usize = 28;
/// Most characters in a snippet.
const SNIPPET_MAX_CHARS: usize = 160;

/// A file to search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSource {
    pub path: PathBuf,
    /// Text to search instead of the file's: an open document's, with its
    /// unsaved changes.
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchLimits {
    pub max_matches: usize,
    pub max_file_bytes: u64,
}

impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            max_matches: MAX_MATCHES,
            max_file_bytes: MAX_FILE_BYTES,
        }
    }
}

/// A line of context around a match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    /// The line, trimmed and shortened (with `…` where it was cut), tabs and
    /// other control characters as spaces.
    pub text: String,
    /// Where the match is in `text`.
    pub hit: Range<usize>,
}

/// One match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Counting from 1.
    pub line: usize,
    /// Byte range in the text searched.
    pub range: Range<usize>,
    /// The matched text, to check a document still has it there.
    pub matched: String,
    pub snippet: Snippet,
}

/// The matches in one file, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
    /// The text searched was an open document's rather than the file's.
    pub from_editor: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchResults {
    /// Files with matches, in the order searched.
    pub files: Vec<FileHits>,
    /// Matches reported.
    pub total: usize,
    /// The search stopped at the match limit: there may be more.
    pub capped: bool,
    /// Files searched.
    pub searched: usize,
    /// Files skipped for being larger than the limit.
    pub skipped_large: usize,
    /// Files skipped for being binary, not UTF-8, or unreadable.
    pub skipped_unreadable: usize,
    /// A newer search took over before this one finished.
    pub cancelled: bool,
}

/// What reading a file to search it gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readable {
    Text(String),
    TooLarge,
    /// Binary (it has NUL bytes), not UTF-8, or not readable.
    Unreadable,
    /// Gone since it was listed.
    Missing,
}

/// Reads `path` for searching: as text with LF line endings, unless it is
/// over `max_bytes`, binary, or not UTF-8.
pub fn read_searchable(path: &Path, max_bytes: u64) -> Readable {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Readable::Missing,
        Err(_) => return Readable::Unreadable,
    };
    if !meta.is_file() {
        return Readable::Unreadable;
    }
    if meta.len() > max_bytes {
        return Readable::TooLarge;
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Readable::Missing,
        Err(_) => return Readable::Unreadable,
    };
    if bytes.len() as u64 > max_bytes {
        return Readable::TooLarge;
    }
    if bytes.contains(&0) {
        return Readable::Unreadable;
    }
    match String::from_utf8(bytes) {
        Ok(text) if text.contains("\r\n") => Readable::Text(text.replace("\r\n", "\n")),
        Ok(text) => Readable::Text(text),
        Err(_) => Readable::Unreadable,
    }
}

/// Searches `sources` in order for `query`. A path listed twice is searched
/// once (the first listing wins). Stops early when `cancel` is raised.
pub fn search_files(
    query: &str,
    opts: FindOptions,
    sources: &[SearchSource],
    limits: SearchLimits,
    cancel: &AtomicBool,
) -> Result<SearchResults, FindError> {
    let mut results = SearchResults::default();
    let finder = Finder::new(query, opts)?;
    if query.is_empty() {
        return Ok(results);
    }
    let mut seen: HashSet<&Path> = HashSet::new();
    for source in sources {
        if cancel.load(Ordering::Relaxed) {
            results.cancelled = true;
            break;
        }
        if !seen.insert(source.path.as_path()) {
            continue;
        }
        let text: Cow<str> = match &source.text {
            Some(text) => Cow::Borrowed(text),
            None => match read_searchable(&source.path, limits.max_file_bytes) {
                Readable::Text(text) => Cow::Owned(text),
                Readable::TooLarge => {
                    results.skipped_large += 1;
                    continue;
                }
                Readable::Unreadable => {
                    results.skipped_unreadable += 1;
                    continue;
                }
                Readable::Missing => continue,
            },
        };
        results.searched += 1;
        let ranges = finder.find_all(&text);
        if ranges.is_empty() {
            continue;
        }
        let room = limits.max_matches.saturating_sub(results.total);
        let take = ranges.len().min(room);
        let hits = hits_in(&text, &ranges[..take]);
        results.total += hits.len();
        if !hits.is_empty() {
            results.files.push(FileHits {
                path: source.path.clone(),
                hits,
                from_editor: source.text.is_some(),
            });
        }
        if results.total >= limits.max_matches {
            results.capped = true;
            break;
        }
    }
    Ok(results)
}

/// The line number and snippet of each of `ranges` (in order) in `text`.
fn hits_in(text: &str, ranges: &[Range<usize>]) -> Vec<Hit> {
    let bytes = text.as_bytes();
    let mut hits = Vec::with_capacity(ranges.len());
    let mut line = 1;
    let mut line_start = 0;
    let mut scanned = 0;
    for range in ranges {
        for (i, &b) in bytes[scanned..range.start].iter().enumerate() {
            if b == b'\n' {
                line += 1;
                line_start = scanned + i + 1;
            }
        }
        scanned = range.start;
        let line_end = text[range.start..]
            .find('\n')
            .map_or(text.len(), |i| range.start + i);
        let hit_end = range.end.min(line_end);
        hits.push(Hit {
            line,
            range: range.clone(),
            matched: text[range.clone()].to_owned(),
            snippet: snippet(
                &text[line_start..line_end],
                range.start - line_start..hit_end - line_start,
            ),
        });
    }
    hits
}

/// A snippet of `line` that shows its `hit` (a byte range in it): leading
/// indentation dropped, at most a few words before the hit, and cut after
/// [`SNIPPET_MAX_CHARS`] characters.
pub fn snippet(line: &str, hit: Range<usize>) -> Snippet {
    let indent = line.len() - line.trim_start().len();
    let mut start = indent.min(hit.start);
    let mut cut_before = false;
    if line[start..hit.start].chars().count() > SNIPPET_LEAD_CHARS
        && let Some((i, _)) = line[..hit.start]
            .char_indices()
            .rev()
            .nth(SNIPPET_LEAD_CHARS - 1)
    {
        start = i;
        cut_before = true;
    }
    let (end, cut_after) = match line[start..].char_indices().nth(SNIPPET_MAX_CHARS) {
        Some((i, _)) => (start + i, true),
        None => (line.len(), false),
    };
    let mut text = String::with_capacity(end - start + 8);
    if cut_before {
        text.push('…');
    }
    let offset = text.len();
    // Control characters are one byte, like the space put in their place.
    text.extend(
        line[start..end]
            .chars()
            .map(|c| if c.is_ascii_control() { ' ' } else { c }),
    );
    if cut_after {
        text.push('…');
    }
    // A match running past the cut is cut with it.
    let hit_start = hit.start.min(end);
    let hit_end = hit.end.min(end).max(hit_start);
    Snippet {
        text,
        hit: hit_start - start + offset..hit_end - start + offset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "md-core-fif-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn file(path: &Path) -> SearchSource {
        SearchSource {
            path: path.to_path_buf(),
            text: None,
        }
    }

    fn search(query: &str, opts: FindOptions, sources: &[SearchSource]) -> SearchResults {
        search_files(
            query,
            opts,
            sources,
            SearchLimits::default(),
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    fn lines(results: &SearchResults) -> Vec<(String, usize, String)> {
        results
            .files
            .iter()
            .flat_map(|f| {
                let name = f.path.file_name().unwrap().to_string_lossy().into_owned();
                f.hits
                    .iter()
                    .map(move |h| (name.clone(), h.line, h.matched.clone()))
            })
            .collect()
    }

    #[test]
    fn finds_matches_across_files_with_their_lines() {
        let tmp = TempDir::new("basic");
        let a = tmp.write("a.md", "# Plans\n\nThe plan is set.\nplanet\n");
        let b = tmp.write("notes/b.md", "nothing here\n");
        let c = tmp.write("c.md", "Plan B\r\nand a plan C\r\n");
        let sources = [file(&a), file(&b), file(&c)];

        let all = search("plan", FindOptions::default(), &sources);
        assert_eq!(
            lines(&all),
            [
                ("a.md".into(), 1, "Plan".into()),
                ("a.md".into(), 3, "plan".into()),
                ("a.md".into(), 4, "plan".into()),
                ("c.md".into(), 1, "Plan".into()),
                ("c.md".into(), 2, "plan".into()),
            ]
        );
        assert_eq!(all.total, 5);
        assert_eq!(all.searched, 3);
        assert!(!all.capped);
        // CRLF is read as LF, so ranges are where the editor has them.
        let c_hit = &all.files[1].hits[1];
        assert_eq!(c_hit.range, 13..17);
        assert_eq!(c_hit.snippet.text, "and a plan C");

        let case = FindOptions {
            case_sensitive: true,
            ..FindOptions::default()
        };
        assert_eq!(search("Plan", case, &sources).total, 2);
        let word = FindOptions {
            whole_word: true,
            ..FindOptions::default()
        };
        assert_eq!(
            lines(&search("plan", word, &sources)),
            [
                ("a.md".into(), 3, "plan".into()),
                ("c.md".into(), 1, "Plan".into()),
                ("c.md".into(), 2, "plan".into()),
            ]
        );
        let regex = FindOptions {
            regex: true,
            ..FindOptions::default()
        };
        assert_eq!(
            lines(&search(r"^plan\w+", regex, &sources)),
            [("a.md".into(), 4, "planet".into())]
        );
        assert_eq!(search("", FindOptions::default(), &sources).total, 0);
        assert!(matches!(
            search_files(
                "(",
                regex,
                &sources,
                SearchLimits::default(),
                &AtomicBool::new(false)
            ),
            Err(FindError::Syntax(_))
        ));
    }

    #[test]
    fn snippets_show_the_match_in_multibyte_text() {
        let tmp = TempDir::new("snippet");
        let text = format!(
            "\t  Grüße aus Köln — ünïcödé 🎉 café\n{}café au lait {}\n",
            "αβγδε ".repeat(20),
            "ωψχ ".repeat(60)
        );
        let a = tmp.write("a.md", &text);
        let results = search("café", FindOptions::default(), &[file(&a)]);
        assert_eq!(results.total, 2);
        for hit in &results.files[0].hits {
            let s = &hit.snippet;
            assert_eq!(&s.text[s.hit.clone()], "café");
            assert_eq!(&text[hit.range.clone()], "café");
        }
        // The first line loses its indentation and nothing else.
        let first = &results.files[0].hits[0].snippet;
        assert_eq!(first.text, "Grüße aus Köln — ünïcödé 🎉 café");
        // The second is cut before and after the match, at characters.
        let second = &results.files[0].hits[1];
        assert_eq!(second.line, 2);
        assert!(second.snippet.text.starts_with('…'));
        assert!(second.snippet.text.ends_with('…'));
        let before = &second.snippet.text[..second.snippet.hit.start];
        assert_eq!(before.chars().count(), SNIPPET_LEAD_CHARS + 1);
        assert_eq!(second.snippet.text.chars().count(), SNIPPET_MAX_CHARS + 2);
    }

    #[test]
    fn snippet_edges() {
        // A match in the indentation keeps it.
        let s = snippet("    x", 0..2);
        assert_eq!(s.text, "    x");
        assert_eq!(s.hit, 0..2);
        // Tabs turn into spaces without moving the match.
        let s = snippet("a\tb\tc", 4..5);
        assert_eq!(s.text, "a b c");
        assert_eq!(&s.text[s.hit.clone()], "c");
        // A match longer than the snippet is cut with it.
        let long = "x".repeat(400);
        let s = snippet(&long, 0..400);
        assert_eq!(s.hit, 0..SNIPPET_MAX_CHARS);
        // An empty match (a regex that matches a line break) is empty here too.
        let s = snippet("abc", 3..3);
        assert_eq!(s.hit, 3..3);
    }

    #[test]
    fn stops_at_the_match_limit() {
        let tmp = TempDir::new("cap");
        let a = tmp.write("a.md", "x x x x x\n");
        let b = tmp.write("b.md", "x x x\n");
        let c = tmp.write("c.md", "x\n");
        let limits = SearchLimits {
            max_matches: 7,
            ..SearchLimits::default()
        };
        let results = search_files(
            "x",
            FindOptions::default(),
            &[file(&a), file(&b), file(&c)],
            limits,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(results.total, 7);
        assert!(results.capped);
        assert_eq!(results.files.len(), 2);
        assert_eq!(results.files[1].hits.len(), 2);
        assert_eq!(results.searched, 2);
    }

    #[test]
    fn skips_large_binary_and_non_utf8_files() {
        let tmp = TempDir::new("skip");
        let big = tmp.write("big.md", "needle ".repeat(100));
        let binary = tmp.write("bin.md", b"needle\0\x01\x02");
        let latin1 = tmp.write("latin1.md", b"needle caf\xe9\n");
        let good = tmp.write("good.md", "needle\n");
        let gone = tmp.0.join("gone.md");
        let limits = SearchLimits {
            max_file_bytes: 200,
            ..SearchLimits::default()
        };
        let results = search_files(
            "needle",
            FindOptions::default(),
            &[
                file(&big),
                file(&binary),
                file(&latin1),
                file(&good),
                file(&gone),
            ],
            limits,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(lines(&results), [("good.md".into(), 1, "needle".into())]);
        assert_eq!(results.skipped_large, 1);
        assert_eq!(results.skipped_unreadable, 2);
        assert_eq!(results.searched, 1);
        assert_eq!(read_searchable(&gone, 200), Readable::Missing);
    }

    #[test]
    fn open_documents_are_searched_as_edited() {
        let tmp = TempDir::new("unsaved");
        let a = tmp.write("a.md", "old words\n");
        let b = tmp.write("b.md", "old words\n");
        let sources = [
            SearchSource {
                path: a.clone(),
                text: Some("new words\nold idea\n".into()),
            },
            // Listed again from the folder scan: the editor's text wins.
            file(&a),
            file(&b),
        ];
        let results = search("old", FindOptions::default(), &sources);
        assert_eq!(
            lines(&results),
            [
                ("a.md".into(), 2, "old".into()),
                ("b.md".into(), 1, "old".into())
            ]
        );
        assert!(results.files[0].from_editor);
        assert!(!results.files[1].from_editor);
        assert_eq!(results.searched, 2);
        // Unsaved text is searched even when the file is gone.
        let missing = SearchSource {
            path: tmp.0.join("new.md"),
            text: Some("old".into()),
        };
        assert_eq!(search("old", FindOptions::default(), &[missing]).total, 1);
    }

    #[test]
    fn a_raised_cancel_flag_stops_the_search() {
        let tmp = TempDir::new("cancel");
        let a = tmp.write("a.md", "x\n");
        let results = search_files(
            "x",
            FindOptions::default(),
            &[file(&a)],
            SearchLimits::default(),
            &AtomicBool::new(true),
        )
        .unwrap();
        assert!(results.cancelled);
        assert_eq!(results.searched, 0);
    }
}
