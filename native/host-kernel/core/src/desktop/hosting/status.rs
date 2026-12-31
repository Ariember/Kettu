//! Wire snapshot and idle relay projection matching `live-hosting-status.ts`
//! and `live-hosting.ts::buildBody`.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::parse::{
    DirectAddress, DirectListenTarget, DirectStatus, DirectUnavailable, MAX_ADDRESS_CHARS,
    MAX_LISTED_ADDRESSES, address_text, sanitize_str,
};
use super::settings::RemoteSettings;
use super::store::StoredOffDevice;
use super::web::WebSnapshot;

pub(super) fn enabled_slot(remote: &RemoteSettings, slot: &str) -> bool {
    if slot == "official" {
        return remote.official_relay;
    }
    if slot == "community" {
        return remote.community_relay;
    }
    remote
        .own_relays
        .iter()
        .any(|entry| entry.enabled && slot == format!("own:{}", entry.id))
}

fn slot_info_pool(remote: &RemoteSettings, slot: &str) -> Value {
    let own = remote
        .own_relays
        .iter()
        .find(|entry| format!("own:{}", entry.id) == slot);
    let mut obj = Map::new();
    obj.insert("slot".to_owned(), Value::String(slot.to_owned()));
    obj.insert(
        "enabled".to_owned(),
        Value::Bool(enabled_slot(remote, slot)),
    );
    if let Some(entry) = own {
        let display_name = entry
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&entry.url);
        obj.insert("name".to_owned(), Value::String(display_name.to_owned()));
        obj.insert("url".to_owned(), Value::String(entry.url.clone()));
        obj.insert(
            "alias".to_owned(),
            Value::String(entry.name.clone().unwrap_or_default()),
        );
        obj.insert("pinned".to_owned(), Value::Bool(entry.pin.is_some()));
    }
    obj.insert("state".to_owned(), Value::String("off".to_owned()));
    obj.insert("connected".to_owned(), Value::from(0));
    obj.insert("rtt".to_owned(), Value::Null);
    obj.insert("nodes".to_owned(), Value::Array(Vec::new()));
    Value::Object(obj)
}

pub(super) fn idle_relay(remote: &RemoteSettings) -> Value {
    let pools: Vec<Value> = remote
        .relay_order
        .iter()
        .map(|slot| slot_info_pool(remote, slot))
        .collect();
    json!({
        "mode": remote.relay_mode,
        "webhookRelayId": remote.webhook_relay_id,
        "discoverable": remote.discoverable,
        "listed": false,
        "measuring": false,
        "pools": pools,
    })
}

pub(super) fn project_addresses(addresses: &[DirectAddress]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for addr in addresses {
        let Some(formatted) = sanitize_str(&address_text(addr), MAX_ADDRESS_CHARS) else {
            continue;
        };
        if seen.insert(formatted.clone()) {
            out.push(formatted);
            if out.len() >= MAX_LISTED_ADDRESSES {
                break;
            }
        }
    }
    out
}

pub(super) struct SnapshotInputs<'a> {
    pub(super) revision: u64,
    pub(super) remote: &'a RemoteSettings,
    pub(super) cloud: bool,
    pub(super) computer_name: &'a str,
    pub(super) web: WebSnapshot,
    pub(super) last_port: Option<u16>,
    pub(super) plain_text_key: bool,
    pub(super) direct: Option<&'a DirectStatus>,
    pub(super) off_devices: &'a [StoredOffDevice],
    pub(super) current_account: Option<&'a str>,
}

pub(super) fn build_snapshot(inputs: SnapshotInputs<'_>) -> Value {
    let remote = inputs.remote;
    let configured_port = remote.direct.port.or(inputs.last_port);
    let active = inputs.direct.is_some();

    let (state, port, reason, addresses, listen_on, unavailable) = match inputs.direct {
        None | Some(DirectStatus::Off) => ("off", None, None, Vec::new(), None, &[][..]),
        Some(DirectStatus::Listening {
            port,
            addresses,
            on,
            unavailable,
        }) => (
            "listening",
            Some(*port),
            None,
            project_addresses(addresses),
            on.as_deref(),
            unavailable.as_slice(),
        ),
        Some(DirectStatus::Failed {
            port,
            reason,
            unavailable,
        }) => (
            "failed",
            Some(*port),
            Some(*reason),
            Vec::new(),
            None,
            unavailable.as_slice(),
        ),
    };

    let own_addresses = project_addresses(&remote.direct.addresses);
    let devices: Vec<Value> = if active {
        Vec::new()
    } else {
        let account = inputs.cloud.then_some(inputs.current_account).flatten();
        inputs
            .off_devices
            .iter()
            .map(|entry| entry.to_wire_json(account))
            .collect()
    };

    let mut obj = Map::new();
    obj.insert("revision".to_owned(), Value::from(inputs.revision));
    obj.insert("enabled".to_owned(), Value::Bool(active));
    obj.insert(
        "name".to_owned(),
        Value::String(inputs.computer_name.to_owned()),
    );
    obj.insert("named".to_owned(), Value::Bool(remote.name.is_some()));
    obj.insert("cloud".to_owned(), Value::Bool(inputs.cloud));
    obj.insert(
        "directEnabled".to_owned(),
        Value::Bool(remote.direct.enabled),
    );
    obj.insert(
        "webAvailable".to_owned(),
        Value::Bool(inputs.web.web_available),
    );
    obj.insert("webEnabled".to_owned(), Value::Bool(inputs.web.web_enabled));
    obj.insert("webError".to_owned(), Value::Bool(inputs.web.web_error));
    obj.insert("webPushReady".to_owned(), Value::Bool(false));
    obj.insert(
        "allowUserForwards".to_owned(),
        Value::Bool(remote.allow_user_forwards),
    );
    obj.insert(
        "allowLanForwards".to_owned(),
        Value::Bool(remote.allow_lan_forwards),
    );
    obj.insert(
        "inboxConfirm".to_owned(),
        Value::Bool(remote.inbox.require_confirm),
    );
    obj.insert(
        "inboxMinFree".to_owned(),
        Value::from(remote.inbox.min_free_bytes),
    );
    obj.insert(
        "inboxCustomDir".to_owned(),
        Value::Bool(remote.inbox.dir.is_some()),
    );
    if let Some(p) = configured_port {
        obj.insert("configuredPort".to_owned(), Value::from(p));
    }
    obj.insert(
        "preventSleep".to_owned(),
        Value::String(remote.prevent_sleep.clone()),
    );
    obj.insert("relay".to_owned(), idle_relay(remote));
    obj.insert("state".to_owned(), Value::String(state.to_owned()));
    if let Some(p) = port {
        obj.insert("port".to_owned(), Value::from(p));
    }
    if let Some(r) = reason {
        obj.insert("reason".to_owned(), Value::String(r.to_owned()));
    }
    obj.insert(
        "plainTextKey".to_owned(),
        Value::Bool(inputs.plain_text_key),
    );
    obj.insert(
        "addresses".to_owned(),
        Value::Array(addresses.into_iter().map(Value::String).collect()),
    );
    if !own_addresses.is_empty() {
        obj.insert(
            "ownAddresses".to_owned(),
            Value::Array(own_addresses.into_iter().map(Value::String).collect()),
        );
    }
    if let Some(ref listen) = remote.direct.listen {
        obj.insert(
            "listen".to_owned(),
            Value::Array(listen.iter().map(DirectListenTarget::to_json).collect()),
        );
    }
    if let Some(on) = listen_on {
        obj.insert(
            "listenOn".to_owned(),
            Value::Array(on.iter().cloned().map(Value::String).collect()),
        );
    }
    if !unavailable.is_empty() {
        obj.insert(
            "unavailable".to_owned(),
            Value::Array(unavailable.iter().map(DirectUnavailable::to_json).collect()),
        );
    }
    obj.insert("devices".to_owned(), Value::Array(devices));
    obj.insert("pairing".to_owned(), Value::Null);
    Value::Object(obj)
}
