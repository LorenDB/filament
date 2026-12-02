use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontmatterFormat {
    Toml,
    Yaml,
}

impl FrontmatterFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
        }
    }

    pub fn delimiter(self) -> &'static str {
        match self {
            Self::Toml => "+++",
            Self::Yaml => "---",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontmatterValue {
    Text(String),
    Bool(bool),
    List(Vec<String>),
    /// A date or datetime, kept as written (e.g. `2026-12-01` or
    /// `2026-12-01T09:30:00-05:00`). Native TOML datetimes and string values of
    /// Hugo's date keys (see [`is_hugo_date_key`]) parse as this.
    Date(String),
}

/// Front matter keys Hugo reads as dates (it matches keys case-insensitively).
const HUGO_DATE_KEYS: &[&str] = &[
    "date",
    "lastmod",
    "modified",
    "publishdate",
    "pubdate",
    "published",
    "expirydate",
    "unpublishdate",
];

/// Whether Hugo treats front matter `key` as a date (`date`, `lastmod`,
/// `publishDate`, `expiryDate`, or one of their aliases).
pub fn is_hugo_date_key(key: &str) -> bool {
    HUGO_DATE_KEYS.iter().any(|k| k.eq_ignore_ascii_case(key))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterField {
    pub key: String,
    pub value: FrontmatterValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterBlock {
    pub format: FrontmatterFormat,
    /// Byte range in the document covering the opening delimiter through the end
    /// of the closing delimiter line (excluding trailing `\n`).
    pub byte_range: Range<usize>,
    /// Line index range (`0..line_count`) in the document.
    pub line_range: Range<usize>,
    pub fields: Vec<FrontmatterField>,
}

impl FrontmatterBlock {
    pub fn get(&self, key: &str) -> Option<&FrontmatterField> {
        self.fields.iter().find(|f| f.key == key)
    }

    pub fn set_field(&mut self, key: impl Into<String>, value: FrontmatterValue) {
        let key = key.into();
        if let Some(existing) = self.fields.iter_mut().find(|f| f.key == key) {
            existing.value = value;
        } else {
            self.fields.push(FrontmatterField { key, value });
        }
    }
}

/// Parses a TOML (`+++`) or YAML (`---`) frontmatter block at the very start of `text`.
pub fn parse_frontmatter(text: &str) -> Option<FrontmatterBlock> {
    let bytes = text.as_bytes();
    let first_nl = bytes.iter().position(|&b| b == b'\n')?;
    let first_line = text[..first_nl].trim();

    let (format, delim) = match first_line {
        "+++" => (FrontmatterFormat::Toml, "+++"),
        "---" => (FrontmatterFormat::Yaml, "---"),
        _ => return None,
    };

    let body_start = first_nl + 1;
    let mut pos = body_start;
    let mut line_idx = 1usize;

    while pos <= bytes.len() {
        let line_start = pos;
        while pos < bytes.len() && bytes[pos] != b'\n' {
            pos += 1;
        }
        let line_end = pos;
        let line = text[line_start..line_end].trim();

        if line == delim {
            let body = &text[body_start..line_start];
            let mut fields = match format {
                FrontmatterFormat::Toml => parse_toml_fields(body),
                FrontmatterFormat::Yaml => parse_yaml_fields(body),
            };
            recognize_date_fields(&mut fields);
            return Some(FrontmatterBlock {
                format,
                byte_range: 0..line_end,
                line_range: 0..(line_idx + 1),
                fields,
            });
        }

        if pos >= bytes.len() {
            break;
        }
        pos += 1; // skip '\n'
        line_idx += 1;
    }

    None
}

fn parse_toml_fields(body: &str) -> Vec<FrontmatterField> {
    // Parse line-by-line first to preserve key order even if the user is mid-edit.
    if let Ok(table) = toml::from_str::<toml::Table>(body) {
        // Order keys by first appearance in `body` so editing doesn't scramble lines.
        let mut ordered_keys: Vec<String> = Vec::new();
        for line in body.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, _)) = trimmed.split_once('=') {
                let key = k.trim().trim_matches('"').trim_matches('\'').to_string();
                if table.contains_key(&key) && !ordered_keys.contains(&key) {
                    ordered_keys.push(key);
                }
            }
        }
        for k in table.keys() {
            if !ordered_keys.contains(k) {
                ordered_keys.push(k.clone());
            }
        }

        let mut fields = Vec::new();
        for key in ordered_keys {
            if let Some(val) = table.get(&key) {
                fields.push(FrontmatterField {
                    key,
                    value: toml_value_to_fm(val),
                });
            }
        }
        return fields;
    }

    // Fallback lenient line parser when TOML is temporarily malformed mid-typing.
    let mut fields = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim().to_string();
            let val = parse_lenient_scalar(v.trim());
            fields.push(FrontmatterField { key, value: val });
        }
    }
    fields
}

fn toml_value_to_fm(val: &toml::Value) -> FrontmatterValue {
    match val {
        toml::Value::Boolean(b) => FrontmatterValue::Bool(*b),
        toml::Value::String(s) => FrontmatterValue::Text(s.clone()),
        toml::Value::Datetime(dt) => FrontmatterValue::Date(dt.to_string()),
        toml::Value::Integer(i) => FrontmatterValue::Text(i.to_string()),
        toml::Value::Float(f) => FrontmatterValue::Text(f.to_string()),
        toml::Value::Array(arr) => {
            let items = arr
                .iter()
                .map(|v| match v {
                    toml::Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect();
            FrontmatterValue::List(items)
        }
        other => FrontmatterValue::Text(other.to_string()),
    }
}

/// Hugo's date keys hold strings in YAML (and in TOML when quoted, as Hugo's
/// default archetype writes them); treat those as dates too.
fn recognize_date_fields(fields: &mut [FrontmatterField]) {
    for field in fields {
        if let FrontmatterValue::Text(s) = &mut field.value
            && is_hugo_date_key(&field.key)
        {
            field.value = FrontmatterValue::Date(std::mem::take(s));
        }
    }
}

fn parse_yaml_fields(body: &str) -> Vec<FrontmatterField> {
    let mut fields: Vec<FrontmatterField> = Vec::new();
    let lines: Vec<&str> = body.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }
        // Only handle top-level keys (no leading indent)
        if raw.starts_with(' ') || raw.starts_with('\t') {
            i += 1;
            continue;
        }
        if let Some((k, rest)) = trimmed.split_once(':') {
            let key = k.trim().to_string();
            let rest = rest.trim();
            if rest.is_empty() {
                // Check for block list `- item` on following indented lines
                let mut items = Vec::new();
                let mut j = i + 1;
                while j < lines.len() {
                    let sub = lines[j].trim();
                    if let Some(item) = sub.strip_prefix("- ") {
                        items.push(unquote(item.trim()));
                        j += 1;
                    } else if sub.is_empty() {
                        j += 1;
                    } else {
                        break;
                    }
                }
                if !items.is_empty() {
                    fields.push(FrontmatterField {
                        key,
                        value: FrontmatterValue::List(items),
                    });
                    i = j;
                    continue;
                }
                fields.push(FrontmatterField {
                    key,
                    value: FrontmatterValue::Text(String::new()),
                });
            } else {
                fields.push(FrontmatterField {
                    key,
                    value: parse_lenient_scalar(rest),
                });
            }
        }
        i += 1;
    }

    fields
}

fn parse_lenient_scalar(raw: &str) -> FrontmatterValue {
    if raw.eq_ignore_ascii_case("true") {
        return FrontmatterValue::Bool(true);
    }
    if raw.eq_ignore_ascii_case("false") {
        return FrontmatterValue::Bool(false);
    }
    if raw.starts_with('[') && raw.ends_with(']') {
        let inner = &raw[1..raw.len() - 1];
        let items: Vec<String> = inner
            .split(',')
            .map(|s| unquote(s.trim()))
            .filter(|s| !s.is_empty())
            .collect();
        return FrontmatterValue::List(items);
    }
    FrontmatterValue::Text(unquote(raw))
}

fn unquote(s: &str) -> String {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].replace("\\\"", "\"")
    } else {
        s.to_string()
    }
}

/// Serializes `block` back to valid TOML (`+++`) or YAML (`---`) frontmatter.
pub fn serialize_frontmatter(block: &FrontmatterBlock) -> String {
    let delim = block.format.delimiter();
    let mut out = String::new();
    out.push_str(delim);
    out.push('\n');

    for field in &block.fields {
        match block.format {
            FrontmatterFormat::Toml => {
                out.push_str(&field.key);
                out.push_str(" = ");
                match &field.value {
                    FrontmatterValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                    FrontmatterValue::Text(s) => {
                        if field.key == "weight" && s.parse::<i64>().is_ok() {
                            out.push_str(s);
                        } else {
                            push_quoted(&mut out, s);
                        }
                    }
                    FrontmatterValue::Date(s) => {
                        if is_plain_datetime(s) {
                            out.push_str(s);
                        } else {
                            push_quoted(&mut out, s);
                        }
                    }
                    FrontmatterValue::List(items) => {
                        out.push('[');
                        for (i, item) in items.iter().enumerate() {
                            if i > 0 {
                                out.push_str(", ");
                            }
                            push_quoted(&mut out, item);
                        }
                        out.push(']');
                    }
                }
                out.push('\n');
            }
            FrontmatterFormat::Yaml => {
                out.push_str(&field.key);
                out.push_str(": ");
                match &field.value {
                    FrontmatterValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                    FrontmatterValue::Text(s) => push_yaml_scalar(&mut out, s),
                    FrontmatterValue::Date(s) => {
                        if is_plain_datetime(s) {
                            out.push_str(s);
                        } else {
                            push_yaml_scalar(&mut out, s);
                        }
                    }
                    FrontmatterValue::List(items) => {
                        out.push('[');
                        for (i, item) in items.iter().enumerate() {
                            if i > 0 {
                                out.push_str(", ");
                            }
                            push_yaml_scalar(&mut out, item);
                        }
                        out.push(']');
                    }
                }
                out.push('\n');
            }
        }
    }

    out.push_str(delim);
    out
}

/// Appends `s` as a double-quoted string, valid in both TOML and YAML.
fn push_quoted(out: &mut String, s: &str) {
    out.push('"');
    out.push_str(&s.replace('\\', "\\\\").replace('"', "\\\""));
    out.push('"');
}

fn push_yaml_scalar(out: &mut String, s: &str) {
    if needs_yaml_quotes(s) {
        push_quoted(out, s);
    } else {
        out.push_str(s);
    }
}

/// Whether `s` is an RFC 3339 date or datetime that can be written unquoted,
/// making it a native datetime in TOML and a timestamp in YAML.
fn is_plain_datetime(s: &str) -> bool {
    s.parse::<toml::value::Datetime>()
        .is_ok_and(|dt| dt.date.is_some())
}

fn needs_yaml_quotes(s: &str) -> bool {
    s.is_empty()
        || s.contains(':')
        || s.contains('#')
        || s.contains('"')
        || s.contains('\'')
        || s.starts_with(' ')
        || s.ends_with(' ')
        || s.eq_ignore_ascii_case("true")
        || s.eq_ignore_ascii_case("false")
}

/// Default Hugo TOML frontmatter template when adding frontmatter to a file.
/// `date` is written as the post's `date` (normally the current datetime).
pub fn default_hugo_frontmatter(title: &str, date: &str) -> String {
    let block = FrontmatterBlock {
        format: FrontmatterFormat::Toml,
        byte_range: 0..0,
        line_range: 0..0,
        fields: vec![
            FrontmatterField {
                key: "title".into(),
                value: FrontmatterValue::Text(title.to_string()),
            },
            FrontmatterField {
                key: "date".into(),
                value: FrontmatterValue::Date(date.to_string()),
            },
            FrontmatterField {
                key: "draft".into(),
                value: FrontmatterValue::Bool(true),
            },
            FrontmatterField {
                key: "description".into(),
                value: FrontmatterValue::Text(String::new()),
            },
            FrontmatterField {
                key: "tags".into(),
                value: FrontmatterValue::List(Vec::new()),
            },
        ],
    };
    format!("{}\n\n", serialize_frontmatter(&block))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_roundtrips_toml_frontmatter() {
        let doc = "+++\ntitle = \"Hello Hugo\"\ndate = 2026-12-01\ndraft = true\ntags = [\"rust\", \"gpui\"]\n+++\n\n# Body\n";
        let fm = parse_frontmatter(doc).expect("should parse TOML frontmatter");
        assert_eq!(fm.format, FrontmatterFormat::Toml);
        assert_eq!(fm.line_range, 0..6);
        assert_eq!(
            fm.get("title").map(|f| &f.value),
            Some(&FrontmatterValue::Text("Hello Hugo".into()))
        );
        assert_eq!(
            fm.get("draft").map(|f| &f.value),
            Some(&FrontmatterValue::Bool(true))
        );
        assert_eq!(
            fm.get("tags").map(|f| &f.value),
            Some(&FrontmatterValue::List(vec!["rust".into(), "gpui".into()]))
        );

        let serialized = serialize_frontmatter(&fm);
        let reparsed = parse_frontmatter(&format!("{serialized}\n")).unwrap();
        assert_eq!(reparsed.fields, fm.fields);
    }

    #[test]
    fn parses_yaml_frontmatter_with_block_list() {
        let doc =
            "---\ntitle: \"My Post\"\ndraft: false\ntags:\n  - markdown\n  - hugo\n---\n\nBody\n";
        let fm = parse_frontmatter(doc).expect("should parse YAML frontmatter");
        assert_eq!(fm.format, FrontmatterFormat::Yaml);
        assert_eq!(fm.line_range, 0..7);
        assert_eq!(
            fm.get("draft").map(|f| &f.value),
            Some(&FrontmatterValue::Bool(false))
        );
        assert_eq!(
            fm.get("tags").map(|f| &f.value),
            Some(&FrontmatterValue::List(vec![
                "markdown".into(),
                "hugo".into()
            ]))
        );
    }

    fn value<'a>(fm: &'a FrontmatterBlock, key: &str) -> Option<&'a FrontmatterValue> {
        fm.get(key).map(|f| &f.value)
    }

    #[test]
    fn toml_dates_parse_as_dates_and_stay_native() {
        let doc =
            "+++\ntitle = \"Hi\"\ndate = 2026-12-01\nlastmod = 2026-12-02T09:30:00-05:00\n+++\n";
        let fm = parse_frontmatter(doc).unwrap();
        assert_eq!(
            value(&fm, "date"),
            Some(&FrontmatterValue::Date("2026-12-01".into()))
        );
        assert_eq!(
            value(&fm, "lastmod"),
            Some(&FrontmatterValue::Date("2026-12-02T09:30:00-05:00".into()))
        );

        let serialized = serialize_frontmatter(&fm);
        assert!(serialized.contains("\ndate = 2026-12-01\n"), "{serialized}");
        assert!(
            serialized.contains("\nlastmod = 2026-12-02T09:30:00-05:00\n"),
            "{serialized}"
        );
        let reparsed = parse_frontmatter(&format!("{serialized}\n")).unwrap();
        assert_eq!(reparsed.fields, fm.fields);
    }

    #[test]
    fn quoted_hugo_date_keys_parse_as_dates() {
        // Hugo's default archetype writes `date = '{{ .Date }}'`, a string.
        let doc = "+++\ndate = '2026-12-01T10:00:00Z'\npublishDate = \"\"\nsubtitle = \"2026-12-01\"\n+++\n";
        let fm = parse_frontmatter(doc).unwrap();
        assert_eq!(
            value(&fm, "date"),
            Some(&FrontmatterValue::Date("2026-12-01T10:00:00Z".into()))
        );
        assert_eq!(
            value(&fm, "publishDate"),
            Some(&FrontmatterValue::Date(String::new()))
        );
        // Only Hugo's date keys are dates when they hold a string.
        assert_eq!(
            value(&fm, "subtitle"),
            Some(&FrontmatterValue::Text("2026-12-01".into()))
        );

        // An empty or unparseable date is written quoted, so the TOML stays valid.
        let serialized = serialize_frontmatter(&fm);
        assert!(
            serialized.contains("\npublishDate = \"\"\n"),
            "{serialized}"
        );
        assert!(
            toml::from_str::<toml::Table>(serialized.trim_matches(|c| c == '+' || c == '\n'))
                .is_ok()
        );
    }

    #[test]
    fn yaml_dates_parse_as_dates_and_serialize_unquoted() {
        let doc =
            "---\ntitle: Post\ndate: 2026-12-02T09:30:00-05:00\nexpiryDate: \"2027-01-01\"\n---\n";
        let fm = parse_frontmatter(doc).unwrap();
        assert_eq!(
            value(&fm, "date"),
            Some(&FrontmatterValue::Date("2026-12-02T09:30:00-05:00".into()))
        );
        assert_eq!(
            value(&fm, "expiryDate"),
            Some(&FrontmatterValue::Date("2027-01-01".into()))
        );

        let serialized = serialize_frontmatter(&fm);
        assert!(
            serialized.contains("\ndate: 2026-12-02T09:30:00-05:00\n"),
            "{serialized}"
        );
        assert!(
            serialized.contains("\nexpiryDate: 2027-01-01\n"),
            "{serialized}"
        );
    }

    #[test]
    fn default_frontmatter_uses_the_given_date() {
        let text = default_hugo_frontmatter("Hello", "2026-12-02T09:30:00-05:00");
        let fm = parse_frontmatter(&text).unwrap();
        assert_eq!(
            value(&fm, "date"),
            Some(&FrontmatterValue::Date("2026-12-02T09:30:00-05:00".into()))
        );
    }
}
