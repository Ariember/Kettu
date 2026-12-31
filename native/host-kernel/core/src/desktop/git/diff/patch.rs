//! Bounded unified patch inspection and wire preview formatting for >1 MiB diffs.
//!
//! Mirrors `isBinaryGitDiff`, `hasLongPatchLine`, and `readBoundedPatch` validation
//! in `src/agent-host/git/details.ts` and `previewPatch` in `native/desktop/preview/live-git.ts`.

use serde_json::{Value, json};

pub(super) const DIFF_PATCH_MAX_BYTES: usize = 256 * 1024;
pub(super) const DIFF_PATCH_MAX_LINE_CHARS: usize = 4_000;
pub(super) const MAX_PREVIEW_LINES: usize = 200;
pub(super) const MAX_PREVIEW_CHARS: usize = 200_000;
pub(super) const MAX_PREVIEW_LINE_CHARS: usize = 8_192;
pub(super) const PREVIEW_CHAR_BUDGET: isize = 64 * 1024;

pub(super) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

pub(super) fn is_binary_git_diff_bytes(bytes: &[u8]) -> bool {
    if memchr::memchr(0, bytes).is_some() {
        return true;
    }
    for raw in bytes.split(|&b| b == b'\n') {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.starts_with(b"@@ ") {
            return false;
        }
        if line == b"GIT binary patch"
            || (line.starts_with(b"Binary files ") && line.ends_with(b" differ"))
        {
            return true;
        }
    }
    false
}

pub(super) fn has_long_patch_line(output: &str, max_line_chars: usize) -> bool {
    let mut in_hunk = false;
    for raw in output.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if let Some(rest) = line.strip_prefix("@@ ") {
            if rest.contains(" @@") {
                in_hunk = true;
            }
        } else if in_hunk
            && matches!(line.as_bytes().first(), Some(b'+' | b'-' | b' '))
            && utf16_len(&line[1..]) > max_line_chars
        {
            return true;
        }
    }
    false
}

pub(super) fn has_single_section_and_hunk(patch: &str) -> bool {
    let mut sections = 0usize;
    let mut has_hunk = false;
    for raw in patch.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.starts_with("diff --git ") {
            sections += 1;
        } else if !has_hunk && parse_hunk_header(line).is_some() {
            has_hunk = true;
        }
    }
    sections == 1 && has_hunk
}

fn parse_digits(s: &str) -> Option<(usize, &str)> {
    let len = s.bytes().take_while(u8::is_ascii_digit).count();
    if len == 0 {
        return None;
    }
    let val = s[..len].parse::<usize>().ok()?;
    Some((val, &s[len..]))
}

fn skip_optional_count(s: &str) -> Option<&str> {
    if let Some(after_comma) = s.strip_prefix(',') {
        let (_, rest) = parse_digits(after_comma)?;
        Some(rest)
    } else {
        Some(s)
    }
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let (left, rest) = parse_digits(rest)?;
    let rest = skip_optional_count(rest)?;
    let rest = rest.strip_prefix(" +")?;
    let (right, rest) = parse_digits(rest)?;
    let rest = skip_optional_count(rest)?;
    if !rest.starts_with(" @@") {
        return None;
    }
    Some((left, right))
}

pub(super) fn preview_patch<F>(raw_patch: &str, redact: F) -> Value
where
    F: Fn(&str) -> String,
{
    if utf16_len(raw_patch) > MAX_PREVIEW_CHARS {
        return json!({ "kind": "large" });
    }
    let safe = redact(raw_patch);
    let masked = safe != raw_patch;
    let mut rows: Vec<Value> = Vec::new();
    let mut left = 0usize;
    let mut right = 0usize;
    let mut in_hunk = false;
    let mut remaining = PREVIEW_CHAR_BUDGET;
    let mut truncated = false;

    for raw_line in safe.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some((l, r)) = parse_hunk_header(line) {
            left = l;
            right = r;
            in_hunk = true;
            continue;
        }
        if !in_hunk {
            continue;
        }
        if line.starts_with("\\ No newline at end of file") {
            if rows.len() < MAX_PREVIEW_LINES {
                rows.push(json!([Value::Null, Value::Null, ""]));
            } else {
                truncated = true;
                break;
            }
            continue;
        }
        let Some(&prefix) = line.as_bytes().first() else {
            continue;
        };
        if !matches!(prefix, b'+' | b'-' | b' ') {
            continue;
        }
        let text = &line[1..];
        let len = utf16_len(text);
        if len > MAX_PREVIEW_LINE_CHARS {
            return json!({ "kind": "large" });
        }
        remaining -= len as isize;
        if rows.len() >= MAX_PREVIEW_LINES || remaining < 0 {
            truncated = true;
            break;
        }
        match prefix {
            b'+' => {
                rows.push(json!([Value::Null, right, text]));
                right += 1;
            }
            b'-' => {
                rows.push(json!([left, Value::Null, text]));
                left += 1;
            }
            _ => {
                rows.push(json!([left, right, text]));
                left += 1;
                right += 1;
            }
        }
    }

    if rows.is_empty() {
        return json!({ "kind": "large" });
    }
    json!({
        "kind": "text",
        "rows": rows,
        "truncated": truncated,
        "masked": masked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_binary_diffs_long_lines_and_single_section() {
        assert!(is_binary_git_diff_bytes(
            b"diff --git a/a.bin b/a.bin\nBinary files a/a.bin and b/a.bin differ\n"
        ));
        assert!(is_binary_git_diff_bytes(
            b"diff --git a/a.bin b/a.bin\nGIT binary patch\n"
        ));
        assert!(is_binary_git_diff_bytes(b"diff --git a/a b/a\n\x00"));
        assert!(!is_binary_git_diff_bytes(
            b"diff --git a/a.txt b/a.txt\n@@ -1 +1 @@\n+Binary files a and b differ\n"
        ));

        let ok_patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -10,2 +10,2 @@\n keep\n-old\n+new\n";
        assert!(has_single_section_and_hunk(ok_patch));
        assert!(!has_long_patch_line(ok_patch, DIFF_PATCH_MAX_LINE_CHARS));

        let long_patch = format!(
            "diff --git a/m.js b/m.js\n@@ -1 +1 @@\n+{}\n",
            "x".repeat(DIFF_PATCH_MAX_LINE_CHARS + 1)
        );
        assert!(has_long_patch_line(&long_patch, DIFF_PATCH_MAX_LINE_CHARS));
    }

    #[test]
    fn formats_patch_rows_redaction_and_eof_marker() {
        let patch = concat!(
            "diff --git a/a.txt b/a.txt\n",
            "--- a/a.txt\n",
            "+++ b/a.txt\n",
            "@@ -5,2 +5,2 @@ fn main()\n",
            " keep\n",
            "-token=secret123\n",
            "+token=other456\n",
            "\\ No newline at end of file\n",
        );
        let out = preview_patch(patch, |s| {
            s.replace("secret123", "<redacted>")
                .replace("other456", "<redacted>")
        });
        assert_eq!(
            out,
            json!({
                "kind": "text",
                "rows": [
                    [5, 5, "keep"],
                    [6, null, "token=<redacted>"],
                    [null, 6, "token=<redacted>"],
                    [null, null, ""],
                ],
                "truncated": false,
                "masked": true,
            })
        );
    }
}
