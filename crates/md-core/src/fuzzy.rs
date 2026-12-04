//! Fuzzy matching of file paths, for Filament Edit's Go to file: the
//! characters of the query must appear in the path in order, case ignored,
//! and of all the ways of lining them up the best one is scored.
//!
//! A character scores more at the start of a path segment or of a word
//! (after `-`, `_`, a space, a dot, or a lower-case letter before a capital),
//! more still right after the previous one (a consecutive run), and more
//! inside the file name than in the folders above it. Characters skipped
//! cost a little, so of two otherwise equal matches the shorter path wins.
//! The scoring follows fzy's (github.com/jhawthorn/fzy), in integers.
//!
//! Each path is prepared once ([`FuzzyTarget::new`]: lower-cased, with the
//! bonus of every position worked out), so ranking thousands of paths for
//! each keystroke is a quick pass over arrays.

/// Lower than any real score; adding to it keeps it there.
const SCORE_MIN: i32 = i32::MIN / 4;
/// A character right after the previous match.
const MATCH_CONSECUTIVE: i32 = 200;
/// A character starting a path segment (or the whole path).
const BONUS_SEGMENT: i32 = 180;
/// A character starting a word: after `-`, `_`, a space or punctuation.
const BONUS_WORD: i32 = 160;
/// A capital after a lower-case letter: `fooBar`.
const BONUS_CAMEL: i32 = 140;
/// A character after a dot: the extension.
const BONUS_DOT: i32 = 120;
/// Each character matched in the file name rather than its folders.
const BONUS_NAME: i32 = 40;
/// Each character before the first match.
const GAP_LEADING: i32 = -1;
/// Each character after the last match.
const GAP_TRAILING: i32 = -1;
/// Each character skipped between two matches.
const GAP_INNER: i32 = -2;
/// The most recently opened file's bonus; each older one gets less.
const RECENT_BONUS: i32 = 60;
const RECENT_STEP: i32 = 5;
/// Longer paths still match, but are not scored character by character.
const MAX_SCORED: usize = 512;

/// What was typed: lower-cased, without spaces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FuzzyQuery {
    chars: Vec<char>,
}

impl FuzzyQuery {
    pub fn new(query: &str) -> Self {
        Self {
            chars: query
                .chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }
}

/// A path prepared for matching.
#[derive(Debug, Clone)]
pub struct FuzzyTarget {
    lower: Vec<char>,
    /// What a match at each position earns.
    bonus: Vec<i32>,
    /// Where the file name starts (after the last `/`), in characters.
    name_start: usize,
    /// How recently it was opened: 0 for the most recent.
    recent: Option<usize>,
}

impl FuzzyTarget {
    /// `path` as shown and matched: folders separated by `/`, the file name
    /// last.
    pub fn new(path: &str) -> Self {
        let chars: Vec<char> = path.chars().collect();
        let name_start = chars.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);
        let mut lower = Vec::with_capacity(chars.len());
        let mut bonus = Vec::with_capacity(chars.len());
        let mut prev = None;
        for &c in &chars {
            // One character for one, so positions line up with the path.
            lower.push(c.to_lowercase().next().unwrap_or(c));
            bonus.push(position_bonus(prev, c));
            prev = Some(c);
        }
        Self {
            lower,
            bonus,
            name_start,
            recent: None,
        }
    }

    /// Marks the path as opened recently, `rank` 0 being the latest.
    pub fn with_recent(mut self, rank: usize) -> Self {
        self.recent = Some(rank);
        self
    }

    /// Length in characters.
    pub fn len(&self) -> usize {
        self.lower.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lower.is_empty()
    }

    fn recent_bonus(&self) -> i32 {
        self.recent.map_or(0, |rank| {
            (RECENT_BONUS - RECENT_STEP * rank.min(1000) as i32).max(0)
        })
    }

    fn name_bonus(&self, j: usize) -> i32 {
        if j >= self.name_start { BONUS_NAME } else { 0 }
    }
}

fn position_bonus(prev: Option<char>, c: char) -> i32 {
    match prev {
        None | Some('/') => BONUS_SEGMENT,
        Some('.') => BONUS_DOT,
        Some('-' | '_' | ' ') => BONUS_WORD,
        Some(p) if p.is_lowercase() && c.is_uppercase() => BONUS_CAMEL,
        Some(p) if !p.is_alphanumeric() => BONUS_WORD,
        _ => 0,
    }
}

fn add(score: i32, delta: i32) -> i32 {
    if score <= SCORE_MIN {
        SCORE_MIN
    } else {
        score + delta
    }
}

fn is_subsequence(query: &[char], target: &[char]) -> bool {
    let mut rest = target.iter();
    query.iter().all(|q| rest.any(|t| t == q))
}

/// Reusable rows for the scoring table.
#[derive(Default)]
struct Scratch {
    d_prev: Vec<i32>,
    m_prev: Vec<i32>,
    d_cur: Vec<i32>,
    m_cur: Vec<i32>,
}

/// Fills one row of the table: `d` the best score with query character `i`
/// matched exactly at each position, `m` the best with it matched at or
/// before it.
fn score_row(
    target: &FuzzyTarget,
    qc: char,
    i: usize,
    last: bool,
    (d_prev, m_prev): (&[i32], &[i32]),
    (d_cur, m_cur): (&mut [i32], &mut [i32]),
) {
    let gap = if last { GAP_TRAILING } else { GAP_INNER };
    let mut prev_score = SCORE_MIN;
    for j in 0..target.lower.len() {
        if target.lower[j] == qc {
            let score = if i == 0 {
                j as i32 * GAP_LEADING + target.bonus[j] + target.name_bonus(j)
            } else if j > 0 {
                add(
                    add(m_prev[j - 1], target.bonus[j]).max(add(d_prev[j - 1], MATCH_CONSECUTIVE)),
                    target.name_bonus(j),
                )
            } else {
                SCORE_MIN
            };
            d_cur[j] = score;
            prev_score = score.max(add(prev_score, gap));
        } else {
            d_cur[j] = SCORE_MIN;
            prev_score = add(prev_score, gap);
        }
        m_cur[j] = prev_score;
    }
}

fn score_with(scratch: &mut Scratch, query: &FuzzyQuery, target: &FuzzyTarget) -> Option<i32> {
    let n = query.chars.len();
    if n == 0 {
        return Some(0);
    }
    if !is_subsequence(&query.chars, &target.lower) {
        return None;
    }
    let m = target.lower.len();
    if m > MAX_SCORED {
        // A match, but too long to weigh: last among the matches.
        return Some(SCORE_MIN / 2);
    }
    for row in [
        &mut scratch.d_prev,
        &mut scratch.m_prev,
        &mut scratch.d_cur,
        &mut scratch.m_cur,
    ] {
        row.clear();
        row.resize(m, SCORE_MIN);
    }
    for (i, &qc) in query.chars.iter().enumerate() {
        score_row(
            target,
            qc,
            i,
            i + 1 == n,
            (&scratch.d_prev[..], &scratch.m_prev[..]),
            (&mut scratch.d_cur[..], &mut scratch.m_cur[..]),
        );
        std::mem::swap(&mut scratch.d_prev, &mut scratch.d_cur);
        std::mem::swap(&mut scratch.m_prev, &mut scratch.m_cur);
    }
    let best = scratch.m_prev[m - 1];
    (best > SCORE_MIN).then_some(best)
}

/// How well `query` matches `target` (higher is better), or `None` when its
/// characters are not all there in order. Recency is not counted.
pub fn fuzzy_score(query: &FuzzyQuery, target: &FuzzyTarget) -> Option<i32> {
    score_with(&mut Scratch::default(), query, target)
}

/// Which characters of `target` (indices, in order) the best match uses,
/// to highlight them.
pub fn fuzzy_positions(query: &FuzzyQuery, target: &FuzzyTarget) -> Option<Vec<usize>> {
    let n = query.chars.len();
    let m = target.lower.len();
    if n == 0 {
        return Some(Vec::new());
    }
    if !is_subsequence(&query.chars, &target.lower) {
        return None;
    }
    if m > MAX_SCORED {
        // The first place each character fits.
        let mut out = Vec::with_capacity(n);
        let mut j = 0;
        for q in &query.chars {
            while target.lower[j] != *q {
                j += 1;
            }
            out.push(j);
            j += 1;
        }
        return Some(out);
    }
    let mut d = vec![vec![SCORE_MIN; m]; n];
    let mut mm = vec![vec![SCORE_MIN; m]; n];
    for (i, &qc) in query.chars.iter().enumerate() {
        let (d_done, d_rest) = d.split_at_mut(i);
        let (m_done, m_rest) = mm.split_at_mut(i);
        let empty = vec![SCORE_MIN; m];
        let (d_prev, m_prev) = match i {
            0 => (&empty[..], &empty[..]),
            _ => (&d_done[i - 1][..], &m_done[i - 1][..]),
        };
        score_row(
            target,
            qc,
            i,
            i + 1 == n,
            (d_prev, m_prev),
            (&mut d_rest[0][..], &mut m_rest[0][..]),
        );
    }
    // Walk back from the end, as fzy does: take a match where it is the
    // best so far, or where the one after it needs it to be consecutive.
    let mut positions = vec![0; n];
    let mut required = false;
    let mut j = m;
    for i in (0..n).rev() {
        while j > 0 {
            j -= 1;
            if d[i][j] > SCORE_MIN && (required || d[i][j] == mm[i][j]) {
                required = i > 0
                    && j > 0
                    && d[i][j]
                        == add(
                            add(d[i - 1][j - 1], MATCH_CONSECUTIVE),
                            target.name_bonus(j),
                        );
                positions[i] = j;
                break;
            }
        }
    }
    Some(positions)
}

/// One match from [`fuzzy_rank`]: which target, and its score with the
/// recency bonus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranked {
    pub index: usize,
    pub score: i32,
}

/// The targets `query` matches, best first, at most `limit` of them. Ties
/// go to the shorter path, then to the earlier target. An empty query lists
/// the recently opened targets first, latest first, then the rest in order.
pub fn fuzzy_rank(query: &FuzzyQuery, targets: &[FuzzyTarget], limit: usize) -> Vec<Ranked> {
    if query.is_empty() {
        let mut recent: Vec<(usize, usize)> = targets
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.recent.map(|r| (r, i)))
            .collect();
        recent.sort_unstable();
        let rest = targets
            .iter()
            .enumerate()
            .filter(|(_, t)| t.recent.is_none())
            .map(|(i, _)| i);
        return recent
            .into_iter()
            .map(|(_, i)| i)
            .chain(rest)
            .take(limit)
            .map(|index| Ranked { index, score: 0 })
            .collect();
    }
    let mut scratch = Scratch::default();
    let mut hits: Vec<Ranked> = targets
        .iter()
        .enumerate()
        .filter_map(|(index, t)| {
            score_with(&mut scratch, query, t).map(|score| Ranked {
                index,
                score: score.saturating_add(t.recent_bonus()),
            })
        })
        .collect();
    hits.sort_unstable_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| targets[a.index].len().cmp(&targets[b.index].len()))
            .then_with(|| a.index.cmp(&b.index))
    });
    hits.truncate(limit);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(query: &str, path: &str) -> Option<i32> {
        fuzzy_score(&FuzzyQuery::new(query), &FuzzyTarget::new(path))
    }

    /// The paths in the order `query` ranks them.
    fn ranked<'a>(query: &str, paths: &[&'a str]) -> Vec<&'a str> {
        let targets: Vec<FuzzyTarget> = paths.iter().map(|p| FuzzyTarget::new(p)).collect();
        fuzzy_rank(&FuzzyQuery::new(query), &targets, usize::MAX)
            .into_iter()
            .map(|r| paths[r.index])
            .collect()
    }

    #[test]
    fn characters_must_appear_in_order() {
        assert!(score("nts", "notes.md").is_some());
        assert!(score("stn", "notes.md").is_none());
        assert!(score("notes.mdx", "notes.md").is_none());
        assert_eq!(ranked("xyz", &["notes.md", "todo.md"]), Vec::<&str>::new());
    }

    #[test]
    fn word_starts_beat_the_middle_of_words() {
        assert_eq!(
            ranked("note", &["keynote.md", "my-notes.md"]),
            ["my-notes.md", "keynote.md"]
        );
        assert_eq!(
            ranked("mn", &["admin.md", "meeting-notes.md"]),
            ["meeting-notes.md", "admin.md"]
        );
        // A capital after a lower-case letter starts a word too.
        assert!(score("b", "fooBar.md") > score("b", "foobar.md"));
        // So does a path segment.
        assert_eq!(
            ranked("d", &["blog/old.md", "blog/drafts.md"]),
            ["blog/drafts.md", "blog/old.md"]
        );
    }

    #[test]
    fn consecutive_runs_beat_scattered_letters() {
        assert_eq!(
            ranked("abc", &["axbxc.md", "abc.md"]),
            ["abc.md", "axbxc.md"]
        );
        assert_eq!(
            ranked("plan", &["p-l-a-n.md", "planning.md"]),
            ["planning.md", "p-l-a-n.md"]
        );
    }

    #[test]
    fn the_file_name_counts_more_than_its_folders() {
        assert_eq!(
            ranked("todo", &["todo/index.md", "projects/todo.md"]),
            ["projects/todo.md", "todo/index.md"]
        );
    }

    #[test]
    fn shorter_paths_win_ties() {
        assert_eq!(
            ranked(
                "readme",
                &["docs/old/readme.md", "readme.md", "docs/readme.md"]
            ),
            ["readme.md", "docs/readme.md", "docs/old/readme.md"]
        );
        // Equal in every way: the order given.
        assert_eq!(ranked("x", &["a/x.md", "b/x.md"]), ["a/x.md", "b/x.md"]);
    }

    #[test]
    fn case_is_ignored() {
        assert_eq!(score("README", "readme.md"), score("readme", "readme.md"));
        assert_eq!(score("readme", "README.md"), score("readme", "readme.md"));
        assert!(score("ÜBER", "über-uns.md").is_some());
        // Spaces in the query are ignored.
        assert_eq!(
            score("meet notes", "meeting-notes.md"),
            score("meetnotes", "meeting-notes.md")
        );
    }

    #[test]
    fn empty_query_lists_recent_files_first() {
        let targets = vec![
            FuzzyTarget::new("a.md"),
            FuzzyTarget::new("b.md").with_recent(1),
            FuzzyTarget::new("c.md"),
            FuzzyTarget::new("d.md").with_recent(0),
        ];
        let order: Vec<usize> = fuzzy_rank(&FuzzyQuery::new("  "), &targets, 10)
            .iter()
            .map(|r| r.index)
            .collect();
        assert_eq!(order, [3, 1, 0, 2]);
        assert_eq!(fuzzy_rank(&FuzzyQuery::new(""), &targets, 2).len(), 2);
    }

    #[test]
    fn recently_opened_files_rise_among_equals() {
        let targets = vec![
            FuzzyTarget::new("a/plan.md"),
            FuzzyTarget::new("b/plan.md").with_recent(0),
        ];
        let first = fuzzy_rank(&FuzzyQuery::new("plan"), &targets, 1)[0];
        assert_eq!(first.index, 1);
        // But a much better match still wins over a recent one.
        let targets = vec![
            FuzzyTarget::new("plan.md"),
            FuzzyTarget::new("p/l/a/n/x.md").with_recent(0),
        ];
        assert_eq!(
            fuzzy_rank(&FuzzyQuery::new("plan"), &targets, 1)[0].index,
            0
        );
    }

    #[test]
    fn positions_mark_the_best_alignment() {
        let pos = |q: &str, p: &str| fuzzy_positions(&FuzzyQuery::new(q), &FuzzyTarget::new(p));
        assert_eq!(pos("nts", "notes.md"), Some(vec![0, 2, 4]));
        // The run in the file name, not the scattered letters before it.
        assert_eq!(pos("todo", "tools/todo.md"), Some(vec![6, 7, 8, 9]));
        assert_eq!(pos("mn", "meeting-notes.md"), Some(vec![0, 8]));
        assert_eq!(pos("", "a.md"), Some(vec![]));
        assert_eq!(pos("zz", "a.md"), None);
        // Multi-byte characters count as one position each.
        assert_eq!(pos("üu", "über-uns.md"), Some(vec![0, 5]));
    }

    #[test]
    fn long_paths_still_match() {
        let long = format!("{}/note.md", "x".repeat(600));
        assert!(score("note", &long).is_some());
        assert!(score("note", "note.md") > score("note", &long));
        let pos = fuzzy_positions(&FuzzyQuery::new("note"), &FuzzyTarget::new(&long)).unwrap();
        assert_eq!(pos.len(), 4);
    }

    #[test]
    fn ranks_ten_thousand_paths() {
        let paths: Vec<String> = (0..10_000)
            .map(|i| format!("notes/{}/entry-{i}.md", i % 37))
            .collect();
        let targets: Vec<FuzzyTarget> = paths.iter().map(|p| FuzzyTarget::new(p)).collect();
        let hits = fuzzy_rank(&FuzzyQuery::new("entry42"), &targets, 50);
        assert_eq!(paths[hits[0].index], "notes/5/entry-42.md");
    }
}
