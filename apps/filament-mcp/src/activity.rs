//! The activity log: one line of JSON for every tool call an agent makes,
//! so the settings window can show what agents looked at.
//!
//! The log is `$XDG_STATE_HOME/filamentmcp/activity.jsonl`. Every running
//! server appends to it, opening the file for each line, so several servers
//! (one per app and client) share it. It never holds a result or a message
//! body: only what was asked (the tool and a short summary of its
//! arguments) and how it went (size, count, time taken).
//!
//! When the file passes [`ROTATE_AT`] it is renamed to `activity.jsonl.1`,
//! replacing the older one, so the log takes about twice that on disk at
//! most. Readers read `.1` and then the current file.

use crate::server::{Stamp, stamp};
use crate::tools::{Args, truncate};
use chrono::{DateTime, Datelike, TimeZone};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The current file is rotated once it reaches this many bytes.
pub const ROTATE_AT: u64 = 512 * 1024;
/// How many entries the window keeps.
pub const SHOWN: usize = 500;
/// A logged line is never longer than this, newline included.
const MAX_LINE: usize = 1024;
/// A single argument's value is cut to this many characters.
const MAX_VALUE_CHARS: usize = 80;
/// The first line of an error is cut to this many characters.
const MAX_ERROR_CHARS: usize = 200;
/// A client's name and version are cut to this many characters each.
const MAX_CLIENT_CHARS: usize = 64;

/// One tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    /// Seconds since the Unix epoch.
    pub t: i64,
    /// `mail` or `edit`.
    pub app: String,
    pub tool: String,
    /// The client's name and version from `initialize`, if it sent them.
    pub client: String,
    pub client_version: String,
    /// Each argument's name and value, cut short.
    pub args: String,
    pub ok: bool,
    /// The first line of the error, when the call failed.
    pub error: String,
    /// The size of the result in characters.
    pub chars: u64,
    /// How many items the result holds, when the tool says so.
    pub count: Option<u64>,
    pub ms: u64,
}

impl Default for Entry {
    fn default() -> Self {
        Self {
            t: 0,
            app: String::new(),
            tool: String::new(),
            client: String::new(),
            client_version: String::new(),
            args: String::new(),
            ok: true,
            error: String::new(),
            chars: 0,
            count: None,
            ms: 0,
        }
    }
}

impl Entry {
    /// The entry as one line, with no newline, within [`MAX_LINE`].
    pub fn to_line(&self) -> String {
        let mut entry = self.clone();
        loop {
            let line = serde_json::to_string(&entry).unwrap_or_default();
            if line.len() < MAX_LINE {
                return line;
            }
            // Shrink what the entry is allowed to carry until it fits.
            let field = if !entry.args.is_empty() {
                &mut entry.args
            } else if !entry.error.is_empty() {
                &mut entry.error
            } else if !entry.client.is_empty() {
                &mut entry.client
            } else if !entry.client_version.is_empty() {
                &mut entry.client_version
            } else {
                &mut entry.tool
            };
            if field.is_empty() {
                return line;
            }
            let half = field.len() / 2;
            *field = truncate(field, half).0.to_string();
        }
    }
}

/// `text` on one line: runs of whitespace and control characters become one
/// space, and it ends in an ellipsis when cut to `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut chars = 0;
    let mut pending_space = false;
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() {
            pending_space = !out.is_empty();
            continue;
        }
        let needed = usize::from(pending_space) + 1;
        if chars + needed > max {
            out.push('…');
            return out;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
        chars += needed;
    }
    out
}

/// What was asked, as `name=value, name=value` with each value on one line
/// and cut to [`MAX_VALUE_CHARS`].
pub fn summarize_args(args: &Args) -> String {
    args.iter()
        .map(|(name, value)| {
            let value = match value {
                serde_json::Value::String(s) => one_line(s, MAX_VALUE_CHARS),
                other => one_line(&other.to_string(), MAX_VALUE_CHARS),
            };
            format!("{}={value}", one_line(name, MAX_VALUE_CHARS))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The first line of an error, cut short.
pub fn error_line(error: &str) -> String {
    let first = error.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    one_line(first, MAX_ERROR_CHARS)
}

/// A client's name or version, cut short.
pub fn client_field(text: &str) -> String {
    one_line(text, MAX_CLIENT_CHARS)
}

/// How many items a result holds, when its tool says so. The listing tools
/// print a top-level `"count"` in their pretty-printed JSON; this finds that
/// number without parsing the result. (Pretty-printed strings have no raw
/// newlines, and nested keys are indented deeper, so the match is a key of
/// the result itself.)
pub fn result_count(text: &str) -> Option<u64> {
    let at = text.find("\n  \"count\": ")?;
    let rest = &text[at + "\n  \"count\": ".len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    rest[..digits].parse().ok()
}

/// Where the log is kept: `$XDG_STATE_HOME/filamentmcp/activity.jsonl`, else
/// `~/.local/state/filamentmcp/activity.jsonl`. `None` when neither is set:
/// then nothing is logged, rather than writing into whatever folder the MCP
/// client started the server in.
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local/state"))
        })
        .filter(|base| base.is_absolute())?;
    Some(base.join("filamentmcp").join("activity.jsonl"))
}

/// The rotated file next to `path`.
pub fn rotated(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// Appends `entry` to the log at `path`, rotating it first when it has
/// grown. The log is a convenience: failures are reported on stderr (the
/// MCP client keeps that apart from the protocol) and never reach the call.
pub fn append(path: &Path, entry: &Entry) {
    if let Err(err) = try_append(path, entry) {
        eprintln!("filament-mcp: could not write {}: {err}", path.display());
    }
}

fn try_append(path: &Path, entry: &Entry) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= ROTATE_AT) {
        // Atomic, and a server that appends next simply reopens the path.
        std::fs::rename(path, rotated(path))?;
    }
    let mut line = entry.to_line();
    line.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    // One write of one line: appends to a file opened for it do not mix.
    file.write_all(line.as_bytes())
}

/// The newest `max` entries of the logs at `paths`, newest first. Each path
/// is a current log; its rotated file is read before it. Lines that do not
/// parse (a write cut short, a file edited by hand) are skipped, and so is
/// a path that names the same folder as an earlier one.
pub fn read(paths: &[PathBuf], max: usize) -> Vec<Entry> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut entries = Vec::new();
    for path in paths {
        let key = path
            .parent()
            .and_then(|dir| std::fs::canonicalize(dir).ok())
            .map(|dir| dir.join(path.file_name().unwrap_or_default()))
            .unwrap_or_else(|| path.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        for file in [rotated(path), path.clone()] {
            let Ok(bytes) = std::fs::read(&file) else {
                continue;
            };
            entries.extend(
                String::from_utf8_lossy(&bytes)
                    .lines()
                    .filter_map(|line| serde_json::from_str::<Entry>(line).ok())
                    .filter(|e| !e.tool.is_empty()),
            );
        }
    }
    // Newest first; entries of the same second keep their reverse file order.
    entries.reverse();
    entries.sort_by_key(|e| std::cmp::Reverse(e.t));
    entries.truncate(max);
    entries
}

/// Identifies the state of the logs at `paths`, to tell when to read them
/// again.
pub fn stamps(paths: &[PathBuf]) -> Vec<Stamp> {
    paths
        .iter()
        .flat_map(|p| [stamp(&rotated(p)), stamp(p)])
        .collect()
}

/// Deletes the logs at `paths` and their rotated files. Returns the first
/// error other than a file not being there.
pub fn clear(paths: &[PathBuf]) -> std::io::Result<()> {
    let mut first_error = None;
    for path in paths {
        for file in [rotated(path), path.clone()] {
            match std::fs::remove_file(&file) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// When `t` was, for a list that reads newest first: the time today
/// ("14:02"), "Yesterday 09:15", the day and month this year, the full date
/// before that. In `now`'s time zone.
pub fn when<Tz: TimeZone>(t: i64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = now.timezone().timestamp_opt(t, 0).single() else {
        return String::new();
    };
    let days = now
        .date_naive()
        .signed_duration_since(at.date_naive())
        .num_days();
    let clock = at.format("%H:%M");
    match days {
        0 => clock.to_string(),
        1 => format!("Yesterday {clock}"),
        _ if at.year() == now.year() => format!("{} {clock}", at.format("%-d %b")),
        _ => at.format("%-d %b %Y").to_string(),
    }
}

/// A size in characters as "812 chars" or "4.1k chars".
pub fn size_label(chars: u64) -> String {
    if chars < 1000 {
        format!("{chars} chars")
    } else if chars < 1_000_000 {
        format!("{:.1}k chars", chars as f64 / 1000.0)
    } else {
        format!("{:.1}M chars", chars as f64 / 1_000_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    fn scratch(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "filament-mcp-activity-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn entry(t: i64, tool: &str) -> Entry {
        Entry {
            t,
            app: "edit".into(),
            tool: tool.into(),
            ..Entry::default()
        }
    }

    #[test]
    fn arguments_are_one_short_line_each() {
        let args = json!({
            "path": "a\n  b\tc",
            "query": "x".repeat(200),
            "limit": 5,
            "flag": true,
        });
        let summary = summarize_args(args.as_object().unwrap());
        assert!(!summary.contains('\n') && !summary.contains('\t'));
        assert!(summary.contains("path=a b c"), "{summary}");
        assert!(summary.contains("limit=5"), "{summary}");
        assert!(summary.contains("flag=true"), "{summary}");
        let query = format!("query={}…", "x".repeat(MAX_VALUE_CHARS));
        assert!(summary.contains(&query), "{summary}");
        assert_eq!(summarize_args(&Args::new()), "");
    }

    #[test]
    fn one_line_collapses_and_cuts_on_characters() {
        assert_eq!(one_line("  a \r\n b  ", 10), "a b");
        assert_eq!(one_line("héllo wörld", 5), "héllo…");
        assert_eq!(one_line("abc", 3), "abc");
        assert_eq!(error_line("\nfirst line\nsecond"), "first line");
    }

    #[test]
    fn a_logged_line_stays_under_a_kilobyte() {
        let many: Args = (0..40)
            .map(|i| (format!("argument_{i}"), json!("é\"\\".repeat(60))))
            .collect();
        let mut e = entry(1, "search_documents");
        e.args = summarize_args(&many);
        e.error = error_line(&"é".repeat(500));
        e.client = client_field(&"c".repeat(500));
        let line = e.to_line();
        assert!(line.len() < MAX_LINE, "{}", line.len());
        assert!(!line.contains('\n'));
        let back: Entry = serde_json::from_str(&line).unwrap();
        assert_eq!(back.tool, "search_documents");
        assert_eq!(back.t, 1);
    }

    #[test]
    fn counts_come_from_the_results_own_key() {
        assert_eq!(result_count("{\n  \"count\": 12,\n  \"x\": 1\n}"), Some(12));
        assert_eq!(
            result_count("{\n  \"query\": \"x\",\n  \"count\": 4,\n  \"matches\": []\n}"),
            Some(4)
        );
        assert_eq!(result_count("{\n  \"documents\": [\n    {\n"), None);
        assert_eq!(
            result_count("{\n  \"x\": {\n    \"count\": 3\n  }\n}"),
            None
        );
        assert_eq!(result_count("plain text"), None);
    }

    #[test]
    fn appends_with_private_permissions_and_rotates_at_the_limit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("rotate");
        let path = dir.join("filamentmcp/activity.jsonl");
        append(&path, &entry(1, "first"));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert!(!rotated(&path).exists());

        // Grow the file to the limit, then one more call rotates it.
        let filler = vec![b'\n'; ROTATE_AT as usize];
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&filler)
            .unwrap();
        append(&path, &entry(2, "second"));
        assert!(rotated(&path).exists());
        let current = std::fs::read_to_string(&path).unwrap();
        assert_eq!(current.lines().count(), 1, "{current}");
        let old = std::fs::read_to_string(rotated(&path)).unwrap();
        assert!(old.contains("first"));

        // Both files are read, newest first.
        let tools: Vec<_> = read(std::slice::from_ref(&path), SHOWN)
            .into_iter()
            .map(|e| e.tool)
            .collect();
        assert_eq!(tools, ["second", "first"]);

        // A second rotation replaces `.1`.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&filler)
            .unwrap();
        append(&path, &entry(3, "third"));
        let tools: Vec<_> = read(std::slice::from_ref(&path), SHOWN)
            .into_iter()
            .map(|e| e.tool)
            .collect();
        assert_eq!(tools, ["third", "second"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reading_merges_sources_skips_garbage_and_caps() {
        let dir = scratch("read");
        let a = dir.join("a/activity.jsonl");
        let b = dir.join("b/activity.jsonl");
        std::fs::create_dir_all(a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(b.parent().unwrap()).unwrap();
        let line = |t, tool: &str| entry(t, tool).to_line();
        std::fs::write(
            rotated(&a),
            format!("{}\nnot json\n{}\n", line(10, "a10"), line(30, "a30")),
        )
        .unwrap();
        // A write cut short at the end, and a line with no tool.
        std::fs::write(
            &a,
            format!(
                "{}\n{{}}\n{}\n{{\"t\":99,\"to",
                line(50, "a50"),
                line(60, "a60")
            ),
        )
        .unwrap();
        std::fs::write(&b, format!("{}\n{}\n", line(20, "b20"), line(40, "b40"))).unwrap();

        let all = read(&[a.clone(), b.clone()], SHOWN);
        let tools: Vec<_> = all.iter().map(|e| e.tool.as_str()).collect();
        assert_eq!(tools, ["a60", "a50", "b40", "a30", "b20", "a10"]);
        assert_eq!(read(&[a.clone(), b.clone()], 3).len(), 3);
        assert_eq!(read(&[a.clone(), b.clone()], 3)[2].tool, "b40");

        // The same folder under two names is read once.
        let again = dir.join("a/../a/activity.jsonl");
        assert_eq!(read(&[a.clone(), again], SHOWN).len(), 4);
        assert!(read(&[dir.join("nothing/activity.jsonl")], SHOWN).is_empty());

        // Entries of one second keep the order they were written in.
        let same = dir.join("same.jsonl");
        std::fs::write(
            &same,
            format!("{}\n{}\n", line(5, "early"), line(5, "late")),
        )
        .unwrap();
        assert_eq!(read(&[same], SHOWN)[0].tool, "late");

        let before = stamps(&[a.clone(), b.clone()]);
        std::fs::write(&b, "").unwrap();
        assert_ne!(before, stamps(&[a.clone(), b.clone()]));

        clear(&[a.clone(), b.clone()]).unwrap();
        assert!(!a.exists() && !rotated(&a).exists() && !b.exists());
        assert!(read(&[a, b], SHOWN).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cap_holds_for_a_long_log() {
        let dir = scratch("cap");
        let path = dir.join("activity.jsonl");
        std::fs::create_dir_all(&dir).unwrap();
        let lines: String = (0..SHOWN as i64 + 50)
            .map(|t| entry(t, "tool").to_line() + "\n")
            .collect();
        std::fs::write(&path, lines).unwrap();
        let shown = read(&[path], SHOWN);
        assert_eq!(shown.len(), SHOWN);
        assert_eq!(shown[0].t, SHOWN as i64 + 49);
        assert_eq!(shown[SHOWN - 1].t, 50);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn times_read_as_today_yesterday_or_a_date() {
        let now = Utc.with_ymd_and_hms(2026, 12, 3, 15, 0, 0).unwrap();
        let at = |y, m, d, h, min| {
            Utc.with_ymd_and_hms(y, m, d, h, min, 0)
                .unwrap()
                .timestamp()
        };
        assert_eq!(when(at(2026, 12, 3, 14, 2), &now), "14:02");
        assert_eq!(when(at(2026, 12, 2, 9, 15), &now), "Yesterday 09:15");
        assert_eq!(when(at(2026, 11, 28, 9, 15), &now), "28 Nov 09:15");
        assert_eq!(when(at(2025, 11, 28, 9, 15), &now), "28 Nov 2025");
        assert_eq!(size_label(812), "812 chars");
        assert_eq!(size_label(4_100), "4.1k chars");
    }

    #[test]
    fn clearing_a_missing_log_is_fine() {
        let dir = scratch("clear");
        clear(&[dir.join("activity.jsonl")]).unwrap();
    }
}
