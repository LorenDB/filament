use std::path::PathBuf;
use std::process::{Command, Stdio};

fn strip_tag_block(html: &str, tag_name: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let open_pat = format!("<{tag_name}");
    let close_pat = format!("</{tag_name}>");
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;

    while let Some(rel_start) = lower[cursor..].find(&open_pat) {
        let start = cursor + rel_start;
        let next_char = lower.as_bytes().get(start + open_pat.len()).copied();
        let is_tag_boundary = matches!(
            next_char,
            Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') | None
        );
        if !is_tag_boundary {
            out.push_str(&html[cursor..start + open_pat.len()]);
            cursor = start + open_pat.len();
            continue;
        }

        out.push_str(&html[cursor..start]);
        if let Some(rel_end) = lower[start..].find(&close_pat) {
            cursor = start + rel_end + close_pat.len();
        } else if let Some(rel_gt) = lower[start..].find('>') {
            cursor = start + rel_gt + 1;
        } else {
            cursor = html.len();
        }
    }

    out.push_str(&html[cursor..]);
    out
}

fn strip_void_tag(html: &str, tag_name: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let open_pat = format!("<{tag_name}");
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;

    while let Some(rel_start) = lower[cursor..].find(&open_pat) {
        let start = cursor + rel_start;
        let next_char = lower.as_bytes().get(start + open_pat.len()).copied();
        let is_tag_boundary = matches!(
            next_char,
            Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') | None
        );
        if !is_tag_boundary {
            out.push_str(&html[cursor..start + open_pat.len()]);
            cursor = start + open_pat.len();
            continue;
        }

        out.push_str(&html[cursor..start]);
        if let Some(rel_gt) = lower[start..].find('>') {
            cursor = start + rel_gt + 1;
        } else {
            cursor = html.len();
        }
    }

    out.push_str(&html[cursor..]);
    out
}

fn strip_inline_event_handlers(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let bytes = html.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if i + 3 < bytes.len()
            && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b'\n' || bytes[i] == b'\r')
            && bytes[i + 1].eq_ignore_ascii_case(&b'o')
            && bytes[i + 2].eq_ignore_ascii_case(&b'n')
            && bytes[i + 3].is_ascii_alphabetic()
        {
            let mut j = i + 3;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    j += 1;
                    while j < bytes.len() && bytes[j] != quote {
                        j += 1;
                    }
                    if j < bytes.len() {
                        j += 1;
                    }
                } else {
                    while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                        j += 1;
                    }
                }
                i = j;
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Sanitizes raw email HTML for local browser inspection by stripping active elements,
/// inline `on*` handlers, and injecting a strict Content-Security-Policy meta tag.
pub fn sanitize_html_for_preview(
    subject: &str,
    raw_html: &str,
    allow_remote_images: bool,
) -> String {
    let mut cleaned = raw_html.to_string();
    for tag in ["script", "iframe", "object", "form"] {
        cleaned = strip_tag_block(&cleaned, tag);
    }
    for tag in ["embed", "base", "meta"] {
        cleaned = strip_void_tag(&cleaned, tag);
    }
    cleaned = strip_inline_event_handlers(&cleaned);

    let img_src = if allow_remote_images {
        "data: cid: https: http:"
    } else {
        "data: cid:"
    };
    let banner_status = if allow_remote_images {
        "scripts stripped; remote images allowed for this snapshot"
    } else {
        "scripts and remote images blocked"
    };

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src {img_src}; font-src data:;" />
<title>{title} — Filament Mail Preview</title>
<style>
  body {{ margin: 0; background: #0a0a0b; color: #ecebe7; font-family: system-ui, sans-serif; }}
  .fl-bar {{ display: flex; justify-content: space-between; align-items: center; padding: 12px 20px; background: #111214; border-bottom: 1px solid #24262a; font: 13px/1.4 ui-monospace, monospace; color: #8d9096; }}
  .fl-bar strong {{ color: #ecebe7; font-weight: 500; }}
  .fl-frame {{ max-width: 780px; margin: 24px auto; background: #fbfaf7; color: #111111; border: 1px solid #62666e; padding: 24px; }}
</style>
</head>
<body>
  <div class="fl-bar">
    <span><strong>Filament Mail</strong> · sanitized local preview · {title}</span>
    <span>{banner_status}</span>
  </div>
  <div class="fl-frame">
    {cleaned}
  </div>
</body>
</html>
"#,
        title = escape_html(subject),
        img_src = img_src,
        banner_status = banner_status,
        cleaned = cleaned
    )
}

pub fn open_sanitized_html_preview(
    thread_id: &str,
    subject: &str,
    raw_html: &str,
    allow_remote_images: bool,
) -> anyhow::Result<PathBuf> {
    let base_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("filamentmail");
    std::fs::create_dir_all(&base_dir)?;

    let safe_id: String = thread_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let file_path = base_dir.join(format!("preview-{safe_id}.html"));
    let html = sanitize_html_for_preview(subject, raw_html, allow_remote_images);
    std::fs::write(&file_path, html)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file_path, std::fs::Permissions::from_mode(0o600))?;
    }

    Command::new("xdg-open")
        .arg(&file_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    Ok(file_path)
}
