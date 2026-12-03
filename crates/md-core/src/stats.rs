use std::ops::Range;

use crate::find::{FindOptions, find_matches_with};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DocStats {
    pub lines: usize,
    pub words: usize,
    pub chars: usize,
    pub reading_minutes: usize,
}

pub fn compute_stats(text: &str) -> DocStats {
    let lines = text.bytes().filter(|&b| b == b'\n').count() + 1;
    let words = text.split_whitespace().count();
    let chars = text.chars().count();
    let reading_minutes = if words == 0 { 0 } else { words.div_ceil(220) };
    DocStats {
        lines,
        words,
        chars,
        reading_minutes,
    }
}

/// 1-based `(line, column)` in characters for `byte_offset`.
pub fn line_col_at(text: &str, byte_offset: usize) -> (usize, usize) {
    let mut off = byte_offset.min(text.len());
    while off > 0 && !text.is_char_boundary(off) {
        off -= 1;
    }
    let prefix = &text[..off];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let col = prefix[line_start..].chars().count() + 1;
    (line, col)
}

/// Finds all non-overlapping byte ranges of `query` in `text`.
pub fn find_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    let opts = FindOptions {
        case_sensitive,
        ..FindOptions::default()
    };
    find_matches_with(text, query, opts).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_and_line_col() {
        let s = "Hello world\nSecond line";
        let st = compute_stats(s);
        assert_eq!(st.lines, 2);
        assert_eq!(st.words, 4);
        assert_eq!(st.reading_minutes, 1);
        assert_eq!(line_col_at(s, 0), (1, 1));
        assert_eq!(line_col_at(s, 12), (2, 1));
        assert_eq!(line_col_at(s, 15), (2, 4));
    }

    #[test]
    fn find_matches_case_insensitive() {
        let m = find_matches("Hello hello HELLO", "hello", false);
        assert_eq!(m, vec![0..5, 6..11, 12..17]);
        let m2 = find_matches("Hello hello HELLO", "hello", true);
        assert_eq!(m2, vec![6..11]);
    }
}
