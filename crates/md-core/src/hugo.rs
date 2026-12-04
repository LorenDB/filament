use crate::frontmatter::{FrontmatterValue, default_hugo_frontmatter, parse_frontmatter};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HugoSite {
    pub root: PathBuf,
    pub name: String,
    pub config_file: PathBuf,
}

/// Summary of a content page inside a Hugo site's `content/` directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HugoContentItem {
    pub path: PathBuf,
    /// Path relative to `content/` with `/` separators.
    pub rel_path: String,
    pub title: String,
    pub date: Option<String>,
    pub draft: bool,
    pub section: Option<String>,
}

/// Overview of a Hugo site, gathered off the UI thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HugoSiteInfo {
    pub title: Option<String>,
    pub base_url: Option<String>,
    /// Top-level subdirectories of `content/` (e.g. `posts`, `notes`).
    pub sections: Vec<String>,
    /// Markdown files under `content/` whose frontmatter has `draft = true`.
    pub drafts: Vec<HugoContentItem>,
    /// Total Markdown files under `content/`.
    pub total_pages: usize,
}

const HUGO_EXPLICIT_CONFIGS: &[&str] = &["hugo.toml", "hugo.yaml", "hugo.yml", "hugo.json"];
const HUGO_LEGACY_CONFIGS: &[&str] = &["config.toml", "config.yaml", "config.yml", "config.json"];
const HUGO_CONFIG_DIR_FILES: &[&str] = &[
    "config/_default/hugo.toml",
    "config/_default/hugo.yaml",
    "config/_default/hugo.yml",
    "config/_default/hugo.json",
    "config/_default/config.toml",
    "config/_default/config.yaml",
    "config/_default/config.yml",
    "config/_default/config.json",
];

/// Most bytes read from a content file when scanning frontmatter for drafts.
const FRONTMATTER_PEEK_BYTES: usize = 4096;

/// Walks up ancestor directories from `path` (a file or folder) to detect
/// whether it lives inside a Hugo site.
pub fn detect_hugo_site(path: &Path) -> Option<HugoSite> {
    let start = if path.is_file() { path.parent()? } else { path };

    let mut cur = Some(start);
    let mut depth = 0;
    while let Some(dir) = cur {
        if depth > 16 {
            break;
        }
        if let Some(cfg) = find_hugo_config_in_dir(dir) {
            let name = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Hugo site")
                .to_string();
            return Some(HugoSite {
                root: dir.to_path_buf(),
                name,
                config_file: cfg,
            });
        }
        cur = dir.parent();
        depth += 1;
    }
    None
}

fn find_hugo_config_in_dir(dir: &Path) -> Option<PathBuf> {
    for name in HUGO_EXPLICIT_CONFIGS {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    for rel in HUGO_CONFIG_DIR_FILES {
        let p = dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    let has_hugo_layout = dir.join("content").is_dir() || dir.join("archetypes").is_dir();
    if has_hugo_layout {
        for name in HUGO_LEGACY_CONFIGS {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Scans a Hugo site's config and `content/` tree to collect its title,
/// sections, page count and drafts. Runs synchronously; call off the UI thread.
pub fn scan_hugo_site(site: &HugoSite) -> HugoSiteInfo {
    let mut info = HugoSiteInfo::default();
    if let Ok(raw) = fs::read_to_string(&site.config_file) {
        let (title, base_url) = parse_site_config(&site.config_file, &raw);
        info.title = title;
        info.base_url = base_url;
    }

    let content_dir = site.root.join("content");
    if !content_dir.is_dir() {
        return info;
    }

    if let Ok(entries) = fs::read_dir(&content_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') || name.starts_with('_') {
                continue;
            }
            info.sections.push(name);
        }
    }
    info.sections.sort_by_key(|s| s.to_lowercase());

    let mut pages = Vec::new();
    walk_content_dir(&content_dir, &content_dir, 0, &mut pages);
    info.total_pages = pages.len();
    info.drafts = pages.into_iter().filter(|p| p.draft).collect();
    // Newest drafts first; undated drafts follow sorted by path.
    info.drafts.sort_by(|a, b| {
        b.date
            .as_deref()
            .cmp(&a.date.as_deref())
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });

    info
}

fn parse_site_config(config_file: &Path, raw: &str) -> (Option<String>, Option<String>) {
    let ext = config_file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "toml"
        && let Ok(table) = toml::from_str::<toml::Table>(raw)
    {
        let title = table
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let base_url = table
            .get("baseURL")
            .or_else(|| table.get("baseurl"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return (title, base_url);
    }

    // Simple line-based extraction for YAML / JSON configs.
    let mut title = None;
    let mut base_url = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().trim_matches('"').trim_matches('\'');
            let val = v
                .trim()
                .trim_end_matches(',')
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if val.is_empty() {
                continue;
            }
            if key.eq_ignore_ascii_case("title") && title.is_none() {
                title = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("baseURL") && base_url.is_none() {
                base_url = Some(val.to_string());
            }
        }
    }
    (title, base_url)
}

fn walk_content_dir(root: &Path, dir: &Path, depth: usize, out: &mut Vec<HugoContentItem>) {
    if depth > 12 || out.len() >= 2000 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            walk_content_dir(root, &path, depth + 1, out);
        } else if is_markdown_file(&path)
            && let Some(item) = inspect_content_file(root, &path)
        {
            out.push(item);
        }
    }
}

fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdown"))
}

fn inspect_content_file(content_root: &Path, path: &Path) -> Option<HugoContentItem> {
    let rel = path.strip_prefix(content_root).ok()?;
    let rel_path = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    let section = rel
        .components()
        .next()
        .filter(|_| rel.components().count() > 1)
        .map(|c| c.as_os_str().to_string_lossy().into_owned());

    let head = read_head(path, FRONTMATTER_PEEK_BYTES).unwrap_or_default();
    let fm = parse_frontmatter(&head);

    let title = fm
        .as_ref()
        .and_then(|b| b.get("title"))
        .and_then(|f| match &f.value {
            FrontmatterValue::Text(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            _ => None,
        })
        .unwrap_or_else(|| fallback_title_for_path(path));

    let date = fm
        .as_ref()
        .and_then(|b| b.get("date"))
        .and_then(|f| match &f.value {
            FrontmatterValue::Date(s) | FrontmatterValue::Text(s) if !s.trim().is_empty() => {
                Some(s.trim().to_string())
            }
            _ => None,
        });

    let draft = fm
        .as_ref()
        .and_then(|b| b.get("draft"))
        .is_some_and(|f| matches!(f.value, FrontmatterValue::Bool(true)));

    Some(HugoContentItem {
        path: path.to_path_buf(),
        rel_path,
        title,
        date,
        draft,
        section,
    })
}

fn read_head(path: &Path, limit: usize) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut buf = vec![0u8; limit];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn fallback_title_for_path(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled");
    // For page bundles (`my-post/index.md`), use the folder name.
    let raw = if stem.eq_ignore_ascii_case("index") || stem.eq_ignore_ascii_case("_index") {
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or(stem)
    } else {
        stem
    };
    raw.replace(['-', '_'], " ")
}

/// Converts a human title into a URL-safe Hugo slug: lowercase ASCII words
/// joined by single hyphens. Returns `"untitled"` if no letters or digits
/// remain.
pub fn slugify(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    let mut prev_dash = true;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && (ch.is_whitespace() || matches!(ch, '-' | '_' | '/' | '.')) {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "untitled".to_string()
    } else {
        slug
    }
}

/// Computes the relative path under `content/` for a new Hugo page, e.g.
/// `posts/my-new-post.md` or `posts/my-new-post/index.md` for a page bundle.
pub fn content_relative_path(section: &str, title: &str, page_bundle: bool) -> String {
    let slug = slugify(title);
    let sec = section.trim().trim_matches('/');
    match (sec.is_empty(), page_bundle) {
        (true, true) => format!("{slug}/index.md"),
        (true, false) => format!("{slug}.md"),
        (false, true) => format!("{sec}/{slug}/index.md"),
        (false, false) => format!("{sec}/{slug}.md"),
    }
}

/// Creates a new Hugo content file directly (used when the `hugo` binary is
/// unavailable), writing default TOML frontmatter without ever clobbering an
/// existing file.
pub fn create_hugo_content_fallback(
    site: &HugoSite,
    rel_path: &str,
    title: &str,
    date: &str,
) -> io::Result<PathBuf> {
    let target = site.root.join("content").join(rel_path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)?;
    let contents = default_hugo_frontmatter(title, date);
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(target)
}

/// Extracts the local server URL from a `hugo server` output line, such as
/// `Web Server is available at http://localhost:1313/ (bind address 127.0.0.1)`.
pub fn parse_hugo_server_url(line: &str) -> Option<String> {
    let marker = "Web Server is available at ";
    let idx = line.find(marker)?;
    let rest = line[idx + marker.len()..].trim_start();
    let token = rest.split_whitespace().next()?;
    let url = token.trim_end_matches([')', ',', ';']);
    if url.starts_with("http://") || url.starts_with("https://") {
        Some(url.to_string())
    } else if url.starts_with("//") {
        Some(format!("http:{url}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_hugo_site_from_nested_content_file() {
        let tmp =
            std::env::temp_dir().join(format!("filamentedit-hugo-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let post_dir = tmp.join("content").join("posts");
        std::fs::create_dir_all(&post_dir).unwrap();
        std::fs::write(tmp.join("hugo.toml"), "title = 'Test'\n").unwrap();
        let post = post_dir.join("hello.md");
        std::fs::write(&post, "+++\ntitle = 'Hello'\n+++\n").unwrap();

        let detected = detect_hugo_site(&post).expect("should detect hugo.toml");
        assert_eq!(detected.root, tmp);
        assert_eq!(detected.config_file, tmp.join("hugo.toml"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn detects_legacy_config_toml_with_content_dir() {
        let tmp =
            std::env::temp_dir().join(format!("filamentedit-hugo-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let content_dir = tmp.join("content");
        std::fs::create_dir_all(&content_dir).unwrap();
        std::fs::write(tmp.join("config.toml"), "baseURL = 'https://example.com'\n").unwrap();

        let detected = detect_hugo_site(&content_dir).expect("should detect legacy config.toml");
        assert_eq!(detected.root, tmp);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scans_sections_config_and_drafts() {
        let tmp =
            std::env::temp_dir().join(format!("filamentedit-hugo-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("content/posts/my-bundle")).unwrap();
        fs::create_dir_all(tmp.join("content/notes")).unwrap();
        fs::write(
            tmp.join("hugo.toml"),
            "title = 'My Blog'\nbaseURL = 'https://blog.example.com/'\n",
        )
        .unwrap();
        fs::write(
            tmp.join("content/posts/published.md"),
            "+++\ntitle = 'Published'\ndate = 2026-12-01\ndraft = false\n+++\nBody\n",
        )
        .unwrap();
        fs::write(
            tmp.join("content/posts/my-bundle/index.md"),
            "+++\ntitle = 'Bundle Draft'\ndate = 2026-12-03\ndraft = true\n+++\nBody\n",
        )
        .unwrap();
        fs::write(
            tmp.join("content/notes/idea.md"),
            "---\ntitle: Rough Idea\ndate: 2026-12-02\ndraft: true\n---\n",
        )
        .unwrap();

        let site = detect_hugo_site(&tmp).unwrap();
        let info = scan_hugo_site(&site);
        assert_eq!(info.title.as_deref(), Some("My Blog"));
        assert_eq!(info.base_url.as_deref(), Some("https://blog.example.com/"));
        assert_eq!(info.sections, vec!["notes", "posts"]);
        assert_eq!(info.total_pages, 3);
        assert_eq!(info.drafts.len(), 2);
        assert_eq!(info.drafts[0].title, "Bundle Draft");
        assert_eq!(info.drafts[0].rel_path, "posts/my-bundle/index.md");
        assert_eq!(info.drafts[1].title, "Rough Idea");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn slugifies_and_builds_content_paths() {
        assert_eq!(slugify("Hello, World! 2026"), "hello-world-2026");
        assert_eq!(slugify("   My__Post -- Draft  "), "my-post-draft");
        assert_eq!(slugify("!!!"), "untitled");
        assert_eq!(
            content_relative_path("posts", "My First Post", false),
            "posts/my-first-post.md"
        );
        assert_eq!(
            content_relative_path("posts", "My First Post", true),
            "posts/my-first-post/index.md"
        );
        assert_eq!(content_relative_path("", "About", false), "about.md");
    }

    #[test]
    fn fallback_content_creation_never_clobbers() {
        let tmp =
            std::env::temp_dir().join(format!("filamentedit-hugo-new-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("hugo.toml"), "title = 'Blog'\n").unwrap();
        let site = detect_hugo_site(&tmp).unwrap();

        let created = create_hugo_content_fallback(
            &site,
            "posts/first-post.md",
            "First Post",
            "2026-12-04T10:00:00-05:00",
        )
        .unwrap();
        assert!(created.is_file());
        let text = fs::read_to_string(&created).unwrap();
        assert!(text.contains("title = \"First Post\""));
        assert!(text.contains("draft = true"));

        let err = create_hugo_content_fallback(
            &site,
            "posts/first-post.md",
            "First Post",
            "2026-12-04T10:00:00-05:00",
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_hugo_server_urls() {
        assert_eq!(
            parse_hugo_server_url(
                "Web Server is available at http://localhost:1313/ (bind address 127.0.0.1)"
            ),
            Some("http://localhost:1313/".to_string())
        );
        assert_eq!(
            parse_hugo_server_url("Web Server is available at //localhost:1313/blog/"),
            Some("http://localhost:1313/blog/".to_string())
        );
        assert_eq!(parse_hugo_server_url("Built in 12 ms"), None);
    }
}
