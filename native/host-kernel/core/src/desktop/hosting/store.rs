//! Offline read-only peeks and safe local mutations for `remote/identity.json`,
//! `remote/account.json`, `remote/devices.json`, and `remote/activity.json`.
//! Mirrors `live-hosting.ts`, `src/remote-host/devices.ts`, and `src/remote-host/activity.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use base64::Engine as _;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::fs_safe::{
    CONFLICT, JsonRead, MAX_SMALL_JSON_BYTES, OPERATION_RESTRICTED, REQUEST_FAILED,
    check_profile_path, prepare_hosting_folder, read_json_file, write_file_atomic,
};
use super::parse::{
    MAX_LABEL_CHARS, MAX_PLATFORM_CHARS, is_device_field, is_device_id, is_device_model,
    is_device_name, json_safe_i64, json_safe_u64, redact_log_text, sanitize_str, sanitize_text,
    utf16_len,
};

pub(super) const DEVICES_SCHEMA_VERSION: i64 = 1;
const ACTIVITY_SCHEMA_VERSION: i64 = 1;
const ACCOUNT_SCHEMA_VERSION: i64 = 1;
const MAX_DEVICES: usize = 1000;
const MAX_REMOVED: usize = 1000;
pub(super) const MAX_DEVICES_SHOWN: usize = 200;
const KEY_BYTES: usize = 32;
const MAX_ACCOUNT_ID: usize = 128;

const ACTIVITY_DAYS_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_ACTIVITY: usize = 500;
const MAX_LOGS: usize = 2000;
const ACTIVITY_TITLE_CHARS: usize = 200;
const MAX_SESSION_ID: usize = 128;
const MAX_PROJECT_PATH: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WireHostingDevice {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) platform: String,
    pub(super) kind: Option<String>,
    pub(super) model: Option<String>,
    pub(super) last_connected_at: Option<u64>,
    pub(super) added_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StoredOffDevice {
    pub(super) device: WireHostingDevice,
    pub(super) account: Option<String>,
}

impl StoredOffDevice {
    pub(super) fn to_wire_json(&self, host_account: Option<&str>) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_owned(), Value::String(self.device.id.clone()));
        obj.insert("name".to_owned(), Value::String(self.device.name.clone()));
        obj.insert(
            "platform".to_owned(),
            Value::String(self.device.platform.clone()),
        );
        obj.insert("online".to_owned(), Value::Bool(false));
        if other_account(self.account.as_deref(), host_account) {
            obj.insert("otherAccount".to_owned(), Value::Bool(true));
        }
        if let Some(ref kind) = self.device.kind {
            obj.insert("kind".to_owned(), Value::String(kind.clone()));
        }
        if let Some(ref model) = self.device.model {
            obj.insert("model".to_owned(), Value::String(model.clone()));
        }
        if let Some(ts) = self.device.last_connected_at {
            obj.insert("lastConnectedAt".to_owned(), Value::from(ts));
        }
        if let Some(ts) = self.device.added_at {
            obj.insert("addedAt".to_owned(), Value::from(ts));
        }
        Value::Object(obj)
    }
}

pub(super) fn other_account(device_account: Option<&str>, host_account: Option<&str>) -> bool {
    matches!((device_account, host_account), (Some(d), Some(h)) if d != h)
}

/// Read-only peek of `<profile>/remote/identity.json` plainText flag.
/// Never creates, decrypts, or quarantines.
pub(super) fn peek_plain_text_key(profile: &Path) -> bool {
    let file = profile.join("remote").join("identity.json");
    let JsonRead::Ok(val) = read_json_file(&file, MAX_SMALL_JSON_BYTES) else {
        return false;
    };
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.get("encrypted").and_then(Value::as_bool) == Some(false) {
        return true;
    }
    obj.get("plainText").and_then(Value::as_bool) == Some(true)
}

/// Read-only peek of `<profile>/remote/account.json` `profile.id` for `otherAccount`
/// calculation when `cloud` is enabled. Never decrypts tokens or exposes the account id.
pub(super) fn peek_account_id(profile: &Path) -> Option<String> {
    let remote_dir = profile.join("remote");
    check_profile_path(&remote_dir, true).ok()?;
    let file = remote_dir.join("account.json");
    check_profile_path(&file, false).ok()?;
    let JsonRead::Ok(val) = read_json_file(&file, 64 * 1024) else {
        return None;
    };
    let obj = val.as_object()?;
    if json_safe_i64(obj.get("version")?) != Some(ACCOUNT_SCHEMA_VERSION) {
        return None;
    }
    obj.get("encrypted")?.as_bool()?;
    obj.get("plainText")?.as_bool()?;
    let token = obj.get("token")?.as_str()?;
    let subscription = obj.get("subscription")?.as_str()?;
    if token.is_empty()
        || utf16_len(token) > 8192
        || subscription.is_empty()
        || utf16_len(subscription) > 64
    {
        return None;
    }
    let prof = obj.get("profile")?.as_object()?;
    let id = prof.get("id")?.as_str()?;
    let email = prof.get("email")?.as_str()?;
    if id.is_empty() || utf16_len(id) > 1024 || email.is_empty() || utf16_len(email) > 1024 {
        return None;
    }
    match prof.get("name")? {
        Value::Null => {}
        Value::String(s) if !s.is_empty() && utf16_len(s) <= 1024 => {}
        _ => return None,
    }
    match prof.get("avatarUrl")? {
        Value::Null => {}
        Value::String(s) if !s.is_empty() && utf16_len(s) <= 2048 => {}
        _ => return None,
    }
    Some(id.to_owned())
}

/// Inspects `remote/devices.json` read-only for active direct status gating:
/// returns `Ok(false)` only when the file is missing or is a valid v1 file with zero devices.
/// Returns `Ok(true)` if any devices exist, or `Err` if corrupt/newer-version.
pub(super) fn has_persisted_devices_for_active_check(profile: &Path) -> Result<bool, ()> {
    let file = profile.join("remote").join("devices.json");
    match read_json_file(&file, MAX_SMALL_JSON_BYTES) {
        JsonRead::Missing => Ok(false),
        JsonRead::Invalid => Err(()),
        JsonRead::Ok(val) => {
            let obj = val.as_object().ok_or(())?;
            if let Some(ver) = obj.get("version").and_then(json_safe_i64)
                && ver > DEVICES_SCHEMA_VERSION
            {
                return Err(());
            }
            let devices = obj.get("devices").and_then(Value::as_array).ok_or(())?;
            Ok(!devices.is_empty())
        }
    }
}

/// Rejects a newer-schema `devices.json` before mutations.
pub(super) fn assert_supported_devices_version(profile: &Path) -> Result<(), &'static str> {
    let file = profile.join("remote").join("devices.json");
    if let JsonRead::Ok(val) = read_json_file(&file, MAX_SMALL_JSON_BYTES)
        && let Some(obj) = val.as_object()
        && let Some(ver) = obj.get("version").and_then(json_safe_i64)
        && ver > DEVICES_SCHEMA_VERSION
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

/// Read-only peek of persisted paired devices while hosting is off.
/// Mirrors `peekStoredDevices` in `live-hosting.ts` (never creates or quarantines).
pub(super) fn peek_stored_devices(profile: &Path) -> Vec<StoredOffDevice> {
    let file = profile.join("remote").join("devices.json");
    let JsonRead::Ok(val) = read_json_file(&file, MAX_SMALL_JSON_BYTES) else {
        return Vec::new();
    };
    let Some(obj) = val.as_object() else {
        return Vec::new();
    };
    if let Some(ver) = obj.get("version").and_then(json_safe_i64)
        && ver > DEVICES_SCHEMA_VERSION
    {
        return Vec::new();
    }
    let Some(devices) = obj.get("devices").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in devices {
        let Some(rec) = raw.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_device_id(id) || !seen.insert(id.to_owned()) {
            continue;
        }
        let name = sanitize_text(rec.get("name"), MAX_LABEL_CHARS).unwrap_or_else(|| id.to_owned());
        let platform = sanitize_text(rec.get("platform"), MAX_PLATFORM_CHARS)
            .unwrap_or_else(|| "unknown".to_owned());
        let kind = sanitize_text(rec.get("kind"), MAX_PLATFORM_CHARS);
        let model = sanitize_text(rec.get("model"), MAX_LABEL_CHARS);
        let last_connected_at = rec
            .get("lastConnectedAt")
            .and_then(json_safe_u64)
            .filter(|&t| t > 0);
        let added_at = rec
            .get("addedAt")
            .and_then(json_safe_u64)
            .filter(|&t| t > 0);
        let account = rec
            .get("account")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        out.push(StoredOffDevice {
            device: WireHostingDevice {
                id: id.to_owned(),
                name,
                platform,
                kind,
                model,
                last_connected_at,
                added_at,
            },
            account,
        });
        if out.len() >= MAX_DEVICES_SHOWN {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Strict DeviceStore (matching `src/remote-host/devices.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct StoredDeviceRecord {
    id: String,
    public_key: String,
    name: String,
    kind: String,
    platform: String,
    model: String,
    added_at: i64,
    last_connected_at: Option<i64>,
    account: Option<String>,
    push: Option<Value>,
}

#[derive(Clone, Debug)]
struct RemovedDeviceRecord {
    id: String,
    public_key: String,
    removed_at: i64,
}

fn canonical_public_key_bytes(text: &str) -> Option<[u8; KEY_BYTES]> {
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(text)
        .ok()?;
    if decoded.len() != KEY_BYTES {
        return None;
    }
    if base64::engine::general_purpose::STANDARD.encode(&decoded) != text {
        return None;
    }
    let mut bytes = [0u8; KEY_BYTES];
    bytes.copy_from_slice(&decoded);
    Some(bytes)
}

pub(super) fn device_id_from_public_key(public_key: &[u8; KEY_BYTES]) -> String {
    let digest = Sha256::digest(public_key);
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn is_account_id(value: &str) -> bool {
    !value.is_empty() && utf16_len(value) <= MAX_ACCOUNT_ID && !value.chars().any(char::is_control)
}

fn is_valid_time(val: &Value) -> Option<i64> {
    let t = json_safe_i64(val)?;
    (t >= 0).then_some(t)
}

fn parse_device_record(value: &Value) -> Option<StoredDeviceRecord> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let public_key = obj.get("publicKey")?.as_str()?;
    canonical_public_key_bytes(public_key)?;
    let name = obj.get("name")?.as_str()?;
    let kind = obj.get("kind")?.as_str()?;
    let platform = obj.get("platform")?.as_str()?;
    if !is_device_name(name) || !is_device_field(kind) || !is_device_field(platform) {
        return None;
    }
    let model = match obj.get("model") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) if is_device_model(s) => s.as_str(),
        _ => return None,
    };
    let added_at = is_valid_time(obj.get("addedAt")?)?;
    let last_connected_at = match obj.get("lastConnectedAt")? {
        Value::Null => None,
        other => Some(is_valid_time(other)?),
    };
    let account = match obj.get("account") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if is_account_id(s) => Some(s.clone()),
        _ => return None,
    };
    let push = obj.get("push").cloned();
    Some(StoredDeviceRecord {
        id: id.to_owned(),
        public_key: public_key.to_owned(),
        name: name.to_owned(),
        kind: kind.to_owned(),
        platform: platform.to_owned(),
        model: model.to_owned(),
        added_at,
        last_connected_at,
        account,
        push,
    })
}

fn parse_removed_record(value: &Value) -> Option<RemovedDeviceRecord> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let public_key = obj.get("publicKey")?.as_str()?;
    canonical_public_key_bytes(public_key)?;
    let removed_at = is_valid_time(obj.get("removedAt")?)?;
    Some(RemovedDeviceRecord {
        id: id.to_owned(),
        public_key: public_key.to_owned(),
        removed_at,
    })
}

struct LoadedDeviceStore {
    devices: Vec<StoredDeviceRecord>,
    removed: Vec<RemovedDeviceRecord>,
}

fn load_verified_device_store(profile: &Path) -> LoadedDeviceStore {
    let file = profile.join("remote").join("devices.json");
    let JsonRead::Ok(val) = read_json_file(&file, MAX_SMALL_JSON_BYTES) else {
        return LoadedDeviceStore {
            devices: Vec::new(),
            removed: Vec::new(),
        };
    };
    let Some(obj) = val.as_object() else {
        return LoadedDeviceStore {
            devices: Vec::new(),
            removed: Vec::new(),
        };
    };
    if json_safe_i64(obj.get("version").unwrap_or(&Value::Null)) != Some(DEVICES_SCHEMA_VERSION) {
        return LoadedDeviceStore {
            devices: Vec::new(),
            removed: Vec::new(),
        };
    }
    let Some(raw_devices) = obj.get("devices").and_then(Value::as_array) else {
        return LoadedDeviceStore {
            devices: Vec::new(),
            removed: Vec::new(),
        };
    };
    if raw_devices.len() > MAX_DEVICES {
        return LoadedDeviceStore {
            devices: Vec::new(),
            removed: Vec::new(),
        };
    }
    let mut parsed_devices = Vec::with_capacity(raw_devices.len());
    for item in raw_devices {
        let Some(rec) = parse_device_record(item) else {
            return LoadedDeviceStore {
                devices: Vec::new(),
                removed: Vec::new(),
            };
        };
        parsed_devices.push(rec);
    }
    let mut parsed_removed = Vec::new();
    if let Some(raw_removed) = obj.get("removed") {
        let Some(arr) = raw_removed.as_array() else {
            return LoadedDeviceStore {
                devices: Vec::new(),
                removed: Vec::new(),
            };
        };
        if arr.len() > MAX_REMOVED {
            return LoadedDeviceStore {
                devices: Vec::new(),
                removed: Vec::new(),
            };
        }
        for item in arr {
            let Some(rec) = parse_removed_record(item) else {
                return LoadedDeviceStore {
                    devices: Vec::new(),
                    removed: Vec::new(),
                };
            };
            parsed_removed.push(rec);
        }
    }

    // Drop entries whose id does not match SHA-256(publicKey)[0..16] hex (`withTrueIds`),
    // and deduplicate by id/key preserving map-insertion semantics.
    let mut devices: Vec<StoredDeviceRecord> = Vec::new();
    let mut seen_device_id = HashMap::<String, usize>::new();
    for rec in parsed_devices {
        let Some(key_bytes) = canonical_public_key_bytes(&rec.public_key) else {
            continue;
        };
        if device_id_from_public_key(&key_bytes) != rec.id {
            continue;
        }
        if let Some(&idx) = seen_device_id.get(&rec.id) {
            devices[idx] = rec;
        } else {
            seen_device_id.insert(rec.id.clone(), devices.len());
            devices.push(rec);
        }
    }

    let mut removed: Vec<RemovedDeviceRecord> = Vec::new();
    let mut seen_removed_key = HashMap::<String, usize>::new();
    for rec in parsed_removed {
        let Some(key_bytes) = canonical_public_key_bytes(&rec.public_key) else {
            continue;
        };
        if device_id_from_public_key(&key_bytes) != rec.id {
            continue;
        }
        if let Some(&idx) = seen_removed_key.get(&rec.public_key) {
            removed[idx] = rec;
        } else {
            seen_removed_key.insert(rec.public_key.clone(), removed.len());
            removed.push(rec);
        }
    }

    LoadedDeviceStore { devices, removed }
}

fn serialize_device_store(store: &LoadedDeviceStore) -> Result<Vec<u8>, &'static str> {
    let devices: Vec<Value> = store
        .devices
        .iter()
        .map(|d| {
            let mut obj = Map::new();
            obj.insert("id".to_owned(), Value::String(d.id.clone()));
            obj.insert("publicKey".to_owned(), Value::String(d.public_key.clone()));
            obj.insert("name".to_owned(), Value::String(d.name.clone()));
            obj.insert("kind".to_owned(), Value::String(d.kind.clone()));
            obj.insert("platform".to_owned(), Value::String(d.platform.clone()));
            obj.insert("model".to_owned(), Value::String(d.model.clone()));
            obj.insert("addedAt".to_owned(), Value::from(d.added_at));
            obj.insert(
                "lastConnectedAt".to_owned(),
                d.last_connected_at.map_or(Value::Null, Value::from),
            );
            obj.insert(
                "account".to_owned(),
                d.account.clone().map_or(Value::Null, Value::String),
            );
            if let Some(ref push) = d.push {
                obj.insert("push".to_owned(), push.clone());
            }
            Value::Object(obj)
        })
        .collect();
    let removed: Vec<Value> = store
        .removed
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "publicKey": r.public_key,
                "removedAt": r.removed_at,
            })
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&json!({
        "version": DEVICES_SCHEMA_VERSION,
        "devices": devices,
        "removed": removed,
    }))
    .map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn to_stored_off_devices(devices: &[StoredDeviceRecord]) -> Vec<StoredOffDevice> {
    devices
        .iter()
        .take(MAX_DEVICES_SHOWN)
        .map(|d| StoredOffDevice {
            device: WireHostingDevice {
                id: d.id.clone(),
                name: sanitize_str(&d.name, MAX_LABEL_CHARS).unwrap_or_else(|| d.id.clone()),
                platform: sanitize_str(&d.platform, MAX_PLATFORM_CHARS)
                    .unwrap_or_else(|| "unknown".to_owned()),
                kind: sanitize_str(&d.kind, MAX_PLATFORM_CHARS),
                model: sanitize_str(&d.model, MAX_LABEL_CHARS),
                last_connected_at: d.last_connected_at.filter(|&t| t > 0).map(|t| t as u64),
                added_at: (d.added_at > 0).then_some(d.added_at as u64),
            },
            account: d.account.clone(),
        })
        .collect()
}

pub(super) fn revoke_device_offline(
    profile: &Path,
    device_id: &str,
    now_ms: i64,
) -> Result<Vec<StoredOffDevice>, &'static str> {
    let mut store = load_verified_device_store(profile);
    let Some(pos) = store.devices.iter().position(|d| d.id == device_id) else {
        return Err(CONFLICT);
    };
    let removed = store.devices.remove(pos);
    store
        .removed
        .retain(|entry| entry.public_key != removed.public_key);
    store.removed.push(RemovedDeviceRecord {
        id: removed.id,
        public_key: removed.public_key,
        removed_at: now_ms,
    });
    if store.removed.len() > MAX_REMOVED {
        let drop_n = store.removed.len() - MAX_REMOVED;
        store.removed.drain(0..drop_n);
    }

    prepare_hosting_folder(profile)?;
    let bytes = serialize_device_store(&store)?;
    let devices_file = profile.join("remote").join("devices.json");
    write_file_atomic(&devices_file, &bytes)?;

    record_activity_offline(
        profile,
        device_id,
        ActivityEvent::Removed {
            at: now_ms,
            by: "owner".to_owned(),
        },
        now_ms,
    )?;

    verify_device_removal_persisted(profile, device_id)?;
    Ok(to_stored_off_devices(&store.devices))
}

pub(super) fn rename_device_offline(
    profile: &Path,
    device_id: &str,
    new_name: &str,
    now_ms: i64,
) -> Result<Vec<StoredOffDevice>, &'static str> {
    if !is_device_name(new_name) {
        return Err(CONFLICT);
    }
    let mut store = load_verified_device_store(profile);
    let Some(entry) = store.devices.iter_mut().find(|d| d.id == device_id) else {
        return Err(CONFLICT);
    };
    let old_name = entry.name.clone();
    entry.name = new_name.to_owned();

    prepare_hosting_folder(profile)?;
    let bytes = serialize_device_store(&store)?;
    let devices_file = profile.join("remote").join("devices.json");
    write_file_atomic(&devices_file, &bytes)?;

    verify_device_rename_persisted(profile, device_id, new_name)?;

    if old_name != new_name {
        record_activity_offline(
            profile,
            device_id,
            ActivityEvent::Renamed {
                at: now_ms,
                from: old_name,
                to: new_name.to_owned(),
                by: "owner".to_owned(),
            },
            now_ms,
        )?;
    }
    Ok(to_stored_off_devices(&store.devices))
}

fn verify_device_removal_persisted(profile: &Path, device_id: &str) -> Result<(), &'static str> {
    let file = profile.join("remote").join("devices.json");
    let JsonRead::Ok(val) = read_json_file(&file, MAX_SMALL_JSON_BYTES) else {
        return Err(REQUEST_FAILED);
    };
    let Some(obj) = val.as_object() else {
        return Err(REQUEST_FAILED);
    };
    if json_safe_i64(obj.get("version").unwrap_or(&Value::Null)) != Some(DEVICES_SCHEMA_VERSION) {
        return Err(REQUEST_FAILED);
    }
    let Some(devices) = obj.get("devices").and_then(Value::as_array) else {
        return Err(REQUEST_FAILED);
    };
    let still_present = devices
        .iter()
        .any(|e| e.get("id").and_then(Value::as_str) == Some(device_id));
    let recorded_removed = obj
        .get("removed")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|e| e.get("id").and_then(Value::as_str) == Some(device_id))
        });
    if still_present || !recorded_removed {
        return Err(REQUEST_FAILED);
    }
    Ok(())
}

fn verify_device_rename_persisted(
    profile: &Path,
    device_id: &str,
    expected_name: &str,
) -> Result<(), &'static str> {
    let file = profile.join("remote").join("devices.json");
    let JsonRead::Ok(val) = read_json_file(&file, MAX_SMALL_JSON_BYTES) else {
        return Err(REQUEST_FAILED);
    };
    let Some(devices) = val.get("devices").and_then(Value::as_array) else {
        return Err(REQUEST_FAILED);
    };
    let found = devices.iter().any(|e| {
        e.get("id").and_then(Value::as_str) == Some(device_id)
            && e.get("name").and_then(Value::as_str) == Some(expected_name)
    });
    if !found {
        return Err(REQUEST_FAILED);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ActivityLog (matching `src/remote-host/activity.ts` and `live-hosting.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum ActivityEvent {
    Paired {
        at: i64,
        via: Option<String>,
    },
    Connected {
        at: i64,
    },
    Renamed {
        at: i64,
        from: String,
        to: String,
        by: String,
    },
    Removed {
        at: i64,
        by: String,
    },
    Session {
        at: i64,
        kind: String,
        session_id: String,
        title: Option<String>,
    },
    Terminal {
        at: i64,
        kind: String,
        project_path: String,
    },
}

impl ActivityEvent {
    fn at(&self) -> i64 {
        match self {
            Self::Paired { at, .. }
            | Self::Connected { at }
            | Self::Renamed { at, .. }
            | Self::Removed { at, .. }
            | Self::Session { at, .. }
            | Self::Terminal { at, .. } => *at,
        }
    }

    fn to_stored_json(&self) -> Value {
        match self {
            Self::Paired { at, via: Some(v) } => json!({ "at": at, "kind": "paired", "via": v }),
            Self::Paired { at, via: None } => json!({ "at": at, "kind": "paired" }),
            Self::Connected { at } => json!({ "at": at, "kind": "connected" }),
            Self::Renamed { at, from, to, by } => {
                json!({ "at": at, "kind": "renamed", "from": from, "to": to, "by": by })
            }
            Self::Removed { at, by } => json!({ "at": at, "kind": "removed", "by": by }),
            Self::Session {
                at,
                kind,
                session_id,
                title,
            } => json!({ "at": at, "kind": kind, "sessionId": session_id, "title": title }),
            Self::Terminal {
                at,
                kind,
                project_path,
            } => json!({ "at": at, "kind": kind, "projectPath": project_path }),
        }
    }

    fn to_wire_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("at".to_owned(), Value::from(self.at()));
        match self {
            Self::Paired { via, .. } => {
                obj.insert("kind".to_owned(), Value::String("paired".to_owned()));
                if let Some(v) = via {
                    obj.insert("via".to_owned(), Value::String(v.clone()));
                }
            }
            Self::Connected { .. } => {
                obj.insert("kind".to_owned(), Value::String("connected".to_owned()));
            }
            Self::Renamed { from, to, by, .. } => {
                obj.insert("kind".to_owned(), Value::String("renamed".to_owned()));
                obj.insert("by".to_owned(), Value::String(by.clone()));
                obj.insert(
                    "from".to_owned(),
                    sanitize_str(from, 64).map_or(Value::Null, Value::String),
                );
                obj.insert(
                    "to".to_owned(),
                    sanitize_str(to, 64).map_or(Value::Null, Value::String),
                );
            }
            Self::Removed { by, .. } => {
                obj.insert("kind".to_owned(), Value::String("removed".to_owned()));
                obj.insert("by".to_owned(), Value::String(by.clone()));
            }
            Self::Session { kind, title, .. } => {
                obj.insert("kind".to_owned(), Value::String(kind.clone()));
                let projected_title = title.as_deref().and_then(|t| {
                    let redacted = redact_log_text(t);
                    sanitize_str(&redacted, 160)
                });
                obj.insert(
                    "title".to_owned(),
                    projected_title.map_or(Value::Null, Value::String),
                );
            }
            Self::Terminal {
                kind, project_path, ..
            } => {
                obj.insert("kind".to_owned(), Value::String(kind.clone()));
                let base = path_basename(project_path);
                obj.insert(
                    "project".to_owned(),
                    sanitize_str(base, 128).map_or(Value::Null, Value::String),
                );
            }
        }
        Value::Object(obj)
    }
}

fn path_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return "";
    }
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
}

fn cut_activity_title(title: &str) -> String {
    title.chars().take(ACTIVITY_TITLE_CHARS).collect()
}

fn parse_activity_event(value: &Value) -> Option<ActivityEvent> {
    let obj = value.as_object()?;
    let at = is_valid_time(obj.get("at")?)?;
    let kind = obj.get("kind")?.as_str()?;
    match kind {
        "paired" => {
            let via = obj
                .get("via")
                .and_then(Value::as_str)
                .filter(|v| matches!(*v, "account" | "ssh" | "reverse"))
                .map(str::to_owned);
            Some(ActivityEvent::Paired { at, via })
        }
        "connected" => Some(ActivityEvent::Connected { at }),
        "renamed" => {
            let from = obj.get("from")?.as_str()?;
            let to = obj.get("to")?.as_str()?;
            let by = obj.get("by")?.as_str()?;
            if !is_device_name(from) || !is_device_name(to) || !matches!(by, "owner" | "device") {
                return None;
            }
            Some(ActivityEvent::Renamed {
                at,
                from: from.to_owned(),
                to: to.to_owned(),
                by: by.to_owned(),
            })
        }
        "removed" => {
            let by = obj.get("by")?.as_str()?;
            if !matches!(by, "owner" | "unseen" | "reset") {
                return None;
            }
            Some(ActivityEvent::Removed {
                at,
                by: by.to_owned(),
            })
        }
        "session-created" | "session-archived" | "session-deleted" => {
            let session_id = obj.get("sessionId")?.as_str()?;
            if session_id.is_empty() || utf16_len(session_id) > MAX_SESSION_ID {
                return None;
            }
            let title = match obj.get("title") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if cut_activity_title(s) == *s => Some(s.clone()),
                _ => return None,
            };
            Some(ActivityEvent::Session {
                at,
                kind: kind.to_owned(),
                session_id: session_id.to_owned(),
                title,
            })
        }
        "terminal-opened" | "terminal-closed" => {
            let project_path = obj.get("projectPath")?.as_str()?;
            if project_path.is_empty() || utf16_len(project_path) > MAX_PROJECT_PATH {
                return None;
            }
            Some(ActivityEvent::Terminal {
                at,
                kind: kind.to_owned(),
                project_path: project_path.to_owned(),
            })
        }
        _ => None,
    }
}

struct LoadedActivityLog {
    read_only: bool,
    entries: Vec<(String, Vec<ActivityEvent>)>,
}

fn load_activity_log(profile: &Path, now_ms: i64) -> LoadedActivityLog {
    let file = profile.join("remote").join("activity.json");
    let JsonRead::Ok(val) = read_json_file(&file, MAX_SMALL_JSON_BYTES) else {
        return LoadedActivityLog {
            read_only: false,
            entries: Vec::new(),
        };
    };
    let Some(obj) = val.as_object() else {
        return LoadedActivityLog {
            read_only: false,
            entries: Vec::new(),
        };
    };
    let Some(ver) = obj.get("version").and_then(json_safe_i64) else {
        return LoadedActivityLog {
            read_only: false,
            entries: Vec::new(),
        };
    };
    if ver > ACTIVITY_SCHEMA_VERSION {
        // Newer schema: preserve untouched on disk, matching `JsonFile` read-only mode.
        return LoadedActivityLog {
            read_only: true,
            entries: Vec::new(),
        };
    }
    if ver != ACTIVITY_SCHEMA_VERSION {
        return LoadedActivityLog {
            read_only: false,
            entries: Vec::new(),
        };
    }
    let Some(devices) = obj.get("devices").and_then(Value::as_object) else {
        return LoadedActivityLog {
            read_only: false,
            entries: Vec::new(),
        };
    };
    let since = now_ms.saturating_sub(ACTIVITY_DAYS_MS);
    let mut entries = Vec::new();
    for (id, raw_events) in devices {
        if !is_device_id(id) {
            continue;
        }
        let Some(arr) = raw_events.as_array() else {
            continue;
        };
        let mut parsed: Vec<ActivityEvent> = arr.iter().filter_map(parse_activity_event).collect();
        if parsed.len() > MAX_ACTIVITY {
            let drop_n = parsed.len() - MAX_ACTIVITY;
            parsed.drain(0..drop_n);
        }
        parsed.retain(|e| e.at() >= since);
        if !parsed.is_empty() {
            entries.push((id.clone(), parsed));
        }
    }
    LoadedActivityLog {
        read_only: false,
        entries,
    }
}

fn record_activity_offline(
    profile: &Path,
    device_id: &str,
    event: ActivityEvent,
    now_ms: i64,
) -> Result<(), &'static str> {
    let mut log = load_activity_log(profile, now_ms);
    if log.read_only {
        return Ok(());
    }
    let mut events = if let Some(pos) = log.entries.iter().position(|(id, _)| id == device_id) {
        log.entries.remove(pos).1
    } else {
        Vec::new()
    };
    let mut insert_at = events.len();
    while insert_at > 0 && events[insert_at - 1].at() > event.at() {
        insert_at -= 1;
    }
    events.insert(insert_at, event);
    if events.len() > MAX_ACTIVITY {
        let drop_n = events.len() - MAX_ACTIVITY;
        events.drain(0..drop_n);
    }
    log.entries.push((device_id.to_owned(), events));
    if log.entries.len() > MAX_LOGS {
        let drop_n = log.entries.len() - MAX_LOGS;
        log.entries.drain(0..drop_n);
    }
    let mut devices_map = Map::new();
    for (id, evs) in log.entries {
        devices_map.insert(
            id,
            Value::Array(evs.iter().map(ActivityEvent::to_stored_json).collect()),
        );
    }
    let mut text = serde_json::to_string_pretty(&json!({
        "version": ACTIVITY_SCHEMA_VERSION,
        "devices": devices_map,
    }))
    .map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    let file = profile.join("remote").join("activity.json");
    write_file_atomic(&file, text.as_bytes())
}

/// Reads and projects a paired device's activity log (newest first, 30-day window)
/// without writing or quarantining any file.
pub(super) fn read_device_activity_offline(profile: &Path, device_id: &str, now_ms: i64) -> Value {
    let log = load_activity_log(profile, now_ms);
    let events: Vec<Value> = log
        .entries
        .into_iter()
        .find(|(id, _)| id == device_id)
        .map(|(_, evs)| evs.into_iter().rev().map(|e| e.to_wire_json()).collect())
        .unwrap_or_default();
    json!({
        "deviceId": device_id,
        "events": events,
    })
}
