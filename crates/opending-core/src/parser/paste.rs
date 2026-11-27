//! Multi-line paste splitter for quick capture and bulk task creation.

/// Splits pasted multi-line text into clean task titles, stripping common
/// bullet, checkbox, and numbered list markers and dropping blank lines.
///
/// Strips leading:
/// - Bullet markers: `- `, `* `, `+ `, `• `, `◦ `, `▪ `
/// - Checkbox markers (standalone or following a bullet): `[ ] `, `[x] `, `[X] `, `[] `, `☐ `, `☑ `, `✓ `
/// - Numbered list markers: `1. `, `2) `, `10. `, etc.
#[must_use]
pub fn split_paste_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|raw_line| {
            let cleaned = strip_list_markers(raw_line).trim();
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned.to_string())
            }
        })
        .collect()
}

fn strip_list_markers(line: &str) -> &str {
    let mut s = line.trim_start();

    // 1. Strip optional leading bullet or numbered list marker.
    if let Some(after_bullet) = strip_bullet_marker(s) {
        s = after_bullet.trim_start();
    } else if let Some(after_number) = strip_numbered_marker(s) {
        s = after_number.trim_start();
    }

    // 2. Strip optional leading checkbox marker (handles both `[ ] Foo` and `- [ ] Foo`).
    if let Some(after_checkbox) = strip_checkbox_marker(s) {
        s = after_checkbox.trim_start();
    }

    s
}

fn strip_bullet_marker(s: &str) -> Option<&str> {
    let first = s.chars().next()?;
    if matches!(first, '-' | '*' | '+' | '•' | '◦' | '▪') {
        let rest = &s[first.len_utf8()..];
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return Some(rest);
        }
    }
    None
}

fn strip_numbered_marker(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == 0 || idx >= bytes.len() {
        return None;
    }
    if !matches!(bytes[idx], b'.' | b')') {
        return None;
    }
    let rest = &s[idx + 1..];
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest)
    } else {
        None
    }
}

fn strip_checkbox_marker(s: &str) -> Option<&str> {
    for prefix in ["[ ]", "[x]", "[X]", "[]"] {
        if let Some(rest) = s.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            return Some(rest);
        }
    }
    let first = s.chars().next()?;
    if matches!(first, '☐' | '☑' | '✓') {
        let rest = &s[first.len_utf8()..];
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return Some(rest);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_bullets_checkboxes_numbers_and_blank_lines() {
        let input = "\n  \n- Buy milk\r\n* Walk the dog\n• Call mom\n[ ] Write parser tests\n[x] Review PR\n- [ ] Ship M1-3\n* [X] Update docs\n1. First step\n2) Second step\n12. Twelfth step\n   -   \n[ ] \n1. \n";
        assert_eq!(
            split_paste_lines(input),
            vec![
                "Buy milk",
                "Walk the dog",
                "Call mom",
                "Write parser tests",
                "Review PR",
                "Ship M1-3",
                "Update docs",
                "First step",
                "Second step",
                "Twelfth step",
            ]
        );
    }

    #[test]
    fn preserves_numbers_negative_values_and_markdown_emphasis() {
        let input = "1.5 hours of deep work\n-10 degrees outside\n*urgent* client email\n+3d deadline test\n";
        assert_eq!(
            split_paste_lines(input),
            vec![
                "1.5 hours of deep work",
                "-10 degrees outside",
                "*urgent* client email",
                "+3d deadline test",
            ]
        );
    }

    #[test]
    fn handles_empty_and_multibyte_utf8() {
        assert!(split_paste_lines("").is_empty());
        assert!(split_paste_lines("   \n\t\r\n  ").is_empty());
        assert_eq!(
            split_paste_lines("• 🎉 Celebrate café\n☐ 日本語タスク"),
            vec!["🎉 Celebrate café", "日本語タスク"]
        );
        assert_eq!(
            split_paste_lines(
                "+ Plus bullet\n◦ Hollow bullet\n▪ Square bullet\n[] Empty box\n☑ Checked box\n✓ Checkmark\n1. [x] Numbered checkbox"
            ),
            vec![
                "Plus bullet",
                "Hollow bullet",
                "Square bullet",
                "Empty box",
                "Checked box",
                "Checkmark",
                "Numbered checkbox",
            ]
        );
    }
}
