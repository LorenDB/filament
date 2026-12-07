//! Spell checking for Markdown prose: which words of a line are prose (and not
//! code, URLs, markup, or syntax), Hunspell dictionary discovery, and a
//! checker with a personal word list.

use crate::config::EditorConfig;
use crate::syntax::{AnalyzedLine, BlockKind};
use spellbook::Dictionary;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Upper bound on memoized word results before the cache starts over.
const MEMO_LIMIT: usize = 50_000;

/// Byte ranges, relative to the line start, of the words in `line` that are
/// prose and should be spell checked. `text` is the line's own text.
///
/// Skipped: code blocks and spans, frontmatter, link targets, Markdown syntax
/// markers, HTML tags, `{…}` shortcodes and attributes, URLs, e-mail
/// addresses, file names and paths, words joined to digits or underscores,
/// all-caps and mixed-case words (acronyms, identifiers, product names), and
/// single letters.
pub fn prose_words(line: &AnalyzedLine, text: &str) -> Vec<Range<usize>> {
    if !line_has_prose(&line.kind) || text.is_empty() {
        return Vec::new();
    }

    let mut skip = vec![false; text.len()];
    for span in &line.spans {
        let s = span.style;
        if s.code || s.link_url || s.syntax {
            let end = span.range.end.min(text.len());
            let start = span.range.start.min(end);
            skip[start..end].fill(true);
        }
    }
    mask_markup(text, &mut skip);

    let mut words = Vec::new();
    let mut chunk_start: Option<usize> = None;
    let ends = text
        .char_indices()
        .map(|(ix, ch)| (ix, ch.is_whitespace() || skip[ix]))
        .chain(std::iter::once((text.len(), true)));
    for (ix, is_break) in ends {
        if is_break {
            if let Some(start) = chunk_start.take() {
                words_in_chunk(text, start..ix, &mut words);
            }
        } else if chunk_start.is_none() {
            chunk_start = Some(ix);
        }
    }
    words
}

/// Whether lines of this kind can hold prose. Code, frontmatter, rules, and
/// table separators cannot.
pub fn line_has_prose(kind: &BlockKind) -> bool {
    match kind {
        BlockKind::Paragraph
        | BlockKind::Heading { .. }
        | BlockKind::Blockquote { .. }
        | BlockKind::ListItem { .. }
        | BlockKind::TaskListItem { .. } => true,
        BlockKind::TableRow { is_separator } => !is_separator,
        BlockKind::CodeFence { .. }
        | BlockKind::CodeLine { .. }
        | BlockKind::FrontmatterFence { .. }
        | BlockKind::FrontmatterLine
        | BlockKind::ThematicBreak => false,
    }
}

/// Masks HTML tags (`<span …>`, `</a>`, `<!-- … -->`, `<https://…>`) and
/// brace groups (Hugo `{{< shortcode >}}`, heading ids `{#id}`).
fn mask_markup(text: &str, skip: &mut [bool]) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let close = match b {
            b'<' if bytes
                .get(i + 1)
                .is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, b'/' | b'!' | b'?')) =>
            {
                text[i..].find('>').map(|off| i + off)
            }
            b'{' => Some(text[i..].find('}').map_or(bytes.len() - 1, |off| i + off)),
            _ => None,
        };
        match close {
            Some(end) => {
                // Swallow the second brace of `}}`.
                let mut end = end + 1;
                while b == b'{' && end < bytes.len() && bytes[end] == b'}' {
                    end += 1;
                }
                skip[i..end].fill(true);
                i = end;
            }
            None => i += 1,
        }
    }
}

/// Adds the checkable words of one whitespace-delimited chunk.
fn words_in_chunk(text: &str, range: Range<usize>, out: &mut Vec<Range<usize>>) {
    let chunk = &text[range.clone()];
    if is_non_prose_chunk(chunk) {
        return;
    }

    let chars: Vec<(usize, char)> = chunk.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (start, ch) = chars[i];
        if !is_word_char(ch) {
            i += 1;
            continue;
        }
        // A token is letters, digits, and underscores, with apostrophes kept
        // only between two letters ("don't", "l’homme").
        let mut j = i;
        while j < chars.len() {
            let c = chars[j].1;
            let inner_apostrophe = is_apostrophe(c)
                && j > i
                && chars[j - 1].1.is_alphabetic()
                && chars.get(j + 1).is_some_and(|(_, n)| n.is_alphabetic());
            if !is_word_char(c) && !inner_apostrophe {
                break;
            }
            j += 1;
        }
        let end = chars.get(j).map_or(chunk.len(), |(ix, _)| *ix);
        if is_checkable_word(&chunk[start..end]) {
            out.push((range.start + start)..(range.start + end));
        }
        i = j;
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_apostrophe(c: char) -> bool {
    c == '\'' || c == '’'
}

/// URLs, e-mail addresses, file names, domains, and paths.
fn is_non_prose_chunk(chunk: &str) -> bool {
    if chunk.contains("://")
        || chunk.contains(['@', '\\', '='])
        || chunk.starts_with("www.")
        || chunk.starts_with('/')
        || chunk.starts_with("~/")
        || chunk.starts_with("./")
        || chunk.matches('/').count() > 1
    {
        return true;
    }
    // `config.toml`, `example.com`, `e.g.`: a dot between two letters.
    let chars: Vec<char> = chunk.chars().collect();
    chars
        .windows(3)
        .any(|w| w[1] == '.' && w[0].is_alphanumeric() && w[2].is_alphabetic())
}

fn is_checkable_word(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let mut count = 1;
    for c in chars {
        count += 1;
        // Acronyms ("HTML"), identifiers ("camelCase"), and names like "GitHub".
        if c.is_uppercase() {
            return false;
        }
        if c.is_numeric() || c == '_' || is_unspaced_script(c) {
            return false;
        }
    }
    first.is_alphabetic() && !is_unspaced_script(first) && count >= 2
}

/// Scripts written without spaces between words, which this word splitter
/// cannot divide: Thai, Lao, Tibetan, Myanmar, Khmer, and CJK.
fn is_unspaced_script(c: char) -> bool {
    matches!(
        c as u32,
        0x0E00..=0x0FFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x2E80..=0xD7FF | 0xF900..=0xFAFF
    )
}

/// A Hunspell `.aff`/`.dic` pair on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionaryFiles {
    /// File stem, such as `en_US` or `de_DE_frami`.
    pub language: String,
    pub aff: PathBuf,
    pub dic: PathBuf,
}

/// Folders searched for Hunspell dictionaries, most specific first: `DICPATH`,
/// the user's data folder (`hunspell` there), then each `XDG_DATA_DIRS` entry
/// (which inside a Flatpak includes the runtime's `/usr/share`). Windows has
/// only the first two (`%LOCALAPPDATA%\hunspell`).
pub fn dictionary_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(paths) = std::env::var_os("DICPATH") {
        dirs.extend(std::env::split_paths(&paths));
    }
    if let Some(home) = filament_dirs::data_home() {
        dirs.push(home.join("hunspell"));
    }
    // Windows has no system dictionaries: only `DICPATH` and the user's own.
    if cfg!(windows) {
        return dirs;
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    for base in std::env::split_paths(&data_dirs) {
        dirs.push(base.join("hunspell"));
        dirs.push(base.join("myspell"));
        dirs.push(base.join("myspell/dicts"));
    }
    for fallback in ["/usr/share/hunspell", "/usr/share/myspell"] {
        dirs.push(PathBuf::from(fallback));
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

/// Every dictionary in `dirs`, sorted by language. When two folders hold the
/// same language, the earlier folder wins.
pub fn find_dictionaries(dirs: &[PathBuf]) -> Vec<DictionaryFiles> {
    let mut found: Vec<DictionaryFiles> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "dic") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            // Hyphenation and thesaurus files share the folder.
            if stem.starts_with("hyph_") || stem.starts_with("th_") {
                continue;
            }
            let aff = path.with_extension("aff");
            if !aff.is_file() || found.iter().any(|d| d.language == stem) {
                continue;
            }
            found.push(DictionaryFiles {
                language: stem.to_string(),
                aff,
                dic: path.clone(),
            });
        }
    }
    found.sort_by(|a, b| a.language.cmp(&b.language));
    found
}

/// Languages from the locale environment, most preferred first, as
/// dictionary-style names (`en_US`, `de`).
pub fn locale_languages() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let lang = normalize_language(raw);
        if !lang.is_empty() && lang != "C" && lang != "POSIX" && !out.contains(&lang) {
            out.push(lang);
        }
    };
    if let Ok(list) = std::env::var("LANGUAGE") {
        list.split(':').for_each(&mut push);
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(var) {
            push(&value);
        }
    }
    #[cfg(windows)]
    if let Some(locale) = windows_user_locale() {
        push(&locale);
    }
    out
}

/// The Windows user's locale, such as `en-US`.
#[cfg(windows)]
fn windows_user_locale() -> Option<String> {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    // LOCALE_NAME_MAX_LENGTH, with its NUL.
    let mut name = [0u16; 85];
    // SAFETY: the buffer is valid for its whole length.
    let len = unsafe { GetUserDefaultLocaleName(&mut name) };
    let len = usize::try_from(len).ok()?.checked_sub(1)?;
    (len > 0).then(|| String::from_utf16_lossy(&name[..len]))
}

/// `en_US.UTF-8` → `en_US`, `de-DE` → `de_DE`, `sr_RS@latin` → `sr_RS`.
fn normalize_language(raw: &str) -> String {
    raw.split(['.', '@'])
        .next()
        .unwrap_or_default()
        .trim()
        .replace('-', "_")
}

/// Picks the dictionary for the first language in `wanted` that has one,
/// matching `de` to `de_DE` (then any `de_*`) and `en_ZA` to another English
/// dictionary when there is no exact match. Falls back to American English.
pub fn choose_dictionary<'a>(
    available: &'a [DictionaryFiles],
    wanted: &[String],
) -> Option<&'a DictionaryFiles> {
    let exact = |name: &str| {
        available
            .iter()
            .find(|d| d.language.eq_ignore_ascii_case(name))
    };
    for lang in wanted {
        if let Some(d) = exact(lang) {
            return Some(d);
        }
    }
    for lang in wanted {
        let base = lang.split('_').next().unwrap_or(lang);
        let regional = format!("{base}_{}", base.to_uppercase());
        if let Some(d) = exact(base).or_else(|| exact(&regional)) {
            return Some(d);
        }
        let prefix = format!("{}_", base.to_lowercase());
        if let Some(d) = available
            .iter()
            .find(|d| d.language.to_lowercase().starts_with(&prefix))
        {
            return Some(d);
        }
    }
    exact("en_US").or_else(|| {
        available
            .iter()
            .find(|d| d.language.to_lowercase().starts_with("en_"))
    })
}

/// Why there is no spell checker. Windows has no dictionaries to install, so
/// there it names the folder to put one in.
fn no_dictionary_message() -> String {
    match filament_dirs::data_home().filter(|_| cfg!(windows)) {
        Some(data) => format!(
            "no Hunspell dictionary in {}",
            data.join("hunspell").display()
        ),
        None => "no Hunspell dictionary is installed".to_string(),
    }
}

/// Reads a dictionary file. Hunspell files are usually UTF-8, but older ones
/// are in a legacy 8-bit encoding; those are read as Latin-1.
fn read_dictionary_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => err.into_bytes().iter().map(|&b| b as char).collect(),
    })
}

/// The personal word list: one word per line, shared by every language.
pub fn personal_dictionary_path() -> Option<PathBuf> {
    Some(EditorConfig::config_dir()?.join("dictionary.txt"))
}

pub fn load_personal_words() -> Vec<String> {
    personal_dictionary_path()
        .map(|path| load_personal_words_from(&path))
        .unwrap_or_default()
}

/// The words in the personal word list at `path`, one per line.
pub fn load_personal_words_from(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn save_personal_word(word: &str) -> std::io::Result<()> {
    let path = personal_dictionary_path()
        .ok_or_else(|| std::io::Error::other("no configuration folder"))?;
    save_personal_word_to(&path, word)
}

/// Appends `word` to the personal word list at `path`.
pub fn save_personal_word_to(path: &Path, word: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{word}")
}

/// A loaded Hunspell dictionary plus the words accepted this session.
pub struct SpellChecker {
    dict: Dictionary,
    language: String,
    /// Results by word as written, so re-rendering a document costs a lookup
    /// per word rather than a dictionary check.
    memo: RefCell<HashMap<String, bool>>,
    revision: u64,
}

/// Source of [`SpellChecker::revision`] values, unique across checkers.
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, Ordering::Relaxed)
}

impl SpellChecker {
    pub fn new(language: impl Into<String>, aff: &str, dic: &str) -> Result<Self, String> {
        let dict = Dictionary::new(aff, dic).map_err(|e| e.to_string())?;
        Ok(Self {
            dict,
            language: language.into(),
            memo: RefCell::new(HashMap::new()),
            revision: next_revision(),
        })
    }

    /// Loads the dictionary for `preferred` (a name like `en_GB`), or for the
    /// locale when that is `None` or not installed, then adds the personal
    /// word list.
    pub fn load(preferred: Option<&str>) -> Result<Self, String> {
        Self::load_with_words(preferred, load_personal_words())
    }

    /// Like [`Self::load`], with the personal word list read from `path`
    /// instead of Filament Edit's.
    pub fn load_with_personal(
        preferred: Option<&str>,
        path: Option<&Path>,
    ) -> Result<Self, String> {
        Self::load_with_words(
            preferred,
            path.map(load_personal_words_from).unwrap_or_default(),
        )
    }

    fn load_with_words(preferred: Option<&str>, personal: Vec<String>) -> Result<Self, String> {
        let available = find_dictionaries(&dictionary_dirs());
        let mut wanted: Vec<String> = preferred.map(normalize_language).into_iter().collect();
        wanted.extend(locale_languages());
        let files = choose_dictionary(&available, &wanted).ok_or_else(no_dictionary_message)?;
        let aff = read_dictionary_text(&files.aff)?;
        let dic = read_dictionary_text(&files.dic)?;
        let mut checker = Self::new(files.language.clone(), &aff, &dic)?;
        for word in personal {
            checker.accept(&word);
        }
        Ok(checker)
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    /// Changes whenever the set of accepted words changes, and differs
    /// between checkers, so callers can tell when cached results are stale.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_correct(&self, word: &str) -> bool {
        if let Some(&known) = self.memo.borrow().get(word) {
            return known;
        }
        let correct = self.dict.check(&dictionary_form(word));
        let mut memo = self.memo.borrow_mut();
        if memo.len() >= MEMO_LIMIT {
            memo.clear();
        }
        memo.insert(word.to_string(), correct);
        correct
    }

    /// Up to `limit` replacements for `word`, keeping a typographic
    /// apostrophe if the word was written with one.
    pub fn suggest(&self, word: &str, limit: usize) -> Vec<String> {
        let mut out = Vec::new();
        self.dict.suggest(&dictionary_form(word), &mut out);
        out.truncate(limit);
        if word.contains('’') {
            for s in &mut out {
                *s = s.replace('\'', "’");
            }
        }
        out
    }

    /// Treats `word` (and its capitalized forms) as correct from now on.
    pub fn accept(&mut self, word: &str) {
        let _ = self.dict.add(&dictionary_form(word));
        self.memo.get_mut().clear();
        self.revision = next_revision();
    }

    /// Line-relative byte ranges of the misspelled prose words in `line`.
    pub fn misspelled_words(&self, line: &AnalyzedLine, text: &str) -> Vec<Range<usize>> {
        let mut words = prose_words(line, text);
        words.retain(|r| !self.is_correct(&text[r.clone()]));
        words
    }
}

/// Hunspell dictionaries spell apostrophes as `'`.
fn dictionary_form(word: &str) -> std::borrow::Cow<'_, str> {
    if word.contains('’') {
        word.replace('’', "'").into()
    } else {
        word.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze_document;

    fn words(md: &str) -> Vec<String> {
        let doc = analyze_document(md);
        doc.lines
            .iter()
            .flat_map(|line| {
                let text = &md[line.byte_range.clone()];
                prose_words(line, text)
                    .into_iter()
                    .map(|r| text[r].to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn finds_prose_words_and_skips_markdown_syntax() {
        assert_eq!(
            words("# A **bold** move, isn't it?"),
            ["bold", "move", "isn't", "it"]
        );
        assert_eq!(words("- [ ] buy milk"), ["buy", "milk"]);
        assert_eq!(words("> quoted *words*"), ["quoted", "words"]);
        assert_eq!(words("| one | two |\n| --- | --- |"), ["one", "two"]);
    }

    #[test]
    fn skips_code_links_and_markup() {
        assert_eq!(words("run `cargo tset` now"), ["run", "now"]);
        assert_eq!(words("```\nnot prose\n```"), Vec::<String>::new());
        assert_eq!(
            words("see [the docs](https://exmaple.com/pth) or https://exmaple.com"),
            ["see", "the", "docs", "or"]
        );
        assert_eq!(words("a <span class=\"lede\">lead</span>"), ["lead"]);
        assert_eq!(words("{{< figur src=\"x\" >}} text"), ["text"]);
        assert_eq!(words("## Title {#custm-id}"), ["Title"]);
        assert_eq!(words("+++\ntitle = \"Helo\"\n+++\nbody"), ["body"]);
    }

    #[test]
    fn skips_identifiers_acronyms_and_paths() {
        assert_eq!(
            words("the GPUI crate uses snake_case and camelCase names"),
            ["the", "crate", "uses", "and", "names"]
        );
        assert_eq!(
            words("edit config.toml in ~/.config or /usr/share for me@example.org"),
            ["edit", "in", "or", "for"]
        );
        assert_eq!(words("the 2nd mp3 and h264"), ["the", "and"]);
        assert_eq!(words("and/or a"), ["and", "or"]);
    }

    #[test]
    fn keeps_apostrophes_only_inside_words() {
        assert_eq!(
            words("'quoted' dogs' don’t rock'n'roll"),
            ["quoted", "dogs", "don’t", "rock'n'roll"]
        );
    }

    #[test]
    fn word_ranges_point_into_the_line() {
        let md = "x\n**Hello** wrld";
        let doc = analyze_document(md);
        let line = &doc.lines[1];
        let text = &md[line.byte_range.clone()];
        assert_eq!(prose_words(line, text), vec![2..7, 10..14]);
    }

    fn dict(lang: &str) -> DictionaryFiles {
        DictionaryFiles {
            language: lang.to_string(),
            aff: PathBuf::from(format!("{lang}.aff")),
            dic: PathBuf::from(format!("{lang}.dic")),
        }
    }

    #[test]
    fn chooses_dictionary_by_locale() {
        let available = vec![
            dict("de_AT"),
            dict("de_DE"),
            dict("en_GB"),
            dict("en_US"),
            dict("fr"),
        ];
        let pick = |wanted: &[&str]| {
            let wanted: Vec<String> = wanted.iter().map(|s| s.to_string()).collect();
            choose_dictionary(&available, &wanted).map(|d| d.language.clone())
        };
        assert_eq!(pick(&["en_GB"]), Some("en_GB".into()));
        assert_eq!(pick(&["de"]), Some("de_DE".into()));
        assert_eq!(pick(&["fr_CA"]), Some("fr".into()));
        assert_eq!(pick(&["en_ZA"]), Some("en_GB".into()));
        assert_eq!(pick(&["xx_YY"]), Some("en_US".into()));
        assert_eq!(pick(&["xx", "de_AT"]), Some("de_AT".into()));
        assert_eq!(choose_dictionary(&[dict("fr")], &[]), None);
    }

    #[test]
    fn normalizes_locale_names() {
        assert_eq!(normalize_language("en_US.UTF-8"), "en_US");
        assert_eq!(normalize_language("de-DE"), "de_DE");
        assert_eq!(normalize_language("sr_RS@latin"), "sr_RS");
    }

    const AFF: &str =
        "SET UTF-8\nTRY esianrtolcdugmphbyfvkwz'\nICONV 1\nICONV ’ '\nSFX S Y 1\nSFX S 0 s .\n";
    const DIC: &str = "4\nhello\nworld/S\ndon't\nthe\n";

    #[test]
    fn checks_suggests_and_accepts_words() {
        let mut checker = SpellChecker::new("test", AFF, DIC).unwrap();
        assert!(checker.is_correct("hello"));
        assert!(checker.is_correct("Hello"));
        assert!(checker.is_correct("worlds"));
        assert!(checker.is_correct("don’t"));
        assert!(!checker.is_correct("wrld"));
        assert!(checker.suggest("wrld", 5).contains(&"world".to_string()));
        assert_eq!(
            checker.suggest("dont’", 5).first().map(String::as_str),
            Some("don’t")
        );

        let md = "hello wrld, filament";
        let doc = analyze_document(md);
        let bad = checker.misspelled_words(&doc.lines[0], md);
        assert_eq!(bad, vec![6..10, 12..20]);

        checker.accept("filament");
        assert!(checker.is_correct("filament"));
        assert!(checker.is_correct("Filament"));
    }
}
