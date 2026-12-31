//! Platform-aware path normalization, containment, and Git ref validation helpers
//! for the native desktop `worktrees` service.

use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

pub(super) const HOST_IS_WINDOWS: bool = cfg!(windows);
pub(super) const MAX_BRANCH_LENGTH: usize = 100;
pub(super) const MAX_BASE_REF_LENGTH: usize = 250;
const MAX_SLUG_LENGTH: usize = 40;
const MAX_FOLDER_PREFIX: usize = 24;
const MAX_PROJECT_PREFIX: usize = 24;
pub(super) const DEFAULT_BRANCH_TEMPLATE: &str = "kettu/{slug}";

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

/// True when `path` is a symlink or a Windows directory junction.
pub(super) fn is_symlink_or_junction(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            FindClose, FindFirstFileW, WIN32_FIND_DATAW,
        };
        const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
        const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
            return false;
        }
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        while wide.len() > 1
            && (wide.last() == Some(&(b'\\' as u16)) || wide.last() == Some(&(b'/' as u16)))
        {
            if wide.len() == 3 && wide[1] == b':' as u16 {
                break;
            }
            wide.pop();
        }
        wide.push(0);
        let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut data) };
        if handle == INVALID_HANDLE_VALUE {
            return true;
        }
        unsafe {
            FindClose(handle);
        }
        matches!(
            data.dwReserved0,
            IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK
        )
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Removes a symlink or Windows directory junction without affecting its target.
pub(super) fn unlink_link_entry(path: &Path, meta: &fs::Metadata) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        if (meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return fs::remove_dir(path);
        }
        fs::remove_file(path)
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        fs::remove_file(path)
    }
}

pub(super) fn cmp_utf16(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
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

/// Matches `branchProblem` in `src/shared/branch-name.ts`.
pub(super) fn branch_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("empty");
    }
    if name.starts_with('-') {
        return Some("dash");
    }
    if name == "@" || name == "HEAD" {
        return Some("reserved");
    }
    if name.bytes().any(|b| {
        b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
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
    if utf16_len(name) > MAX_BRANCH_LENGTH {
        return Some("tooLong");
    }
    None
}

/// `name-suffix`, trimming the end of `name` when adding `-{suffix}` would exceed `MAX_BRANCH_LENGTH`.
pub(super) fn name_with_suffix(name: &str, suffix: &str) -> String {
    let max_kept = MAX_BRANCH_LENGTH.saturating_sub(utf16_len(suffix) + 1);
    let mut kept_end = 0usize;
    let mut u16_count = 0usize;
    for (idx, ch) in name.char_indices() {
        let width = ch.len_utf16();
        if u16_count + width > max_kept {
            break;
        }
        u16_count += width;
        kept_end = idx + ch.len_utf8();
    }
    let kept = name[..kept_end].trim_end_matches(['-', '.', '/']);
    format!("{kept}-{suffix}")
}

/// First 8 lowercase hex characters of SHA-256 of `value`.
pub(super) fn sha256_hex_prefix8(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

fn sanitize_folder_prefix(value: &str, max_len: usize, is_windows: bool) -> String {
    let mut collapsed = String::with_capacity(value.len());
    let mut prev_dash = false;
    for ch in value.chars() {
        let safe =
            ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || (!is_windows && ch == '.');
        if safe {
            if ch == '-' {
                if !prev_dash {
                    collapsed.push('-');
                    prev_dash = true;
                }
            } else {
                collapsed.push(ch);
                prev_dash = false;
            }
        } else if !prev_dash {
            collapsed.push('-');
            prev_dash = true;
        }
    }
    let trimmed = collapsed.trim_matches(['.', '-']);
    let cut = &trimmed[..trimmed.len().min(max_len)];
    cut.trim_matches(['.', '-']).to_owned()
}

/// Matches `folderNameFor` in `src/agent-host/worktrees/names.ts`.
pub(super) fn folder_name_for(branch: &str, is_windows: bool) -> String {
    let hash = sha256_hex_prefix8(branch);
    let prefix = sanitize_folder_prefix(branch, MAX_FOLDER_PREFIX, is_windows);
    if prefix.is_empty() {
        hash
    } else {
        format!("{prefix}-{hash}")
    }
}

/// Matches `taskFolderNameFor` in `src/agent-host/worktrees/task-folder.ts`.
pub(super) fn task_folder_name_for(project_name: &str, branch: &str, is_windows: bool) -> String {
    let branch_part = folder_name_for(branch, is_windows);
    let project_part = sanitize_folder_prefix(project_name, MAX_PROJECT_PREFIX, is_windows);
    if project_part.is_empty() {
        branch_part
    } else {
        format!("{project_part}-{branch_part}")
    }
}

/// Case-insensitive ref folding on Windows and macOS.
pub(super) fn fold_ref(value: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        value.to_lowercase()
    } else {
        value.to_owned()
    }
}

pub(super) fn is_node_absolute(value: &str, is_windows: bool) -> bool {
    if !is_windows {
        return value.starts_with('/');
    }
    if value
        .as_bytes()
        .first()
        .is_some_and(|&b| b == b'/' || b == b'\\')
    {
        return true;
    }
    is_absolute_for_platform(value, true)
}

/// Splits a normalized path into `(root_prefix, segments)` matching Node's `path.parse().root`.
pub(super) fn split_root_and_segments(value: &str, is_windows: bool) -> (&str, Vec<&str>) {
    let root_len = if !is_windows {
        usize::from(value.starts_with('/'))
    } else {
        let bytes = value.as_bytes();
        let len = bytes.len();
        let is_sep = |b: u8| b == b'\\' || b == b'/';
        if len >= 2 && is_sep(bytes[0]) && is_sep(bytes[1]) {
            let mut i = 2;
            while i < len && !is_sep(bytes[i]) {
                i += 1;
            }
            if i == 2 {
                1
            } else {
                let host_end = i;
                while i < len && is_sep(bytes[i]) {
                    i += 1;
                }
                if i == host_end || i == len {
                    if host_end < len {
                        host_end + 1
                    } else {
                        host_end
                    }
                } else {
                    while i < len && !is_sep(bytes[i]) {
                        i += 1;
                    }
                    if i < len && is_sep(bytes[i]) {
                        i + 1
                    } else {
                        i
                    }
                }
            }
        } else if len >= 1 && is_sep(bytes[0]) {
            1
        } else if len >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            if len >= 3 && is_sep(bytes[2]) { 3 } else { 2 }
        } else {
            0
        }
    };
    let (root, rest) = value.split_at(root_len);
    let segments = rest
        .split(|c| c == '/' || (is_windows && c == '\\'))
        .filter(|seg| !seg.is_empty())
        .collect();
    (root, segments)
}

pub(super) fn resolve_relative(base: &str, rel: &str, is_windows: bool) -> String {
    if rel.is_empty() {
        return resolve_path(base, is_windows);
    }
    if is_absolute_for_platform(rel, is_windows) {
        return resolve_path(rel, is_windows);
    }
    resolve_path(&join_path(base, rel, is_windows), is_windows)
}

/// Matches Node's `path.win32.relative(from, to)` / `path.posix.relative(from, to)`.
pub(super) fn relative_path(from: &str, to: &str, is_windows: bool) -> String {
    let from_norm = resolve_path(from, is_windows);
    let to_norm = resolve_path(to, is_windows);
    if same_path(&from_norm, &to_norm, is_windows) {
        return String::new();
    }
    let (from_root, from_segs) = split_root_and_segments(&from_norm, is_windows);
    let (to_root, to_segs) = split_root_and_segments(&to_norm, is_windows);
    let roots_match = if is_windows {
        from_root.to_lowercase() == to_root.to_lowercase()
    } else {
        from_root == to_root
    };
    if !roots_match {
        return to_norm;
    }
    let mut common = 0usize;
    let min_len = from_segs.len().min(to_segs.len());
    while common < min_len {
        let eq = if is_windows {
            from_segs[common].to_lowercase() == to_segs[common].to_lowercase()
        } else {
            from_segs[common] == to_segs[common]
        };
        if !eq {
            break;
        }
        common += 1;
    }
    let sep = if is_windows { "\\" } else { "/" };
    let mut parts: Vec<&str> =
        Vec::with_capacity((from_segs.len() - common) + (to_segs.len() - common));
    parts.resize(from_segs.len() - common, "..");
    parts.extend_from_slice(&to_segs[common..]);
    parts.join(sep)
}

/// Leading ASCII words of `text` as a branch slug, skipping path-like tokens.
pub(super) fn slug_of(text: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for raw in text.split_whitespace() {
        let trimmed = raw.trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\''
                    | '`'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | ','
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '.'
            )
        });
        if trimmed.is_empty() || is_path_like_token(trimmed) {
            continue;
        }
        for part in trimmed
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
        {
            if !part.is_empty() {
                words.push(part.to_owned());
            }
        }
    }
    let mut slug = String::new();
    for word in words {
        if slug.is_empty() {
            slug = word.chars().take(MAX_SLUG_LENGTH).collect();
            continue;
        }
        if slug.len() + 1 + word.len() > MAX_SLUG_LENGTH {
            break;
        }
        slug.push('-');
        slug.push_str(&word);
    }
    slug
}

fn is_path_like_token(token: &str) -> bool {
    if token.contains('\\')
        || token.starts_with('/')
        || token.ends_with('/')
        || token.starts_with("~/")
        || token.starts_with("./")
        || token.starts_with("../")
        || token.contains("://")
        || is_windows_drive_abs(token)
    {
        return true;
    }
    let slash_count = token.bytes().filter(|&b| b == b'/').count();
    if slash_count >= 2 {
        return true;
    }
    if slash_count == 1
        && let Some((_, after)) = token.split_once('/')
        && let Some((_, ext)) = after.rsplit_once('.')
        && !ext.is_empty()
        && ext.len() <= 10
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return true;
    }
    false
}

/// Fills `{slug}`, `{type}`, and `{issue}` in `template`, returning `None` on unknown placeholders.
pub(super) fn fill_branch_template(
    template: &str,
    slug: &str,
    branch_type: Option<&str>,
    issue: Option<&str>,
) -> Option<String> {
    let raw = if template.trim().is_empty() {
        DEFAULT_BRANCH_TEMPLATE
    } else {
        template.trim()
    };
    let mut scan = raw;
    while let Some(open) = scan.find('{') {
        let rest = &scan[open + 1..];
        let close = rest.find('}')?;
        let key = &rest[..close];
        if !matches!(key, "slug" | "type" | "issue") {
            return None;
        }
        scan = &rest[close + 1..];
    }
    let clean_issue = issue.map(str::trim).unwrap_or("");
    let clean_type = branch_type
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("feat");
    let mut out = raw.to_owned();
    if clean_issue.is_empty() {
        out = out
            .replace("{issue}-", "")
            .replace("-{issue}", "")
            .replace("{issue}", "");
    } else {
        out = out.replace("{issue}", clean_issue);
    }
    out = out.replace("{slug}", slug).replace("{type}", clean_type);
    Some(out)
}
