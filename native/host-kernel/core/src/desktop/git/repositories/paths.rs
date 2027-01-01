//! Platform path normalization, containment, and bounded file helpers for
//! desktop Git repository discovery and authorization.

use std::cmp::Ordering;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::path::Path;

pub(super) const HOST_IS_WINDOWS: bool = cfg!(windows);

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

pub(super) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn open_readonly_nofollow(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    opts.open(path)
}

pub(super) fn read_bounded_utf8_nofollow(
    path: &Path,
    max_bytes: usize,
) -> Result<Option<String>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&lmeta) || !lmeta.is_file() || lmeta.len() > max_bytes as u64 {
        return Err("operation_restricted");
    }
    let file = match open_readonly_nofollow(path) {
        Ok(f) => f,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err("request_failed"),
    };
    let fmeta = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&fmeta) || !fmeta.is_file() || fmeta.len() > max_bytes as u64 {
        return Err("operation_restricted");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return Err("operation_restricted");
        }
    }
    let mut bytes = Vec::with_capacity((fmeta.len() as usize).min(16 * 1024));
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "request_failed")?;
    if bytes.len() > max_bytes {
        return Err("operation_restricted");
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "request_failed")
}

pub(super) fn read_bounded_git_file(path: &Path, max_bytes: usize) -> Option<String> {
    let lmeta = fs::symlink_metadata(path).ok()?;
    if is_symlink_or_reparse(&lmeta)
        || !lmeta.is_file()
        || lmeta.len() == 0
        || lmeta.len() > max_bytes as u64
    {
        return None;
    }
    let file = open_readonly_nofollow(path).ok()?;
    let fmeta = file.metadata().ok()?;
    if is_symlink_or_reparse(&fmeta)
        || !fmeta.is_file()
        || fmeta.len() == 0
        || fmeta.len() > max_bytes as u64
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(fmeta.len() as usize);
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() > max_bytes {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn is_win_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

fn strip_windows_prefix(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 8 && &bytes[..4] == br"\\?\" && bytes[4..8].eq_ignore_ascii_case(br"UNC\") {
        return format!(r"\\{}", &value[8..]);
    }
    if let Some(rest) = value.strip_prefix(r"\\?\") {
        return rest.to_owned();
    }
    value.to_owned()
}

pub(super) fn path_to_clean_str(path: &Path, is_windows: bool) -> Option<String> {
    let raw = path.to_str()?;
    if is_windows {
        Some(strip_windows_prefix(raw))
    } else {
        Some(raw.to_owned())
    }
}

fn win32_root_end(path: &str) -> usize {
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return 0;
    }
    if is_win_sep(bytes[0]) {
        if len >= 2 && is_win_sep(bytes[1]) {
            let mut i = 2;
            while i < len && !is_win_sep(bytes[i]) {
                i += 1;
            }
            if i == 2 {
                return 1;
            }
            let host_end = i;
            while i < len && is_win_sep(bytes[i]) {
                i += 1;
            }
            if i == host_end || i == len {
                return if host_end < len {
                    host_end + 1
                } else {
                    host_end
                };
            }
            while i < len && !is_win_sep(bytes[i]) {
                i += 1;
            }
            if i < len && is_win_sep(bytes[i]) {
                return i + 1;
            }
            return i;
        }
        return 1;
    }
    if len >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if len >= 3 && is_win_sep(bytes[2]) {
            return 3;
        }
        return 2;
    }
    0
}

fn win32_unc_prefix(path: &str) -> Option<&str> {
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !is_win_sep(bytes[0]) || !is_win_sep(bytes[1]) || is_win_sep(bytes[2]) {
        return None;
    }
    let root_end = win32_root_end(path);
    if root_end <= 2 {
        return None;
    }
    Some(path[..root_end].trim_end_matches(['\\', '/']))
}

pub(super) fn is_absolute_for_platform(value: &str, is_windows: bool) -> bool {
    if !is_windows {
        return value.starts_with('/');
    }
    let cleaned = strip_windows_prefix(value);
    let bytes = cleaned.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && is_win_sep(bytes[2])
    {
        return true;
    }
    bytes.len() >= 3 && is_win_sep(bytes[0]) && is_win_sep(bytes[1]) && !is_win_sep(bytes[2])
}

fn is_win_drive_slash(norm: &str) -> bool {
    let b = norm.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
}

fn normalize_repo_path(value: &str) -> String {
    let cleaned = strip_windows_prefix(value);
    let slashes = cleaned.replace('\\', "/");
    let b = slashes.as_bytes();
    if b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2..].iter().all(|&c| c == b'/')
    {
        return format!("{}:/", b[0] as char);
    }
    if !b.is_empty() && b.iter().all(|&c| c == b'/') {
        return "/".to_owned();
    }
    slashes.trim_end_matches('/').to_owned()
}

pub(super) fn repo_path_key(value: &str) -> String {
    let norm = normalize_repo_path(value);
    if is_win_drive_slash(&norm) || norm.starts_with("//") {
        norm.to_lowercase()
    } else {
        norm
    }
}

pub(super) fn same_repo_path(a: &str, b: &str) -> bool {
    let norm_a = normalize_repo_path(a);
    let norm_b = normalize_repo_path(b);
    if norm_a.is_empty() || norm_b.is_empty() {
        return false;
    }
    let is_win = is_win_drive_slash(&norm_a)
        || is_win_drive_slash(&norm_b)
        || norm_a.starts_with("//")
        || norm_b.starts_with("//");
    if is_win {
        norm_a.to_lowercase() == norm_b.to_lowercase()
    } else {
        norm_a == norm_b
    }
}

pub(super) fn has_clean_absolute_path(value: &str) -> bool {
    if value.is_empty() || value.chars().any(char::is_control) {
        return false;
    }
    let cleaned = strip_windows_prefix(value);
    let norm = cleaned.replace('\\', "/");
    let is_abs = norm.starts_with('/') || is_win_drive_slash(&norm);
    if !is_abs {
        return false;
    }
    !norm.split('/').any(|seg| seg == ".." || seg == ".")
}

pub(super) fn relative_subrepo_location(workspace: &str, repo_root: &str) -> Option<String> {
    if !has_clean_absolute_path(workspace) || !has_clean_absolute_path(repo_root) {
        return None;
    }
    let base_norm = normalize_repo_path(workspace);
    let target_norm = normalize_repo_path(repo_root);
    if base_norm.is_empty() || target_norm.is_empty() {
        return None;
    }
    let ignore_case = is_win_drive_slash(&base_norm)
        || is_win_drive_slash(&target_norm)
        || base_norm.starts_with("//")
        || target_norm.starts_with("//");
    if eq_case(&base_norm, &target_norm, ignore_case) {
        return None;
    }
    let prefix = if base_norm.ends_with('/') {
        base_norm
    } else {
        format!("{base_norm}/")
    };
    let rel = strip_prefix_case(&target_norm, &prefix, ignore_case)?;
    if rel.is_empty()
        || rel.starts_with('/')
        || rel
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    Some(rel.to_owned())
}

pub(super) fn normalize_repository_path(value: &str) -> Option<String> {
    if value.contains('\0') {
        return None;
    }
    let slashed = value.replace('\\', "/");
    let b = slashed.as_bytes();
    if slashed.starts_with('/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return None;
    }
    let segments: Vec<&str> = slashed
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    if segments.is_empty() || segments.contains(&"..") {
        return None;
    }
    Some(segments.join("/"))
}

pub(super) fn relative_key(value: &str, is_windows: bool) -> String {
    if is_windows {
        value.to_lowercase()
    } else {
        value.to_owned()
    }
}

fn trim_trailing_separators(value: &str, is_windows: bool) -> String {
    let root_len = if is_windows {
        win32_root_end(value)
    } else if value.starts_with('/') {
        1
    } else {
        0
    };
    let bytes = value.as_bytes();
    let mut end = bytes.len();
    while end > root_len && (bytes[end - 1] == b'/' || (is_windows && bytes[end - 1] == b'\\')) {
        end -= 1;
    }
    value[..end].to_owned()
}

fn normalize_path(path: &str, windows: bool) -> String {
    let prefix_len = if windows {
        win32_root_end(path)
    } else {
        usize::from(path.starts_with('/'))
    };
    let (raw_root, rest) = path.split_at(prefix_len);
    let mut root = if windows {
        raw_root.replace('/', "\\")
    } else {
        raw_root.to_owned()
    };
    let separator = if windows { '\\' } else { '/' };
    if windows && let Some(unc) = root.strip_prefix(r"\\") {
        let mut parts = unc.split('\\').filter(|s| !s.is_empty());
        if let (Some(host), Some(share)) = (parts.next(), parts.next()) {
            root = format!(r"\\{host}\{share}\");
        }
    }
    let absolute = root.ends_with(separator);
    let mut segments = Vec::new();
    for part in rest.split(|c| c == '/' || (windows && c == '\\')) {
        match part {
            "" | "." => {}
            ".." if segments.last().is_some_and(|last| *last != "..") => {
                segments.pop();
            }
            ".." if absolute => {}
            _ => segments.push(part),
        }
    }
    if root.is_empty() && segments.is_empty() {
        return ".".to_owned();
    }
    root.push_str(&segments.join(if windows { "\\" } else { "/" }));
    root
}

pub(super) fn path_key(value: &str, is_windows: bool) -> String {
    if is_windows {
        let stripped = strip_windows_prefix(value);
        let normalized = normalize_path(&stripped, true);
        trim_trailing_separators(&normalized, true).to_lowercase()
    } else {
        let normalized = normalize_path(value, false);
        trim_trailing_separators(&normalized, false)
    }
}

pub(super) fn join_path(base: &str, name: &str, is_windows: bool) -> String {
    if base.is_empty() {
        return name.to_owned();
    }
    if is_windows {
        if base.ends_with('\\') || base.ends_with('/') || base.ends_with(':') {
            format!("{base}{name}")
        } else {
            format!(r"{base}\{name}")
        }
    } else if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

pub(super) fn join_relative_segments(
    base: &str,
    relative: &str,
    is_windows: bool,
) -> Option<String> {
    if relative.is_empty() || relative.contains('\0') {
        return None;
    }
    if relative.starts_with('/') || (is_windows && relative.starts_with('\\')) {
        return None;
    }
    let mut out = base.to_owned();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        if is_windows && (segment.contains('\\') || segment.contains(':')) {
            return None;
        }
        out = join_path(&out, segment, is_windows);
    }
    Some(out)
}

pub(super) fn dirname_for_platform(path: &str, is_windows: bool) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    if !is_windows {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return "/".to_owned();
        }
        let Some(pos) = trimmed.rfind('/') else {
            return ".".to_owned();
        };
        if pos == 0 {
            return "/".to_owned();
        }
        let parent = trimmed[..pos].trim_end_matches('/');
        return if parent.is_empty() {
            "/".to_owned()
        } else {
            parent.to_owned()
        };
    }

    let root_end = win32_root_end(path);
    let root = &path[..root_end];
    let tail = path[root_end..].trim_end_matches(['\\', '/']);
    if tail.is_empty() {
        return if root_end > 0 {
            root.to_owned()
        } else {
            ".".to_owned()
        };
    }
    let Some(pos) = tail.rfind(['\\', '/']) else {
        return if root_end > 0 {
            root.to_owned()
        } else {
            ".".to_owned()
        };
    };
    let prefix = tail[..pos].trim_end_matches(['\\', '/']);
    if prefix.is_empty() {
        if root_end > 0 {
            root.to_owned()
        } else {
            ".".to_owned()
        }
    } else {
        format!("{root}{prefix}")
    }
}

pub(super) fn resolve_path(base: &str, target: &str, is_windows: bool) -> String {
    if !is_windows {
        if target.starts_with('/') {
            return normalize_path(target, false);
        }
        let combined = if target.is_empty() {
            base.to_owned()
        } else if base.is_empty() {
            target.to_owned()
        } else {
            join_path(base, target, false)
        };
        if combined.starts_with('/') {
            return normalize_path(&combined, false);
        }
        if let Ok(cwd) = std::env::current_dir()
            && let Some(cwd_str) = cwd.to_str()
            && !cwd_str.is_empty()
        {
            return normalize_path(&join_path(cwd_str, &combined, false), false);
        }
        return normalize_path(&combined, false);
    }

    if !target.is_empty() {
        if is_absolute_for_platform(target, true) {
            return normalize_path(&strip_windows_prefix(target), true);
        }
        let t_bytes = target.as_bytes();
        if is_win_sep(t_bytes[0]) {
            let base_bytes = base.as_bytes();
            if base_bytes.len() >= 2 && base_bytes[0].is_ascii_alphabetic() && base_bytes[1] == b':'
            {
                return normalize_path(&format!("{}{target}", &base[..2]), true);
            }
            if let Some(unc) = win32_unc_prefix(base) {
                return normalize_path(&format!("{unc}{target}"), true);
            }
            return normalize_path(target, true);
        }
        if t_bytes.len() >= 2 && t_bytes[0].is_ascii_alphabetic() && t_bytes[1] == b':' {
            let base_bytes = base.as_bytes();
            if base_bytes.len() >= 2
                && base_bytes[0].eq_ignore_ascii_case(&t_bytes[0])
                && base_bytes[1] == b':'
            {
                let tail = &target[2..];
                let combined = if tail.is_empty() {
                    base.to_owned()
                } else {
                    join_path(base, tail, true)
                };
                return normalize_path(&combined, true);
            }
            return normalize_path(target, true);
        }
    }

    let combined = if target.is_empty() {
        base.to_owned()
    } else if base.is_empty() {
        target.to_owned()
    } else {
        join_path(base, target, true)
    };
    if is_absolute_for_platform(&combined, true)
        || combined.as_bytes().first().is_some_and(|&b| is_win_sep(b))
    {
        return normalize_path(&strip_windows_prefix(&combined), true);
    }
    if let Ok(cwd) = std::env::current_dir()
        && let Some(cwd_str) = cwd.to_str()
        && !cwd_str.is_empty()
    {
        return normalize_path(&join_path(cwd_str, &combined, true), true);
    }
    normalize_path(&combined, true)
}

pub(super) fn resolve_git_path(base_dir: &str, raw_path: &str, is_windows: bool) -> String {
    let cleaned_raw = raw_path.strip_prefix('\u{FEFF}').unwrap_or(raw_path).trim();
    let cleaned = if is_windows {
        let bytes = cleaned_raw.as_bytes();
        if bytes.len() >= 2
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && (bytes.len() == 2 || bytes[2] == b'/')
        {
            let drive = (bytes[1] as char).to_ascii_uppercase();
            let rest = if bytes.len() > 2 {
                &cleaned_raw[3..]
            } else {
                ""
            };
            format!("{drive}:/{rest}")
        } else {
            cleaned_raw.to_owned()
        }
    } else {
        cleaned_raw.to_owned()
    };
    resolve_path(base_dir, &cleaned, is_windows)
}

pub(super) fn is_inside(value: &str, root: &str, is_windows: bool) -> bool {
    if !is_absolute_for_platform(value, is_windows) || !is_absolute_for_platform(root, is_windows) {
        return false;
    }
    let key = path_key(&resolve_path(value, "", is_windows), is_windows);
    let base = path_key(root, is_windows);
    key != base && within_key(&base, &key, is_windows)
}

fn within_key(outer_key: &str, inner_key: &str, windows: bool) -> bool {
    if inner_key == outer_key {
        return true;
    }
    let sep = if windows { '\\' } else { '/' };
    if outer_key.ends_with(sep) {
        inner_key.starts_with(outer_key)
    } else {
        inner_key.len() > outer_key.len()
            && inner_key.starts_with(outer_key)
            && inner_key.as_bytes()[outer_key.len()] == sep as u8
    }
}

pub(super) fn canonicalize_clean(value: &str, is_windows: bool) -> Option<String> {
    if !is_absolute_for_platform(value, is_windows) {
        return None;
    }
    let resolved = normalize_path(&strip_windows_prefix(value), is_windows);
    let real = fs::canonicalize(&resolved).ok()?;
    let real_str = real.to_str()?;
    let stripped = if is_windows {
        strip_windows_prefix(real_str)
    } else {
        real_str.to_owned()
    };
    Some(trim_trailing_separators(&stripped, is_windows))
}

pub(super) fn relative_path_between(base: &str, target: &str, is_windows: bool) -> Option<String> {
    if !is_inside(target, base, is_windows) {
        return None;
    }
    let base_norm = normalize_repo_path(&resolve_path(base, "", is_windows));
    let target_norm = normalize_repo_path(&resolve_path(target, "", is_windows));
    let prefix = if base_norm.ends_with('/') {
        base_norm
    } else {
        format!("{base_norm}/")
    };
    let rel = strip_prefix_case(&target_norm, &prefix, is_windows)?;
    normalize_repository_path(rel)
}

pub(super) fn folder_name(value: &str, is_windows: bool) -> String {
    let trimmed = trim_trailing_separators(&strip_windows_prefix(value), is_windows);
    let norm = trimmed.replace('\\', "/");
    let tail = norm.rsplit('/').next().unwrap_or("");
    if tail.is_empty() || (is_windows && tail.ends_with(':')) {
        trimmed
    } else {
        tail.to_owned()
    }
}

pub(super) fn is_existing_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

pub(super) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

pub(super) fn cmp_utf16(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let min_len = ab.len().min(bb.len());
    let mut i = 0usize;
    while i < min_len && ab[i] == bb[i] {
        i += 1;
    }
    if i == min_len {
        return ab.len().cmp(&bb.len());
    }
    if ab[i] < 0x80 && bb[i] < 0x80 {
        return ab[i].cmp(&bb[i]);
    }
    while i > 0 && (ab[i] & 0xc0) == 0x80 {
        i -= 1;
    }
    a[i..].encode_utf16().cmp(b[i..].encode_utf16())
}

fn eq_case(a: &str, b: &str, ignore_case: bool) -> bool {
    if !ignore_case {
        a == b
    } else if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

fn strip_prefix_case<'a>(path: &'a str, prefix: &str, ignore_case: bool) -> Option<&'a str> {
    if !ignore_case {
        return path.strip_prefix(prefix);
    }
    let mut chars = path.char_indices().peekable();
    for pch in prefix.chars() {
        let (_, ch) = chars.next()?;
        if !pch.to_lowercase().eq(ch.to_lowercase()) {
            return None;
        }
    }
    Some(match chars.peek() {
        Some(&(idx, _)) => &path[idx..],
        None => "",
    })
}
