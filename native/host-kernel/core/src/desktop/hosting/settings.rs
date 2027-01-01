//! Persisted hosting settings parsing, host-only edits, and atomic
//! `<profile>/settings.json` updates matching `live-settings.ts`,
//! `live-hosting-settings.ts`, and `src/host-services/settings-schema.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::fs_safe::{
    AUTH_REQUIRED, CONFLICT, INVALID_REQUEST, JsonRead, MAX_SETTINGS_BYTES, NOT_FOUND,
    OPERATION_RESTRICTED, REQUEST_FAILED, check_profile_path, read_json_file, verify_inbox_dir,
    write_file_atomic,
};
use super::parse::{
    DirectAddress, DirectListenTarget, HostingEdit, INBOX_MIN_FREE_BYTES_MAX, MAX_OWN_ADDRESSES,
    MoveTarget, address_key, check_listen, is_device_name, is_own_relay_id, is_relay_pin,
    json_safe_i64, json_safe_u64, normalize_own_relay_name, own_relay_problem,
    parse_direct_address_val, parse_port_val, relay_origin, utf16_len,
};

pub(super) const DEFAULT_INBOX_MIN_FREE_BYTES: u64 = 512 * 1024 * 1024;
pub(super) const MAX_SAVED_OWN_RELAYS: usize = 8;
pub(super) const MAX_ENABLED_OWN_RELAYS: usize = 5;
const MAX_REGIONS: usize = 8;
const MAX_SELECTED_RELAY_REGIONS: usize = MAX_REGIONS - 1;
const SETTINGS_FILE_NAME: &str = "settings.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OwnRelayConfig {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) url: String,
    pub(super) pin: Option<String>,
    pub(super) enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OwnRelaySettings {
    pub(super) url: String,
    pub(super) pin: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DirectSettings {
    pub(super) enabled: bool,
    pub(super) web: bool,
    pub(super) port: Option<u16>,
    pub(super) addresses: Vec<DirectAddress>,
    pub(super) listen: Option<Vec<DirectListenTarget>>,
}

impl Default for DirectSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            web: false,
            port: None,
            addresses: Vec::new(),
            listen: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RemoteInboxSettings {
    pub(super) dir: Option<String>,
    pub(super) require_confirm: bool,
    pub(super) min_free_bytes: u64,
}

impl Default for RemoteInboxSettings {
    fn default() -> Self {
        Self {
            dir: None,
            require_confirm: false,
            min_free_bytes: DEFAULT_INBOX_MIN_FREE_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RemoteSettings {
    pub(super) enabled: bool,
    pub(super) name: Option<String>,
    pub(super) direct: DirectSettings,
    pub(super) relay_mode: String,
    pub(super) official_relay: bool,
    pub(super) community_relay: bool,
    pub(super) own_relays: Vec<OwnRelayConfig>,
    pub(super) relay_order: Vec<String>,
    pub(super) webhook_relay_id: Option<String>,
    pub(super) relay_regions: Option<Vec<String>>,
    pub(super) relay_preference: String,
    pub(super) auto_update_ssh_daemons: bool,
    pub(super) own_relay_enabled: bool,
    pub(super) own_relay: Option<OwnRelaySettings>,
    pub(super) discoverable: bool,
    pub(super) web_remote_admin: bool,
    pub(super) prevent_sleep: String,
    pub(super) allow_user_forwards: bool,
    pub(super) allow_lan_forwards: bool,
    pub(super) inbox: RemoteInboxSettings,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            name: None,
            direct: DirectSettings::default(),
            relay_mode: "priority".to_owned(),
            official_relay: false,
            community_relay: true,
            own_relays: Vec::new(),
            relay_order: vec!["official".to_owned(), "community".to_owned()],
            webhook_relay_id: None,
            relay_regions: None,
            relay_preference: "auto".to_owned(),
            auto_update_ssh_daemons: false,
            own_relay_enabled: false,
            own_relay: None,
            discoverable: true,
            web_remote_admin: false,
            prevent_sleep: "off".to_owned(),
            allow_user_forwards: true,
            allow_lan_forwards: false,
            inbox: RemoteInboxSettings::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct EffectiveSettings {
    pub(super) raw_map: Map<String, Value>,
    pub(super) cloud: bool,
    pub(super) remote: RemoteSettings,
}

impl RemoteSettings {
    pub(super) fn has_any_relay_enabled(&self, cloud: bool) -> bool {
        if cloud && (self.official_relay || self.community_relay) {
            return true;
        }
        !ordered_enabled_own_relays(self).is_empty()
    }

    pub(super) fn sync_legacy_relay_fields(&mut self) {
        if self.relay_mode != "priority" && self.relay_mode != "auto" {
            self.relay_mode = "priority".to_owned();
        }
        self.relay_order = normalize_relay_order(&self.relay_order, &self.own_relays);
        let enabled_own = ordered_enabled_own_relays(self);
        let primary = enabled_own.first().or_else(|| self.own_relays.first());
        self.own_relay_enabled = !enabled_own.is_empty();
        self.own_relay = primary.map(|entry| OwnRelaySettings {
            url: entry.url.clone(),
            pin: entry.pin.clone(),
        });
        if let Some(ref id) = self.webhook_relay_id
            && !self.own_relays.iter().any(|entry| &entry.id == id)
        {
            self.webhook_relay_id = None;
        }
    }

    pub(super) fn to_hosting_preferences_json(&self) -> Value {
        let addresses: Vec<Value> = self
            .direct
            .addresses
            .iter()
            .map(|a| json!({ "host": a.host, "port": a.port }))
            .collect();
        let listen = match &self.direct.listen {
            None => Value::Null,
            Some(list) => Value::Array(list.iter().map(DirectListenTarget::to_json).collect()),
        };
        let own_relays: Vec<Value> = self
            .own_relays
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "name": r.name,
                    "url": r.url,
                    "pin": r.pin,
                    "enabled": r.enabled,
                })
            })
            .collect();
        let relay_regions = match &self.relay_regions {
            None => Value::Null,
            Some(list) => Value::Array(list.iter().cloned().map(Value::String).collect()),
        };
        let mut obj = Map::new();
        obj.insert("enabled".to_owned(), Value::Bool(self.enabled));
        obj.insert(
            "autoUpdateSshDaemons".to_owned(),
            Value::Bool(self.auto_update_ssh_daemons),
        );
        obj.insert(
            "relayPreference".to_owned(),
            Value::String(self.relay_preference.clone()),
        );
        obj.insert(
            "name".to_owned(),
            self.name.clone().map_or(Value::Null, Value::String),
        );
        obj.insert(
            "direct".to_owned(),
            json!({
                "enabled": self.direct.enabled,
                "web": self.direct.web,
                "port": self.direct.port,
                "addresses": addresses,
                "listen": listen,
            }),
        );
        obj.insert(
            "communityRelay".to_owned(),
            Value::Bool(self.community_relay),
        );
        obj.insert("officialRelay".to_owned(), Value::Bool(self.official_relay));
        obj.insert("relayRegions".to_owned(), relay_regions);
        obj.insert(
            "webhookRelayId".to_owned(),
            self.webhook_relay_id
                .clone()
                .map_or(Value::Null, Value::String),
        );
        obj.insert(
            "relayOrder".to_owned(),
            Value::Array(
                self.relay_order
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        obj.insert(
            "relayMode".to_owned(),
            Value::String(self.relay_mode.clone()),
        );
        obj.insert("ownRelays".to_owned(), Value::Array(own_relays));
        obj.insert("discoverable".to_owned(), Value::Bool(self.discoverable));
        obj.insert(
            "webRemoteAdmin".to_owned(),
            Value::Bool(self.web_remote_admin),
        );
        obj.insert(
            "preventSleep".to_owned(),
            Value::String(self.prevent_sleep.clone()),
        );
        obj.insert(
            "allowUserForwards".to_owned(),
            Value::Bool(self.allow_user_forwards),
        );
        obj.insert(
            "allowLanForwards".to_owned(),
            Value::Bool(self.allow_lan_forwards),
        );
        obj.insert(
            "inbox".to_owned(),
            json!({
                "dir": self.inbox.dir,
                "requireConfirm": self.inbox.require_confirm,
                "minFreeBytes": self.inbox.min_free_bytes,
            }),
        );
        Value::Object(obj)
    }
}

pub(super) fn normalize_relay_order(
    order: &[String],
    own_relays: &[OwnRelayConfig],
) -> Vec<String> {
    let mut valid: HashSet<String> = HashSet::new();
    valid.insert("official".to_owned());
    valid.insert("community".to_owned());
    for entry in own_relays {
        if is_own_relay_id(&entry.id) {
            valid.insert(format!("own:{}", entry.id));
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for slot in order {
        if valid.contains(slot) && seen.insert(slot.clone()) {
            out.push(slot.clone());
        }
    }
    for slot in ["official", "community"] {
        if seen.insert(slot.to_owned()) {
            out.push(slot.to_owned());
        }
    }
    for entry in own_relays {
        let slot = format!("own:{}", entry.id);
        if valid.contains(&slot) && seen.insert(slot.clone()) {
            out.push(slot);
        }
    }
    out
}

pub(super) fn ordered_enabled_own_relays(remote: &RemoteSettings) -> Vec<OwnRelayConfig> {
    if remote.own_relays.is_empty()
        && remote.own_relay_enabled
        && let Some(ref own) = remote.own_relay
        && !own.url.is_empty()
    {
        return vec![OwnRelayConfig {
            id: "default".to_owned(),
            name: None,
            url: own.url.clone(),
            pin: own.pin.clone(),
            enabled: true,
        }];
    }
    let mut by_id: HashMap<&str, &OwnRelayConfig> = HashMap::new();
    for entry in &remote.own_relays {
        if entry.enabled {
            by_id.insert(entry.id.as_str(), entry);
        }
    }
    let mut ordered = Vec::new();
    for slot in &remote.relay_order {
        if let Some(id) = slot.strip_prefix("own:")
            && let Some(entry) = by_id.remove(id)
        {
            ordered.push(entry.clone());
        }
    }
    for entry in &remote.own_relays {
        if by_id.remove(entry.id.as_str()).is_some() {
            ordered.push(entry.clone());
        }
    }
    ordered
}

/// Loads effective settings from `<profile>/settings.json` when present, falling
/// back to `caller_raw` when no file exists on disk yet.
pub(super) fn load_effective_settings(
    profile: &Path,
    caller_raw: &Value,
) -> Result<EffectiveSettings, &'static str> {
    let settings_path = profile.join(SETTINGS_FILE_NAME);
    check_profile_path(&settings_path, false)?;
    let raw_val = match read_json_file(&settings_path, MAX_SETTINGS_BYTES) {
        JsonRead::Missing => caller_raw.clone(),
        JsonRead::Invalid => return Err(REQUEST_FAILED),
        JsonRead::Ok(disk) => disk,
    };

    let map = match raw_val {
        Value::Null => Map::new(),
        Value::Object(map) => map,
        _ => return Err(INVALID_REQUEST),
    };

    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err(OPERATION_RESTRICTED);
    }
    if let Some(ver) = map.get("version")
        && json_safe_i64(ver) != Some(1)
    {
        return Err("version_conflict");
    }

    let cloud = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => match obj.get("enabled") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(INVALID_REQUEST),
        },
        Some(_) => return Err(INVALID_REQUEST),
    };

    let remote_source = map.get("hosting").or_else(|| map.get("remote"));
    let remote = match remote_source {
        None => RemoteSettings::default(),
        Some(val) => parse_remote_settings(val)?,
    };

    Ok(EffectiveSettings {
        raw_map: map,
        cloud,
        remote,
    })
}

pub(super) fn is_region_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let first = bytes[0];
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn parse_relay_preference(value: &Value) -> Result<String, &'static str> {
    let raw = value.as_str().ok_or(INVALID_REQUEST)?;
    let trimmed = raw.trim();
    if trimmed == "auto" {
        return Ok("auto".to_owned());
    }
    if let Some(id) = trimmed.strip_prefix("official:") {
        if is_region_id(id) {
            return Ok(format!("official:{id}"));
        }
        return Err(INVALID_REQUEST);
    }
    if let Some(url) = trimmed.strip_prefix("own:") {
        let origin = relay_origin(url).ok_or(INVALID_REQUEST)?;
        if own_relay_problem(&origin).is_none() {
            return Ok(format!("own:{origin}"));
        }
        return Err(INVALID_REQUEST);
    }
    Err(INVALID_REQUEST)
}

fn parse_own_relay_settings(value: &Value) -> Result<Option<OwnRelaySettings>, &'static str> {
    if value.is_null() {
        return Ok(None);
    }
    let obj = value.as_object().ok_or(INVALID_REQUEST)?;
    for key in obj.keys() {
        if key != "url" && key != "pin" {
            return Err(INVALID_REQUEST);
        }
    }
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if own_relay_problem(url).is_some() {
        return Err(INVALID_REQUEST);
    }
    let pin = match obj.get("pin") {
        None | Some(Value::Null) => None,
        Some(Value::String(p)) if is_relay_pin(p) && url.starts_with("https:") => Some(p.clone()),
        Some(_) => return Err(INVALID_REQUEST),
    };
    Ok(Some(OwnRelaySettings {
        url: url.to_owned(),
        pin,
    }))
}

fn is_valid_stored_inbox_dir(s: &str) -> bool {
    !s.is_empty()
        && utf16_len(s) <= 4096
        && Path::new(s).is_absolute()
        && !s.chars().any(char::is_control)
        && !s.split(['/', '\\']).any(|seg| seg == "..")
}

fn parse_remote_settings(raw: &Value) -> Result<RemoteSettings, &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    let mut remote = RemoteSettings::default();

    if let Some(v) = obj.get("enabled") {
        remote.enabled = v.as_bool().ok_or(INVALID_REQUEST)?;
    }
    if let Some(v) = obj.get("name") {
        remote.name = match v {
            Value::Null => None,
            Value::String(s) if is_device_name(s) => Some(s.clone()),
            _ => return Err(INVALID_REQUEST),
        };
    }
    if let Some(v) = obj.get("terminal") {
        let _ = v.as_bool().ok_or(INVALID_REQUEST)?;
    }

    let mut legacy_relay = true;
    let mut legacy_choice: Option<&str> = None;
    if let Some(v) = obj.get("relay") {
        if let Some(b) = v.as_bool() {
            legacy_relay = b;
        } else if let Some(s) = v.as_str()
            && matches!(s, "kettu" | "own" | "off")
        {
            legacy_choice = Some(s);
            legacy_relay = s == "kettu";
        } else {
            return Err(INVALID_REQUEST);
        }
    }

    let has_explicit_pools =
        obj.contains_key("officialRelay") || obj.contains_key("communityRelay");
    if has_explicit_pools {
        if let Some(v) = obj.get("officialRelay") {
            remote.official_relay = v.as_bool().ok_or(INVALID_REQUEST)?;
        }
        if let Some(v) = obj.get("communityRelay") {
            remote.community_relay = v.as_bool().ok_or(INVALID_REQUEST)?;
        }
    } else {
        remote.official_relay = false;
        remote.community_relay = legacy_relay;
    }

    if let Some(v) = obj.get("relayRegions") {
        if v.is_null() {
            remote.relay_regions = None;
        } else {
            let arr = v.as_array().ok_or(INVALID_REQUEST)?;
            if arr.len() > MAX_REGIONS * 2 {
                return Err(INVALID_REQUEST);
            }
            let mut unique = Vec::new();
            for item in arr {
                let id = item.as_str().ok_or(INVALID_REQUEST)?;
                if !is_region_id(id) {
                    return Err(INVALID_REQUEST);
                }
                if id != "main" && !unique.iter().any(|existing| existing == id) {
                    unique.push(id.to_owned());
                }
            }
            if unique.len() > MAX_SELECTED_RELAY_REGIONS {
                return Err(INVALID_REQUEST);
            }
            remote.relay_regions = (!unique.is_empty()).then_some(unique);
        }
    }

    if let Some(v) = obj.get("relayPreference") {
        remote.relay_preference = parse_relay_preference(v)?;
    }
    if let Some(v) = obj.get("autoUpdateSshDaemons") {
        remote.auto_update_ssh_daemons = v.as_bool().ok_or(INVALID_REQUEST)?;
    }
    if let Some(v) = obj.get("ownRelay") {
        remote.own_relay = parse_own_relay_settings(v)?;
    }
    if let Some(v) = obj.get("ownRelayEnabled") {
        remote.own_relay_enabled = v.as_bool().ok_or(INVALID_REQUEST)?;
    } else if legacy_choice == Some("own") {
        remote.own_relay_enabled = true;
    }
    if remote.own_relay_enabled && remote.own_relay.is_none() {
        remote.own_relay_enabled = false;
    }

    if let Some(v) = obj.get("ownRelays") {
        let arr = v.as_array().ok_or(INVALID_REQUEST)?;
        let mut parsed = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut seen_urls = HashSet::new();
        let mut enabled_count = 0usize;
        for item in arr {
            let rec = item.as_object().ok_or(INVALID_REQUEST)?;
            let id = rec
                .get("id")
                .and_then(Value::as_str)
                .ok_or(INVALID_REQUEST)?;
            if !is_own_relay_id(id) {
                return Err(INVALID_REQUEST);
            }
            let url = rec
                .get("url")
                .and_then(Value::as_str)
                .ok_or(INVALID_REQUEST)?;
            if own_relay_problem(url).is_some() {
                return Err(INVALID_REQUEST);
            }
            let name = normalize_own_relay_name(rec.get("name")).map_err(|()| INVALID_REQUEST)?;
            let pin = match rec.get("pin") {
                None | Some(Value::Null) => None,
                Some(Value::String(p)) if is_relay_pin(p) && url.starts_with("https:") => {
                    Some(p.clone())
                }
                Some(_) => return Err(INVALID_REQUEST),
            };
            let enabled = rec
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or(INVALID_REQUEST)?;
            if !seen_ids.insert(id.to_owned()) || !seen_urls.insert(url.to_owned()) {
                return Err(INVALID_REQUEST);
            }
            if parsed.len() >= MAX_SAVED_OWN_RELAYS {
                return Err(INVALID_REQUEST);
            }
            if enabled {
                if enabled_count >= MAX_ENABLED_OWN_RELAYS {
                    return Err(INVALID_REQUEST);
                }
                enabled_count += 1;
            }
            parsed.push(OwnRelayConfig {
                id: id.to_owned(),
                name,
                url: url.to_owned(),
                pin,
                enabled,
            });
        }
        remote.own_relays = parsed;
    } else if let Some(ref own) = remote.own_relay {
        remote.own_relays = vec![OwnRelayConfig {
            id: "default".to_owned(),
            name: None,
            url: own.url.clone(),
            pin: own.pin.clone(),
            enabled: remote.own_relay_enabled,
        }];
    }

    if let Some(v) = obj.get("relayMode") {
        let mode = v.as_str().ok_or(INVALID_REQUEST)?;
        if mode != "priority" && mode != "auto" {
            return Err(INVALID_REQUEST);
        }
        remote.relay_mode = mode.to_owned();
    } else {
        let cloud_active = remote.official_relay || remote.community_relay;
        let own_active = remote.own_relays.iter().any(|e| e.enabled);
        remote.relay_mode = if cloud_active && own_active {
            "auto".to_owned()
        } else {
            "priority".to_owned()
        };
    }

    if let Some(v) = obj.get("relayOrder") {
        let arr = v.as_array().ok_or(INVALID_REQUEST)?;
        let order: Vec<String> = arr
            .iter()
            .filter_map(|slot| slot.as_str().map(str::to_owned))
            .collect();
        remote.relay_order = normalize_relay_order(&order, &remote.own_relays);
    }

    if let Some(v) = obj.get("webhookRelayId") {
        remote.webhook_relay_id = match v {
            Value::Null => None,
            Value::String(id) if is_own_relay_id(id) => Some(id.clone()),
            _ => return Err(INVALID_REQUEST),
        };
    }

    remote.sync_legacy_relay_fields();

    if let Some(v) = obj.get("discoverable") {
        remote.discoverable = v.as_bool().ok_or(INVALID_REQUEST)?;
    }
    if let Some(v) = obj.get("webRemoteAdmin") {
        remote.web_remote_admin = v.as_bool().ok_or(INVALID_REQUEST)?;
    }
    if let Some(v) = obj.get("preventSleep") {
        let mode = v.as_str().ok_or(INVALID_REQUEST)?;
        if !matches!(mode, "off" | "ac" | "always") {
            return Err(INVALID_REQUEST);
        }
        remote.prevent_sleep = mode.to_owned();
    }
    if let Some(v) = obj.get("allowUserForwards") {
        remote.allow_user_forwards = v.as_bool().ok_or(INVALID_REQUEST)?;
    }
    if let Some(v) = obj.get("allowLanForwards") {
        remote.allow_lan_forwards = v.as_bool().ok_or(INVALID_REQUEST)?;
    }

    if let Some(v) = obj.get("inbox") {
        let inbox = v.as_object().ok_or(INVALID_REQUEST)?;
        if let Some(dir) = inbox.get("dir") {
            remote.inbox.dir = match dir {
                Value::Null => None,
                Value::String(s) if is_valid_stored_inbox_dir(s) => Some(s.clone()),
                _ => return Err(INVALID_REQUEST),
            };
        }
        if let Some(rc) = inbox.get("requireConfirm") {
            remote.inbox.require_confirm = rc.as_bool().ok_or(INVALID_REQUEST)?;
        }
        if let Some(min_free) = inbox.get("minFreeBytes") {
            let n = json_safe_u64(min_free).ok_or(INVALID_REQUEST)?;
            if n > INBOX_MIN_FREE_BYTES_MAX {
                return Err(INVALID_REQUEST);
            }
            remote.inbox.min_free_bytes = n;
        }
    }

    if let Some(v) = obj.get("direct") {
        let direct = v.as_object().ok_or(INVALID_REQUEST)?;
        if let Some(enabled) = direct.get("enabled") {
            remote.direct.enabled = enabled.as_bool().ok_or(INVALID_REQUEST)?;
        }
        if let Some(web) = direct.get("web") {
            remote.direct.web = web.as_bool().ok_or(INVALID_REQUEST)?;
        }
        if let Some(port) = direct.get("port") {
            remote.direct.port = if port.is_null() {
                None
            } else {
                Some(parse_port_val(port).ok_or(INVALID_REQUEST)?)
            };
        }
        if let Some(listen) = direct.get("listen") {
            remote.direct.listen = check_listen(listen).map_err(|()| INVALID_REQUEST)?;
        }
        if let Some(addrs) = direct.get("addresses") {
            let arr = addrs.as_array().ok_or(INVALID_REQUEST)?;
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for item in arr {
                let addr = parse_direct_address_val(item).ok_or(INVALID_REQUEST)?;
                if !seen.insert(address_key(&addr)) || out.len() >= MAX_OWN_ADDRESSES {
                    return Err(INVALID_REQUEST);
                }
                out.push(addr);
            }
            remote.direct.addresses = out;
        }
    }

    Ok(remote)
}

/// Relay credentials may only be changed with a verified relay and encrypted key store.
pub(super) fn apply_hosting_edit(
    profile: &Path,
    remote: &mut RemoteSettings,
    edit: &HostingEdit,
) -> Result<(), &'static str> {
    match edit {
        HostingEdit::AddRelay(draft) => {
            if remote.own_relays.len() >= MAX_SAVED_OWN_RELAYS {
                return Err("relay_limit_reached");
            }
            if remote.own_relays.iter().any(|e| e.url == draft.url) {
                return Err("relay_duplicate");
            }
            // Adding a relay requires a live network probe (`checkRelayHere`) and
            // encrypted key storage (`saveAccessKeys`).
            Err("relay_unavailable")
        }
        HostingEdit::UpdateRelay(draft) => {
            let id = draft.id.as_deref().ok_or(NOT_FOUND)?;
            let Some(pos) = remote.own_relays.iter().position(|e| e.id == id) else {
                return Err(NOT_FOUND);
            };
            if remote
                .own_relays
                .iter()
                .any(|e| e.id != id && e.url == draft.url)
            {
                return Err("relay_duplicate");
            }
            let prev = &remote.own_relays[pos];
            let pin = draft
                .pin
                .clone()
                .or_else(|| (prev.url == draft.url).then(|| prev.pin.clone()).flatten());
            let destination_changed = prev.url != draft.url || prev.pin != pin;
            if destination_changed && draft.key.is_none() {
                return Err(AUTH_REQUIRED);
            }
            if draft.key.is_some() {
                // Any key update requires a live probe and encrypted access-key persistence.
                return Err("relay_unavailable");
            }
            // Metadata-only edit (alias/name change with identical origin and pin).
            remote.own_relays[pos].name = draft.name.clone();
            remote.own_relays[pos].url = draft.url.clone();
            remote.own_relays[pos].pin = pin;
            remote.sync_legacy_relay_fields();
            Ok(())
        }
        HostingEdit::RemoveRelay(id) => {
            let Some(pos) = remote.own_relays.iter().position(|e| &e.id == id) else {
                return Err(NOT_FOUND);
            };
            super::fs_safe::check_relay_files(profile)?;
            // Never orphan a credential without a coordinated key store update.
            let access_key_file = profile.join("remote").join("relay-access-key.json");
            if access_key_file.exists() {
                return Err(OPERATION_RESTRICTED);
            }
            remote.own_relays.remove(pos);
            let slot = format!("own:{id}");
            remote.relay_order.retain(|s| s != &slot);
            if remote.webhook_relay_id.as_deref() == Some(id.as_str()) {
                remote.webhook_relay_id = None;
            }
            remote.sync_legacy_relay_fields();
            Ok(())
        }
        HostingEdit::AddAddress(addr) => {
            let key = address_key(addr);
            if remote
                .direct
                .addresses
                .iter()
                .any(|a| address_key(a) == key)
                || remote.direct.addresses.len() >= MAX_OWN_ADDRESSES
            {
                return Err(CONFLICT);
            }
            remote.direct.addresses.push(addr.clone());
            Ok(())
        }
        HostingEdit::RemoveAddress(addr) => {
            let key = address_key(addr);
            let Some(pos) = remote
                .direct
                .addresses
                .iter()
                .position(|a| address_key(a) == key)
            else {
                return Err(NOT_FOUND);
            };
            remote.direct.addresses.remove(pos);
            Ok(())
        }
        HostingEdit::InboxDir(dir) => {
            let next = match dir {
                None => None,
                Some(path) => Some(verify_inbox_dir(path)?),
            };
            remote.inbox.dir = next;
            Ok(())
        }
        HostingEdit::InboxMinFree(bytes) => {
            remote.inbox.min_free_bytes = *bytes;
            Ok(())
        }
        HostingEdit::InboxConfirm(confirm) => {
            remote.inbox.require_confirm = *confirm;
            Ok(())
        }
        HostingEdit::RelayMode(mode) => {
            remote.relay_mode = mode.clone();
            remote.sync_legacy_relay_fields();
            Ok(())
        }
        HostingEdit::Move { slot, target } => {
            let mut order = remote.relay_order.clone();
            let Some(at) = order.iter().position(|s| s == slot) else {
                return Err(CONFLICT);
            };
            let to = match target {
                MoveTarget::Slot(other) => order.iter().position(|s| s == other),
                MoveTarget::Delta(delta) => {
                    let next = at as isize + (*delta as isize);
                    (next >= 0 && (next as usize) < order.len()).then_some(next as usize)
                }
            };
            let Some(to) = to else {
                return Err(CONFLICT);
            };
            if to == at {
                return Err(CONFLICT);
            }
            let item = order.remove(at);
            order.insert(to, item);
            remote.relay_order = normalize_relay_order(&order, &remote.own_relays);
            remote.sync_legacy_relay_fields();
            Ok(())
        }
        HostingEdit::Pool { slot, value } => {
            if let Some(id) = slot.strip_prefix("own:") {
                let Some(pos) = remote.own_relays.iter().position(|e| e.id == id) else {
                    return Err(REQUEST_FAILED);
                };
                if *value && !remote.own_relays[pos].enabled {
                    let enabled_count = remote.own_relays.iter().filter(|e| e.enabled).count();
                    if enabled_count >= MAX_ENABLED_OWN_RELAYS {
                        return Err(REQUEST_FAILED);
                    }
                }
                remote.own_relays[pos].enabled = *value;
            } else if slot == "official" {
                remote.official_relay = *value;
            } else if slot == "community" {
                remote.community_relay = *value;
            } else {
                return Err(REQUEST_FAILED);
            }
            remote.sync_legacy_relay_fields();
            Ok(())
        }
        HostingEdit::Listen(listen) => {
            remote.direct.listen = listen.clone();
            Ok(())
        }
        HostingEdit::DirectWeb(enabled) => {
            remote.direct.web = *enabled;
            Ok(())
        }
        HostingEdit::Port(port) => {
            remote.direct.port = Some(*port);
            Ok(())
        }
        HostingEdit::Direct(enabled) => {
            remote.direct.enabled = *enabled;
            Ok(())
        }
        HostingEdit::Name(name) => {
            remote.name = name.clone();
            Ok(())
        }
        HostingEdit::PreventSleep(mode) => {
            remote.prevent_sleep = mode.clone();
            Ok(())
        }
        HostingEdit::Discoverable(val) => {
            remote.discoverable = *val;
            Ok(())
        }
        HostingEdit::AllowUserForwards(val) => {
            remote.allow_user_forwards = *val;
            Ok(())
        }
        HostingEdit::AllowLanForwards(val) => {
            remote.allow_lan_forwards = *val;
            Ok(())
        }
        HostingEdit::WebhookRelayId(id) => {
            remote.webhook_relay_id = id.clone();
            remote.sync_legacy_relay_fields();
            Ok(())
        }
    }
}

/// Atomically persists updated `hosting` preferences into `<profile>/settings.json`
/// while preserving all untouched top-level keys.
pub(super) fn persist_remote_settings(
    profile: &Path,
    base_raw: &Map<String, Value>,
    remote: &RemoteSettings,
) -> Result<(), &'static str> {
    let mut next_raw = base_raw.clone();
    next_raw.insert("version".to_owned(), Value::from(1));
    let hosting_json = remote.to_hosting_preferences_json();
    let default_json = RemoteSettings::default().to_hosting_preferences_json();
    // A stale legacy remote.enabled must not restart hosting after an explicit stop.
    if hosting_json == default_json && !base_raw.contains_key("remote") {
        next_raw.remove("hosting");
    } else {
        next_raw.insert("hosting".to_owned(), hosting_json);
    }
    let mut text = serde_json::to_string(&Value::Object(next_raw)).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    let target = profile.join(SETTINGS_FILE_NAME);
    write_file_atomic(&target, text.as_bytes())
}
