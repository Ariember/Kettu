//! Platform path rules shared by repository discovery and project file lists.
use std::fs;

/// Config and usage readers check metadata on the open handle. A FIFO in a scanned
/// directory must not park a worker indefinitely before that check can run.
pub(crate) fn open_nonblocking_readonly(path: &std::path::Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

fn is_win_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

/// Strips Windows extended-length prefixes (`\\?\` and `\\?\UNC\`) returned by `canonicalize`.
pub(crate) fn strip_windows_prefix(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 8 && &bytes[..4] == b"\\\\?\\" && bytes[4..8].eq_ignore_ascii_case(b"UNC\\") {
        return format!("\\\\{}", &value[8..]);
    }
    if let Some(rest) = value.strip_prefix("\\\\?\\") {
        return rest.to_string();
    }
    value.to_string()
}

/// Returns the byte length of the root prefix of a Windows path, matching `path.win32.parse().root`.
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

/// Matches `isAbsolutePath` in `src/agent-host/paths.ts` (drive or UNC path on Windows).
pub(crate) fn is_absolute_for_platform(value: &str, is_windows: bool) -> bool {
    if !is_windows {
        return value.starts_with('/');
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && is_win_sep(bytes[2])
    {
        return true;
    }
    bytes.len() >= 3 && is_win_sep(bytes[0]) && is_win_sep(bytes[1]) && !is_win_sep(bytes[2])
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
    value[..end].to_string()
}

pub(crate) fn join_path(base: &str, name: &str, is_windows: bool) -> String {
    if base.is_empty() {
        return name.to_string();
    }
    if is_windows {
        if base.ends_with('\\') || base.ends_with('/') || base.ends_with(':') {
            format!("{base}{name}")
        } else {
            format!("{base}\\{name}")
        }
    } else if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

/// Validates and joins a `/`-separated relative path onto `base` without allowing traversal.
pub(crate) fn join_relative_segments(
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
    let mut out = base.to_string();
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

/// Matches Node.js `path.win32.dirname` and `path.posix.dirname`.
pub(crate) fn dirname_for_platform(path: &str, is_windows: bool) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    if !is_windows {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return "/".to_string();
        }
        let Some(pos) = trimmed.rfind('/') else {
            return ".".to_string();
        };
        if pos == 0 {
            return "/".to_string();
        }
        let parent = trimmed[..pos].trim_end_matches('/');
        return if parent.is_empty() {
            "/".to_string()
        } else {
            parent.to_string()
        };
    }

    let root_end = win32_root_end(path);
    let root = &path[..root_end];
    let tail = path[root_end..].trim_end_matches(['\\', '/']);
    if tail.is_empty() {
        return if root_end > 0 {
            root.to_string()
        } else {
            ".".to_string()
        };
    }
    let Some(pos) = tail.rfind(['\\', '/']) else {
        return if root_end > 0 {
            root.to_string()
        } else {
            ".".to_string()
        };
    };
    let prefix = tail[..pos].trim_end_matches(['\\', '/']);
    if prefix.is_empty() {
        if root_end > 0 {
            root.to_string()
        } else {
            ".".to_string()
        }
    } else {
        format!("{root}{prefix}")
    }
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
        raw_root.to_string()
    };
    let separator = if windows { '\\' } else { '/' };
    if windows && let Some(unc) = root.strip_prefix("\\\\") {
        let mut parts = unc.split('\\').filter(|s| !s.is_empty());
        if let (Some(host), Some(share)) = (parts.next(), parts.next()) {
            root = format!("\\\\{host}\\{share}\\");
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
        return ".".to_string();
    }
    root.push_str(&segments.join(if windows { "\\" } else { "/" }));
    root
}

fn normalize_posix(path: &str) -> String {
    normalize_path(path, false)
}

fn normalize_win32(path: &str) -> String {
    normalize_path(path, true)
}

/// Matches Node.js `path.win32.resolve(base, target)` / `path.posix.resolve(base, target)`.
pub(crate) fn resolve_path(base: &str, target: &str, is_windows: bool) -> String {
    if !is_windows {
        if target.starts_with('/') {
            return normalize_posix(target);
        }
        let combined = if target.is_empty() {
            base.to_string()
        } else if base.is_empty() {
            target.to_string()
        } else {
            join_path(base, target, false)
        };
        if combined.starts_with('/') {
            return normalize_posix(&combined);
        }
        if let Ok(cwd) = std::env::current_dir() {
            let cwd_str = cwd.to_string_lossy();
            if !cwd_str.is_empty() {
                return normalize_posix(&join_path(&cwd_str, &combined, false));
            }
        }
        return normalize_posix(&combined);
    }

    if !target.is_empty() {
        if is_absolute_for_platform(target, true) {
            return normalize_win32(target);
        }
        let t_bytes = target.as_bytes();
        if is_win_sep(t_bytes[0]) {
            let base_bytes = base.as_bytes();
            if base_bytes.len() >= 2 && base_bytes[0].is_ascii_alphabetic() && base_bytes[1] == b':'
            {
                return normalize_win32(&format!("{}{target}", &base[..2]));
            }
            if let Some(unc) = win32_unc_prefix(base) {
                return normalize_win32(&format!("{unc}{target}"));
            }
            return normalize_win32(target);
        }
        if t_bytes.len() >= 2 && t_bytes[0].is_ascii_alphabetic() && t_bytes[1] == b':' {
            let base_bytes = base.as_bytes();
            if base_bytes.len() >= 2
                && base_bytes[0].eq_ignore_ascii_case(&t_bytes[0])
                && base_bytes[1] == b':'
            {
                let tail = &target[2..];
                let combined = if tail.is_empty() {
                    base.to_string()
                } else {
                    join_path(base, tail, true)
                };
                return normalize_win32(&combined);
            }
            return normalize_win32(target);
        }
    }

    let combined = if target.is_empty() {
        base.to_string()
    } else if base.is_empty() {
        target.to_string()
    } else {
        join_path(base, target, true)
    };
    if is_absolute_for_platform(&combined, true)
        || combined.as_bytes().first().is_some_and(|&b| is_win_sep(b))
    {
        return normalize_win32(&combined);
    }
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_str = cwd.to_string_lossy();
        if !cwd_str.is_empty() {
            return normalize_win32(&join_path(&cwd_str, &combined, true));
        }
    }
    normalize_win32(&combined)
}

/// Resolves a Git-reported path (`.git` `gitdir:` or `commondir`) against `base_dir`,
/// including Windows MSYS `/c/...` syntax and UTF-8 BOM stripping.
pub(crate) fn resolve_git_path(base_dir: &str, raw_path: &str, is_windows: bool) -> String {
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
            cleaned_raw.to_string()
        }
    } else {
        cleaned_raw.to_string()
    };
    resolve_path(base_dir, &cleaned, is_windows)
}

pub(crate) fn path_key(value: &str, is_windows: bool) -> String {
    if is_windows {
        let stripped = strip_windows_prefix(value);
        let normalized = normalize_win32(&stripped);
        trim_trailing_separators(&normalized, true).to_lowercase()
    } else {
        let normalized = normalize_posix(value);
        trim_trailing_separators(&normalized, false)
    }
}

/// Matches `isInside` in `src/agent-host/paths.ts` (strictly inside `root`).
pub(crate) fn is_inside(value: &str, root: &str, is_windows: bool) -> bool {
    if !is_absolute_for_platform(value, is_windows) {
        return false;
    }
    let key = path_key(&resolve_path(value, "", is_windows), is_windows);
    let base = path_key(root, is_windows);
    key != base && within_key(&base, &key, is_windows)
}

/// Resolves an absolute path to its canonical realpath without Windows `\\?\` prefix.
pub(crate) fn canonicalize_path(value: &str, is_windows: bool) -> Option<String> {
    if !is_absolute_for_platform(value, is_windows) {
        return None;
    }
    let resolved = normalize_path(value, is_windows);
    let real = fs::canonicalize(&resolved).ok()?;
    let real_str = real.to_string_lossy().into_owned();
    let stripped = if is_windows {
        strip_windows_prefix(&real_str)
    } else {
        real_str
    };
    Some(trim_trailing_separators(&stripped, is_windows))
}

pub(crate) fn within_key(outer_key: &str, inner_key: &str, windows: bool) -> bool {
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
