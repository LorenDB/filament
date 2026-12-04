//! Images in a document: where a pasted or dropped image goes, what it is
//! called, and the Markdown that shows it.

use crate::editing::TextEdit;
use crate::links::lexical_normalize;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

/// The folder, beside the document, that pasted images go in unless the
/// settings name another.
pub const DEFAULT_IMAGES_FOLDER: &str = "images";

/// File extensions of the images a document can show.
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "tif", "tiff", "ico",
];

/// Whether `path` names an image file, by its extension.
pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// The folder pasted images go in for a document in `doc_dir`: `setting`, a
/// folder relative to the document (`images`, `../assets`), or the
/// document's own folder when it is empty.
pub fn images_dir(doc_dir: &Path, setting: &str) -> PathBuf {
    let setting = setting.trim();
    if setting.is_empty() {
        return doc_dir.to_path_buf();
    }
    lexical_normalize(&doc_dir.join(setting))
}

/// The name for an image pasted at `stamp` (`2026-12-03-141530`):
/// `pasted-2026-12-03-141530.png`, then `-2`, `-3`… while `taken` says a
/// name is in use.
pub fn pasted_image_name(stamp: &str, extension: &str, taken: impl Fn(&str) -> bool) -> String {
    unique_file_name(&format!("pasted-{stamp}.{extension}"), taken)
}

/// `name`, or `stem-2.ext`, `stem-3.ext`… while `taken` says a name is in
/// use.
pub fn unique_file_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };
    (2..)
        .map(|n| format!("{stem}-{n}{ext}"))
        .find(|candidate| !taken(candidate))
        .expect("an unused name exists")
}

/// Whether `path` is `dir` or inside it, comparing the paths as written
/// (after resolving `.` and `..`).
pub fn is_within(path: &Path, dir: &Path) -> bool {
    lexical_normalize(path).starts_with(lexical_normalize(dir))
}

/// The way from folder `from_dir` to `to` as a Markdown link destination:
/// `/`-separated, with `..` to go up, and percent-encoded where a space or a
/// bracket would end the link. Both paths are absolute.
pub fn relative_link(from_dir: &Path, to: &Path) -> String {
    let from = lexical_normalize(from_dir);
    let to = lexical_normalize(to);
    let from_parts: Vec<Component> = from.components().collect();
    let to_parts: Vec<Component> = to.components().collect();
    let shared = from_parts
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts: Vec<String> = Vec::new();
    for _ in shared..from_parts.len() {
        parts.push("..".to_string());
    }
    for part in &to_parts[shared..] {
        parts.push(part.as_os_str().to_string_lossy().into_owned());
    }
    encode_link_path(&parts.join("/"))
}

/// `path` with what would break a Markdown link destination, or change what
/// it points at, percent-encoded: spaces, brackets, `%`, `#`, `?` and the
/// like. Other characters, including non-ASCII letters, stay as they are.
pub fn encode_link_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let encode = c.is_ascii_control()
            || matches!(
                c,
                ' ' | '"'
                    | '#'
                    | '%'
                    | '<'
                    | '>'
                    | '?'
                    | '['
                    | '\\'
                    | ']'
                    | '`'
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '|'
                    | '^'
            );
        if encode {
            out.push_str(&format!("%{:02X}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// Replaces `range` of the text with `![](destination)` for each image, one
/// per line, leaving the caret inside the first `![]` so its alt text can be
/// typed. One edit, so one undo step.
pub fn image_markdown_edit(range: Range<usize>, destinations: &[String]) -> TextEdit {
    let replacement = destinations
        .iter()
        .map(|dest| format!("![]({dest})"))
        .collect::<Vec<_>>()
        .join("\n");
    let caret = if replacement.is_empty() {
        range.start
    } else {
        range.start + "![".len()
    };
    TextEdit {
        range,
        replacement,
        cursor: caret,
        anchor: caret,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_image_files() {
        for name in ["a.png", "B.JPG", "c.jpeg", "d.svg", "e.webp", "dir.x/f.gif"] {
            assert!(is_image_path(Path::new(name)), "{name}");
        }
        for name in ["a.md", "png", "notes.png.txt", "x"] {
            assert!(!is_image_path(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn pasted_images_are_named_by_time_and_never_reuse_a_name() {
        let stamp = "2026-12-03-141530";
        assert_eq!(
            pasted_image_name(stamp, "png", |_| false),
            "pasted-2026-12-03-141530.png"
        );
        let taken = [
            "pasted-2026-12-03-141530.png",
            "pasted-2026-12-03-141530-2.png",
        ];
        assert_eq!(
            pasted_image_name(stamp, "png", |n| taken.contains(&n)),
            "pasted-2026-12-03-141530-3.png"
        );
        // Another format is another name.
        assert_eq!(
            pasted_image_name(stamp, "jpg", |n| taken.contains(&n)),
            "pasted-2026-12-03-141530.jpg"
        );
    }

    #[test]
    fn copied_files_keep_their_name_unless_it_is_taken() {
        assert_eq!(unique_file_name("photo.png", |_| false), "photo.png");
        assert_eq!(
            unique_file_name("photo.png", |n| n == "photo.png"),
            "photo-2.png"
        );
        assert_eq!(
            unique_file_name("archive.tar.gz", |n| n == "archive.tar.gz"),
            "archive.tar-2.gz"
        );
        assert_eq!(unique_file_name("README", |n| n == "README"), "README-2");
        assert_eq!(unique_file_name(".hidden", |n| n == ".hidden"), ".hidden-2");
    }

    #[test]
    fn the_images_folder_is_relative_to_the_document() {
        let doc = Path::new("/notes/sub");
        assert_eq!(images_dir(doc, "images"), Path::new("/notes/sub/images"));
        assert_eq!(
            images_dir(doc, " ../assets/img "),
            Path::new("/notes/assets/img")
        );
        assert_eq!(images_dir(doc, ""), Path::new("/notes/sub"));
        assert_eq!(images_dir(doc, "."), Path::new("/notes/sub"));
        assert_eq!(images_dir(doc, "/srv/pics"), Path::new("/srv/pics"));
    }

    #[test]
    fn relative_links_go_up_and_escape_what_markdown_would_break_on() {
        let doc = Path::new("/notes/sub");
        assert_eq!(
            relative_link(doc, Path::new("/notes/sub/images/pasted-1.png")),
            "images/pasted-1.png"
        );
        assert_eq!(
            relative_link(doc, Path::new("/notes/assets/my photo (1).png")),
            "../assets/my%20photo%20%281%29.png"
        );
        assert_eq!(
            relative_link(doc, Path::new("/pics/a.png")),
            "../../pics/a.png"
        );
        assert_eq!(
            relative_link(doc, Path::new("/notes/sub/./x/../100% #1?.png")),
            "100%25%20%231%3F.png"
        );
        assert_eq!(
            relative_link(doc, Path::new("/notes/sub/café [draft].png")),
            "café%20%5Bdraft%5D.png"
        );
    }

    #[test]
    fn encoded_links_open_the_file_they_name() {
        use crate::links::{LinkTarget, classify_target};
        let doc = Path::new("/notes/sub");
        for file in [
            "/notes/assets/my photo (1).png",
            "/notes/sub/100% #1?.png",
            "/notes/sub/café [draft].png",
        ] {
            let link = relative_link(doc, Path::new(file));
            match classify_target(&link, Some(doc)) {
                Some(LinkTarget::Path { path, .. }) => assert_eq!(path, Path::new(file)),
                other => panic!("{link}: {other:?}"),
            }
        }
    }

    #[test]
    fn within_compares_whole_components() {
        assert!(is_within(Path::new("/a/b/c.png"), Path::new("/a")));
        assert!(is_within(Path::new("/a/b/../c.png"), Path::new("/a")));
        assert!(!is_within(Path::new("/ab/c.png"), Path::new("/a")));
        assert!(!is_within(Path::new("/a/../c.png"), Path::new("/a")));
    }

    #[test]
    fn inserting_images_leaves_the_caret_in_the_alt_text() {
        let text = "Before after";
        let edit = image_markdown_edit(7..7, &["images/a.png".to_string()]);
        assert_eq!(edit.replacement, "![](images/a.png)");
        assert_eq!((edit.cursor, edit.anchor), (9, 9));
        let mut out = text.to_string();
        out.replace_range(edit.range.clone(), &edit.replacement);
        assert_eq!(out, "Before ![](images/a.png)after");
        assert_eq!(&out[edit.cursor..edit.cursor + 1], "]");

        // A selection is replaced; several images go one per line.
        let edit = image_markdown_edit(3..8, &["a.png".to_string(), "b%20c.png".to_string()]);
        assert_eq!(edit.range, 3..8);
        assert_eq!(edit.replacement, "![](a.png)\n![](b%20c.png)");
        assert_eq!(edit.cursor, 5);

        let edit = image_markdown_edit(4..4, &[]);
        assert_eq!((edit.replacement.as_str(), edit.cursor), ("", 4));
    }
}
