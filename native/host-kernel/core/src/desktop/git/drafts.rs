//! Native local Git context builders for `commitMessage` and `prDraft`.
//!
//! Mirrors the desktop request validation and Git context collection chains in
//! `native/desktop/preview/live-git.ts`, `src/agent-host/git/service.ts`,
//! `src/agent-host/git/commit-context.ts`, and
//! `src/agent-host/git/pull-request-context.ts`.
//!
//! Pure read-only context construction: never invokes mutating Git commands or
//! language models. Unsupported encodings, attributes, symlinked files, or
//! malformed repository state return `Err(super::HOST)` before any side effect.

mod commit;
mod pull_request;

use serde_json::{Map, Value};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

const INVALID_REQUEST: &str = "invalid_request";
const REQUEST_FAILED: &str = "request_failed";
const HOST: &str = super::HOST;

const MAX_PATH_U16: usize = 4_096;
const MAX_SEGMENT_U16: usize = 255;
const MAX_TAG_NAME_U16: usize = 250;
const REDACTED: &str = "<redacted>";

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

// Keep secrets out of the model input and the broker's private wake frame.
// The context is built here, with bounded fields and nesting depth.
pub(super) fn sanitize(context: &mut Value) {
    match context {
        Value::String(s) => *s = super::failure::clean(s),
        Value::Array(list) => list.iter_mut().for_each(sanitize),
        Value::Object(map) => map.values_mut().for_each(sanitize),
        _ => {}
    }
}

pub(super) fn context(root: &Path, status: &Value, data: &Value) -> Result<Value, &'static str> {
    context_with(
        root,
        status,
        data,
        &super::run,
        &super::safe_text,
        &super::fields,
        &super::is_oid,
    )
}

fn context_with<R, S, F, O>(
    root: &Path,
    status: &Value,
    data: &Value,
    run_git: &R,
    safe_text: &S,
    check_fields: &F,
    is_oid: &O,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
    F: Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>,
    O: Fn(&str) -> bool,
{
    match data.get("action").and_then(Value::as_str) {
        Some("commitMessage") => {
            commit::build(root, status, data, run_git, safe_text, check_fields, is_oid)
        }
        Some("prDraft") => {
            pull_request::build(root, status, data, run_git, safe_text, check_fields, is_oid)
        }
        _ => Err(HOST),
    }
}

struct CanonicalRoot {
    path: PathBuf,
    #[cfg(unix)]
    dev: u64,
}

fn has_workspace_prefix(status: &Map<String, Value>) -> Result<bool, &'static str> {
    match status.get("workspacePrefix") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(prefix)) => Ok(!prefix.is_empty()),
        Some(_) => Err(HOST),
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
        let ft = meta.file_type();
        ft.is_symlink() || ft.is_symlink_dir() || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn is_gone_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) {
        return true;
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw as u32, 2 | 3 | 15 | 267);
    }
    false
}

fn validate_repo_root(root: &Path) -> Result<CanonicalRoot, &'static str> {
    let raw = root.to_str().ok_or(HOST)?;
    if raw.is_empty()
        || raw.chars().any(char::is_control)
        || !root.is_absolute()
        || root.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(HOST);
    }
    if cfg!(windows) {
        let stripped = match raw.strip_prefix(r"\\?\") {
            Some(rest) if rest.len() >= 3 => {
                if rest.len() >= 5 && rest.as_bytes()[..5].eq_ignore_ascii_case(b"pipe\\") {
                    return Err(HOST);
                }
                rest
            }
            Some(_) => return Err(HOST),
            None => raw,
        };
        let b = stripped.as_bytes();
        if stripped.contains('"')
            || stripped.starts_with(r"\\")
            || stripped.starts_with("//")
            || stripped.starts_with(r"\??\")
            || !(b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/'))
        {
            return Err(HOST);
        }
    } else if !raw.starts_with('/') {
        return Err(HOST);
    }

    let raw_meta = fs::symlink_metadata(root).map_err(|_| HOST)?;
    if !raw_meta.is_dir() || is_symlink_or_reparse(&raw_meta) {
        return Err(HOST);
    }
    let canonical = fs::canonicalize(root).map_err(|_| HOST)?;
    let meta = fs::symlink_metadata(&canonical).map_err(|_| HOST)?;
    if !meta.is_dir() || is_symlink_or_reparse(&meta) {
        return Err(HOST);
    }
    // Require a direct `.git` directory or linked-worktree gitfile.
    let git_meta = fs::symlink_metadata(canonical.join(".git")).map_err(|_| HOST)?;
    if is_symlink_or_reparse(&git_meta) || (!git_meta.is_dir() && !git_meta.is_file()) {
        return Err(HOST);
    }
    #[cfg(unix)]
    let dev = {
        use std::os::unix::fs::MetadataExt;
        meta.dev()
    };
    Ok(CanonicalRoot {
        path: canonical,
        #[cfg(unix)]
        dev,
    })
}

fn verify_confined_segments(root: &Path, canonical: &Path, segments: &[&str]) -> bool {
    let Ok(rel) = canonical.strip_prefix(root) else {
        return false;
    };
    let mut comps = rel.components();
    for seg in segments {
        let Some(Component::Normal(os)) = comps.next() else {
            return false;
        };
        let Some(name) = os.to_str() else {
            return false;
        };
        let same = if cfg!(windows) {
            name == *seg || name.to_lowercase() == seg.to_lowercase()
        } else {
            name == *seg
        };
        if !same {
            return false;
        }
    }
    comps.next().is_none()
}

fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

fn is_js_whitespace(ch: char) -> bool {
    // ECMAScript includes BOM and excludes U+0085 (Next Line).
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment
        .split_once('.')
        .map_or(segment, |(name, _)| name.trim_end_matches(' '));
    let prefix = stem.to_ascii_lowercase();
    if matches!(
        prefix.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) {
        return true;
    }
    if let Some(num) = prefix
        .strip_prefix("com")
        .or_else(|| prefix.strip_prefix("lpt"))
    {
        let mut iter = num.chars();
        if let (Some(d), None) = (iter.next(), iter.next()) {
            return matches!(d, '0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

fn is_git_or_short_alias(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    segment.eq_ignore_ascii_case(".git")
        || (bytes.len() > 4
            && bytes[..4].eq_ignore_ascii_case(b"git~")
            && bytes[4..].iter().all(u8::is_ascii_digit))
}

fn valid_path<S: Fn(&str) -> bool>(value: &str, safe_text: &S) -> bool {
    if value.is_empty()
        || utf16_len(value) > MAX_PATH_U16
        || value.contains('\\')
        || value.contains(REDACTED)
        || value.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
                || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
        || !safe_text(value)
    {
        return false;
    }
    value.split('/').all(|part| {
        !part.is_empty()
            && utf16_len(part) <= MAX_SEGMENT_U16
            && !part.ends_with('.')
            && !part.ends_with(' ')
            && !is_windows_device_name(part)
            && !is_git_or_short_alias(part)
    })
}

/// Validates a Git branch/tag/ref name per `isValidTagName` in `src/shared/git.ts`.
fn is_valid_tag_name(name: &str) -> bool {
    let u16_len = utf16_len(name);
    if u16_len == 0 || u16_len > MAX_TAG_NAME_U16 {
        return false;
    }
    if name.starts_with('-') || name == "@" || name == "HEAD" {
        return false;
    }
    if name.bytes().any(|b| {
        b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
    }) {
        return false;
    }
    if name.contains("..") || name.contains("@{") {
        return false;
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") || name.ends_with('.') {
        return false;
    }
    name.split('/')
        .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
        let obj = data.as_object().ok_or(INVALID_REQUEST)?;
        for key in ["action", "project", "version"]
            .into_iter()
            .chain(required.iter().copied())
        {
            if !obj.contains_key(key) {
                return Err(INVALID_REQUEST);
            }
        }
        for key in obj.keys() {
            let k = key.as_str();
            if !matches!(k, "action" | "project" | "version")
                && !required.contains(&k)
                && !optional.contains(&k)
            {
                return Err(INVALID_REQUEST);
            }
        }
        Ok(())
    }

    fn test_is_oid(s: &str) -> bool {
        matches!(s.len(), 40 | 64)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    fn always_safe(s: &str) -> bool {
        !s.contains("SECRET")
            && !s
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }

    #[test]
    fn validates_paths_and_tag_names_like_shared_rules() {
        assert!(valid_path("app/[id]/route.ts", &always_safe));
        assert!(valid_path("src/with spaces.rs", &always_safe));
        for bad in [
            "",
            ".git/config",
            "a/GIT~1/x",
            "a\\b.ts",
            "../escape.ts",
            "a/.",
            "a/foo ",
            "con.txt",
            "lpt1",
            "a:b.ts",
            "a*b.ts",
            "a/SECRET/b.ts",
            "a/<redacted>/b.ts",
        ] {
            assert!(!valid_path(bad, &always_safe), "expected invalid: {bad}");
        }

        assert!(is_valid_tag_name("main"));
        assert!(is_valid_tag_name("release/v1.2.3"));
        assert!(is_valid_tag_name("origin/main"));
        for bad in [
            "",
            "-bad",
            "@",
            "HEAD",
            "a..b",
            "a@{0}",
            "/lead",
            "trail/",
            "a//b",
            "end.",
            ".hidden",
            "a/.hidden",
            "a.lock",
            "a.lock/b",
            "has space",
            "a~1",
            "a^2",
            "a:b",
            "a?b",
            "a*b",
            "a[0]",
            "a\\b",
        ] {
            assert!(!is_valid_tag_name(bad), "expected invalid tag: {bad}");
        }
        assert!(is_valid_tag_name(&"a".repeat(250)));
        assert!(!is_valid_tag_name(&"a".repeat(251)));
        // 125 astral chars = 250 UTF-16 code units; 126 = 252 > 250.
        assert!(is_valid_tag_name(&"\u{1F680}".repeat(125)));
        assert!(!is_valid_tag_name(&"\u{1F680}".repeat(126)));
    }

    #[test]
    fn context_with_delegates_unknown_actions_and_enforces_fields() {
        let root = if cfg!(windows) {
            Path::new(r"C:\nonexistent")
        } else {
            Path::new("/nonexistent")
        };
        let st = json!({ "kind": "repo", "oid": null, "files": [] });
        let unknown = json!({ "action": "other", "project": "p", "version": 1 });
        assert_eq!(
            context_with(
                root,
                &st,
                &unknown,
                &|_, _| Err(HOST),
                &always_safe,
                &test_fields,
                &test_is_oid
            ),
            Err(HOST)
        );

        let extra_commit = json!({
            "action": "commitMessage",
            "project": "p",
            "version": 1,
            "paths": ["a.ts"],
            "extra": true
        });
        assert_eq!(
            context_with(
                root,
                &st,
                &extra_commit,
                &|_, _| Err(HOST),
                &always_safe,
                &test_fields,
                &test_is_oid
            ),
            Err(INVALID_REQUEST)
        );

        let extra_pr = json!({
            "action": "prDraft",
            "project": "p",
            "version": 1,
            "base": "main",
            "extra": true
        });
        assert_eq!(
            context_with(
                root,
                &st,
                &extra_pr,
                &|_, _| Err(HOST),
                &always_safe,
                &test_fields,
                &test_is_oid
            ),
            Err(INVALID_REQUEST)
        );
    }

    #[test]
    fn trim_js_and_utf16_len_match_javascript() {
        assert_eq!(trim_js("\u{feff}  hello \r\n"), "hello");
        assert_eq!(trim_js("\u{85}keep\u{85}"), "\u{85}keep\u{85}");
        assert_eq!(utf16_len("abc"), 3);
        assert_eq!(utf16_len("a\u{1F600}b"), 4);
    }
}
