//! Read/write persistence for `<profile>/usage-quota-prefs.json` matching
//! `native/desktop/preview/live-usage.ts` with symlink/hardlink checks and atomic writes.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use super::is_symlink_or_reparse;

pub(super) const USAGE_QUOTA_PREFS_FILE: &str = "usage-quota-prefs.json";
const MAX_PREFS_FILE_BYTES: u64 = 128 * 1024;
const MAX_CARD_ORDER_ITEMS: usize = 256;
const MAX_SOURCE_PREF_ITEMS: usize = 128;
const MAX_CARD_KEY_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireUsageQuotaPrefs {
    pub(super) quota_sort: String,
    pub(super) card_order: Vec<String>,
    pub(super) ring_sources: Vec<String>,
    pub(super) collapsed_sources: Vec<String>,
}

impl Default for WireUsageQuotaPrefs {
    fn default() -> Self {
        Self {
            quota_sort: "risk".to_owned(),
            card_order: Vec::new(),
            ring_sources: Vec::new(),
            collapsed_sources: Vec::new(),
        }
    }
}

pub(super) fn is_quota_sort_mode(value: &str) -> bool {
    matches!(value, "risk" | "reset" | "name" | "custom")
}

pub(super) fn is_valid_source_key(value: &str) -> bool {
    if let Some(rest) = value.strip_prefix("provider:") {
        let bytes = rest.as_bytes();
        return (1..=64).contains(&bytes.len())
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-');
    }
    false
}

pub(super) fn has_forbidden_chars(s: &str) -> bool {
    s.chars().any(char::is_control)
}

fn sanitize_card_order(raw: Option<&Value>) -> Vec<String> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if out.len() >= MAX_CARD_ORDER_ITEMS {
            break;
        }
        let Some(s) = item.as_str() else {
            continue;
        };
        let trimmed = s.trim();
        if trimmed.is_empty()
            || trimmed.encode_utf16().count() > MAX_CARD_KEY_CHARS
            || has_forbidden_chars(trimmed)
        {
            continue;
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn sanitize_source_keys(raw: Option<&Value>) -> Vec<String> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if out.len() >= MAX_SOURCE_PREF_ITEMS {
            break;
        }
        let Some(s) = item.as_str() else {
            continue;
        };
        if !is_valid_source_key(s) {
            continue;
        }
        if seen.insert(s.to_owned()) {
            out.push(s.to_owned());
        }
    }
    out
}

fn parse_strict_card_order(raw: Option<&Value>) -> Result<Vec<String>, &'static str> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Err("invalid_request");
    };
    if items.len() > MAX_CARD_ORDER_ITEMS {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(items.len());
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        let Some(s) = item.as_str() else {
            return Err("invalid_request");
        };
        let trimmed = s.trim();
        if trimmed.is_empty()
            || trimmed.encode_utf16().count() > MAX_CARD_KEY_CHARS
            || has_forbidden_chars(trimmed)
        {
            return Err("invalid_request");
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

fn parse_strict_source_keys(raw: Option<&Value>) -> Result<Vec<String>, &'static str> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Err("invalid_request");
    };
    if items.len() > MAX_SOURCE_PREF_ITEMS {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(items.len());
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        let Some(s) = item.as_str() else {
            return Err("invalid_request");
        };
        if !is_valid_source_key(s) {
            return Err("invalid_request");
        }
        if seen.insert(s.to_owned()) {
            out.push(s.to_owned());
        }
    }
    Ok(out)
}

pub(super) fn parse_save_request(
    obj: &serde_json::Map<String, Value>,
) -> Result<WireUsageQuotaPrefs, &'static str> {
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "action" | "quotaSort" | "cardOrder" | "ringSources" | "collapsedSources"
        ) {
            return Err("unexpected_field");
        }
    }
    let Some(sort) = obj.get("quotaSort").and_then(Value::as_str) else {
        return Err("invalid_request");
    };
    if !is_quota_sort_mode(sort) {
        return Err("invalid_request");
    }
    Ok(WireUsageQuotaPrefs {
        quota_sort: sort.to_owned(),
        card_order: parse_strict_card_order(obj.get("cardOrder"))?,
        ring_sources: parse_strict_source_keys(obj.get("ringSources"))?,
        collapsed_sources: parse_strict_source_keys(obj.get("collapsedSources"))?,
    })
}

fn has_extra_hardlinks(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() > 1
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

/// Leniently reads `<profile>/usage-quota-prefs.json`, returning defaults on missing,
/// malformed, oversized, symlinked, or hardlinked files. Never creates or modifies files.
pub(super) fn read_quota_prefs(profile: &Path) -> WireUsageQuotaPrefs {
    if profile.as_os_str().is_empty() || !profile.is_absolute() {
        return WireUsageQuotaPrefs::default();
    }
    let Ok(dir_meta) = fs::symlink_metadata(profile) else {
        return WireUsageQuotaPrefs::default();
    };
    if is_symlink_or_reparse(&dir_meta) || !dir_meta.is_dir() {
        return WireUsageQuotaPrefs::default();
    }
    let file_path = profile.join(USAGE_QUOTA_PREFS_FILE);
    let Ok(info) = fs::symlink_metadata(&file_path) else {
        return WireUsageQuotaPrefs::default();
    };
    if !info.is_file()
        || is_symlink_or_reparse(&info)
        || has_extra_hardlinks(&info)
        || info.len() > MAX_PREFS_FILE_BYTES
    {
        return WireUsageQuotaPrefs::default();
    }
    let Ok(file) = fs::File::open(&file_path) else {
        return WireUsageQuotaPrefs::default();
    };
    let mut buf = Vec::with_capacity((info.len() as usize).min(MAX_PREFS_FILE_BYTES as usize));
    if file
        .take(MAX_PREFS_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() as u64 > MAX_PREFS_FILE_BYTES
    {
        return WireUsageQuotaPrefs::default();
    }
    let Ok(Value::Object(parsed)) = serde_json::from_slice::<Value>(&buf) else {
        return WireUsageQuotaPrefs::default();
    };
    if parsed.get("version").and_then(Value::as_u64) != Some(1) {
        return WireUsageQuotaPrefs::default();
    }
    let quota_sort = parsed
        .get("quotaSort")
        .and_then(Value::as_str)
        .filter(|s| is_quota_sort_mode(s))
        .unwrap_or("risk")
        .to_owned();
    WireUsageQuotaPrefs {
        quota_sort,
        card_order: sanitize_card_order(parsed.get("cardOrder")),
        ring_sources: sanitize_source_keys(parsed.get("ringSources")),
        collapsed_sources: sanitize_source_keys(parsed.get("collapsedSources")),
    }
}

/// Atomically writes `<profile>/usage-quota-prefs.json` using a sibling temp file, fsync, and rename.
pub(super) fn write_quota_prefs(
    profile: &Path,
    prefs: &WireUsageQuotaPrefs,
) -> Result<(), &'static str> {
    if profile.as_os_str().is_empty() || !profile.is_absolute() {
        return Err("operation_restricted");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(profile).map_err(|_| "request_failed")?;
        }
        Err(_) => return Err("request_failed"),
    }

    let file_path = profile.join(USAGE_QUOTA_PREFS_FILE);
    match fs::symlink_metadata(&file_path) {
        Ok(meta) => {
            if !meta.is_file() || is_symlink_or_reparse(&meta) || has_extra_hardlinks(&meta) {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err("request_failed"),
    }

    let payload_val = json!({
        "version": 1,
        "quotaSort": prefs.quota_sort,
        "cardOrder": prefs.card_order,
        "ringSources": prefs.ring_sources,
        "collapsedSources": prefs.collapsed_sources,
    });
    let mut payload = serde_json::to_string_pretty(&payload_val).map_err(|_| "request_failed")?;
    payload.push('\n');
    if payload.len() as u64 > MAX_PREFS_FILE_BYTES {
        return Err("request_failed");
    }

    let nonce = getrandom::u64().map_err(|_| "request_failed")?;
    let tmp_path = profile.join(format!("{USAGE_QUOTA_PREFS_FILE}.{nonce:016x}.tmp"));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path).map_err(|_| "request_failed")?;
    let write_res = file
        .write_all(payload.as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("request_failed");
    }
    if fs::rename(&tmp_path, &file_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err("request_failed");
    }
    Ok(())
}
