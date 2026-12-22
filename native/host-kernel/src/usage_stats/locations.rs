//! Canonicalization and cross-instance deduplication for local usage log folders.

use std::collections::HashMap;
use std::fs;

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;

use crate::host_paths::{
    dirname_for_platform, join_path, path_key, resolve_path, strip_windows_prefix,
};
use crate::process_status::os_error_code;
use crate::usage_stats::pricing::harness_of;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeReaderLocationInput {
    pub agent_id: String,
    pub locations: Vec<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeDedupeResult {
    pub shared_with: HashMap<String, String>,
    pub canonical_keys: HashMap<String, Vec<String>>,
}

fn basename_for_platform(path: &str, is_windows: bool) -> String {
    let trimmed = if is_windows {
        path.trim_end_matches(['\\', '/'])
    } else {
        path.trim_end_matches('/')
    };
    if trimmed.is_empty() {
        return String::new();
    }
    let sep_pos = if is_windows {
        trimmed.rfind(['\\', '/'])
    } else {
        trimmed.rfind('/')
    };
    match sep_pos {
        Some(pos) => trimmed[pos + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

/// Resolves symlinks on the deepest existing ancestor of `resolved`, then re-joins any missing
/// trailing segments so symlinked config folders match even before their log subfolder exists.
pub(crate) fn resolve_existing_ancestor_sync(resolved: &str, is_windows: bool) -> String {
    if is_windows != cfg!(windows) {
        return resolved.to_string();
    }
    let mut tail: Vec<String> = Vec::new();
    let mut current = resolved.to_string();
    loop {
        match fs::canonicalize(&current) {
            Ok(real) => {
                let raw = real.to_string_lossy().into_owned();
                let mut out = if is_windows {
                    strip_windows_prefix(&raw)
                } else {
                    raw
                };
                for seg in tail.into_iter().rev() {
                    if !seg.is_empty() {
                        out = join_path(&out, &seg, is_windows);
                    }
                }
                return out;
            }
            Err(err) => {
                let code = os_error_code(&err);
                if code != "ENOENT" && code != "ENOTDIR" {
                    return resolved.to_string();
                }
                let parent = dirname_for_platform(&current, is_windows);
                if parent == current {
                    return resolved.to_string();
                }
                tail.push(basename_for_platform(&current, is_windows));
                current = parent;
            }
        }
    }
}

pub(crate) fn canonical_location_key_sync(raw_path: &str, home: &str, platform: &str) -> String {
    let is_windows = platform == "win32";
    let trimmed = raw_path.trim();
    let cleaned = if is_windows {
        strip_windows_prefix(trimmed)
    } else {
        trimmed.to_string()
    };
    let resolved = resolve_path(home, &cleaned, is_windows);
    let canonical = resolve_existing_ancestor_sync(&resolved, is_windows);
    path_key(&canonical, is_windows)
}

pub(crate) fn deduplicate_canonical_locations_core(
    entries: &[NativeReaderLocationInput],
) -> NativeDedupeResult {
    let mut shared_with: HashMap<String, String> = HashMap::new();
    let mut canonical_keys: HashMap<String, Vec<String>> = HashMap::new();
    let mut claimed_by_harness: HashMap<&str, HashMap<String, String>> = HashMap::new();

    for entry in entries {
        canonical_keys.insert(entry.agent_id.clone(), entry.locations.clone());
        if entry.locations.is_empty() {
            continue;
        }
        let harness = harness_of(&entry.agent_id);
        let claimed = claimed_by_harness.entry(harness).or_default();
        let mut first_owner: Option<String> = None;
        let mut all_claimed = true;
        for key in &entry.locations {
            if let Some(owner) = claimed.get(key) {
                if first_owner.is_none() {
                    first_owner = Some(owner.clone());
                }
            } else {
                all_claimed = false;
                break;
            }
        }
        if all_claimed && let Some(owner) = first_owner {
            shared_with.insert(entry.agent_id.clone(), owner);
            continue;
        }
        for key in &entry.locations {
            claimed
                .entry(key.clone())
                .or_insert_with(|| entry.agent_id.clone());
        }
    }

    NativeDedupeResult {
        shared_with,
        canonical_keys,
    }
}

pub(crate) fn deduplicate_reader_locations_sync(
    entries: Vec<NativeReaderLocationInput>,
    home: &str,
    platform: &str,
) -> NativeDedupeResult {
    let canonicalized: Vec<NativeReaderLocationInput> = entries
        .into_iter()
        .map(|entry| NativeReaderLocationInput {
            agent_id: entry.agent_id,
            locations: entry
                .locations
                .iter()
                .map(|loc| canonical_location_key_sync(loc, home, platform))
                .collect(),
        })
        .collect();
    deduplicate_canonical_locations_core(&canonicalized)
}

#[napi]
pub fn usage_canonical_location_key<'env>(
    env: &'env Env,
    raw_path: String,
    home: String,
    platform: String,
) -> Result<PromiseRaw<'env, String>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || {
            canonical_location_key_sync(&raw_path, &home, &platform)
        })
        .await
        .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Location canonicalization failed"))
    })
}

#[napi]
pub fn usage_deduplicate_reader_locations<'env>(
    env: &'env Env,
    entries: Vec<NativeReaderLocationInput>,
    home: String,
    platform: String,
) -> Result<PromiseRaw<'env, NativeDedupeResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || {
            deduplicate_reader_locations_sync(entries, &home, &platform)
        })
        .await
        .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Location deduplication failed"))
    })
}

#[napi]
pub fn usage_deduplicate_canonical_locations(
    entries: Vec<NativeReaderLocationInput>,
) -> NativeDedupeResult {
    deduplicate_canonical_locations_core(&entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_win32_paths_and_extended_prefixes() {
        let a = canonical_location_key_sync(
            r"C:\Users\Alice\.claude\projects",
            r"C:\Users\Alice",
            "win32",
        );
        let b = canonical_location_key_sync(
            "c:/users/alice/.CLAUDE/projects/",
            r"C:\Users\Alice",
            "win32",
        );
        let c = canonical_location_key_sync(
            r"\\?\C:\Users\Alice\.claude\projects",
            r"C:\Users\Alice",
            "win32",
        );
        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn deduplicates_same_harness_only() {
        let res = deduplicate_reader_locations_sync(
            vec![
                NativeReaderLocationInput {
                    agent_id: "codex".to_string(),
                    locations: vec![
                        r"C:\Users\Alice\.codex\sessions".to_string(),
                        r"C:\Users\Alice\.codex\archived_sessions".to_string(),
                    ],
                },
                NativeReaderLocationInput {
                    agent_id: "codex~dup".to_string(),
                    locations: vec![
                        "c:/users/alice/.CODEX/sessions/".to_string(),
                        "c:/users/alice/.CODEX/archived_sessions/".to_string(),
                    ],
                },
            ],
            r"C:\Users\Alice",
            "win32",
        );
        assert_eq!(
            res.shared_with.get("codex~dup").map(String::as_str),
            Some("codex")
        );
    }
}
