use std::ops::Range;

/// Result of a structural Markdown edit: replace `range` with `replacement` and
/// place `(cursor, anchor)` at the returned byte offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range<usize>,
    pub replacement: String,
    pub cursor: usize,
    pub anchor: usize,
}

fn line_bounds(text: &str, pos: usize) -> (usize, usize) {
    let pos = pos.min(text.len());
    let start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = text[pos..]
        .find('\n')
        .map(|i| pos + i)
        .unwrap_or(text.len());
    (start, end)
}

/// Smart Enter for lists, task lists, and blockquotes:
/// - Continues `- `, `* `, `+ `, `- [ ] `, `1. ` (incrementing the number), and `> `.
/// - If the current line contains *only* the prefix (empty item), clears the prefix
///   so pressing Enter twice exits the list cleanly.
pub fn smart_enter(text: &str, cursor: usize) -> Option<TextEdit> {
    let (line_start, line_end) = line_bounds(text, cursor);
    let line = &text[line_start..line_end];
    let before_cursor = &text[line_start..cursor];

    // Only trigger when cursor is at or after the prefix.
    let indent_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];

    // Task list: `- [ ] ` / `- [x] `
    if rest.len() >= 6
        && matches!(rest.as_bytes()[0], b'-' | b'*' | b'+')
        && rest.as_bytes()[1] == b' '
        && rest.as_bytes()[2] == b'['
        && matches!(rest.as_bytes()[3], b' ' | b'x' | b'X')
        && rest.as_bytes()[4] == b']'
        && rest.as_bytes()[5] == b' '
    {
        let prefix_len = indent_len + 6;
        if before_cursor.len() < prefix_len {
            return None;
        }
        if line[prefix_len..].trim().is_empty() && cursor == line_end {
            return Some(TextEdit {
                range: line_start..line_end,
                replacement: String::new(),
                cursor: line_start,
                anchor: line_start,
            });
        }
        let bullet = rest.as_bytes()[0] as char;
        let next_prefix = format!("\n{indent}{bullet} [ ] ");
        let new_cursor = cursor + next_prefix.len();
        return Some(TextEdit {
            range: cursor..cursor,
            replacement: next_prefix,
            cursor: new_cursor,
            anchor: new_cursor,
        });
    }

    // Unordered list: `- `, `* `, `+ `
    if rest.len() >= 2
        && matches!(rest.as_bytes()[0], b'-' | b'*' | b'+')
        && rest.as_bytes()[1] == b' '
    {
        let prefix_len = indent_len + 2;
        if before_cursor.len() < prefix_len {
            return None;
        }
        if line[prefix_len..].trim().is_empty() && cursor == line_end {
            return Some(TextEdit {
                range: line_start..line_end,
                replacement: String::new(),
                cursor: line_start,
                anchor: line_start,
            });
        }
        let bullet = rest.as_bytes()[0] as char;
        let next_prefix = format!("\n{indent}{bullet} ");
        let new_cursor = cursor + next_prefix.len();
        return Some(TextEdit {
            range: cursor..cursor,
            replacement: next_prefix,
            cursor: new_cursor,
            anchor: new_cursor,
        });
    }

    // Ordered list: `1. ` or `1) `
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && digits <= 9
        && rest.len() >= digits + 2
        && matches!(rest.as_bytes()[digits], b'.' | b')')
        && rest.as_bytes()[digits + 1] == b' '
    {
        let prefix_len = indent_len + digits + 2;
        if before_cursor.len() < prefix_len {
            return None;
        }
        if line[prefix_len..].trim().is_empty() && cursor == line_end {
            return Some(TextEdit {
                range: line_start..line_end,
                replacement: String::new(),
                cursor: line_start,
                anchor: line_start,
            });
        }
        let num: u64 = rest[..digits].parse().unwrap_or(1);
        let sep = rest.as_bytes()[digits] as char;
        let next_prefix = format!("\n{indent}{}{sep} ", num.saturating_add(1));
        let new_cursor = cursor + next_prefix.len();
        return Some(TextEdit {
            range: cursor..cursor,
            replacement: next_prefix,
            cursor: new_cursor,
            anchor: new_cursor,
        });
    }

    // Blockquote: `> `
    if rest.starts_with("> ") {
        let prefix_len = indent_len + 2;
        if before_cursor.len() < prefix_len {
            return None;
        }
        if line[prefix_len..].trim().is_empty() && cursor == line_end {
            return Some(TextEdit {
                range: line_start..line_end,
                replacement: String::new(),
                cursor: line_start,
                anchor: line_start,
            });
        }
        let next_prefix = format!("\n{indent}> ");
        let new_cursor = cursor + next_prefix.len();
        return Some(TextEdit {
            range: cursor..cursor,
            replacement: next_prefix,
            cursor: new_cursor,
            anchor: new_cursor,
        });
    }

    None
}

/// Toggles `- [ ]` <-> `- [x]` on the line containing `cursor`.
pub fn toggle_checkbox(text: &str, cursor: usize) -> Option<TextEdit> {
    let (line_start, line_end) = line_bounds(text, cursor);
    let line = &text[line_start..line_end];
    let indent = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let rest = &line[indent..];
    let bytes = rest.as_bytes();
    if bytes.len() >= 5
        && matches!(bytes[0], b'-' | b'*' | b'+')
        && bytes[1] == b' '
        && bytes[2] == b'['
        && bytes[4] == b']'
    {
        let check_byte = line_start + indent + 3;
        let replacement = match bytes[3] {
            b' ' => "x",
            b'x' | b'X' => " ",
            _ => return None,
        };
        return Some(TextEdit {
            range: check_byte..(check_byte + 1),
            replacement: replacement.to_string(),
            cursor,
            anchor: cursor,
        });
    }
    None
}

/// Sets the heading level (`1..=6`) on the line containing `cursor`, or removes
/// the heading prefix if it already has that exact level.
pub fn toggle_heading(text: &str, cursor: usize, level: u8) -> TextEdit {
    let level = level.clamp(1, 6) as usize;
    let (line_start, line_end) = line_bounds(text, cursor);
    let line = &text[line_start..line_end];
    let existing_hashes = line.bytes().take_while(|&b| b == b'#').count();
    let has_heading = existing_hashes > 0
        && existing_hashes <= 6
        && (line.len() == existing_hashes || line.as_bytes()[existing_hashes] == b' ');
    let existing_prefix_len = if has_heading {
        if line.len() > existing_hashes {
            existing_hashes + 1
        } else {
            existing_hashes
        }
    } else {
        0
    };

    let new_prefix = if has_heading && existing_hashes == level {
        String::new()
    } else {
        format!("{} ", "#".repeat(level))
    };

    let delta = new_prefix.len() as isize - existing_prefix_len as isize;
    let new_cursor = if cursor >= line_start + existing_prefix_len {
        (cursor as isize + delta).max(line_start as isize) as usize
    } else {
        line_start + new_prefix.len()
    };

    TextEdit {
        range: line_start..(line_start + existing_prefix_len),
        replacement: new_prefix,
        cursor: new_cursor,
        anchor: new_cursor,
    }
}

/// Indents or outdents the line(s) covered by `anchor..cursor` by 2 spaces.
pub fn indent_selection(text: &str, cursor: usize, anchor: usize, outdent: bool) -> TextEdit {
    let sel_start = cursor.min(anchor);
    let sel_end = cursor.max(anchor);
    let (first_line_start, _) = line_bounds(text, sel_start);
    let (_, last_line_end) = line_bounds(text, sel_end);
    let slice = &text[first_line_start..last_line_end];

    let mut out = String::with_capacity(slice.len() + 16);
    let mut first_delta: isize = 0;
    let mut total_delta: isize = 0;

    for (idx, line) in slice.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let delta: isize = if outdent {
            if let Some(stripped) = line.strip_prefix("  ") {
                out.push_str(stripped);
                -2
            } else if let Some(stripped) = line.strip_prefix('\t') {
                out.push_str(stripped);
                -1
            } else if let Some(stripped) = line.strip_prefix(' ') {
                out.push_str(stripped);
                -1
            } else {
                out.push_str(line);
                0
            }
        } else {
            out.push_str("  ");
            out.push_str(line);
            2
        };
        if idx == 0 {
            first_delta = delta;
        }
        total_delta += delta;
    }

    let shift = |pos: usize, d: isize| -> usize {
        (pos as isize + d).max(first_line_start as isize) as usize
    };
    let (new_cursor, new_anchor) = if cursor == anchor {
        let p = shift(cursor, first_delta);
        (p, p)
    } else if cursor >= anchor {
        (shift(cursor, total_delta), shift(anchor, first_delta))
    } else {
        (shift(cursor, first_delta), shift(anchor, total_delta))
    };

    TextEdit {
        range: first_line_start..last_line_end,
        replacement: out,
        cursor: new_cursor,
        anchor: new_anchor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_enter_continues_and_exits_lists() {
        let s = "- First item";
        let edit = smart_enter(s, s.len()).unwrap();
        assert_eq!(edit.replacement, "\n- ");

        let s2 = "- ";
        let edit2 = smart_enter(s2, s2.len()).unwrap();
        assert_eq!(edit2.range, 0..2);
        assert_eq!(edit2.replacement, "");

        let s3 = "3. Third";
        let edit3 = smart_enter(s3, s3.len()).unwrap();
        assert_eq!(edit3.replacement, "\n4. ");

        let s4 = "- [x] Done";
        let edit4 = smart_enter(s4, s4.len()).unwrap();
        assert_eq!(edit4.replacement, "\n- [ ] ");
    }

    #[test]
    fn toggles_checkbox_and_heading() {
        let s = "- [ ] Ship it";
        let edit = toggle_checkbox(s, 6).unwrap();
        assert_eq!(edit.range, 3..4);
        assert_eq!(edit.replacement, "x");

        let h = "Hello";
        let e1 = toggle_heading(h, 5, 2);
        assert_eq!(e1.replacement, "## ");
        assert_eq!(e1.cursor, 8);

        let h2 = "## Hello";
        let e2 = toggle_heading(h2, 8, 2);
        assert_eq!(e2.range, 0..3);
        assert_eq!(e2.replacement, "");
        assert_eq!(e2.cursor, 5);
    }
}
