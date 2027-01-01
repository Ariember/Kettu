//! Strict persistence and authorization reads for `<profile>/remote/devices.json`
//! and `<profile>/remote/activity.json`, interoperable with `src/remote-host/devices.ts`,
//! `src/remote-host/activity.ts`, and `native/host-kernel/core/src/desktop/hosting/store.rs`.

use std::collections::HashMap;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use subtle::ConstantTimeEq;

use crate::transport::channel::KEY_LEN;

use super::super::fs_safe::{
    JsonRead, MAX_SETTINGS_BYTES, MAX_SMALL_JSON_BYTES, OPERATION_RESTRICTED, REQUEST_FAILED,
    check_hosting_paths, check_profile_path, prepare_hosting_folder, read_json_file,
    write_file_atomic,
};
use super::super::parse::{
    is_device_field, is_device_id, is_device_model, is_device_name, json_safe_i64, utf16_len,
};
use super::super::store::{
    DEVICES_SCHEMA_VERSION, MAX_DEVICES_SHOWN, assert_supported_devices_version,
    device_id_from_public_key, other_account, peek_account_id,
};

const ACTIVITY_SCHEMA_VERSION: i64 = 1;
const MAX_DEVICES: usize = 1000;
const MAX_REMOVED: usize = 1000;
const MAX_ACCOUNT_ID: usize = 128;
const ACTIVITY_DAYS_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_ACTIVITY: usize = 500;
const MAX_LOGS: usize = 2000;
const ACTIVITY_TITLE_CHARS: usize = 200;
const MAX_SESSION_ID: usize = 128;
const MAX_PROJECT_PATH: usize = 4096;

#[derive(Clone, Debug)]
pub(super) struct StoredDevice {
    pub(super) id: String,
    pub(super) public_key: String,
    pub(super) public_key_bytes: [u8; KEY_LEN],
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) platform: String,
    pub(super) model: String,
    pub(super) added_at: i64,
    pub(super) last_connected_at: Option<i64>,
    pub(super) account: Option<String>,
    pub(super) fields: Map<String, Value>,
    pub(super) hidden_or_revoked: bool,
}

#[derive(Clone, Debug)]
pub(super) struct RemovedDevice {
    pub(super) id: String,
    pub(super) public_key: String,
    pub(super) public_key_bytes: [u8; KEY_LEN],
    pub(super) removed_at: i64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct DeviceStoreSnapshot {
    pub(super) devices: Vec<StoredDevice>,
    pub(super) removed: Vec<RemovedDevice>,
}

impl DeviceStoreSnapshot {
    pub(super) fn find_paired_by_key(&self, key: &[u8; KEY_LEN]) -> Option<(usize, &StoredDevice)> {
        let expected_id = device_id_from_public_key(key);
        self.devices
            .iter()
            .enumerate()
            .find(|(_, d)| d.id == expected_id && bool::from(d.public_key_bytes.ct_eq(key)))
    }

    pub(super) fn find_removed_by_key(&self, key: &[u8; KEY_LEN]) -> Option<&RemovedDevice> {
        let expected_id = device_id_from_public_key(key);
        self.removed
            .iter()
            .find(|r| r.id == expected_id && bool::from(r.public_key_bytes.ct_eq(key)))
    }

    pub(super) fn is_visible_allowed_device(
        &self,
        id: &str,
        key: &[u8; KEY_LEN],
        peer_account: Option<&str>,
        host_account: Option<&str>,
    ) -> bool {
        if !is_device_id(id) || device_id_from_public_key(key) != id {
            return false;
        }
        if self.find_removed_by_key(key).is_some() {
            return false;
        }
        let Some((index, rec)) = self.find_paired_by_key(key) else {
            return false;
        };
        if index >= MAX_DEVICES_SHOWN || rec.hidden_or_revoked {
            return false;
        }
        if other_account(rec.account.as_deref(), host_account) {
            return false;
        }
        if other_account(peer_account, host_account) {
            return false;
        }
        true
    }
}

pub(super) struct NewPairedDevice {
    pub(super) public_key: [u8; KEY_LEN],
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) platform: String,
    pub(super) model: String,
    pub(super) account: Option<String>,
}

pub(super) fn is_account_id(value: &str) -> bool {
    !value.is_empty()
        && utf16_len(value) <= MAX_ACCOUNT_ID
        && !value
            .chars()
            .any(|c| c <= '\u{001f}' || ('\u{007f}'..='\u{009f}').contains(&c))
}

/// Returns the profile's active Kettu account id when cloud is enabled, or `None` when
/// cloud is disabled or no valid account record exists.
pub(super) fn current_host_account(profile: &Path) -> Option<String> {
    if !is_cloud_enabled(profile) {
        return None;
    }
    peek_account_id(profile)
}

fn is_cloud_enabled(profile: &Path) -> bool {
    let settings_path = profile.join("settings.json");
    if check_profile_path(&settings_path, false).is_err() {
        return true;
    }
    let JsonRead::Ok(val) = read_json_file(&settings_path, MAX_SETTINGS_BYTES) else {
        return true;
    };
    let Some(map) = val.as_object() else {
        return true;
    };
    match map.get("cloud").and_then(Value::as_object) {
        Some(cloud) => cloud
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        None => true,
    }
}

/// Reads whether direct web client serving is enabled on this profile (settings or legacy file).
pub(super) fn is_direct_web_enabled(profile: &Path) -> bool {
    let settings_path = profile.join("settings.json");
    if check_profile_path(&settings_path, false).is_ok()
        && let JsonRead::Ok(Value::Object(map)) = read_json_file(&settings_path, MAX_SETTINGS_BYTES)
        && let Some(remote) = map
            .get("hosting")
            .or_else(|| map.get("remote"))
            .and_then(Value::as_object)
        && let Some(direct) = remote.get("direct").and_then(Value::as_object)
        && let Some(web) = direct.get("web").and_then(Value::as_bool)
    {
        return web;
    }
    let legacy = profile.join("remote").join("gpui-web.json");
    if check_profile_path(&legacy, false).is_err() {
        return false;
    }
    matches!(
        read_json_file(&legacy, MAX_SMALL_JSON_BYTES),
        JsonRead::Ok(Value::Object(obj))
            if obj.get("version").and_then(json_safe_i64) == Some(1)
                && obj.get("enabled").and_then(Value::as_bool) == Some(true)
    )
}

/// Reads `<profile>/remote/devices.json` strictly, failing closed on corruption, newer schema
/// versions, or unsafe paths. Missing file returns an empty store.
pub(super) fn load_device_store_strict(
    profile: &Path,
) -> Result<DeviceStoreSnapshot, &'static str> {
    check_hosting_paths(profile)?;
    let file = profile.join("remote").join("devices.json");
    match read_json_file(&file, MAX_SMALL_JSON_BYTES) {
        JsonRead::Missing => Ok(DeviceStoreSnapshot::default()),
        JsonRead::Invalid => Err(REQUEST_FAILED),
        JsonRead::Ok(val) => parse_device_store(&val),
    }
}

fn canonical_public_key_bytes(text: &str) -> Option<[u8; KEY_LEN]> {
    let decoded = STANDARD.decode(text).ok()?;
    if decoded.len() != KEY_LEN {
        return None;
    }
    if STANDARD.encode(&decoded) != text {
        return None;
    }
    let mut bytes = [0u8; KEY_LEN];
    bytes.copy_from_slice(&decoded);
    Some(bytes)
}

fn is_valid_time(val: &Value) -> Option<i64> {
    let t = json_safe_i64(val)?;
    (t >= 0).then_some(t)
}

fn parse_device_record(value: &Value) -> Option<StoredDevice> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let public_key = obj.get("publicKey")?.as_str()?;
    let public_key_bytes = canonical_public_key_bytes(public_key)?;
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
    let hidden_or_revoked = obj.get("hidden").and_then(Value::as_bool) == Some(true)
        || obj.get("revoked").and_then(Value::as_bool) == Some(true);
    Some(StoredDevice {
        id: id.to_owned(),
        public_key: public_key.to_owned(),
        public_key_bytes,
        name: name.to_owned(),
        kind: kind.to_owned(),
        platform: platform.to_owned(),
        model: model.to_owned(),
        added_at,
        last_connected_at,
        account,
        fields: obj.clone(),
        hidden_or_revoked,
    })
}

fn parse_removed_record(value: &Value) -> Option<RemovedDevice> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let public_key = obj.get("publicKey")?.as_str()?;
    let public_key_bytes = canonical_public_key_bytes(public_key)?;
    let removed_at = is_valid_time(obj.get("removedAt")?)?;
    Some(RemovedDevice {
        id: id.to_owned(),
        public_key: public_key.to_owned(),
        public_key_bytes,
        removed_at,
    })
}

fn parse_device_store(val: &Value) -> Result<DeviceStoreSnapshot, &'static str> {
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    let ver = obj
        .get("version")
        .and_then(json_safe_i64)
        .ok_or(REQUEST_FAILED)?;
    if ver > DEVICES_SCHEMA_VERSION {
        return Err(OPERATION_RESTRICTED);
    }
    if ver != DEVICES_SCHEMA_VERSION {
        return Err(REQUEST_FAILED);
    }
    let raw_devices = obj
        .get("devices")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    if raw_devices.len() > MAX_DEVICES {
        return Err(REQUEST_FAILED);
    }
    let mut parsed_devices = Vec::with_capacity(raw_devices.len());
    for item in raw_devices {
        parsed_devices.push(parse_device_record(item).ok_or(REQUEST_FAILED)?);
    }
    let mut parsed_removed = Vec::new();
    if let Some(raw_removed) = obj.get("removed") {
        let arr = raw_removed.as_array().ok_or(REQUEST_FAILED)?;
        if arr.len() > MAX_REMOVED {
            return Err(REQUEST_FAILED);
        }
        for item in arr {
            parsed_removed.push(parse_removed_record(item).ok_or(REQUEST_FAILED)?);
        }
    }

    // Drop entries whose id does not match SHA-256(publicKey)[0..16] hex (`withTrueIds`),
    // deduplicating by id/key preserving map-insertion order.
    let mut devices: Vec<StoredDevice> = Vec::new();
    let mut seen_device_id = HashMap::<String, usize>::new();
    for rec in parsed_devices {
        if device_id_from_public_key(&rec.public_key_bytes) != rec.id {
            continue;
        }
        if let Some(&idx) = seen_device_id.get(&rec.id) {
            devices[idx] = rec;
        } else {
            seen_device_id.insert(rec.id.clone(), devices.len());
            devices.push(rec);
        }
    }

    let mut removed: Vec<RemovedDevice> = Vec::new();
    let mut seen_removed_key = HashMap::<String, usize>::new();
    for rec in parsed_removed {
        if device_id_from_public_key(&rec.public_key_bytes) != rec.id {
            continue;
        }
        if let Some(&idx) = seen_removed_key.get(&rec.public_key) {
            removed[idx] = rec;
        } else {
            seen_removed_key.insert(rec.public_key.clone(), removed.len());
            removed.push(rec);
        }
    }

    Ok(DeviceStoreSnapshot { devices, removed })
}

fn serialize_device_store(store: &DeviceStoreSnapshot) -> Result<Vec<u8>, &'static str> {
    let devices: Vec<Value> = store
        .devices
        .iter()
        .map(|d| {
            // Never erase device restrictions or unknown fields on unrelated updates.
            let mut obj = d.fields.clone();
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

/// Persists a newly paired device into `<profile>/remote/devices.json` and records a `paired`
/// event in `<profile>/remote/activity.json`, matching `DeviceStore::add` in `devices.ts`.
pub(super) fn persist_paired_device(
    profile: &Path,
    new_device: &NewPairedDevice,
    now_ms: i64,
) -> Result<StoredDevice, &'static str> {
    check_hosting_paths(profile)?;
    assert_supported_devices_version(profile)?;

    if !is_device_name(&new_device.name)
        || !is_device_field(&new_device.kind)
        || !is_device_field(&new_device.platform)
        || !is_device_model(&new_device.model)
    {
        return Err(REQUEST_FAILED);
    }
    if let Some(ref acc) = new_device.account
        && !is_account_id(acc)
    {
        return Err(REQUEST_FAILED);
    }

    let mut store = load_device_store_strict(profile)?;
    let id = device_id_from_public_key(&new_device.public_key);
    let public_key_b64 = STANDARD.encode(new_device.public_key);

    let existing_pos = store.devices.iter().position(|d| d.id == id);
    if existing_pos.unwrap_or(store.devices.len()) >= MAX_DEVICES_SHOWN {
        return Err(OPERATION_RESTRICTED);
    }

    let record = StoredDevice {
        id: id.clone(),
        public_key: public_key_b64.clone(),
        public_key_bytes: new_device.public_key,
        name: new_device.name.clone(),
        kind: new_device.kind.clone(),
        platform: new_device.platform.clone(),
        model: new_device.model.clone(),
        added_at: now_ms,
        last_connected_at: Some(now_ms),
        account: new_device.account.clone(),
        // Re-pairing starts fresh without previous push registrations (`devices.ts`).
        fields: Map::new(),
        hidden_or_revoked: false,
    };

    if let Some(pos) = existing_pos {
        store.devices[pos] = record.clone();
    } else {
        store.devices.push(record.clone());
    }
    store
        .removed
        .retain(|entry| entry.public_key != public_key_b64 && entry.id != id);

    prepare_hosting_folder(profile)?;
    let bytes = serialize_device_store(&store)?;
    write_file_atomic(&profile.join("remote").join("devices.json"), &bytes)?;

    let _ = record_activity_event(profile, &id, ActivityRecord::Paired { at: now_ms }, now_ms);
    Ok(record)
}

/// Updates `lastConnectedAt`, `account`, and `platform` on an already-paired device after
/// successful authentication.
pub(super) fn note_device_connected(
    profile: &Path,
    device_id: &str,
    account: Option<&str>,
    platform: &str,
    now_ms: i64,
) -> Result<(), &'static str> {
    let mut store = load_device_store_strict(profile)?;
    let Some(entry) = store.devices.iter_mut().find(|d| d.id == device_id) else {
        return Ok(());
    };
    entry.last_connected_at = Some(now_ms);
    if let Some(account) = account {
        entry.account = Some(account.to_owned());
    }
    if is_device_field(platform) {
        entry.platform = platform.to_owned();
    }
    prepare_hosting_folder(profile)?;
    let bytes = serialize_device_store(&store)?;
    write_file_atomic(&profile.join("remote").join("devices.json"), &bytes)?;
    let _ = record_activity_event(
        profile,
        device_id,
        ActivityRecord::Connected { at: now_ms },
        now_ms,
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal activity log appender preserving existing v1 schema (`activity.ts`)
// ---------------------------------------------------------------------------

enum ActivityRecord {
    Paired { at: i64 },
    Connected { at: i64 },
}

impl ActivityRecord {
    fn at(&self) -> i64 {
        match self {
            Self::Paired { at } | Self::Connected { at } => *at,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Paired { at } => json!({ "at": at, "kind": "paired" }),
            Self::Connected { at } => json!({ "at": at, "kind": "connected" }),
        }
    }
}

fn valid_activity_event(value: &Value) -> Option<i64> {
    let obj = value.as_object()?;
    let at = is_valid_time(obj.get("at")?)?;
    let kind = obj.get("kind")?.as_str()?;
    match kind {
        "paired" | "connected" => Some(at),
        "renamed" => {
            let from = obj.get("from")?.as_str()?;
            let to = obj.get("to")?.as_str()?;
            let by = obj.get("by")?.as_str()?;
            (is_device_name(from) && is_device_name(to) && matches!(by, "owner" | "device"))
                .then_some(at)
        }
        "removed" => {
            let by = obj.get("by")?.as_str()?;
            matches!(by, "owner" | "unseen" | "reset").then_some(at)
        }
        "session-created" | "session-archived" | "session-deleted" => {
            let session_id = obj.get("sessionId")?.as_str()?;
            if session_id.is_empty() || utf16_len(session_id) > MAX_SESSION_ID {
                return None;
            }
            match obj.get("title") {
                None | Some(Value::Null) => Some(at),
                Some(Value::String(s)) if s.chars().count() <= ACTIVITY_TITLE_CHARS => Some(at),
                _ => None,
            }
        }
        "terminal-opened" | "terminal-closed" => {
            let project_path = obj.get("projectPath")?.as_str()?;
            (!project_path.is_empty() && utf16_len(project_path) <= MAX_PROJECT_PATH).then_some(at)
        }
        _ => None,
    }
}

fn record_activity_event(
    profile: &Path,
    device_id: &str,
    event: ActivityRecord,
    now_ms: i64,
) -> Result<(), &'static str> {
    let file = profile.join("remote").join("activity.json");
    let since = now_ms.saturating_sub(ACTIVITY_DAYS_MS);
    let mut entries: Vec<(String, Vec<(i64, Value)>)> = Vec::new();

    if let JsonRead::Ok(Value::Object(obj)) = read_json_file(&file, MAX_SMALL_JSON_BYTES)
        && let Some(ver) = obj.get("version").and_then(json_safe_i64)
    {
        if ver > ACTIVITY_SCHEMA_VERSION {
            // Preserve newer-version activity logs untouched on disk.
            return Ok(());
        }
        if ver == ACTIVITY_SCHEMA_VERSION
            && let Some(devices) = obj.get("devices").and_then(Value::as_object)
        {
            for (id, raw_events) in devices {
                if !is_device_id(id) {
                    continue;
                }
                let Some(arr) = raw_events.as_array() else {
                    continue;
                };
                let mut parsed: Vec<(i64, Value)> = arr
                    .iter()
                    .filter_map(|v| valid_activity_event(v).map(|at| (at, v.clone())))
                    .collect();
                if parsed.len() > MAX_ACTIVITY {
                    let drop_n = parsed.len() - MAX_ACTIVITY;
                    parsed.drain(0..drop_n);
                }
                parsed.retain(|(at, _)| *at >= since);
                if !parsed.is_empty() {
                    entries.push((id.clone(), parsed));
                }
            }
        }
    }

    let mut events = if let Some(pos) = entries.iter().position(|(id, _)| id == device_id) {
        entries.remove(pos).1
    } else {
        Vec::new()
    };
    let ev_at = event.at();
    let mut insert_at = events.len();
    while insert_at > 0 && events[insert_at - 1].0 > ev_at {
        insert_at -= 1;
    }
    events.insert(insert_at, (ev_at, event.to_json()));
    if events.len() > MAX_ACTIVITY {
        let drop_n = events.len() - MAX_ACTIVITY;
        events.drain(0..drop_n);
    }
    entries.push((device_id.to_owned(), events));
    if entries.len() > MAX_LOGS {
        let drop_n = entries.len() - MAX_LOGS;
        entries.drain(0..drop_n);
    }

    let mut devices_map = Map::new();
    for (id, evs) in entries {
        devices_map.insert(id, Value::Array(evs.into_iter().map(|(_, v)| v).collect()));
    }
    let mut text = serde_json::to_string_pretty(&json!({
        "version": ACTIVITY_SCHEMA_VERSION,
        "devices": devices_map,
    }))
    .map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    write_file_atomic(&file, text.as_bytes())
}
