use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HugoSite {
    pub root: PathBuf,
    pub name: String,
    pub config_file: PathBuf,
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
}
