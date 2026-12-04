//! The bookkeeping behind keeping Find in files' results current: which
//! search run may still land, and where the selected result went after one
//! did. Pure, so it is tested without a window; `find_in_files.rs` wires it
//! to the app.

use md_core::find_in_files::{FileHits, Hit};
use std::path::PathBuf;
use std::time::Duration;

/// How long changes (a file on disk, an open document) must pause before the
/// results are refreshed. A search for a changed query starts sooner.
pub(super) const REFRESH_DEBOUNCE: Duration = Duration::from_millis(400);

/// The searches started for the panel, newest last. Only the newest may
/// land: a run that was superseded finds its generation out of date and its
/// results are dropped.
#[derive(Debug, Default)]
pub(super) struct Runs {
    generation: u64,
    /// A run is waiting out its delay or searching.
    active: bool,
    /// That run re-searches the same query to bring its results up to date.
    refresh: bool,
}

impl Runs {
    /// Starts a run, superseding the one before. A refresh was asked for
    /// when the query's results are on show; it stays a search for a new
    /// query if one is still running, so the list is replaced and scrolled
    /// to the top when it lands. Returns the run's generation and whether
    /// it is a refresh.
    pub(super) fn begin(&mut self, refresh: bool) -> (u64, bool) {
        self.generation += 1;
        self.refresh = refresh && (!self.active || self.refresh);
        self.active = true;
        (self.generation, self.refresh)
    }

    /// Supersedes the current run without starting another.
    pub(super) fn cancel(&mut self) {
        self.generation += 1;
        self.active = false;
        self.refresh = false;
    }

    /// Whether `generation` is the newest run.
    pub(super) fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }

    /// A run landed: None if it was superseded, else whether it was a
    /// refresh.
    pub(super) fn finish(&mut self, generation: u64) -> Option<bool> {
        if !self.is_current(generation) {
            return None;
        }
        self.active = false;
        Some(std::mem::take(&mut self.refresh))
    }
}

/// Whether the results should be re-searched because something changed: the
/// panel is open and has a query that can be searched for.
pub(super) fn wants_refresh(open: bool, query_empty: bool, has_error: bool) -> bool {
    open && !query_empty && !has_error
}

/// A result, as the person last saw it: enough to find it again in new
/// results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HitKey {
    path: PathBuf,
    line: usize,
    text: String,
    matched: String,
}

impl HitKey {
    pub(super) fn new(file: &FileHits, hit: &Hit) -> Self {
        Self {
            path: file.path.clone(),
            line: hit.line,
            text: hit.snippet.text.clone(),
            matched: hit.matched.clone(),
        }
    }
}

/// Where `key` is in `files` now, as file and hit indices: the same line of
/// the same file if it still has that text, else the same text on the line
/// nearest to where it was, else the nearest line with a match. None when
/// the file no longer has any.
pub(super) fn relocate(key: &HitKey, files: &[FileHits]) -> Option<(usize, usize)> {
    let fi = files.iter().position(|file| file.path == key.path)?;
    let hits = &files[fi].hits;
    let distance = |hit: &Hit| hit.line.abs_diff(key.line);
    let same_text = |hit: &Hit| hit.snippet.text == key.text && hit.matched == key.matched;
    let indexed = || hits.iter().enumerate();
    let hi = indexed()
        .filter(|(_, hit)| same_text(hit))
        .min_by_key(|(_, hit)| distance(hit))
        .or_else(|| indexed().min_by_key(|(_, hit)| distance(hit)))
        .map(|(hi, _)| hi)?;
    Some((fi, hi))
}

#[cfg(test)]
mod tests {
    use super::*;
    use md_core::find_in_files::Snippet;

    fn hit(line: usize, text: &str) -> Hit {
        Hit {
            line,
            range: 0..1,
            matched: "x".to_string(),
            snippet: Snippet {
                text: text.to_string(),
                hit: 0..1,
            },
        }
    }

    fn file(path: &str, hits: Vec<Hit>) -> FileHits {
        FileHits {
            path: PathBuf::from(path),
            hits,
            from_editor: false,
        }
    }

    #[test]
    fn only_the_newest_run_lands() {
        let mut runs = Runs::default();
        let (first, _) = runs.begin(false);
        let (second, _) = runs.begin(false);
        assert!(!runs.is_current(first));
        assert_eq!(runs.finish(first), None);
        assert_eq!(runs.finish(second), Some(false));
    }

    #[test]
    fn a_cancelled_run_never_lands() {
        let mut runs = Runs::default();
        let (run, _) = runs.begin(true);
        runs.cancel();
        assert_eq!(runs.finish(run), None);
        // And a run after it starts clean.
        let (next, refresh) = runs.begin(false);
        assert!(!refresh);
        assert_eq!(runs.finish(next), Some(false));
    }

    #[test]
    fn a_refresh_does_not_downgrade_a_search_for_a_new_query() {
        let mut runs = Runs::default();
        // Nothing running: a refresh is one.
        assert!(runs.begin(true).1);
        // A refresh superseding a refresh stays one.
        assert!(runs.begin(true).1);
        // The person typed: a search for a new query.
        assert!(!runs.begin(false).1);
        // Files changed while it runs: still a new query's search.
        let (run, refresh) = runs.begin(true);
        assert!(!refresh);
        assert_eq!(runs.finish(run), Some(false));
        // Landed: the next change is a refresh again.
        assert!(runs.begin(true).1);
    }

    #[test]
    fn a_refresh_is_wanted_only_for_a_searchable_query() {
        assert!(wants_refresh(true, false, false));
        assert!(!wants_refresh(false, false, false));
        assert!(!wants_refresh(true, true, false));
        assert!(!wants_refresh(true, false, true));
    }

    #[test]
    fn debounce_is_longer_than_typing_and_short_enough_to_feel_live() {
        assert!(REFRESH_DEBOUNCE >= Duration::from_millis(300));
        assert!(REFRESH_DEBOUNCE <= Duration::from_millis(500));
    }

    #[test]
    fn the_selected_result_is_found_again() {
        let before = [file("/a.md", vec![hit(2, "one"), hit(5, "two")])];
        let key = HitKey::new(&before[0], &before[0].hits[1]);
        // Unchanged.
        assert_eq!(relocate(&key, &before), Some((0, 1)));
        // Lines were added above it: same text, new line.
        let after = [file(
            "/a.md",
            vec![hit(2, "one"), hit(4, "new"), hit(8, "two")],
        )];
        assert_eq!(relocate(&key, &after), Some((0, 2)));
        // Another file now comes first.
        let after = [
            file("/0.md", vec![hit(5, "two")]),
            file("/a.md", vec![hit(6, "two")]),
        ];
        assert_eq!(relocate(&key, &after), Some((1, 0)));
    }

    #[test]
    fn the_same_text_nearest_to_where_it_was_wins() {
        let before = [file("/a.md", vec![hit(10, "dup")])];
        let key = HitKey::new(&before[0], &before[0].hits[0]);
        let after = [file(
            "/a.md",
            vec![hit(1, "dup"), hit(12, "dup"), hit(30, "dup")],
        )];
        assert_eq!(relocate(&key, &after), Some((0, 1)));
    }

    #[test]
    fn an_edited_result_falls_back_to_the_nearest_line() {
        let before = [file("/a.md", vec![hit(7, "old text")])];
        let key = HitKey::new(&before[0], &before[0].hits[0]);
        let after = [file(
            "/a.md",
            vec![hit(1, "a"), hit(6, "changed text"), hit(20, "b")],
        )];
        assert_eq!(relocate(&key, &after), Some((0, 1)));
    }

    #[test]
    fn a_result_whose_file_has_none_left_is_gone() {
        let before = [file("/a.md", vec![hit(7, "t")])];
        let key = HitKey::new(&before[0], &before[0].hits[0]);
        assert_eq!(relocate(&key, &[file("/b.md", vec![hit(7, "t")])]), None);
        assert_eq!(relocate(&key, &[file("/a.md", vec![])]), None);
        assert_eq!(relocate(&key, &[]), None);
    }
}
