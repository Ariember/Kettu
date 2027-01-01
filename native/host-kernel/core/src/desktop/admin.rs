//! Native desktop admin service core: harnesses detection, project & artifact consents,
//! controlled storage scan/cleanup, archived session statistics, and the Settings archived
//! session library.
//!
//! Mirrors `native/desktop/preview/live-admin.ts`, `live-admin-storage.ts`,
//! `live-admin-archives.ts`, and `src/host-services/storage-cleanup.ts` without starting
//! Node.js. All filesystem access verifies symlink/reparse safety and profile containment,
//! and all destructive or permission-changing actions enforce two-step confirmation with
//! revision checks and live disk re-verification.

pub mod archives;
pub mod consents;
pub mod harnesses;
pub mod storage;

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub(crate) const HOST_IS_WINDOWS: bool = cfg!(windows);
pub(crate) const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;
pub(crate) const MAX_HARNESSES: usize = 100;
pub(crate) const MAX_CONSENTS: usize = 200;
pub(crate) const MAX_STORAGE_PROJECTS: usize = 20;
pub(crate) const MAX_NAME_CHARS: usize = 80;
pub(crate) const MAX_TITLE_CHARS: usize = 120;
pub(crate) const MAX_LABEL_CHARS: usize = 80;
pub(crate) const MAX_AGENT_CHARS: usize = 80;
pub(crate) const MAX_HANDLE_CHARS: usize = 32;
pub(crate) const MAX_ENTRY_ID_CHARS: usize = 200;
pub(crate) const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;

pub(crate) const INVALID: &str = "invalid_request";
pub(crate) const UNEXPECTED: &str = "unexpected_field";
pub(crate) const RESTRICTED: &str = "operation_restricted";
pub(crate) const FAILED: &str = "request_failed";
pub(crate) const CONFLICT: &str = "conflict";
pub(crate) const NOT_FOUND: &str = "not_found";

pub type ResultOf<T> = Result<T, &'static str>;

/// Per-broker stateful admin controller holding isolated revisions and server-issued
/// handles for project consents, artifact consents, storage scans, and the archived
/// session library.
#[derive(Default)]
pub struct Admin {
    pub consents: consents::ConsentState,
    pub storage: storage::StorageState,
    pub archives: archives::ArchivedLibrary,
}

impl Admin {
    pub fn new() -> Self {
        Self::default()
    }
}

pub(crate) fn sensitive_marker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-|\b(?:bearer|basic)\s+[a-z0-9._~+/=-]{8,}|(?:api[_-]?key|access[_-]?token|secret|password)\s*[:=]",
        )
        .expect("valid sensitive marker regex")
    })
}

pub(crate) fn archive_sensitive_marker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-|\b(?:bearer|basic)\s+[a-z0-9._~+/=-]{8,}|\bsk-[\w-]{12,}|(?:api[_-]?key|access[_-]?token|secret|password)\s*[:=]|://\S+@",
        )
        .expect("valid archive sensitive marker regex")
    })
}

pub(crate) fn has_control_char(value: &str) -> bool {
    value.chars().any(char::is_control)
}

pub(crate) fn has_sensitive_marker(value: &str) -> bool {
    sensitive_marker_re().is_match(value)
}

pub(crate) fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> ResultOf<()> {
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(UNEXPECTED);
    }
    Ok(())
}

pub(crate) fn require_confirmed(obj: &Map<String, Value>) -> ResultOf<()> {
    match obj.get("confirmed") {
        Some(Value::Bool(true)) => Ok(()),
        _ => Err(INVALID),
    }
}

pub(crate) fn json_safe_nonneg_u64(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return (n <= MAX_SAFE_INT).then_some(n);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INT as f64 {
            return Some(f as u64);
        }
    }
    None
}

pub(crate) fn parse_expected_revision(obj: &Map<String, Value>) -> ResultOf<u64> {
    let rev = obj
        .get("expectedRevision")
        .and_then(json_safe_nonneg_u64)
        .ok_or(INVALID)?;
    if rev < 1 {
        return Err(INVALID);
    }
    Ok(rev)
}

pub(crate) fn parse_expected_nonneg_u64(obj: &Map<String, Value>, key: &str) -> ResultOf<u64> {
    obj.get(key).and_then(json_safe_nonneg_u64).ok_or(INVALID)
}

pub(crate) fn is_valid_project_handle(value: &str) -> bool {
    value.len() == 19
        && value.len() <= MAX_HANDLE_CHARS
        && value.starts_with("pc_")
        && value[3..]
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_valid_artifact_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("art_") else {
        return false;
    };
    rest.len() == 26
        && rest.bytes().all(|b| {
            matches!(
                b,
                b'0'..=b'9' | b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z'
            )
        })
}

pub(crate) fn parse_entry_id(value: &str) -> Option<&str> {
    let utf16_len: usize = value.chars().map(char::len_utf16).sum();
    if utf16_len <= MAX_ENTRY_ID_CHARS && !value.trim().is_empty() && !has_control_char(value) {
        Some(value)
    } else {
        None
    }
}

pub(crate) fn project_handle_of(folder: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(folder.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(19);
    hex.push_str("pc_");
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub(crate) fn sha256_hex(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub(crate) fn random_uuid_v4() -> ResultOf<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| FAILED)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    ))
}

pub(crate) fn truncate_utf16(value: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in value.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

pub(crate) fn sanitize_text(raw: Option<&Value>, max_chars: usize, fallback: &str) -> String {
    let Some(s) = raw.and_then(Value::as_str) else {
        return fallback.to_owned();
    };
    sanitize_str(s, max_chars, fallback)
}

pub(crate) fn sanitize_str(raw: &str, max_chars: usize, fallback: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() || has_sensitive_marker(&cleaned) {
        return fallback.to_owned();
    }
    truncate_utf16(&cleaned, max_chars)
}

pub(crate) fn sanitize_optional_text(
    raw: Option<&Value>,
    max_chars: usize,
) -> ResultOf<Option<String>> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let replaced: String = s
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            let cleaned = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
            if cleaned.is_empty() || has_sensitive_marker(&cleaned) {
                return Ok(None);
            }
            Ok(Some(truncate_utf16(&cleaned, max_chars)))
        }
        _ => Err(FAILED),
    }
}

/// Projects a filesystem path to at most its last two safe path segments (never full home/root path).
pub(crate) fn safe_folder_hint(raw_path: Option<&str>, fallback: &str) -> String {
    let Some(raw) = raw_path else {
        return fallback.to_owned();
    };
    let parts: Vec<String> = raw
        .split(['/', '\\'])
        .map(|part| {
            let no_ctrl: String = part.chars().filter(|c| !c.is_control()).collect();
            no_ctrl.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .filter(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !(part.len() == 2
                    && part.as_bytes()[0].is_ascii_alphabetic()
                    && part.as_bytes()[1] == b':')
        })
        .collect();
    if parts.is_empty() {
        return fallback.to_owned();
    }
    let start = parts.len().saturating_sub(2);
    let tail = parts[start..].join("/");
    if has_sensitive_marker(&tail) {
        return fallback.to_owned();
    }
    let units: usize = tail.chars().map(char::len_utf16).sum();
    if units <= MAX_LABEL_CHARS {
        return tail;
    }
    // Keep the trailing MAX_LABEL_CHARS UTF-16 units, matching JS `tail.slice(tail.length - MAX)`.
    let mut kept = Vec::new();
    let mut used = 0usize;
    for ch in tail.chars().rev() {
        let len = ch.len_utf16();
        if used + len > MAX_LABEL_CHARS {
            break;
        }
        kept.push(ch);
        used += len;
    }
    kept.into_iter().rev().collect()
}

pub(crate) fn folder_name(raw_path: &str, is_windows: bool) -> String {
    let trimmed = if is_windows {
        raw_path.trim_end_matches(['\\', '/'])
    } else {
        raw_path.trim_end_matches('/')
    };
    if trimmed.is_empty() {
        return raw_path.to_owned();
    }
    let base = if is_windows {
        trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed)
    } else {
        trimmed.rsplit('/').next().unwrap_or(trimmed)
    };
    if base.is_empty() {
        raw_path.to_owned()
    } else {
        base.to_owned()
    }
}

pub(crate) fn path_key(raw: &str, is_windows: bool) -> String {
    if is_windows {
        let normalized = raw.replace('/', "\\");
        let trimmed = normalized.trim_end_matches('\\');
        if trimmed.is_empty() {
            return normalized.to_lowercase();
        }
        if trimmed.len() == 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
        {
            return format!("{}\\", trimmed.to_lowercase());
        }
        trimmed.to_lowercase()
    } else {
        let trimmed = raw.trim_end_matches('/');
        if trimmed.is_empty() {
            "/".to_owned()
        } else {
            trimmed.to_owned()
        }
    }
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(crate) fn validate_profile_root(profile: &Path) -> ResultOf<bool> {
    let raw = profile.as_os_str();
    if raw.is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err(RESTRICTED);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(RESTRICTED),
    }
}

pub(crate) fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> ResultOf<Option<(PathBuf, fs::Metadata)>> {
    if segments.is_empty() {
        return Err(RESTRICTED);
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty()
            || *seg == "."
            || *seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
        {
            return Err(RESTRICTED);
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(RESTRICTED);
                }
                if !is_last && !meta.is_dir() {
                    return Err(RESTRICTED);
                }
                if is_last {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(FAILED),
        }
    }
    Ok(None)
}

pub(crate) fn read_safe_file_bytes(
    profile: &Path,
    segments: &[&str],
    limit: usize,
) -> ResultOf<Option<Vec<u8>>> {
    if !validate_profile_root(profile)? {
        return Ok(None);
    }
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err(RESTRICTED);
    }
    if meta.len() > limit as u64 {
        return Err(FAILED);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(&path).map_err(|_| FAILED)?;
    let opened = file.metadata().map_err(|_| FAILED)?;
    if is_symlink_or_reparse(&opened) || !opened.is_file() {
        return Err(RESTRICTED);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FAILED)?;
    if bytes.len() > limit {
        return Err(FAILED);
    }
    Ok(Some(bytes))
}

pub(crate) fn read_safe_json(
    profile: &Path,
    segments: &[&str],
    limit: usize,
) -> ResultOf<Option<(Vec<u8>, Value)>> {
    let Some(bytes) = read_safe_file_bytes(profile, segments, limit)? else {
        return Ok(None);
    };
    let value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
    Ok(Some((bytes, value)))
}

pub(crate) fn write_atomic_json(
    profile: &Path,
    segments: &[&str],
    value: &Value,
    expected_before: Option<&[u8]>,
    limit: usize,
) -> ResultOf<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| FAILED)?;
    if bytes.len() > limit {
        return Err(FAILED);
    }
    if !validate_profile_root(profile)? {
        return Err(RESTRICTED);
    }
    // Check optimistic concurrency when a prior snapshot was captured.
    let current = read_safe_file_bytes(profile, segments, limit)?;
    if current.as_deref() != expected_before {
        return Err(CONFLICT);
    }
    if current.as_deref() == Some(bytes.as_slice()) {
        return Ok(());
    }
    // Ensure parent directories inside profile exist safely without crossing symlinks.
    let mut dir = profile.to_path_buf();
    for seg in &segments[..segments.len().saturating_sub(1)] {
        if seg.is_empty() || *seg == "." || *seg == ".." {
            return Err(RESTRICTED);
        }
        dir.push(seg);
        match fs::symlink_metadata(&dir) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(RESTRICTED);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let builder = fs::DirBuilder::new();
                #[cfg(unix)]
                let builder = {
                    use std::os::unix::fs::DirBuilderExt;
                    let mut builder = builder;
                    builder.mode(0o700);
                    builder
                };
                builder.create(&dir).map_err(|_| FAILED)?;
            }
            Err(_) => return Err(FAILED),
        }
    }
    let target = dir.join(segments.last().ok_or(RESTRICTED)?);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            return Err(RESTRICTED);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                return Err(RESTRICTED);
            }
        }
    }
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|_| FAILED)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = temp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| FAILED)?;
    temp.persist(&target).map_err(|_| FAILED)?;
    Ok(())
}

pub(crate) fn check_regular_non_hardlinked_file(path: &Path) -> ResultOf<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(RESTRICTED);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    return Err(RESTRICTED);
                }
            }
            Ok(Some(meta))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(FAILED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn safe_folder_hint_never_exposes_root_or_secrets() {
        assert_eq!(
            safe_folder_hint(Some("/Users/secret-owner/private/work/alpha"), "project"),
            "work/alpha"
        );
        assert_eq!(
            safe_folder_hint(Some(r"C:\Users\owner\repo\sub"), "project"),
            "repo/sub"
        );
        assert_eq!(safe_folder_hint(Some("C:\\"), "project"), "project");
        assert_eq!(
            safe_folder_hint(Some("/tmp/api_key=12345/app"), "project"),
            "project"
        );
        assert_eq!(
            sanitize_text(
                Some(&json!("Secret Bearer eyJhbGciOiJIUzI1NiJ9")),
                80,
                "Untitled"
            ),
            "Untitled"
        );
        assert_eq!(
            sanitize_text(Some(&json!("Release\nDashboard\tOverview")), 80, "Untitled"),
            "Release Dashboard Overview"
        );
    }

    #[test]
    fn handles_and_artifact_ids_are_strictly_validated() {
        let handle = project_handle_of("/work/alpha");
        assert!(is_valid_project_handle(&handle));
        assert!(!is_valid_project_handle("pc_INVALIDHEX000000"));
        assert!(!is_valid_project_handle("/work/alpha"));
        assert!(is_valid_artifact_id("art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3"));
        assert!(!is_valid_artifact_id("art_01J9Z3K4V5W6X7Y8Z9A0B1C2DO")); // 'O' invalid Crockford
        assert!(!is_valid_artifact_id("not-an-artifact"));
    }
}
