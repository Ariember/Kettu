//! Safe outside-project path validation and segment-by-segment stat mirroring
//! `src/agent-host/outside-path.ts`, `src/shared/reply-file-link.ts` (`isPlainLocalPath`),
//! and `native/desktop/preview/live-files.ts` (`safeOutsidePath`, `statOutside`).

use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::{is_bidi_control, is_symlink_or_reparse, is_windows_device_name, utf16_len};

const MAX_OUTSIDE_PATH_U16: usize = 4_096;
const MAX_SYMLINK_HOPS: usize = 40;

const POSIX_SPECIAL_ROOTS: &[&str] = &[
    "dev",
    "proc",
    "sys",
    "net",
    "network",
    "afs",
    "cvmfs",
    ".vol",
    ".nofollow",
    ".resolve",
];

const MAC_DATA_VOLUME: &[&str] = &["system", "volumes", "data"];

pub(super) fn has_ascii_drive_prefix(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
}

/// Exact parity with `safeOutsidePath` in `native/desktop/preview/live-files.ts`.
pub(super) fn safe_outside_path(value: &str) -> bool {
    if value.is_empty() || utf16_len(value) > MAX_OUTSIDE_PATH_U16 {
        return false;
    }
    if value.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return false;
    }
    if value.starts_with("//") || value.starts_with(r"\\") || value.starts_with(r"\??\") {
        return false;
    }
    value == "~"
        || value.starts_with("~/")
        || value.starts_with(r"~\")
        || value.starts_with('/')
        || has_ascii_drive_prefix(value)
}

/// Exact parity with `safeDisplayText` in `native/desktop/preview/live-files.ts`.
pub(super) fn safe_display_text(value: &str, max_len: usize) -> Option<&str> {
    if value.is_empty() || utf16_len(value) > max_len {
        return None;
    }
    if value.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return None;
    }
    Some(value)
}

/// Exact parity with `isPlainLocalPath` in `src/shared/reply-file-link.ts`.
pub(super) fn is_plain_local_path(value: &str, is_windows: bool, is_macos: bool) -> bool {
    if value.is_empty()
        || utf16_len(value) > MAX_OUTSIDE_PATH_U16
        || value.chars().any(|c| {
            let code = c as u32;
            code < 0x20 || code == 0x7f
        })
    {
        return false;
    }
    if is_windows {
        if !has_ascii_drive_prefix(value) {
            return false;
        }
        let segments: Vec<&str> = value[3..]
            .split(['\\', '/'])
            .filter(|s| !s.is_empty())
            .collect();
        return !segments.is_empty()
            && segments.into_iter().all(|seg| {
                !seg.ends_with('.')
                    && !seg.ends_with(' ')
                    && !seg
                        .chars()
                        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
                    && !is_windows_device_name(seg)
            });
    }
    if !value.starts_with('/') || value.starts_with("//") || value.contains('\\') {
        return false;
    }
    let lowered = value.to_lowercase();
    let segments: Vec<&str> = lowered
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segments.is_empty() || segments.contains(&"..") {
        return false;
    }
    let on_data_volume = is_macos
        && segments.len() >= MAC_DATA_VOLUME.len()
        && segments[..MAC_DATA_VOLUME.len()] == *MAC_DATA_VOLUME;
    let top_idx = if on_data_volume {
        MAC_DATA_VOLUME.len()
    } else {
        0
    };
    match segments.get(top_idx).copied() {
        None => true,
        Some(top) => !(POSIX_SPECIAL_ROOTS.contains(&top) || (is_macos && top == "home")),
    }
}

pub(super) fn os_home_dir() -> Option<String> {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE")
            && !profile.is_empty()
        {
            return Some(profile);
        }
        if let (Ok(drive), Ok(path)) = (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH"))
            && !drive.is_empty()
            && !path.is_empty()
        {
            return Some(format!("{drive}{path}"));
        }
        std::env::var("HOME").ok().filter(|v| !v.is_empty())
    }
    #[cfg(not(windows))]
    {
        std::env::var("HOME").ok().filter(|v| !v.is_empty())
    }
}

fn plain_link_target(target: &str, is_windows: bool) -> String {
    if is_windows {
        let bytes = target.as_bytes();
        if bytes.len() >= 7
            && bytes[0] == b'\\'
            && matches!(bytes[1], b'\\' | b'?')
            && bytes[2] == b'?'
            && bytes[3] == b'\\'
            && bytes[4].is_ascii_alphabetic()
            && bytes[5] == b':'
            && bytes[6] == b'\\'
        {
            return target[4..].to_owned();
        }
    }
    target.to_owned()
}

fn split_segments<'a>(value: &'a str, is_windows: bool) -> Vec<&'a str> {
    if is_windows {
        value
            .split(['\\', '/'])
            .filter(|s| !s.is_empty() && *s != ".")
            .collect()
    } else {
        value
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect()
    }
}

fn parse_root_prefix(value: &str, is_windows: bool) -> (&str, &str) {
    if is_windows {
        if has_ascii_drive_prefix(value) {
            return (&value[..3], &value[3..]);
        }
        if value.starts_with(r"\\") || value.starts_with("//") {
            return (&value[..2], &value[2..]);
        }
        if value.starts_with(['\\', '/']) {
            return (&value[..1], &value[1..]);
        }
        ("", value)
    } else if value.starts_with('/') {
        ("/", &value[1..])
    } else {
        ("", value)
    }
}

fn normalize_root(root: &str, is_windows: bool) -> String {
    if is_windows {
        root.replace('/', "\\")
    } else {
        "/".to_owned()
    }
}

fn join_platform(base: &str, segments: &[&str], is_windows: bool) -> String {
    let sep = if is_windows { '\\' } else { '/' };
    let mut out = if is_windows {
        base.replace('/', "\\")
    } else {
        base.to_owned()
    };
    for seg in segments {
        if seg.is_empty() {
            continue;
        }
        if !out.ends_with(sep) {
            out.push(sep);
        }
        out.push_str(seg);
    }
    out
}

fn dirname_platform(path: &str, is_windows: bool) -> String {
    let sep = if is_windows { '\\' } else { '/' };
    let (root, rest) = parse_root_prefix(path, is_windows);
    let trimmed = rest.trim_end_matches(sep);
    match trimmed.rfind(sep) {
        Some(idx) => format!("{}{}", normalize_root(root, is_windows), &trimmed[..idx]),
        None => normalize_root(root, is_windows),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OutsideStat {
    pub kind: &'static str,
    pub path: String,
}

/// Segment-by-segment outside-path stat mirroring `statOutsidePath` in
/// `src/agent-host/outside-path.ts`. Never follows links to UNC shares, devices,
/// or POSIX automount/kernel roots.
pub(super) fn stat_outside_path(
    raw: &str,
    home_override: Option<&str>,
) -> Result<Option<OutsideStat>, &'static str> {
    let is_windows = cfg!(windows);
    let is_macos = cfg!(target_os = "macos");
    let sep = if is_windows { '\\' } else { '/' };

    let written = if raw.starts_with("~/") || raw.starts_with(r"~\") {
        let Some(home) = (match home_override {
            Some(h) if !h.is_empty() => Some(h.to_owned()),
            _ => os_home_dir(),
        }) else {
            return Ok(None);
        };
        format!("{home}{sep}{}", &raw[2..])
    } else {
        raw.to_owned()
    };

    if !is_plain_local_path(&written, is_windows, is_macos) {
        return Ok(None);
    }

    let (raw_root, raw_rest) = parse_root_prefix(&written, is_windows);
    let norm_root = normalize_root(raw_root, is_windows);
    let initial_segments = split_segments(raw_rest, is_windows);
    let target = join_platform(&norm_root, &initial_segments, is_windows);

    let mut pending: Vec<String> = initial_segments
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
    let mut current = norm_root;
    let mut kind: Option<&'static str> = Some("folder");
    let mut links = 0usize;

    while !pending.is_empty() {
        let segment = pending.remove(0);
        if segment == ".." {
            current = dirname_platform(&current, is_windows);
            continue;
        }
        let next = join_platform(&current, &[segment.as_str()], is_windows);
        if !is_plain_local_path(&next, is_windows, is_macos) {
            return Ok(None);
        }
        let Ok(info) = fs::symlink_metadata(Path::new(&next)) else {
            return Ok(None);
        };
        if !is_symlink_or_reparse(&info) {
            current = next;
            kind = if info.is_dir() {
                Some("folder")
            } else if info.is_file() {
                Some("file")
            } else {
                None
            };
            continue;
        }
        links += 1;
        if links > MAX_SYMLINK_HOPS {
            return Ok(None);
        }
        let Ok(link_raw) = fs::read_link(Path::new(&next)) else {
            return Ok(None);
        };
        let Some(link_str) = link_raw.to_str() else {
            return Ok(None);
        };
        let leads = plain_link_target(link_str, is_windows);
        let (leads_root, leads_rest) = parse_root_prefix(&leads, is_windows);
        kind = Some("folder");
        if !leads_root.is_empty() {
            let local = if is_windows {
                has_ascii_drive_prefix(leads_root) && leads_root.len() == 3
            } else {
                !leads.starts_with("//")
            };
            if !local {
                return Ok(None);
            }
            current = normalize_root(leads_root, is_windows);
        }
        let mut expanded: Vec<String> = split_segments(leads_rest, is_windows)
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        expanded.extend(pending);
        pending = expanded;
    }

    let Some(final_kind) = kind else {
        return Ok(None);
    };
    if safe_display_text(&target, MAX_OUTSIDE_PATH_U16).is_none() {
        return Err("request_failed");
    }
    Ok(Some(OutsideStat {
        kind: final_kind,
        path: target,
    }))
}

/// Checks whether `candidate` lies strictly inside `root` after resolving `.` / `..` segments
/// using platform case-folding semantics, mirroring `isInside` in `src/agent-host/paths.ts`.
pub(super) fn is_strictly_inside_abs(candidate: &str, root: &str, is_windows: bool) -> bool {
    let is_abs = |p: &str| {
        if is_windows {
            has_ascii_drive_prefix(p) || p.starts_with(r"\\") || p.starts_with("//")
        } else {
            p.starts_with('/')
        }
    };
    if !is_abs(candidate) || !is_abs(root) {
        return false;
    }
    let norm_key = |raw: &str| -> String {
        let cleaned = if is_windows {
            super::strip_windows_prefix(raw)
        } else {
            raw.to_owned()
        };
        let (root_part, rest) = parse_root_prefix(&cleaned, is_windows);
        let norm_root = normalize_root(root_part, is_windows);
        let mut stack: Vec<&str> = Vec::new();
        for seg in if is_windows {
            rest.split(['\\', '/']).collect::<Vec<_>>()
        } else {
            rest.split('/').collect::<Vec<_>>()
        } {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                stack.pop();
            } else {
                stack.push(seg);
            }
        }
        let joined = join_platform(&norm_root, &stack, is_windows);
        super::path_key_for(&joined, is_windows)
    };
    let cand_key = norm_key(candidate);
    let root_key = norm_key(root);
    cand_key != root_key && super::within_key_for(&root_key, &cand_key, is_windows)
}

pub(super) fn canonical_display(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if cfg!(windows) {
        super::strip_windows_prefix(&raw)
    } else {
        raw.into_owned()
    }
}

pub(super) fn handle_stat_outside(body: &Map<String, Value>) -> Result<Value, &'static str> {
    super::check_optional_fields(body, &["path"], &[])?;
    let Some(raw) = body.get("path").and_then(Value::as_str) else {
        return Ok(Value::Null);
    };
    if !safe_outside_path(raw) {
        return Ok(Value::Null);
    }
    match stat_outside_path(raw, None)? {
        None => Ok(Value::Null),
        Some(found) => Ok(json!({
            "kind": found.kind,
            "path": found.path,
        })),
    }
}
