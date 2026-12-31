//! Platform-aware path normalization, containment, and Git ref validation helpers
//! for the native desktop `worktrees` service.

use std::fs;
use std::path::Path;

pub(super) const HOST_IS_WINDOWS: bool = cfg!(windows);
pub(super) const MAX_BASE_REF_LENGTH: usize = 250;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

pub(super) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(super) fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    s.encode_utf16().count()
}

pub(super) fn has_control_char(s: &str) -> bool {
    s.chars().any(char::is_control)
}

pub(super) fn strip_windows_prefix(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return rest;
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\")
        && is_windows_drive_abs(rest)
    {
        return rest;
    }
    raw
}

pub(super) fn is_windows_drive_abs(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

pub(super) fn is_absolute_for_platform(raw: &str, is_windows: bool) -> bool {
    if raw.is_empty() || has_control_char(raw) {
        return false;
    }
    if is_windows {
        let stripped = strip_windows_prefix(raw);
        if stripped.starts_with(r"\??\") {
            return false;
        }
        is_windows_drive_abs(stripped)
            || (stripped.starts_with(r"\\") && stripped.len() > 2)
            || (stripped.starts_with("//") && stripped.len() > 2)
    } else {
        raw.starts_with('/')
    }
}

pub(super) fn is_clean_local_absolute_path(raw: &str, is_windows: bool) -> bool {
    if raw.is_empty() || has_control_char(raw) || raw.starts_with("kettu-host:") {
        return false;
    }
    if is_windows {
        let stripped = match raw.strip_prefix(r"\\?\") {
            Some(rest) if is_windows_drive_abs(rest) && rest.len() < 248 => rest,
            Some(_) => return false,
            None => raw,
        };
        if stripped.contains('"')
            || stripped.starts_with(r"\\")
            || stripped.starts_with("//")
            || stripped.starts_with(r"\??\")
            || !is_windows_drive_abs(stripped)
        {
            return false;
        }
        !stripped.split(['/', '\\']).any(|seg| seg == "..")
    } else {
        raw.starts_with('/') && !raw.split('/').any(|seg| seg == "..")
    }
}

pub(super) fn has_parent_dir_segment(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|seg| seg == "..")
}

pub(super) fn resolve_path(raw: &str, is_windows: bool) -> String {
    let cleaned = if is_windows {
        strip_windows_prefix(raw)
    } else {
        raw
    };
    let sep = if is_windows { '\\' } else { '/' };

    let (prefix, rest) = if is_windows && is_windows_drive_abs(cleaned) {
        let drive = cleaned.as_bytes()[0].to_ascii_uppercase() as char;
        (format!("{drive}:{sep}"), &cleaned[3..])
    } else if !is_windows && cleaned.starts_with('/') {
        ("/".to_owned(), &cleaned[1..])
    } else {
        (String::new(), cleaned)
    };

    let mut segments: Vec<&str> = Vec::new();
    for seg in rest.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                if !segments.is_empty() {
                    segments.pop();
                } else if prefix.is_empty() {
                    segments.push("..");
                }
            }
            other => segments.push(other),
        }
    }

    if prefix.is_empty() {
        if segments.is_empty() {
            ".".to_owned()
        } else {
            segments.join(&sep.to_string())
        }
    } else if segments.is_empty() {
        prefix
    } else {
        format!("{prefix}{}", segments.join(&sep.to_string()))
    }
}

pub(super) fn resolve_git_path(base_dir: &str, raw_path: &str, is_windows: bool) -> String {
    let mut cleaned = raw_path.trim_start_matches('\u{feff}').trim().to_owned();
    if is_windows {
        let bytes = cleaned.as_bytes();
        if bytes.len() >= 2
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && (bytes.len() == 2 || bytes[2] == b'/')
        {
            let drive = (bytes[1] as char).to_ascii_uppercase();
            let rest = if bytes.len() > 3 { &cleaned[3..] } else { "" };
            cleaned = format!("{drive}:/{rest}");
        }
    }
    if is_absolute_for_platform(&cleaned, is_windows) {
        resolve_path(&cleaned, is_windows)
    } else {
        resolve_path(&join_path(base_dir, &cleaned, is_windows), is_windows)
    }
}

pub(super) fn canonicalize_clean(raw: &str, is_windows: bool) -> Option<String> {
    let canon = fs::canonicalize(raw).ok()?;
    let s = canon.to_str()?;
    let stripped = if is_windows {
        strip_windows_prefix(s)
    } else {
        s
    };
    Some(resolve_path(stripped, is_windows))
}

pub(super) fn path_key(raw: &str, is_windows: bool) -> String {
    let resolved = resolve_path(raw, is_windows);
    let trimmed = trim_trailing_seps(&resolved, is_windows);
    if is_windows {
        trimmed.replace('\\', "/").to_lowercase()
    } else {
        trimmed.to_owned()
    }
}

fn trim_trailing_seps(path: &str, is_windows: bool) -> &str {
    if is_windows {
        if path.len() <= 3 && is_windows_drive_abs(path) {
            return path;
        }
        path.trim_end_matches(['\\', '/'])
    } else {
        if path == "/" {
            return path;
        }
        path.trim_end_matches('/')
    }
}

pub(super) fn same_path(a: &str, b: &str, is_windows: bool) -> bool {
    path_key(a, is_windows) == path_key(b, is_windows)
}

pub(super) fn is_inside(child: &str, parent: &str, is_windows: bool) -> bool {
    let ck = path_key(child, is_windows);
    let pk = path_key(parent, is_windows);
    if ck == pk {
        return false;
    }
    let prefix = if pk.ends_with('/') {
        pk
    } else {
        format!("{pk}/")
    };
    ck.starts_with(&prefix)
}

pub(super) fn join_path(base: &str, child: &str, is_windows: bool) -> String {
    let sep = if is_windows { '\\' } else { '/' };
    if base.is_empty() {
        return child.to_owned();
    }
    if base.ends_with(['/', '\\']) {
        format!("{base}{child}")
    } else {
        format!("{base}{sep}{child}")
    }
}

pub(super) fn dirname_for_platform(raw: &str, is_windows: bool) -> String {
    let resolved = resolve_path(raw, is_windows);
    let trimmed = trim_trailing_seps(&resolved, is_windows);
    if is_windows {
        if trimmed.len() <= 3 && is_windows_drive_abs(trimmed) {
            return trimmed.to_owned();
        }
        match trimmed.rfind(['\\', '/']) {
            Some(idx) if idx <= 2 && is_windows_drive_abs(trimmed) => {
                format!("{}\\", &trimmed[..2])
            }
            Some(idx) => trimmed[..idx].to_owned(),
            None => trimmed.to_owned(),
        }
    } else if trimmed == "/" {
        "/".to_owned()
    } else {
        match trimmed.rfind('/') {
            Some(0) => "/".to_owned(),
            Some(idx) => trimmed[..idx].to_owned(),
            None => ".".to_owned(),
        }
    }
}

pub(super) fn folder_name(raw: &str, is_windows: bool) -> String {
    let resolved = resolve_path(raw, is_windows);
    let trimmed = trim_trailing_seps(&resolved, is_windows);
    if is_windows && trimmed.len() <= 3 && is_windows_drive_abs(trimmed) {
        return String::new();
    }
    if trimmed == "/" {
        return String::new();
    }
    match trimmed.rfind(['\\', '/']) {
        Some(idx) => trimmed[idx + 1..].to_owned(),
        None => trimmed.to_owned(),
    }
}

pub(super) fn relative_segments_inside(
    root: &str,
    target: &str,
    is_windows: bool,
) -> Option<Vec<String>> {
    if !is_inside(target, root, is_windows) {
        return None;
    }
    let root_res = resolve_path(root, is_windows);
    let target_res = resolve_path(target, is_windows);
    let root_trimmed = trim_trailing_seps(&root_res, is_windows);
    let target_trimmed = trim_trailing_seps(&target_res, is_windows);
    let root_segs: Vec<&str> = root_trimmed
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    let target_segs: Vec<&str> = target_trimmed
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if target_segs.len() <= root_segs.len() {
        return None;
    }
    Some(
        target_segs[root_segs.len()..]
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
    )
}

pub(super) fn relative_repo_location(
    project_path: &str,
    repo_path: &str,
    is_windows: bool,
) -> Option<String> {
    let parts = relative_segments_inside(project_path, repo_path, is_windows)?;
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    let clean = super::sanitize::sanitize_label(&joined, 160);
    (!clean.is_empty()).then_some(clean)
}

pub(super) fn display_repo_name(repo_path: &str) -> String {
    let trimmed = repo_path.trim_end_matches(['\\', '/']);
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("repository");
    let clean = super::sanitize::sanitize_label(base, 120);
    if clean.is_empty() {
        "repository".to_owned()
    } else {
        clean
    }
}

pub(super) fn nested_child_rel_paths(
    parent_path: &str,
    all_paths: &[&str],
    is_windows: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    for &candidate in all_paths {
        if let Some(segs) = relative_segments_inside(parent_path, candidate, is_windows)
            && !segs.is_empty()
        {
            out.push(segs.join("/"));
        }
    }
    out
}

pub(super) fn normalize_relative_repo_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_control_char(trimmed) {
        return None;
    }
    if is_absolute_for_platform(trimmed, true) || is_absolute_for_platform(trimmed, false) {
        return None;
    }
    let mut parts = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

pub(super) fn relative_key(rel: &str, is_windows: bool) -> String {
    if is_windows {
        rel.to_lowercase()
    } else {
        rel.to_owned()
    }
}

pub(super) fn is_existing_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

pub(super) fn path_to_clean_str(path: &Path, is_windows: bool) -> Option<String> {
    let raw = path.to_str()?;
    let stripped = if is_windows {
        strip_windows_prefix(raw)
    } else {
        raw
    };
    Some(stripped.to_owned())
}

/// Matches `baseRefProblem` in `src/shared/branch-name.ts`.
pub(super) fn base_ref_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("empty");
    }
    if utf16_len(name) > MAX_BASE_REF_LENGTH {
        return Some("tooLong");
    }
    if name == "HEAD" {
        return None;
    }
    if name.starts_with('-') {
        return Some("dash");
    }
    if name == "@" {
        return Some("reserved");
    }
    if name.chars().any(|ch| {
        ch.is_whitespace()
            || (ch as u32) <= 0x1f
            || ch == '\u{7f}'
            || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        return Some("special");
    }
    if name.contains("..") {
        return Some("dots");
    }
    if name.contains("@{") {
        return Some("atBrace");
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
        return Some("emptyComponent");
    }
    if name.ends_with('.') {
        return Some("endsDot");
    }
    for component in name.split('/') {
        if component.starts_with('.') {
            return Some("componentDot");
        }
        if component.ends_with(".lock") {
            return Some("componentLock");
        }
    }
    None
}
