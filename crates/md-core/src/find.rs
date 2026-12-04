//! Find and replace: matching with case, whole-word and regex options, and the
//! replacements for those matches. Pure text in, byte ranges and strings out.

use std::ops::Range;
use std::sync::OnceLock;

use regex::{Regex, RegexBuilder};

/// Upper bound on a compiled pattern, so a pasted monster pattern fails with a
/// message instead of eating memory. The regex engine is linear-time, so this
/// is the only cost that needs a guard.
const REGEX_SIZE_LIMIT: usize = 2 * 1024 * 1024;

/// How a query is matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindOptions {
    pub case_sensitive: bool,
    /// Matches must not touch a word character on a side where they have one.
    pub whole_word: bool,
    /// The query is a regular expression (`^`/`$` match at lines).
    pub regex: bool,
}

/// Why a query cannot be searched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindError {
    /// The regular expression does not parse; the message is one short line.
    Syntax(String),
    /// The pattern compiles to something too large.
    TooComplex,
}

impl std::fmt::Display for FindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FindError::Syntax(msg) => f.write_str(msg),
            FindError::TooComplex => f.write_str("Pattern is too complex"),
        }
    }
}

impl std::error::Error for FindError {}

/// The outcome of replacing every match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    pub text: String,
    /// How many matches were replaced.
    pub count: usize,
    /// For each replaced match, its range in the old text and the range of
    /// its replacement in the new text, in order.
    pub spans: Vec<(Range<usize>, Range<usize>)>,
}

impl Replaced {
    /// Where an offset of the old text ends up in the new text: shifted by
    /// the replacements before it, and moved to the end of a replacement it
    /// was inside of.
    pub fn map_offset(&self, old: usize) -> usize {
        let mut delta: isize = 0;
        for (from, to) in &self.spans {
            if old >= from.end {
                delta = to.end as isize - from.end as isize;
            } else if old > from.start {
                return to.end;
            } else {
                break;
            }
        }
        (old as isize + delta).max(0) as usize
    }
}

struct Matcher {
    re: Regex,
    whole_word: bool,
    regex: bool,
}

impl Matcher {
    fn new(query: &str, opts: FindOptions) -> Result<Self, FindError> {
        let pattern = if opts.regex {
            query.to_owned()
        } else {
            regex::escape(query)
        };
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!opts.case_sensitive)
            .multi_line(opts.regex)
            .size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map_err(|err| match err {
                regex::Error::CompiledTooBig(_) => FindError::TooComplex,
                other => FindError::Syntax(short_message(&other)),
            })?;
        Ok(Self {
            re,
            whole_word: opts.whole_word,
            regex: opts.regex,
        })
    }

    /// Every non-empty match, left to right, without overlaps.
    fn ranges(&self, text: &str) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut pos = 0;
        while pos <= text.len() {
            let Some(m) = self.re.find_at(text, pos) else {
                break;
            };
            let range = m.range();
            if !range.is_empty() && (!self.whole_word || is_whole_word(text, &range)) {
                pos = range.end;
                out.push(range);
            } else {
                // Skip an empty match (`^`, `\b`, `x*`), or a match inside a
                // word: look again from the next character, which can still
                // start a match overlapping the one just left.
                match text[range.start..].chars().next() {
                    Some(c) => pos = range.start + c.len_utf8(),
                    None => break,
                }
            }
        }
        out
    }

    /// Appends the replacement for the match at `range`: `template` as it is,
    /// or in regex mode with `$1`, `${name}` and `\n`, `\t`, `\\` expanded.
    fn expand(&self, text: &str, range: &Range<usize>, template: &str, out: &mut String) {
        if !self.regex {
            out.push_str(template);
            return;
        }
        let template = unescape_template(template);
        match self
            .re
            .captures_at(text, range.start)
            .filter(|caps| caps.get(0).map(|m| m.range()) == Some(range.clone()))
        {
            Some(caps) => caps.expand(&template, out),
            None => out.push_str(&template),
        }
    }
}

/// A one-line reason out of the regex crate's multi-line error.
fn short_message(err: &regex::Error) -> String {
    let full = err.to_string();
    let line = full
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("error: "))
        .unwrap_or("Invalid pattern");
    let mut chars = line.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Invalid pattern".to_owned(),
    }
}

/// Turns the `\n`, `\t` and `\\` a person typed into the characters; every
/// other backslash stays as typed.
fn unescape_template(template: &str) -> String {
    if !template.contains('\\') {
        return template.to_owned();
    }
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('n') => {
                out.push('\n');
                chars.next();
            }
            Some('t') => {
                out.push('\t');
                chars.next();
            }
            Some('\\') => {
                out.push('\\');
                chars.next();
            }
            _ => out.push('\\'),
        }
    }
    out
}

fn is_word_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || c == '_';
    }
    if c.is_alphanumeric() {
        return true;
    }
    // Combining marks and connector punctuation count as word characters
    // too, as `\w` has it.
    static WORD: OnceLock<Regex> = OnceLock::new();
    WORD.get_or_init(|| Regex::new(r"^\w$").expect("valid pattern"))
        .is_match(c.encode_utf8(&mut [0; 4]))
}

/// Whether `range` is not glued to a word on a side where it has a word
/// character itself.
fn is_whole_word(text: &str, range: &Range<usize>) -> bool {
    let inner = &text[range.clone()];
    let first = inner.chars().next();
    let last = inner.chars().next_back();
    let before = text[..range.start].chars().next_back();
    let after = text[range.end..].chars().next();
    let start_ok = !first.is_some_and(is_word_char) || !before.is_some_and(is_word_char);
    let end_ok = !last.is_some_and(is_word_char) || !after.is_some_and(is_word_char);
    start_ok && end_ok
}

/// `text` as a regular expression that matches exactly it.
pub fn escape_regex(text: &str) -> String {
    regex::escape(text)
}

/// All matches of `query` in `text`, as non-overlapping, non-empty byte
/// ranges. An empty query matches nothing.
pub fn find_matches_with(
    text: &str,
    query: &str,
    opts: FindOptions,
) -> Result<Vec<Range<usize>>, FindError> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    Ok(Matcher::new(query, opts)?.ranges(text))
}

/// A query compiled once, to search many texts with the same options (find
/// in files) without compiling it again for each.
pub struct Finder {
    /// `None` for an empty query, which matches nothing.
    matcher: Option<Matcher>,
}

impl Finder {
    pub fn new(query: &str, opts: FindOptions) -> Result<Self, FindError> {
        let matcher = if query.is_empty() {
            None
        } else {
            Some(Matcher::new(query, opts)?)
        };
        Ok(Self { matcher })
    }

    /// Every match in `text`, as [`find_matches_with`] finds them.
    pub fn find_all(&self, text: &str) -> Vec<Range<usize>> {
        self.matcher
            .as_ref()
            .map_or_else(Vec::new, |m| m.ranges(text))
    }
}

/// Replaces the match at `range` (as `find_matches_with` returned it) with
/// `replacement`, or in regex mode with its capture groups expanded. Returns
/// the new text and the range the replacement takes in it.
pub fn replace_one(
    text: &str,
    query: &str,
    range: Range<usize>,
    replacement: &str,
    opts: FindOptions,
) -> Result<(String, Range<usize>), FindError> {
    let matcher = Matcher::new(query, opts)?;
    let mut out = String::with_capacity(text.len() + replacement.len());
    out.push_str(&text[..range.start]);
    matcher.expand(text, &range, replacement, &mut out);
    let inserted = range.start..out.len();
    out.push_str(&text[range.end..]);
    Ok((out, inserted))
}

/// Replaces every match of `query`. The replacement text is never searched
/// again, so it may contain the query.
pub fn replace_all(
    text: &str,
    query: &str,
    replacement: &str,
    opts: FindOptions,
) -> Result<Replaced, FindError> {
    if query.is_empty() {
        return Ok(Replaced {
            text: text.to_owned(),
            count: 0,
            spans: Vec::new(),
        });
    }
    let matcher = Matcher::new(query, opts)?;
    let ranges = matcher.ranges(text);
    let mut out = String::with_capacity(text.len());
    let mut spans = Vec::with_capacity(ranges.len());
    let mut last = 0;
    for range in ranges {
        out.push_str(&text[last..range.start]);
        let start = out.len();
        matcher.expand(text, &range, replacement, &mut out);
        last = range.end;
        spans.push((range, start..out.len()));
    }
    out.push_str(&text[last..]);
    Ok(Replaced {
        text: out,
        count: spans.len(),
        spans,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CS: FindOptions = FindOptions {
        case_sensitive: true,
        whole_word: false,
        regex: false,
    };
    const WORD: FindOptions = FindOptions {
        case_sensitive: false,
        whole_word: true,
        regex: false,
    };
    const RE: FindOptions = FindOptions {
        case_sensitive: true,
        whole_word: false,
        regex: true,
    };

    fn find(text: &str, query: &str, opts: FindOptions) -> Vec<Range<usize>> {
        find_matches_with(text, query, opts).unwrap()
    }

    fn texts<'a>(text: &'a str, ranges: &[Range<usize>]) -> Vec<&'a str> {
        ranges.iter().map(|r| &text[r.clone()]).collect()
    }

    #[test]
    fn literal_case_options() {
        let text = "Hello hello HELLO";
        assert_eq!(
            find(text, "hello", FindOptions::default()),
            vec![0..5, 6..11, 12..17]
        );
        assert_eq!(find(text, "hello", CS), vec![6..11]);
        assert!(find(text, "", CS).is_empty());
    }

    #[test]
    fn escaped_text_matches_only_itself() {
        let text = "a.b axb";
        assert_eq!(find(text, &escape_regex("a.b"), RE), vec![0..3]);
    }

    #[test]
    fn literal_is_not_a_pattern() {
        let text = "a.b a+b axb (x)";
        assert_eq!(texts(text, &find(text, "a.b", CS)), ["a.b"]);
        assert_eq!(texts(text, &find(text, "(x)", CS)), ["(x)"]);
    }

    #[test]
    fn case_folding_is_unicode_and_offsets_are_bytes() {
        let text = "ÉCOLE école Ünï";
        let found = find(text, "école", FindOptions::default());
        assert_eq!(texts(text, &found), ["ÉCOLE", "école"]);
        assert_eq!(found[0], 0..6);
        // Lowercasing İ changes its byte length; ranges still index `text`.
        let text = "İİ x";
        let found = find(text, "x", FindOptions::default());
        assert_eq!(texts(text, &found), ["x"]);
    }

    #[test]
    fn non_overlapping_literal_matches() {
        assert_eq!(find("aaaa", "aa", CS), vec![0..2, 2..4]);
        assert_eq!(find("aaa", "aa", CS), vec![0..2]);
    }

    #[test]
    fn whole_word_boundaries() {
        let text = "cat concat cat. (cat) cat_ cats cat-fish";
        let found = find(text, "cat", WORD);
        assert_eq!(found, vec![0..3, 11..14, 17..20, 32..35]);
        assert_eq!(texts(text, &found), ["cat", "cat", "cat", "cat"]);
    }

    #[test]
    fn whole_word_is_unicode_aware() {
        let text = "café cafés cafe\u{301} naïve";
        // `é` is a word character, so "caf" is not a word of its own.
        assert!(find(text, "caf", WORD).is_empty());
        assert_eq!(find(text, "café", WORD), vec![0..5]);
        // A combining accent glues to the word before it.
        assert!(find(text, "cafe", WORD).is_empty());
        let text = "наш дом, домик";
        assert_eq!(texts(text, &find(text, "дом", WORD)), ["дом"]);
        assert!(find("日本語", "日本", WORD).is_empty());
        assert_eq!(find("日本 語", "日本", WORD), vec![0..6]);
    }

    #[test]
    fn whole_word_with_punctuation_edges() {
        let text = "c++ and c+ and abc++";
        // Only word-character edges need a boundary.
        assert_eq!(find(text, "c++", WORD), vec![0..3]);
        assert_eq!(find("a -foo- b", "-foo-", WORD), vec![2..7]);
        // Both edges are punctuation, so nothing has to be set off from them.
        assert_eq!(find("a-foo-b", "-foo-", WORD), vec![1..6]);
    }

    #[test]
    fn whole_word_finds_overlapping_candidates() {
        // The first "aba" sits inside a word; the one after the space is whole.
        assert_eq!(find("ababa aba", "aba", WORD), vec![6..9]);
        assert_eq!(find("xaa aa", "aa", WORD), vec![4..6]);
    }

    #[test]
    fn regex_basics_and_multiline() {
        let text = "one\ntwo\nthree";
        assert_eq!(find(text, "^t", RE), vec![4..5, 8..9]);
        assert_eq!(find(text, "e$", RE), vec![2..3, 12..13]);
        assert_eq!(texts(text, &find(text, r"t\w+", RE)), ["two", "three"]);
        let insensitive = FindOptions {
            regex: true,
            ..FindOptions::default()
        };
        assert_eq!(find("Foo foo", "foo", insensitive), vec![0..3, 4..7]);
        assert_eq!(find("Foo foo", "foo", RE), vec![4..7]);
    }

    #[test]
    fn regex_whole_word() {
        let opts = FindOptions {
            whole_word: true,
            ..RE
        };
        assert_eq!(
            find("cat concat cats cat", r"c[a-z]t", opts),
            vec![0..3, 16..19]
        );
        assert_eq!(
            find("cat concat cats cat", r"c\w*t", opts),
            vec![0..3, 4..10, 16..19]
        );
    }

    #[test]
    fn invalid_regex_is_an_error_not_a_panic() {
        let err = find_matches_with("x", "(abc", RE).unwrap_err();
        match err {
            FindError::Syntax(msg) => {
                assert!(!msg.contains('\n'), "{msg:?}");
                assert!(msg.to_lowercase().contains("unclosed"), "{msg:?}");
            }
            other => panic!("{other:?}"),
        }
        assert!(find_matches_with("x", "[a-", RE).is_err());
        assert!(find_matches_with("x", r"\p{Nope}", RE).is_err());
        assert!(find_matches_with("x", r"\", RE).is_err());
        // The same text is fine as a literal.
        assert_eq!(find("(abc", "(abc", CS), vec![0..4]);
        assert!(replace_all("x", "(", "y", RE).is_err());
    }

    #[test]
    fn oversized_pattern_is_refused() {
        let err = find_matches_with("x", r"(\w{1000}){1000}", RE).unwrap_err();
        assert!(matches!(err, FindError::TooComplex | FindError::Syntax(_)));
        assert!(!err.to_string().contains('\n'));
    }

    #[test]
    fn empty_matches_are_skipped() {
        // Patterns that match the empty string everywhere must terminate and
        // report only real matches.
        assert!(find("abc", "^", RE).is_empty());
        assert!(find("abc", "$", RE).is_empty());
        assert!(find("abc", r"\b", RE).is_empty());
        assert!(find("abc", "x*", RE).is_empty());
        assert_eq!(find("baaa", "a*", RE), vec![1..4]);
        assert_eq!(find("a\n\nb", "^.*$", RE), vec![0..1, 3..4]);
        assert!(find("", "x*", RE).is_empty());
        // Multi-byte characters are stepped over whole.
        assert_eq!(find("é€é", "€*", RE), vec![2..5]);
    }

    #[test]
    fn replace_one_literal_and_regex() {
        let text = "one two one";
        let (out, at) = replace_one(text, "one", 8..11, "1", FindOptions::default()).unwrap();
        assert_eq!(out, "one two 1");
        assert_eq!(at, 8..9);
        let (out, at) = replace_one(text, "one", 0..3, "three", FindOptions::default()).unwrap();
        assert_eq!(out, "three two one");
        assert_eq!(at, 0..5);

        let text = "key=value";
        let (out, at) = replace_one(text, r"(\w+)=(\w+)", 0..9, "$2=$1", RE).unwrap();
        assert_eq!(out, "value=key");
        assert_eq!(at, 0..9);
    }

    #[test]
    fn replace_one_only_expands_the_chosen_match() {
        let text = "a1 b2 c3";
        let m = find(text, r"([a-z])(\d)", RE);
        let (out, _) = replace_one(text, r"([a-z])(\d)", m[1].clone(), "$2$1", RE).unwrap();
        assert_eq!(out, "a1 2b c3");
    }

    #[test]
    fn literal_replacement_keeps_dollars_and_backslashes() {
        let r = replace_all("price", "price", r"$1 \n ${x}", CS).unwrap();
        assert_eq!(r.text, r"$1 \n ${x}");
    }

    #[test]
    fn replace_all_regex_captures() {
        let text = "2024-03-05 and 1999-12-31";
        let r = replace_all(text, r"(\d+)-(\d+)-(\d+)", "$3.$2.$1", RE).unwrap();
        assert_eq!(r.text, "05.03.2024 and 31.12.1999");
        assert_eq!(r.count, 2);

        let r = replace_all(text, r"(?P<y>\d{4})-(?P<m>\d\d)", "${m}/${y}", RE).unwrap();
        assert_eq!(r.text, "03/2024-05 and 12/1999-31");

        // `$$` is a literal dollar; a group that does not exist is empty.
        let r = replace_all("5", r"\d", "$$$1x", RE).unwrap();
        assert_eq!(r.text, "$");
        let r = replace_all("5", r"(\d)", "$$$1", RE).unwrap();
        assert_eq!(r.text, "$5");
    }

    #[test]
    fn regex_replacement_escapes() {
        let r = replace_all("a, b", r",\s*", r"\n", RE).unwrap();
        assert_eq!(r.text, "a\nb");
        let r = replace_all("a b", " ", r"\t\\n", RE).unwrap();
        assert_eq!(r.text, "a\t\\nb");
        let r = replace_all("ab", "a", r"\q", RE).unwrap();
        assert_eq!(r.text, "\\qb");
    }

    #[test]
    fn replace_all_adjacent_matches() {
        let r = replace_all("aaaa", "a", "bb", CS).unwrap();
        assert_eq!(r.text, "bbbbbbbb");
        assert_eq!(r.count, 4);
        let r = replace_all("abab", "ab", "", CS).unwrap();
        assert_eq!(r.text, "");
        assert_eq!(r.count, 2);
    }

    #[test]
    fn replace_all_overlapping_candidates_take_the_first() {
        let r = replace_all("aaa", "aa", "X", CS).unwrap();
        assert_eq!(r.text, "Xa");
        assert_eq!(r.count, 1);
    }

    #[test]
    fn replacement_containing_the_query_is_not_searched_again() {
        let r = replace_all("cat cat", "cat", "cat cat", CS).unwrap();
        assert_eq!(r.text, "cat cat cat cat");
        assert_eq!(r.count, 2);
        let r = replace_all("a", "a", "aa", CS).unwrap();
        assert_eq!(r.text, "aa");
    }

    #[test]
    fn replace_all_with_no_matches_or_empty_query() {
        let r = replace_all("hello", "xyz", "q", CS).unwrap();
        assert_eq!((r.text.as_str(), r.count), ("hello", 0));
        let r = replace_all("hello", "", "q", CS).unwrap();
        assert_eq!((r.text.as_str(), r.count), ("hello", 0));
    }

    #[test]
    fn replace_all_whole_word_and_case() {
        let r = replace_all("Cat cat concat", "cat", "dog", WORD).unwrap();
        assert_eq!(r.text, "dog dog concat");
        let r = replace_all("Cat cat", "cat", "dog", CS).unwrap();
        assert_eq!(r.text, "Cat dog");
    }

    #[test]
    fn replace_all_handles_multibyte_text() {
        let r = replace_all("é-é-é", "é", "ee", CS).unwrap();
        assert_eq!(r.text, "ee-ee-ee");
        assert_eq!(r.spans[1], (3..5, 3..5));
        let r = replace_all("é-é", "é", "eee", CS).unwrap();
        assert_eq!(r.spans[1], (3..5, 4..7));
    }

    #[test]
    fn map_offset_follows_the_replacements() {
        let r = replace_all("aa-bb-aa", "aa", "x", CS).unwrap();
        assert_eq!(r.text, "x-bb-x");
        assert_eq!(r.map_offset(0), 0);
        assert_eq!(r.map_offset(1), 1); // inside the first match: after it
        assert_eq!(r.map_offset(2), 1);
        assert_eq!(r.map_offset(4), 3);
        assert_eq!(r.map_offset(8), 6);
        let r = replace_all("a", "a", "long", CS).unwrap();
        assert_eq!(r.map_offset(1), 4);
    }
}
