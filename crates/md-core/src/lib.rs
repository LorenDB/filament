pub mod config;
pub mod editing;
pub mod export;
pub mod file_ops;
pub mod files;
pub mod find;
pub mod find_in_files;
pub mod frontmatter;
pub mod fuzzy;
pub mod html;
pub mod hugo;
pub mod images;
pub mod links;
pub mod recovery;
pub mod session;
pub mod spell;
pub mod stats;
pub mod syntax;

pub use config::EditorConfig;
pub use editing::{
    LinePrefix, TextEdit, indent_selection, smart_enter, toggle_checkbox, toggle_heading,
    toggle_line_prefix,
};
pub use export::{ExportImages, ExportedHtml, MAX_EMBEDDED_IMAGE_BYTES, export_html};
pub use find::{
    FindError, FindOptions, Finder, Replaced, escape_regex, find_matches_with, replace_all,
    replace_one,
};
pub use frontmatter::{
    FrontmatterBlock, FrontmatterField, FrontmatterFormat, FrontmatterValue,
    default_hugo_frontmatter, parse_frontmatter, serialize_frontmatter,
};
pub use html::{document_html, document_html_with, email_html};
pub use hugo::{
    HugoContentItem, HugoSite, HugoSiteInfo, content_relative_path, create_hugo_content_fallback,
    detect_hugo_site, parse_hugo_server_url, scan_hugo_site, slugify,
};
pub use links::{
    Link, LinkDefinition, LinkTarget, anchor_offset, classify_target, file_uri, link_at,
    link_definitions, link_fragment, normalize_label,
};
pub use spell::{SpellChecker, prose_words};
pub use stats::{DocStats, compute_stats, find_matches, line_col_at};
pub use syntax::{
    AnalyzeOptions, AnalyzedDocument, AnalyzedLine, BlockKind, OutlineItem, SpanStyle, StyledSpan,
    analyze_document, analyze_document_with,
};

pub const WELCOME_MARKDOWN: &str = r#"# Filament Edit

A keyboard-first Markdown editor with **live typography** that never hides your syntax. Every `#`, `**`, `` ` ``, and `>` stays right where you typed it—styled cleanly in place, and accented when your cursor is on the line.

## Typography & Inline Formatting

Write naturally with **bold**, *italic*, ***bold italic***, ~~strikethrough~~, and `inline code` rendered in Geist Mono. Links like [Filament Mail](https://github.com/lorendb/filamentmail) keep their `[label](url)` structure visible and editable at all times.

> Good editors get out of your way: you should see the structure of your document *and* the exact characters on disk, without jarring mode switches.

## Lists & Tasks

- Press **Enter** to continue lists, numbered items, or blockquotes automatically
- Press **Tab** / **Shift+Tab** to indent or outdent lines
- Press **Ctrl+Enter** (or click a checkbox) to toggle tasks:

- [x] Share the Filament design language (Geist, square geometry, crop marks, dark & light)
- [x] Render headings, code blocks, quotes, and inline styles live without hiding syntax
- [ ] Open a local `.md` file or folder with **Ctrl+O** / **Ctrl+Shift+O**

## Code Blocks

```rust
fn main() {
    let message = "Hello from Filament Edit";
    println!("{message}");
}
```

---

### Shortcuts

| Action | Shortcut |
| --- | --- |
| Command Palette | `Ctrl+K` |
| Find in Document | `Ctrl+F` |
| Toggle Sidebar | `Ctrl+\\` |
| Bold / Italic / Code | `Ctrl+B` / `Ctrl+I` / `Ctrl+E` |
| Heading 1–3 | `Ctrl+1` / `Ctrl+2` / `Ctrl+3` |
| Save / Open / New | `Ctrl+S` / `Ctrl+O` / `Ctrl+N` |
"#;
