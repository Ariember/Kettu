//! Local desktop config-sync status, offline sync preferences, backend picker,
//! and strict wire validation for `service: "account"`.
//!
//! Mirrors `native/desktop/preview/live-account-sync.ts`,
//! `native/desktop/preview/live-config-sync.ts`,
//! `native/desktop/preview/live-sync-options.ts`,
//! `native/desktop/preview/live-sync-domains.ts`,
//! `native/desktop/preview/live-sync-backends.ts`,
//! `native/desktop/preview/live-sync-comparison.ts`,
//! `native/desktop/preview/live-sync-handoff.ts`,
//! `native/desktop/preview/live-sync-review.ts`, and
//! `native/desktop/preview/live-sync-start.ts`.
//!
//! Invariants:
//! - Strict wire validation runs before any disk I/O or state checks.
//! - Read-only paths never mutate files or quarantine corrupt records.
//! - Errors return safe static domain error codes.

pub mod cloud;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::store::{
    AccountLoadState, CONFLICT, INVALID_REQUEST, OPERATION_RESTRICTED, REQUEST_FAILED,
    UNSUPPORTED_OP, check_dir_or_missing, check_profile_dir, check_regular_file_or_missing,
    check_store_file, ensure_private_dir, is_permission_error, json_i64_opt, json_safe_u64,
    read_checked_file, sha256_hex, utf16_len,
};
use super::vault::{
    CredentialCipher, GrantReadError, SyncKeyInspection, inspect_sync_key_readonly,
    read_local_grant_detailed, save_local_grant, sync_account_dir_hash, sync_key_hash,
};
use super::{AccountSettings, OwnRelayEntry, ProfileState, with_profile_state};

const OFFICIAL_SYNC_BACKEND_ID: &str = "kettu-cloud";
const SYNC_MAX_BACKUPS: usize = 10;
const STATE_FILE_VERSION: i64 = 1;
const BACKUP_INDEX_VERSION: i64 = 1;
const MAX_META_FILE_BYTES: u64 = 1024 * 1024;
const MAX_RECOVERY_CODE_INPUT_CHARS: usize = 1024;
const MAX_REVIEW_OBJECTS: u64 = 32;
const MAX_COMPARE_ENTRIES: usize = 32;
const MAX_SSH_VAULT_CHECK_BYTES: u64 = 16 * 1024 * 1024;

const COLLECTIONS: &[&str] = &[
    "themes",
    "skills",
    "mcp",
    "workflows",
    "commandsRoles",
    "memory",
    "secrets",
    "hostsNetwork",
    "tasksBoard",
    "botPersonas",
    "routines",
    "sshBookmarks",
    "modelProviders",
];

const CONFIG_SYNC_DOMAINS: &[&str] = &[
    "settings",
    "themes",
    "skills",
    "mcp",
    "workflows",
    "commands-roles",
    "optional",
    "memory",
    "secrets",
    "hosts-network",
    "tasks-board",
    "client-prefs",
];

const SYNC_EXTRA_NAMES: &[&str] = &[
    "layout",
    "usage",
    "terminal",
    "clientPrefs",
    "clientOnly",
    "clientLocal",
    "clientRemote",
    "collections",
    "collectionsOnly",
];

const REVIEW_DECISIONS: &[&str] = &[
    "apply", "cancel", "approve", "reject", "local", "remote", "both", "takeover",
];

const HARNESS_IDS: &[&str] = &[
    "claude-code",
    "codex",
    "opencode",
    "pi",
    "omp",
    "antigravity",
    "gemini",
    "copilot",
    "codebuddy",
    "deepseek",
    "kimi",
    "minimax",
    "grok",
    "qoder",
    "qoder-cn",
    "zcode",
    "cline",
    "qwen",
    "kilo",
    "goose",
    "hermes",
    "mistral-vibe",
    "devin",
    "fake-agent",
];

pub(crate) fn is_sync_action(action: &str) -> bool {
    matches!(
        action,
        "syncStatus"
            | "syncCreate"
            | "syncEnableFresh"
            | "syncCopy"
            | "syncRestore"
            | "syncNow"
            | "syncRollback"
            | "syncConfigure"
            | "syncHandoff"
            | "syncReview"
            | "syncResetReview"
            | "syncResetVault"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyncPreferences {
    pub(crate) enabled: bool,
    pub(crate) relay_push: bool,
    pub(crate) settings: bool,
    pub(crate) client_prefs: bool,
    pub(crate) layout: bool,
    pub(crate) usage: bool,
    pub(crate) terminal: bool,
    pub(crate) auto_trust_handoff: Option<bool>,
    pub(crate) executable_gate: Option<bool>,
    pub(crate) collections: BTreeMap<String, bool>,
}

impl SyncPreferences {
    fn desktop_default(relay_push: bool) -> Self {
        Self {
            enabled: false,
            relay_push,
            settings: true,
            client_prefs: false,
            layout: false,
            usage: false,
            terminal: false,
            auto_trust_handoff: Some(true),
            executable_gate: Some(false),
            collections: BTreeMap::new(),
        }
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("enabled".to_owned(), Value::Bool(self.enabled));
        obj.insert("relayPush".to_owned(), Value::Bool(self.relay_push));
        obj.insert("settings".to_owned(), Value::Bool(self.settings));
        obj.insert("clientPrefs".to_owned(), Value::Bool(self.client_prefs));
        obj.insert("layout".to_owned(), Value::Bool(self.layout));
        obj.insert("usage".to_owned(), Value::Bool(self.usage));
        obj.insert("terminal".to_owned(), Value::Bool(self.terminal));
        if let Some(flag) = self.auto_trust_handoff {
            obj.insert("autoTrustHandoff".to_owned(), Value::Bool(flag));
        }
        if let Some(flag) = self.executable_gate {
            obj.insert("executableGate".to_owned(), Value::Bool(flag));
        }
        if !self.collections.is_empty() {
            let mut cols = Map::new();
            for (k, v) in &self.collections {
                if *v {
                    cols.insert(k.clone(), Value::Bool(true));
                }
            }
            if !cols.is_empty() {
                obj.insert("collections".to_owned(), Value::Object(cols));
            }
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BackupSummary {
    id: String,
    created_at: u64,
    size_bytes: u64,
}

#[derive(Clone, Debug)]
struct LocalMeta {
    backups: Vec<BackupSummary>,
    last_sync_at: Option<u64>,
    used_bytes: Option<u64>,
    quota_bytes: Option<u64>,
}

enum LocalMetaResult {
    Ok(LocalMeta),
    Corrupt(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BackendLocation {
    id: String,
    destination: String,
}

impl BackendLocation {
    fn official() -> Self {
        Self {
            id: OFFICIAL_SYNC_BACKEND_ID.to_owned(),
            destination: String::new(),
        }
    }

    fn is_official(&self) -> bool {
        self.id == OFFICIAL_SYNC_BACKEND_ID && self.destination.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SavedBackend {
    location: BackendLocation,
    relay_push: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackendRequest {
    List,
    Select { index: u64, revision: u64 },
    SetRelayPush { relay_push: bool, revision: u64 },
}

pub(crate) enum ParsedSyncRequest {
    Status,
    Configure {
        revision: u64,
        preferences: SyncPreferences,
    },
    SyncOp {
        action: &'static str,
        revision: u64,
    },
}

pub(crate) fn validate_sync_preferences(raw: &Value) -> Result<SyncPreferences, &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    let has_collections = obj.contains_key("collections");
    let has_auto_trust = obj.contains_key("autoTrustHandoff");
    let has_executable_gate = obj.contains_key("executableGate");
    let expected = 7
        + usize::from(has_collections)
        + usize::from(has_auto_trust)
        + usize::from(has_executable_gate);
    if obj.len() != expected {
        return Err(INVALID_REQUEST);
    }

    let req_bool = |key: &str| -> Result<bool, &'static str> {
        obj.get(key).and_then(Value::as_bool).ok_or(INVALID_REQUEST)
    };
    let enabled = req_bool("enabled")?;
    let relay_push = req_bool("relayPush")?;
    let settings = req_bool("settings")?;
    let client_prefs = req_bool("clientPrefs")?;
    let layout = req_bool("layout")?;
    let usage = req_bool("usage")?;
    let terminal = req_bool("terminal")?;

    let auto_trust_handoff = if has_auto_trust {
        Some(req_bool("autoTrustHandoff")?)
    } else {
        None
    };
    let executable_gate = if has_executable_gate {
        Some(req_bool("executableGate")?)
    } else {
        None
    };
    let collections = if has_collections {
        parse_collections(obj.get("collections").ok_or(INVALID_REQUEST)?)?
    } else {
        BTreeMap::new()
    };

    if (!settings && (layout || terminal)) || (!settings && !client_prefs && usage) {
        return Err(INVALID_REQUEST);
    }

    Ok(SyncPreferences {
        enabled,
        relay_push,
        settings,
        client_prefs,
        layout,
        usage,
        terminal,
        auto_trust_handoff,
        executable_gate,
        collections,
    })
}

fn parse_collections(raw: &Value) -> Result<BTreeMap<String, bool>, &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    let mut out = BTreeMap::new();
    for (key, value) in obj {
        let allowed = COLLECTIONS.contains(&key.as_str()) || key == "botPersonasBackupOnly";
        if !allowed || value.as_bool() != Some(true) {
            return Err(INVALID_REQUEST);
        }
        out.insert(key.clone(), true);
    }
    if out.contains_key("botPersonasBackupOnly") && !out.contains_key("botPersonas") {
        return Err(INVALID_REQUEST);
    }
    Ok(out)
}

fn validate_starter(raw: &Value) -> Result<(), &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    if obj.len() != 3 {
        return Err(INVALID_REQUEST);
    }
    let settings = obj
        .get("settings")
        .and_then(Value::as_bool)
        .ok_or(INVALID_REQUEST)?;
    let client_prefs = obj
        .get("clientPrefs")
        .and_then(Value::as_bool)
        .ok_or(INVALID_REQUEST)?;
    let themes = obj
        .get("themes")
        .and_then(Value::as_bool)
        .ok_or(INVALID_REQUEST)?;
    if !settings && !client_prefs && !themes {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn validate_handoff_choice(obj: &Map<String, Value>) -> Result<(), &'static str> {
    let choice = obj
        .get("choice")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !matches!(choice, "request" | "approve" | "reject") {
        return Err(INVALID_REQUEST);
    }
    let index = obj
        .get("index")
        .and_then(json_safe_u64)
        .ok_or(INVALID_REQUEST)?;
    if index >= 128 || (choice != "request" && index != 0) {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn validate_review_request(obj: &Map<String, Value>) -> Result<(), &'static str> {
    let choice = obj
        .get("choice")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !REVIEW_DECISIONS.contains(&choice) {
        return Err(INVALID_REQUEST);
    }
    let index = obj.get("index").ok_or(INVALID_REQUEST)?;
    if let Some(arr) = index.as_array() {
        if !matches!(choice, "approve" | "reject")
            || arr.is_empty()
            || arr.len() > MAX_REVIEW_OBJECTS as usize
        {
            return Err(INVALID_REQUEST);
        }
        let mut prev: i64 = -1;
        for entry in arr {
            let n = json_safe_u64(entry).ok_or(INVALID_REQUEST)?;
            if n >= MAX_REVIEW_OBJECTS || (n as i64) <= prev {
                return Err(INVALID_REQUEST);
            }
            prev = n as i64;
        }
        return Ok(());
    }
    let n = json_safe_u64(index).ok_or(INVALID_REQUEST)?;
    if n >= MAX_REVIEW_OBJECTS || (matches!(choice, "apply" | "cancel") && n != 0) {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn validate_backup_index(obj: &Map<String, Value>) -> Result<(), &'static str> {
    let backup = obj
        .get("backup")
        .and_then(json_safe_u64)
        .ok_or(INVALID_REQUEST)?;
    if backup >= SYNC_MAX_BACKUPS as u64 {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn validate_sync_extras(action: &str, obj: &Map<String, Value>) -> Result<(), &'static str> {
    let Some(raw_extras) = obj.get("extras") else {
        return Ok(());
    };
    let arr = raw_extras.as_array().ok_or(INVALID_REQUEST)?;
    if arr.len() > SYNC_EXTRA_NAMES.len() {
        return Err(INVALID_REQUEST);
    }
    let mut seen: HashSet<&str> = HashSet::with_capacity(arr.len());
    for item in arr {
        let name = item.as_str().ok_or(INVALID_REQUEST)?;
        if !SYNC_EXTRA_NAMES.contains(&name) || !seen.insert(name) {
            return Err(INVALID_REQUEST);
        }
    }
    let client = seen.contains("clientPrefs");
    let choices =
        usize::from(seen.contains("clientLocal")) + usize::from(seen.contains("clientRemote"));
    if (client && action != "syncNow")
        || choices > usize::from(client)
        || (seen.contains("collectionsOnly")
            && (!seen.contains("collections")
                || seen.contains("layout")
                || seen.contains("terminal")
                || seen.contains("usage")
                || client))
        || (seen.contains("clientOnly")
            && (!client || seen.contains("layout") || seen.contains("terminal")))
    {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn has_exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|key| obj.contains_key(*key))
}

/// Validates a `syncCompare` request envelope matching `live-sync-comparison.ts`.
/// Without an active workspace comparison review ticket, valid requests fail with `conflict`.
pub(crate) fn handle_sync_compare(
    profile: &Path,
    obj: &Map<String, Value>,
) -> Result<Value, &'static str> {
    if !has_exact_keys(obj, &["action", "revision", "ticket", "entries"]) {
        return Err(INVALID_REQUEST);
    }
    let revision = obj
        .get("revision")
        .and_then(json_safe_u64)
        .ok_or(INVALID_REQUEST)?;
    if revision == 0 {
        return Err(INVALID_REQUEST);
    }
    let ticket = obj
        .get("ticket")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if ticket.len() != 32 || !is_lower_hex(ticket) {
        return Err(INVALID_REQUEST);
    }
    let entries = obj
        .get("entries")
        .and_then(Value::as_array)
        .ok_or(INVALID_REQUEST)?;
    if entries.is_empty() || entries.len() > MAX_COMPARE_ENTRIES {
        return Err(INVALID_REQUEST);
    }
    let mut prev: i64 = -1;
    for entry in entries {
        let rec = entry.as_object().ok_or(INVALID_REQUEST)?;
        if !has_exact_keys(rec, &["index", "reference"]) {
            return Err(INVALID_REQUEST);
        }
        let idx = rec
            .get("index")
            .and_then(json_safe_u64)
            .ok_or(INVALID_REQUEST)?;
        if idx >= MAX_COMPARE_ENTRIES as u64 || (idx as i64) <= prev {
            return Err(INVALID_REQUEST);
        }
        let reference = rec
            .get("reference")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        if reference.len() != 8 || !is_lower_hex(reference) {
            return Err(INVALID_REQUEST);
        }
        prev = idx as i64;
    }
    check_profile_dir(profile)?;
    Err(CONFLICT)
}

/// Validates a `takeoverBot` request envelope matching `live-account-sync.ts`.
pub(crate) fn handle_takeover_bot(
    profile: &Path,
    obj: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let has_fallback = obj.contains_key("fallback");
    let valid_keys = if has_fallback {
        has_exact_keys(obj, &["action", "botId", "fallback"])
    } else {
        has_exact_keys(obj, &["action", "botId"])
    };
    if !valid_keys {
        return Err(INVALID_REQUEST);
    }
    let bot_id = obj
        .get("botId")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or(INVALID_REQUEST)?;
    if !is_takeover_bot_id(bot_id) {
        return Err(INVALID_REQUEST);
    }
    if has_fallback {
        let fb = obj.get("fallback").ok_or(INVALID_REQUEST)?;
        if !fb.is_null() {
            let rec = fb.as_object().ok_or(INVALID_REQUEST)?;
            let name = rec
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or(INVALID_REQUEST)?;
            let handle = rec
                .get("handle")
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or(INVALID_REQUEST)?;
            let agent_id = rec
                .get("agentId")
                .and_then(Value::as_str)
                .ok_or(INVALID_REQUEST)?;
            if name.is_empty()
                || utf16_len(name) > 80
                || handle.is_empty()
                || utf16_len(handle) > 64
                || !HARNESS_IDS.contains(&agent_id)
            {
                return Err(INVALID_REQUEST);
            }
        }
    }
    check_profile_dir(profile)?;
    Err(OPERATION_RESTRICTED)
}

fn is_takeover_bot_id(id: &str) -> bool {
    let Some(suffix) = id.strip_prefix("bot-") else {
        return false;
    };
    (6..=24).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn parse_backend_request(
    obj: &Map<String, Value>,
) -> Result<BackendRequest, &'static str> {
    if obj.len() == 1 {
        return Ok(BackendRequest::List);
    }
    if obj.len() != 3 {
        return Err(INVALID_REQUEST);
    }
    let revision = obj
        .get("revision")
        .and_then(json_safe_u64)
        .filter(|&r| r >= 1)
        .ok_or(INVALID_REQUEST)?;
    if let Some(relay_push) = obj.get("relayPush").and_then(Value::as_bool) {
        return Ok(BackendRequest::SetRelayPush {
            relay_push,
            revision,
        });
    }
    let index = obj
        .get("index")
        .and_then(json_safe_u64)
        .ok_or(INVALID_REQUEST)?;
    Ok(BackendRequest::Select { index, revision })
}

fn backend_store_paths(
    profile: &Path,
    owner: Option<&str>,
) -> Result<(PathBuf, String), &'static str> {
    let payload =
        serde_json::to_string(&json!(["sync-storage", owner])).map_err(|_| REQUEST_FAILED)?;
    let key = sha256_hex(payload.as_bytes());
    let file = profile.join("sync").join(format!("backend-{key}.json"));
    let binding = format!("desktop-backend:{key}");
    Ok((file, binding))
}

fn parse_saved_backend_selection(raw: &Value) -> Result<BackendLocation, &'static str> {
    let obj = raw.as_object().ok_or(OPERATION_RESTRICTED)?;
    if obj.len() != 2 {
        return Err(OPERATION_RESTRICTED);
    }
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or(OPERATION_RESTRICTED)?;
    let destination = obj
        .get("destination")
        .and_then(Value::as_str)
        .ok_or(OPERATION_RESTRICTED)?;
    if destination.is_empty() && id == OFFICIAL_SYNC_BACKEND_ID {
        return Ok(BackendLocation::official());
    }
    if destination.is_empty() && id.starts_with("plugin:") {
        return Ok(BackendLocation::official());
    }
    if let Some(relay_id) = id.strip_prefix("own-relay:")
        && is_own_relay_id(relay_id)
        && destination.len() == 64
        && is_lower_hex(destination)
    {
        return Ok(BackendLocation {
            id: id.to_owned(),
            destination: destination.to_owned(),
        });
    }
    Err(OPERATION_RESTRICTED)
}

fn is_own_relay_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn read_saved_backend(
    profile: &Path,
    owner: Option<&str>,
    cipher: &dyn CredentialCipher,
) -> Result<Option<SavedBackend>, &'static str> {
    let (file, binding) = backend_store_paths(profile, owner)?;
    check_store_file(&file)?;
    let saved = match read_local_grant_detailed(&file, cipher, &binding) {
        Ok(None) => return Ok(None),
        Ok(Some(val)) => val,
        Err(GrantReadError::Restricted) => return Err(OPERATION_RESTRICTED),
        Err(GrantReadError::Permissions | GrantReadError::Storage) => return Err(REQUEST_FAILED),
    };
    let obj = saved.as_object().ok_or(OPERATION_RESTRICTED)?;
    let location = parse_saved_backend_selection(obj.get("location").ok_or(OPERATION_RESTRICTED)?)?;
    let relay_push = obj
        .get("relayPush")
        .and_then(Value::as_bool)
        .ok_or(OPERATION_RESTRICTED)?;
    Ok(Some(SavedBackend {
        location,
        relay_push,
    }))
}

fn load_effective_backend(
    profile: &Path,
    owner: Option<&str>,
    cipher: &dyn CredentialCipher,
) -> Result<SavedBackend, &'static str> {
    let saved = read_saved_backend(profile, owner, cipher)?;
    let initial = if saved.is_none() && owner.is_some() {
        read_saved_backend(profile, None, cipher)?.map(|g| g.relay_push)
    } else {
        None
    };
    Ok(SavedBackend {
        location: saved
            .as_ref()
            .map_or_else(BackendLocation::official, |s| s.location.clone()),
        relay_push: saved.map(|s| s.relay_push).or(initial).unwrap_or(true),
    })
}

fn normalize_account_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(['\r', '\n', '\0']) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn backend_owner(settings: &AccountSettings, account: &AccountLoadState) -> Option<Option<String>> {
    if !settings.cloud {
        return Some(None);
    }
    match account {
        AccountLoadState::SignedOut => Some(None),
        AccountLoadState::SignedIn(stored) => normalize_account_id(&stored.profile.id).map(Some),
        AccountLoadState::Unavailable => None,
    }
}

fn relay_has_stored_access_key(profile: &Path, relay_id: &str) -> bool {
    let file = profile.join("remote").join("relay-access-key.json");
    let Ok(Some(bytes)) = read_checked_file(&file, 64 * 1024) else {
        return false;
    };
    let Ok(raw) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let Some(obj) = raw.as_object() else {
        return false;
    };
    match json_i64_opt(obj.get("version")) {
        Some(1) => {
            relay_id == "default"
                && obj
                    .get("key")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        }
        Some(2) => obj
            .get("keys")
            .and_then(Value::as_object)
            .and_then(|keys| keys.get(relay_id))
            .is_some_and(|entry| !entry.is_null()),
        _ => false,
    }
}

fn relay_location(entry: &OwnRelayEntry) -> BackendLocation {
    let payload = serde_json::to_string(&json!([entry.url, entry.pin])).unwrap_or_default();
    BackendLocation {
        id: format!("own-relay:{}", entry.id),
        destination: sha256_hex(payload.as_bytes()),
    }
}

fn backend_menu_items(
    profile: &Path,
    settings: &AccountSettings,
    current: &BackendLocation,
) -> (Vec<Value>, Value) {
    let mut items = vec![json!({ "kind": "official", "name": "" })];
    let mut selected = if current.is_official() {
        json!(0)
    } else {
        Value::Null
    };
    for relay in &settings.own_relays {
        if !is_own_relay_id(&relay.id) {
            continue;
        }
        let loc = relay_location(relay);
        let idx = items.len();
        if loc == *current {
            selected = json!(idx);
        }
        let reason = if relay_has_stored_access_key(profile, &relay.id) {
            "sync_unsupported"
        } else {
            "missing_access_key"
        };
        items.push(json!({
            "kind": "relay",
            "name": relay.name,
            "hint": relay.url,
            "reason": reason,
        }));
    }
    (items, selected)
}

/// Handles `service: "account"`, `action: "syncBackends"`.
pub(crate) fn handle_sync_backends(
    profile: &Path,
    settings: &AccountSettings,
    account: &AccountLoadState,
    req: BackendRequest,
    cipher: &dyn CredentialCipher,
) -> Result<Value, &'static str> {
    check_profile_dir(profile)?;

    let owner = backend_owner(settings, account).ok_or(OPERATION_RESTRICTED)?;
    let mut current = load_effective_backend(profile, owner.as_deref(), cipher)?;

    match req {
        BackendRequest::List => {
            let revision = with_profile_state(profile, |st| {
                st.backends_revision += 1;
                st.last_backends_owner = Some(owner.clone());
                st.backends_revision
            });
            let (items, selected) = backend_menu_items(profile, settings, &current.location);
            Ok(json!({
                "action": "syncBackends",
                "revision": revision,
                "selected": selected,
                "relayPush": current.relay_push,
                "items": items,
            }))
        }
        BackendRequest::SetRelayPush {
            relay_push,
            revision,
        } => {
            check_backends_revision(profile, revision, &owner)?;
            if owner.is_some() || !current.location.is_official() {
                return Err(OPERATION_RESTRICTED);
            }
            if current.relay_push != relay_push {
                save_backend_selection(
                    profile,
                    owner.as_deref(),
                    &BackendLocation::official(),
                    relay_push,
                    cipher,
                )?;
                current.relay_push = relay_push;
                with_profile_state(profile, ProfileState::invalidate_sync);
            }
            let next_rev = with_profile_state(profile, |st| {
                st.backends_revision += 1;
                st.last_backends_owner = Some(owner.clone());
                st.backends_revision
            });
            let (items, selected) = backend_menu_items(profile, settings, &current.location);
            Ok(json!({
                "action": "syncBackends",
                "revision": next_rev,
                "selected": selected,
                "relayPush": current.relay_push,
                "items": items,
            }))
        }
        BackendRequest::Select { index, revision } => {
            check_backends_revision(profile, revision, &owner)?;
            let (items, _) = backend_menu_items(profile, settings, &current.location);
            let idx = usize::try_from(index).map_err(|_| CONFLICT)?;
            let Some(chosen) = items.get(idx) else {
                return Err(CONFLICT);
            };
            if chosen.get("reason").is_some() || idx != 0 {
                return Err(OPERATION_RESTRICTED);
            }
            let target = BackendLocation::official();
            if current.location != target {
                save_backend_selection(
                    profile,
                    owner.as_deref(),
                    &target,
                    current.relay_push,
                    cipher,
                )?;
                current.location = target;
                with_profile_state(profile, ProfileState::invalidate_sync);
            }
            let next_rev = with_profile_state(profile, |st| {
                st.backends_revision += 1;
                st.last_backends_owner = Some(owner.clone());
                st.backends_revision
            });
            let (items, selected) = backend_menu_items(profile, settings, &current.location);
            Ok(json!({
                "action": "syncBackends",
                "revision": next_rev,
                "selected": selected,
                "relayPush": current.relay_push,
                "items": items,
            }))
        }
    }
}

fn check_backends_revision(
    profile: &Path,
    revision: u64,
    owner: &Option<String>,
) -> Result<(), &'static str> {
    let matches = with_profile_state(profile, |st| {
        st.backends_revision != 0
            && st.backends_revision == revision
            && st.last_backends_owner.as_ref() == Some(owner)
    });
    if !matches {
        return Err(CONFLICT);
    }
    Ok(())
}

fn save_backend_selection(
    profile: &Path,
    owner: Option<&str>,
    location: &BackendLocation,
    relay_push: bool,
    cipher: &dyn CredentialCipher,
) -> Result<(), &'static str> {
    if !cipher.available() || cipher.plain_text() {
        return Err(OPERATION_RESTRICTED);
    }
    let (file, binding) = backend_store_paths(profile, owner)?;
    let sync_dir = profile.join("sync");
    ensure_private_dir(profile, &sync_dir)?;
    check_store_file(&file)?;
    let payload = json!({
        "location": {
            "id": location.id,
            "destination": location.destination,
        },
        "relayPush": relay_push,
    });
    save_local_grant(&file, cipher, &binding, &payload)
}

/// Validates exact wire shape for all sync actions (matches `validateSyncWireRequest`
/// in `native/desktop/preview/live-account-sync.ts`) before any settings or disk access.
pub(crate) fn parse_sync_wire_request(
    action: &str,
    obj: &Map<String, Value>,
) -> Result<ParsedSyncRequest, &'static str> {
    if action == "syncStatus" {
        if !has_exact_keys(obj, &["action"]) {
            return Err(INVALID_REQUEST);
        }
        return Ok(ParsedSyncRequest::Status);
    }

    let mut expected: Vec<&str> = vec!["action", "confirmed", "revision"];
    let mut parsed_prefs: Option<SyncPreferences> = None;

    match action {
        "syncRestore" => {
            expected.push("recoveryCode");
        }
        "syncHandoff" => {
            validate_handoff_choice(obj)?;
            expected.push("choice");
            expected.push("index");
        }
        "syncEnableFresh" => {
            validate_starter(obj.get("starter").ok_or(INVALID_REQUEST)?)?;
            expected.push("starter");
        }
        "syncConfigure" => {
            parsed_prefs = Some(validate_sync_preferences(
                obj.get("preferences").ok_or(INVALID_REQUEST)?,
            )?);
            expected.push("preferences");
        }
        "syncReview" => {
            validate_review_request(obj)?;
            expected.push("choice");
            expected.push("index");
        }
        "syncRollback" => {
            validate_backup_index(obj)?;
            expected.push("backup");
            if obj.contains_key("extras") {
                validate_sync_extras(action, obj)?;
                expected.push("extras");
            }
        }
        "syncNow" => {
            if obj.contains_key("extras") {
                validate_sync_extras(action, obj)?;
                expected.push("extras");
            }
        }
        "syncCreate" | "syncCopy" | "syncResetReview" | "syncResetVault" => {}
        _ => return Err(INVALID_REQUEST),
    }

    if !has_exact_keys(obj, &expected) {
        return Err(INVALID_REQUEST);
    }
    if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err(INVALID_REQUEST);
    }
    let revision = obj
        .get("revision")
        .and_then(json_safe_u64)
        .ok_or(INVALID_REQUEST)?;
    if action == "syncRestore" {
        let code = obj
            .get("recoveryCode")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        if utf16_len(code) > MAX_RECOVERY_CODE_INPUT_CHARS {
            return Err(INVALID_REQUEST);
        }
    }

    if action == "syncConfigure" {
        let preferences = parsed_prefs.ok_or(INVALID_REQUEST)?;
        return Ok(ParsedSyncRequest::Configure {
            revision,
            preferences,
        });
    }

    let static_action = match action {
        "syncCreate" => "syncCreate",
        "syncEnableFresh" => "syncEnableFresh",
        "syncCopy" => "syncCopy",
        "syncRestore" => "syncRestore",
        "syncNow" => "syncNow",
        "syncRollback" => "syncRollback",
        "syncHandoff" => "syncHandoff",
        "syncReview" => "syncReview",
        "syncResetReview" => "syncResetReview",
        "syncResetVault" => "syncResetVault",
        _ => return Err(INVALID_REQUEST),
    };
    Ok(ParsedSyncRequest::SyncOp {
        action: static_action,
        revision,
    })
}

/// Dispatches synchronous sync actions (`syncStatus`, offline `syncConfigure`, and
/// revision/state checks for worker-owned sync operations).
pub(crate) fn handle_sync_action(
    profile: &Path,
    settings: &AccountSettings,
    account: &AccountLoadState,
    req: ParsedSyncRequest,
    cipher: &dyn CredentialCipher,
) -> Result<Value, &'static str> {
    match req {
        ParsedSyncRequest::Status => handle_sync_status(profile, settings, account, cipher),
        ParsedSyncRequest::Configure {
            revision,
            preferences,
        } => handle_sync_configure(profile, settings, account, revision, preferences, cipher),
        ParsedSyncRequest::SyncOp { action, revision } => {
            check_profile_dir(profile)?;
            if !settings.cloud {
                return Err(OPERATION_RESTRICTED);
            }
            let Some(account_id) = (match account {
                AccountLoadState::SignedIn(stored) => normalize_account_id(&stored.profile.id),
                AccountLoadState::SignedOut | AccountLoadState::Unavailable => None,
            }) else {
                return Err(OPERATION_RESTRICTED);
            };
            let matches_rev = with_profile_state(profile, |st| {
                revision != 0
                    && st.sync_revision == revision
                    && st.last_sync_cloud == Some(true)
                    && st.last_sync_account_hash == Some(sync_account_dir_hash(&account_id))
            });
            if !matches_rev {
                return Err(CONFLICT);
            }
            match action {
                "syncReview" => Err(CONFLICT),
                "syncHandoff" => Err(OPERATION_RESTRICTED),
                _ => Err(UNSUPPORTED_OP),
            }
        }
    }
}

fn check_official_backend_for_sync(
    profile: &Path,
    settings: &AccountSettings,
    account: &AccountLoadState,
    cipher: &dyn CredentialCipher,
) -> Result<bool, &'static str> {
    let Some(owner) = backend_owner(settings, account) else {
        // Unavailable account behaves as signed-out for official cloud sync.
        return Ok(true);
    };
    let (file, _) = backend_store_paths(profile, owner.as_deref())?;
    let has_override = match check_regular_file_or_missing(&file) {
        Ok(exists) => exists,
        Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
            return Err(OPERATION_RESTRICTED);
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !has_override {
        // Check optional guest initial relayPush override when signed in.
        if owner.is_some()
            && let Ok((guest_file, _)) = backend_store_paths(profile, None)
            && check_regular_file_or_missing(&guest_file).unwrap_or(false)
        {
            return match read_saved_backend(profile, None, cipher) {
                Ok(Some(guest)) => Ok(guest.relay_push),
                Ok(None) => Ok(true),
                Err(err) => Err(err),
            };
        }
        return Ok(true);
    }
    match read_saved_backend(profile, owner.as_deref(), cipher) {
        Ok(Some(saved)) if saved.location.is_official() => Ok(saved.relay_push),
        Ok(None) => Ok(true),
        Ok(Some(_)) => Err(OPERATION_RESTRICTED),
        Err(err) => Err(err),
    }
}

fn handle_sync_status(
    profile: &Path,
    settings: &AccountSettings,
    account: &AccountLoadState,
    cipher: &dyn CredentialCipher,
) -> Result<Value, &'static str> {
    check_profile_dir(profile)?;
    let initial_relay_push = check_official_backend_for_sync(profile, settings, account, cipher)?;

    if !settings.cloud {
        return Ok(issue_sync_snapshot(
            profile,
            false,
            None,
            "cloud-off",
            false,
            None,
            None,
            None,
            None,
            false,
        ));
    }

    let account_id = match account {
        AccountLoadState::SignedIn(stored) => normalize_account_id(&stored.profile.id),
        AccountLoadState::SignedOut | AccountLoadState::Unavailable => None,
    };
    let Some(account_id) = account_id else {
        return Ok(issue_sync_snapshot(
            profile,
            true,
            None,
            "signed-out",
            false,
            None,
            None,
            None,
            None,
            false,
        ));
    };

    if !cipher.available() || cipher.plain_text() {
        return Ok(issue_sync_snapshot(
            profile,
            true,
            Some(account_id),
            "unavailable",
            false,
            None,
            None,
            None,
            None,
            false,
        ));
    }

    if let Err(problem) = check_sync_paths_readonly(profile, &account_id) {
        return Ok(issue_sync_snapshot(
            profile,
            true,
            Some(account_id),
            "error",
            false,
            Some(problem),
            None,
            None,
            None,
            false,
        ));
    }

    let key = inspect_sync_key_readonly(profile, &account_id, cipher);
    let meta = inspect_local_meta_readonly(profile, &account_id);

    match key {
        SyncKeyInspection::CipherUnavailable => Ok(issue_sync_snapshot(
            profile,
            true,
            Some(account_id),
            "unavailable",
            false,
            None,
            None,
            None,
            None,
            false,
        )),
        SyncKeyInspection::Corrupt(problem) => {
            let ok_meta = match meta {
                LocalMetaResult::Ok(m) => Some(m),
                LocalMetaResult::Corrupt(_) => None,
            };
            Ok(issue_sync_snapshot(
                profile,
                true,
                Some(account_id),
                "error",
                false,
                Some(problem),
                ok_meta.as_ref(),
                None,
                None,
                false,
            ))
        }
        SyncKeyInspection::Missing => match meta {
            LocalMetaResult::Corrupt(problem) => Ok(issue_sync_snapshot(
                profile,
                true,
                Some(account_id),
                "error",
                false,
                Some(problem),
                None,
                None,
                None,
                false,
            )),
            LocalMetaResult::Ok(m) => Ok(issue_sync_snapshot(
                profile,
                true,
                Some(account_id),
                "no-key",
                false,
                None,
                Some(&m),
                None,
                None,
                true,
            )),
        },
        SyncKeyInspection::Present => match meta {
            LocalMetaResult::Corrupt(problem) => Ok(issue_sync_snapshot(
                profile,
                true,
                Some(account_id),
                "error",
                true,
                Some(problem),
                None,
                None,
                None,
                false,
            )),
            LocalMetaResult::Ok(m) => {
                let prefs_file = sync_preferences_file(profile, &account_id);
                let saved = match read_sync_preferences_file(&prefs_file, cipher, &account_id) {
                    Ok(v) => v,
                    Err(problem) => {
                        return Ok(issue_sync_snapshot(
                            profile,
                            true,
                            Some(account_id),
                            "error",
                            true,
                            Some(problem),
                            Some(&m),
                            None,
                            None,
                            false,
                        ));
                    }
                };
                let effective_prefs =
                    saved.unwrap_or_else(|| SyncPreferences::desktop_default(initial_relay_push));
                let problem =
                    if effective_prefs.enabled && !cloud::eligible_for_sync(&effective_prefs) {
                        Some("sync")
                    } else {
                        None
                    };
                let state_name = if problem.is_some() { "error" } else { "ready" };
                let supported = supported_collections(profile);
                Ok(issue_sync_snapshot(
                    profile,
                    true,
                    Some(account_id),
                    state_name,
                    true,
                    problem,
                    Some(&m),
                    Some(&effective_prefs),
                    Some(&supported),
                    false,
                ))
            }
        },
    }
}

fn handle_sync_configure(
    profile: &Path,
    settings: &AccountSettings,
    account: &AccountLoadState,
    revision: u64,
    preferences: SyncPreferences,
    cipher: &dyn CredentialCipher,
) -> Result<Value, &'static str> {
    check_profile_dir(profile)?;
    if revision == 0 {
        return Err(CONFLICT);
    }
    let initial_relay_push = check_official_backend_for_sync(profile, settings, account, cipher)?;

    let current_account_id = if settings.cloud {
        match account {
            AccountLoadState::SignedIn(stored) => normalize_account_id(&stored.profile.id),
            AccountLoadState::SignedOut | AccountLoadState::Unavailable => None,
        }
    } else {
        None
    };

    let matches_state = with_profile_state(profile, |st| {
        st.sync_revision != 0
            && st.sync_revision == revision
            && st.last_sync_cloud == Some(settings.cloud)
            && st.last_sync_account_hash == current_account_id.as_deref().map(sync_account_dir_hash)
    });
    if !matches_state {
        return Err(CONFLICT);
    }

    if !settings.cloud {
        return Ok(issue_sync_snapshot(
            profile,
            false,
            None,
            "cloud-off",
            false,
            None,
            None,
            None,
            None,
            false,
        ));
    }
    let Some(account_id) = current_account_id else {
        return Ok(issue_sync_snapshot(
            profile,
            true,
            None,
            "signed-out",
            false,
            Some("account"),
            None,
            None,
            None,
            false,
        ));
    };

    // Enabling sync performs an initial network exchange via `cloud::Task`.
    if preferences.enabled {
        return Err(UNSUPPORTED_OP);
    }

    if !cipher.available() || cipher.plain_text() {
        return Ok(issue_sync_snapshot(
            profile,
            true,
            Some(account_id),
            "unavailable",
            false,
            None,
            None,
            None,
            None,
            false,
        ));
    }

    if let Err(problem) = check_sync_paths_readonly(profile, &account_id) {
        return Ok(issue_sync_snapshot(
            profile,
            true,
            Some(account_id),
            "error",
            true,
            Some(problem),
            None,
            None,
            None,
            false,
        ));
    }

    if inspect_sync_key_readonly(profile, &account_id, cipher) != SyncKeyInspection::Present {
        return handle_sync_status(profile, settings, account, cipher);
    }

    let meta = match inspect_local_meta_readonly(profile, &account_id) {
        LocalMetaResult::Ok(m) => m,
        LocalMetaResult::Corrupt(problem) => {
            return Ok(issue_sync_snapshot(
                profile,
                true,
                Some(account_id),
                "error",
                true,
                Some(problem),
                None,
                None,
                None,
                false,
            ));
        }
    };

    let prefs_file = sync_preferences_file(profile, &account_id);
    let previous = match read_sync_preferences_file(&prefs_file, cipher, &account_id) {
        Ok(Some(p)) => p,
        Ok(None) => SyncPreferences::desktop_default(initial_relay_push),
        Err(problem) => {
            return Ok(issue_sync_snapshot(
                profile,
                true,
                Some(account_id),
                "error",
                true,
                Some(problem),
                Some(&meta),
                None,
                None,
                false,
            ));
        }
    };

    let supported = supported_collections(profile);
    for col in preferences.collections.keys() {
        if col == "botPersonasBackupOnly" {
            continue;
        }
        if !previous.collections.contains_key(col) && !supported.contains(&col.as_str()) {
            return Err(OPERATION_RESTRICTED);
        }
    }

    // Mutation phase starts here.
    let data_dir = sync_account_data_dir(profile, &account_id);
    if ensure_private_dir(profile, &data_dir).is_err()
        || check_sync_paths_readonly(profile, &account_id).is_err()
    {
        return Ok(issue_sync_snapshot(
            profile,
            true,
            Some(account_id),
            "error",
            true,
            Some("storage"),
            Some(&meta),
            None,
            None,
            false,
        ));
    }
    let prefs_json = preferences.to_json();
    if save_local_grant(&prefs_file, cipher, &account_id, &prefs_json).is_err() {
        return Ok(issue_sync_snapshot(
            profile,
            true,
            Some(account_id),
            "error",
            true,
            Some("storage"),
            Some(&meta),
            None,
            None,
            false,
        ));
    }

    Ok(issue_sync_snapshot(
        profile,
        true,
        Some(account_id),
        "ready",
        true,
        None,
        Some(&meta),
        Some(&preferences),
        Some(&supported),
        false,
    ))
}

#[allow(clippy::too_many_arguments)]
fn issue_sync_snapshot(
    profile: &Path,
    cloud: bool,
    account_id: Option<String>,
    state: &'static str,
    has_key: bool,
    problem: Option<&'static str>,
    meta: Option<&LocalMeta>,
    preferences: Option<&SyncPreferences>,
    supported: Option<&[&'static str]>,
    fresh_themes: bool,
) -> Value {
    let revision = with_profile_state(profile, |st| {
        st.sync_revision += 1;
        st.last_sync_cloud = Some(cloud);
        st.last_sync_account_hash = account_id.as_deref().map(sync_account_dir_hash);
        st.last_backup_count = account_id.as_ref().and(meta).map(|m| m.backups.len());
        st.backup_ids = meta
            .into_iter()
            .flat_map(|m| &m.backups)
            .map(|b| b.id.clone())
            .collect();
        st.client_review = None;
        st.sync_revision
    });

    let mut out = Map::new();
    out.insert("action".to_owned(), Value::String("sync".to_owned()));
    out.insert("revision".to_owned(), json!(revision));
    out.insert("state".to_owned(), Value::String(state.to_owned()));
    out.insert("hasKey".to_owned(), Value::Bool(has_key));

    if let Some(m) = meta {
        if let Some(last) = m.last_sync_at {
            out.insert("lastSyncAt".to_owned(), json!(last));
        }
        out.insert("backupCount".to_owned(), json!(m.backups.len()));
        let backups: Vec<Value> = m
            .backups
            .iter()
            .map(|b| json!({ "createdAt": b.created_at, "sizeBytes": b.size_bytes }))
            .collect();
        out.insert("backups".to_owned(), Value::Array(backups));
        if let Some(used) = m.used_bytes {
            out.insert("usedBytes".to_owned(), json!(used));
        }
        if let Some(quota) = m.quota_bytes {
            out.insert("quotaBytes".to_owned(), json!(quota));
        }
    }

    if !has_key && state == "no-key" && fresh_themes {
        out.insert(
            "freshThemes".to_owned(),
            Value::Bool(cloud::offers_themes(profile)),
        );
    }

    if has_key {
        if let Some(cols) = supported {
            out.insert("workspace".to_owned(), json!({ "supported": cols }));
        }
        if let Some(prefs) = preferences {
            out.insert("preferences".to_owned(), prefs.to_json());
            out.insert("relayAvailable".to_owned(), Value::Bool(true));
        }
    }

    if let Some(p) = problem {
        out.insert("problem".to_owned(), Value::String(p.to_owned()));
    }

    Value::Object(out)
}

fn sync_account_data_dir(profile: &Path, account_id: &str) -> PathBuf {
    profile
        .join("sync")
        .join("accounts")
        .join(sync_account_dir_hash(account_id))
}

fn sync_preferences_file(profile: &Path, account_id: &str) -> PathBuf {
    sync_account_data_dir(profile, account_id).join("desktop-preferences.json")
}

fn classify_path_err(err: &io::Error) -> &'static str {
    if is_permission_error(err) {
        "permissions"
    } else {
        "storage"
    }
}

fn check_sync_paths_readonly(profile: &Path, account_id: &str) -> Result<(), &'static str> {
    let sync_dir = profile.join("sync");
    let accounts_root = sync_dir.join("accounts");
    let data_dir = sync_account_data_dir(profile, account_id);
    let backups_dir = data_dir.join("backups");

    for dir in [&sync_dir, &accounts_root, &data_dir, &backups_dir] {
        check_dir_or_missing(dir).map_err(|e| classify_path_err(&e))?;
    }

    let key_file = sync_dir.join(format!("sync-key-{}.json", sync_key_hash(account_id)));
    let state_file = data_dir.join("state.json");
    let approvals_file = data_dir.join("approvals.json");
    let prefs_file = data_dir.join("desktop-preferences.json");
    let backup_index = backups_dir.join("index.json");

    for file in [
        &key_file,
        &state_file,
        &approvals_file,
        &prefs_file,
        &backup_index,
    ] {
        check_regular_file_or_missing(file).map_err(|e| classify_path_err(&e))?;
        let mut tmp = file.as_os_str().to_os_string();
        tmp.push(".tmp");
        check_regular_file_or_missing(Path::new(&tmp)).map_err(|e| classify_path_err(&e))?;
    }

    if check_dir_or_missing(&backups_dir).map_err(|e| classify_path_err(&e))? {
        let entries = fs::read_dir(&backups_dir).map_err(|e| classify_path_err(&e))?;
        for entry in entries {
            let entry = entry.map_err(|e| classify_path_err(&e))?;
            check_regular_file_or_missing(&entry.path()).map_err(|e| classify_path_err(&e))?;
        }
    }
    Ok(())
}

fn inspect_local_meta_readonly(profile: &Path, account_id: &str) -> LocalMetaResult {
    let data_dir = sync_account_data_dir(profile, account_id);
    let state_file = data_dir.join("state.json");
    let backup_index_file = data_dir.join("backups").join("index.json");

    let mut last_sync_at: Option<u64> = None;
    let mut used_bytes: Option<u64> = None;
    let mut quota_bytes: Option<u64> = None;

    match read_checked_file(&state_file, MAX_META_FILE_BYTES) {
        Ok(None) => {}
        Ok(Some(bytes)) => {
            let Ok(text) = String::from_utf8(bytes) else {
                return LocalMetaResult::Corrupt("storage");
            };
            let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
            let Ok(raw) = serde_json::from_str::<Value>(trimmed) else {
                return LocalMetaResult::Corrupt("storage");
            };
            let Some(obj) = raw.as_object() else {
                return LocalMetaResult::Corrupt("storage");
            };
            if json_i64_opt(obj.get("version")) != Some(STATE_FILE_VERSION) {
                return LocalMetaResult::Corrupt("storage");
            }
            if let Some(val) = obj.get("usedBytes")
                && !val.is_null()
            {
                let Some(n) = json_safe_u64(val) else {
                    return LocalMetaResult::Corrupt("storage");
                };
                used_bytes = Some(n);
            }
            if let Some(val) = obj.get("quotaBytes")
                && !val.is_null()
            {
                let Some(n) = json_safe_u64(val) else {
                    return LocalMetaResult::Corrupt("storage");
                };
                quota_bytes = Some(n);
            }
            if let Some(val) = obj.get("lastSyncAt")
                && !val.is_null()
            {
                let Some(n) = json_safe_u64(val) else {
                    return LocalMetaResult::Corrupt("storage");
                };
                last_sync_at = Some(n);
            }
        }
        Err(err) => return LocalMetaResult::Corrupt(classify_path_err(&err)),
    }

    let mut backups = Vec::new();
    match read_checked_file(&backup_index_file, MAX_META_FILE_BYTES) {
        Ok(None) => {}
        Ok(Some(bytes)) => {
            let Ok(text) = String::from_utf8(bytes) else {
                return LocalMetaResult::Corrupt("storage");
            };
            let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
            let Ok(raw) = serde_json::from_str::<Value>(trimmed) else {
                return LocalMetaResult::Corrupt("storage");
            };
            let Some(obj) = raw.as_object() else {
                return LocalMetaResult::Corrupt("storage");
            };
            if json_i64_opt(obj.get("version")) != Some(BACKUP_INDEX_VERSION) {
                return LocalMetaResult::Corrupt("storage");
            }
            let Some(snapshots) = obj.get("snapshots").and_then(Value::as_array) else {
                return LocalMetaResult::Corrupt("storage");
            };
            if snapshots.len() > SYNC_MAX_BACKUPS {
                return LocalMetaResult::Corrupt("storage");
            }
            for item in snapshots {
                let Some(rec) = item.as_object() else {
                    return LocalMetaResult::Corrupt("storage");
                };
                let Some(id) = rec.get("id").and_then(Value::as_str) else {
                    return LocalMetaResult::Corrupt("storage");
                };
                let Some(created_at) = rec.get("createdAt").and_then(json_safe_u64) else {
                    return LocalMetaResult::Corrupt("storage");
                };
                let Some(size_bytes) = rec.get("sizeBytes").and_then(json_safe_u64) else {
                    return LocalMetaResult::Corrupt("storage");
                };
                let Some(domains) = rec.get("domains").and_then(Value::as_array) else {
                    return LocalMetaResult::Corrupt("storage");
                };
                if !is_valid_snapshot_id(id)
                    || !has_preferences_domain(domains)
                    || backups.iter().any(|b: &BackupSummary| b.id == id)
                {
                    return LocalMetaResult::Corrupt("storage");
                }
                backups.push(BackupSummary {
                    id: id.to_owned(),
                    created_at,
                    size_bytes,
                });
            }
        }
        Err(err) => return LocalMetaResult::Corrupt(classify_path_err(&err)),
    }

    LocalMetaResult::Ok(LocalMeta {
        backups,
        last_sync_at,
        used_bytes,
        quota_bytes,
    })
}

fn is_valid_snapshot_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("snap_") else {
        return false;
    };
    let Some((digits, hex)) = rest.split_once('_') else {
        return false;
    };
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && hex.len() == 8
        && is_lower_hex(hex)
}

fn has_preferences_domain(domains: &[Value]) -> bool {
    !domains.is_empty()
        && domains.iter().all(|d| {
            d.as_str()
                .is_some_and(|name| CONFIG_SYNC_DOMAINS.contains(&name) && name != "secrets")
        })
}

fn read_sync_preferences_file(
    file: &Path,
    cipher: &dyn CredentialCipher,
    account_id: &str,
) -> Result<Option<SyncPreferences>, &'static str> {
    let raw = match read_local_grant_detailed(file, cipher, account_id) {
        Ok(None) => return Ok(None),
        Ok(Some(val)) => val,
        Err(GrantReadError::Permissions) => return Err("permissions"),
        Err(GrantReadError::Restricted | GrantReadError::Storage) => return Err("storage"),
    };
    validate_sync_preferences(&raw)
        .map(Some)
        .map_err(|_| "storage")
}

/// Computes supported workspace sync collections matching `createWorkspaceSync()` in
/// `native/desktop/preview/live-sync-workspace.ts` (excluding `hostsNetwork` / `sshBookmarks`
/// when `ssh-servers.json` is unreadable or corrupt).
fn supported_collections(profile: &Path) -> Vec<&'static str> {
    let ssh_ok = ssh_vault_healthy_readonly(profile);
    COLLECTIONS
        .iter()
        .copied()
        .filter(|&name| ssh_ok || (name != "hostsNetwork" && name != "sshBookmarks"))
        .collect()
}

fn ssh_vault_healthy_readonly(profile: &Path) -> bool {
    let path = profile.join("ssh-servers.json");
    let Ok(bytes_opt) = read_checked_file(&path, MAX_SSH_VAULT_CHECK_BYTES) else {
        return false;
    };
    let Some(bytes) = bytes_opt else {
        return true;
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return false;
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Ok(raw) = serde_json::from_str::<Value>(trimmed) else {
        return false;
    };
    let Some(obj) = raw.as_object() else {
        return false;
    };
    json_i64_opt(obj.get("version")) == Some(1)
        && obj.get("enabled").and_then(Value::as_bool).is_some()
        && obj.get("servers").and_then(Value::as_array).is_some()
        && obj.get("credentials").and_then(Value::as_array).is_some()
}
