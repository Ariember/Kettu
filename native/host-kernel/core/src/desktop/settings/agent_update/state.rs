//! Bounded `state/agent-updates.json` storage, semver comparison, SHA-256
//! plan fingerprints, and unified cached update resolution.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::agents::catalog::{HarnessSpec, LaunchKind, is_agent_id};

use super::super::persist::{REQUEST_FAILED, write_file_atomic};
use super::super::{is_regular_single_link_file, is_symlink_or_reparse, json_i64_opt};
use super::meta::{HarnessUpdateMeta, RegistryCache, RegistryReleaseKind, follows_registry};

const STATE_DIR_NAME: &str = "state";
const UPDATES_FILE_NAME: &str = "agent-updates.json";
const MAX_UPDATES_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_VERSION_CHARS: usize = 48;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AdapterUpdate {
    pub(super) adapter_version: String,
    pub(super) cli_version: Option<String>,
}

impl AdapterUpdate {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "adapterVersion": self.adapter_version,
            "cliVersion": self.cli_version,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct CachedHarnessUpdate {
    pub(super) checked_at: Option<i64>,
    pub(super) latest: Option<AdapterUpdate>,
    pub(super) cli: Option<String>,
    pub(super) skipped: Option<AdapterUpdate>,
    pub(super) skipped_cli: Option<String>,
    pub(super) ran: Option<String>,
    pub(super) failed_version: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct UpdatesStore {
    pub(super) raw_doc: Map<String, Value>,
    pub(super) entries: HashMap<String, CachedHarnessUpdate>,
}

impl UpdatesStore {
    fn empty() -> Self {
        let mut raw_doc = Map::new();
        raw_doc.insert("version".into(), Value::from(1));
        raw_doc.insert("agents".into(), Value::Object(Map::new()));
        Self {
            raw_doc,
            entries: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResolvedUpdate {
    pub(super) adapter_version: String,
    pub(super) cli_version: Option<String>,
    pub(super) target_version: String,
    pub(super) source_kind: &'static str,
    pub(super) downgrade: bool,
    pub(super) no_checksum: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct HarnessUpdateSummary {
    pub(super) managed_update: Option<ResolvedUpdate>,
    pub(super) cli_update: Option<String>,
    pub(super) update_version: Option<String>,
    pub(super) update_skipped: bool,
    pub(super) checked_at: Option<i64>,
    pub(super) no_checksum: bool,
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(super) fn is_valid_fingerprint(value: &str) -> bool {
    value.len() == 16
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Computes the 16-hex SHA-256 prefix matching `fingerprintOf()` in
/// `native/desktop/preview/live-settings-agents.ts`.
pub(super) fn fingerprint_of(parts: &[&str]) -> String {
    let joined = parts.join("\0");
    let digest = Sha256::digest(joined.as_bytes());
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(super) fn safe_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_VERSION_CHARS || trimmed.contains("..") {
        return None;
    }
    if !trimmed.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(super) fn compare_versions(a: &str, b: &str) -> Ordering {
    let (a_main, a_pre) = split_version(a);
    let (b_main, b_pre) = split_version(b);

    let a_nums: Vec<&str> = a_main.split('.').collect();
    let b_nums: Vec<&str> = b_main.split('.').collect();
    let max_len = a_nums.len().max(b_nums.len());
    for i in 0..max_len {
        let left = a_nums.get(i).copied().unwrap_or("0");
        let right = b_nums.get(i).copied().unwrap_or("0");
        let ord = compare_ident(left, right);
        if ord != Ordering::Equal {
            return ord;
        }
    }

    match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(ap), Some(bp)) => {
            let a_parts: Vec<&str> = ap.split('.').collect();
            let b_parts: Vec<&str> = bp.split('.').collect();
            let len = a_parts.len().max(b_parts.len());
            for i in 0..len {
                match (a_parts.get(i), b_parts.get(i)) {
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(ai), Some(bi)) => {
                        let ord = compare_ident(ai, bi);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    (None, None) => break,
                }
            }
            Ordering::Equal
        }
    }
}

fn split_version(raw: &str) -> (&str, Option<&str>) {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split_once('+').map_or(trimmed, |(left, _)| left);
    match without_build.split_once('-') {
        Some((main, pre)) if !pre.is_empty() => (main, Some(pre)),
        _ => (without_build, None),
    }
}

fn compare_ident(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(an), Ok(bn)) => an.cmp(&bn),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

fn parse_adapter_update(val: Option<&Value>) -> Option<AdapterUpdate> {
    let obj = val?.as_object()?;
    let adapter_version = obj
        .get("adapterVersion")
        .and_then(Value::as_str)
        .and_then(safe_version)?;
    let cli_version = match obj.get("cliVersion") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(safe_version(s)?),
        Some(_) => return None,
    };
    Some(AdapterUpdate {
        adapter_version,
        cli_version,
    })
}

fn parse_time(val: Option<&Value>) -> Option<i64> {
    val.and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.trunc() as i64)
}

fn check_profile_dir(profile: &Path) -> Result<(), &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("invalid_request");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

pub(super) fn load_updates_store(profile: &Path) -> Result<UpdatesStore, &'static str> {
    check_profile_dir(profile)?;
    let state_dir = profile.join(STATE_DIR_NAME);
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(UpdatesStore::empty()),
        Err(_) => return Err(REQUEST_FAILED),
    }

    let path = state_dir.join(UPDATES_FILE_NAME);
    let lmeta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(UpdatesStore::empty()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err("operation_restricted");
    }
    if lmeta.len() > MAX_UPDATES_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(UpdatesStore::empty()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) {
        return Err("operation_restricted");
    }
    if fmeta.len() > MAX_UPDATES_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(MAX_UPDATES_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_UPDATES_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let root: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    let raw_doc = root.as_object().ok_or(REQUEST_FAILED)?.clone();
    if json_i64_opt(raw_doc.get("version")) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let agents_obj = raw_doc
        .get("agents")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;

    let mut entries = HashMap::with_capacity(agents_obj.len());
    for (id, raw_entry) in agents_obj {
        if !is_agent_id(id) {
            continue;
        }
        let Some(entry) = raw_entry.as_object() else {
            continue;
        };
        let raw_checked = parse_time(entry.get("checkedAt"));
        let attempted = parse_time(entry.get("attemptedAt"));
        let latest = if raw_checked.is_some() {
            parse_adapter_update(entry.get("latest"))
        } else {
            None
        };
        let raw_cli = entry
            .get("cli")
            .and_then(Value::as_str)
            .and_then(safe_version);
        let cli_checked = if raw_cli.is_some() && raw_checked.is_some() {
            raw_checked
        } else if raw_cli.is_some() && entry.get("checkedAt") == Some(&Value::Null) {
            attempted
        } else {
            None
        };
        let cli = cli_checked.and(raw_cli);
        let checked_at = if latest.is_some() && raw_checked.is_some() {
            raw_checked
        } else {
            cli_checked
        };
        let skipped = parse_adapter_update(entry.get("skipped"));
        let skipped_cli = entry
            .get("skippedCli")
            .and_then(Value::as_str)
            .and_then(safe_version);
        let ran = entry
            .get("ran")
            .and_then(Value::as_str)
            .and_then(safe_version);
        let failed_version = entry
            .get("failed")
            .and_then(Value::as_object)
            .and_then(|f| f.get("version"))
            .and_then(Value::as_str)
            .and_then(safe_version);
        entries.insert(
            id.clone(),
            CachedHarnessUpdate {
                checked_at,
                latest,
                cli,
                skipped,
                skipped_cli,
                ran,
                failed_version,
            },
        );
    }

    Ok(UpdatesStore { raw_doc, entries })
}

pub(super) fn save_updates_store(
    profile: &Path,
    raw_doc: &Map<String, Value>,
) -> Result<(), &'static str> {
    check_profile_dir(profile)?;
    let state_dir = profile.join(STATE_DIR_NAME);
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }

    let mut text =
        serde_json::to_string(&Value::Object(raw_doc.clone())).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    let path = state_dir.join(UPDATES_FILE_NAME);
    write_file_atomic(&path, text.as_bytes())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_harness_update(
    spec: &HarnessSpec,
    meta: &HarnessUpdateMeta,
    entry: Option<&CachedHarnessUpdate>,
    registry: &RegistryCache,
    is_windows: bool,
    arch: &str,
    installed: bool,
    managed: bool,
    package_installed: bool,
    auto_update: bool,
    current_version: Option<&str>,
    check_agents_on: bool,
) -> HarnessUpdateSummary {
    let is_release =
        managed && !package_installed && matches!(spec.launch, LaunchKind::Binary { .. });
    let follows_reg = follows_registry(spec, meta);
    let reg_release = follows_reg
        .then(|| registry.release_for(spec, meta, is_windows, arch))
        .flatten();
    let failed_ver = entry.and_then(|e| e.failed_version.as_deref());
    let has_running = installed || managed || entry.and_then(|e| e.ran.as_deref()).is_some();

    let mut managed_update: Option<ResolvedUpdate> = None;
    let mut no_checksum = false;

    if managed && let Some(rel) = reg_release.as_ref() {
        let rel_no_checksum =
            matches!(rel.kind, RegistryReleaseKind::Archive { has_sha256: false });
        if rel_no_checksum {
            no_checksum = true;
        }
        if let Some(cur) = current_version
            && compare_versions(&rel.version, cur) != Ordering::Equal
        {
            let not_failed =
                failed_ver.is_none_or(|f| compare_versions(&rel.version, f) != Ordering::Equal);
            if not_failed && (!auto_update || rel_no_checksum) {
                let downgrade = compare_versions(&rel.version, cur).is_lt();
                managed_update = Some(ResolvedUpdate {
                    adapter_version: rel.version.clone(),
                    cli_version: None,
                    target_version: rel.version.clone(),
                    source_kind: "registry",
                    downgrade,
                    no_checksum: rel_no_checksum,
                });
            }
        }
    }

    if managed_update.is_none()
        && has_running
        && let Some(latest) = entry.and_then(|e| e.latest.as_ref())
    {
        let not_failed = failed_ver
            .is_none_or(|f| compare_versions(&latest.adapter_version, f) != Ordering::Equal);
        let is_newer = current_version.is_none_or(|cur| {
            compare_versions(&latest.adapter_version, cur).is_gt()
                || latest
                    .cli_version
                    .as_deref()
                    .is_some_and(|cv| compare_versions(cv, cur).is_gt())
        });
        if not_failed && is_newer {
            let target_version = if is_release {
                latest.adapter_version.clone()
            } else {
                latest
                    .cli_version
                    .clone()
                    .unwrap_or_else(|| latest.adapter_version.clone())
            };
            let source_kind = if follows_reg {
                "registry"
            } else if managed {
                "kettu"
            } else {
                "npm"
            };
            managed_update = Some(ResolvedUpdate {
                adapter_version: latest.adapter_version.clone(),
                cli_version: latest.cli_version.clone(),
                target_version,
                source_kind,
                downgrade: false,
                no_checksum,
            });
        }
    }

    let cli_update = entry.and_then(|e| e.cli.as_deref()).and_then(|cli_ver| {
        if !has_running {
            return None;
        }
        if failed_ver.is_some_and(|f| compare_versions(cli_ver, f) == Ordering::Equal) {
            return None;
        }
        if current_version.is_some_and(|cur| !compare_versions(cli_ver, cur).is_gt()) {
            return None;
        }
        Some(cli_ver.to_owned())
    });

    let update_version = cli_update
        .clone()
        .or_else(|| managed_update.as_ref().map(|u| u.target_version.clone()));

    let quiet = !check_agents_on;
    let managed_skipped = match &managed_update {
        None => true,
        Some(u) => {
            quiet
                || entry.and_then(|e| e.skipped.as_ref()).is_some_and(|s| {
                    s.adapter_version == u.adapter_version && s.cli_version == u.cli_version
                })
        }
    };
    let cli_skipped = match &cli_update {
        None => true,
        Some(v) => quiet || entry.and_then(|e| e.skipped_cli.as_deref()) == Some(v.as_str()),
    };
    let update_skipped =
        (managed_update.is_some() || cli_update.is_some()) && managed_skipped && cli_skipped;

    let checked_at = if quiet {
        None
    } else {
        let reg_read = if follows_reg && managed {
            registry.read_at
        } else {
            None
        };
        let entry_checked = entry.and_then(|e| e.checked_at);
        match (entry_checked, reg_read) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    };

    HarnessUpdateSummary {
        managed_update,
        cli_update,
        update_version,
        update_skipped,
        checked_at,
        no_checksum,
    }
}
