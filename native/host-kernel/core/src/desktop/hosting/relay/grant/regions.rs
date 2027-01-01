//! Verify the relay's ordered region list before routing any credentials.

use super::{Client, Region, URL_SAFE_NO_PAD, Value, body, json_safe_u64};
use crate::desktop::hosting::{parse::sanitize_str, settings::is_region_id};
use base64::Engine;
use reqwest::Url;
use ring::signature::{ED25519, UnparsedPublicKey};
use std::{collections::HashSet, time::Duration};

pub(in super::super) const MAIN: &str = "https://relay.kettu.sh";
// Public verification keys in src/shared/remote/relay-regions.ts.
pub(super) const KEYS: &[(&str, &str)] = &[
    ("r1", "KzQciiotgrhYBuE9ORd809wCrytrmi_fp-zqZkpjS90"),
    ("r2", "IhKnOcq-e_NDb-mUBQywPg89-eHA5YXBAjwo4M06kIA"),
];

pub(super) fn fetch(client: &Client, serial: u64) -> Option<Value> {
    let response = client
        .get(format!("{MAIN}/v1/regions"))
        .timeout(Duration::from_secs(15))
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    verify(&body(response)?, serial, KEYS)
}

pub(super) fn verify(signed: &Value, serial: u64, keys: &[(&str, &str)]) -> Option<Value> {
    let id = signed["key"].as_str()?;
    let (_, key) = keys.iter().find(|(name, _)| *name == id)?;
    let payload = signed["payload"].as_str()?;
    if payload.len() > 64 * 1024 {
        return None;
    }
    let key = URL_SAFE_NO_PAD.decode(key).ok()?;
    let signature = URL_SAFE_NO_PAD.decode(signed["signature"].as_str()?).ok()?;
    let message = format!("kettu-regions/1\n{payload}");
    UnparsedPublicKey::new(&ED25519, key)
        .verify(message.as_bytes(), &signature)
        .ok()?;
    let list: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    json_safe_u64(&list["issuedAt"])?;
    (list["v"] == 1 && json_safe_u64(&list["serial"])? >= serial && list["regions"].is_array())
        .then_some(list)
}

fn candidate(entry: &Value, language: &str) -> Option<Region> {
    if entry["state"] != "active" {
        return None;
    }
    let url = Url::parse(entry["url"].as_str()?).ok()?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    // Only the signed list may authorize an IP, and only with its exact SPKI pin.
    let pin = match (url.domain(), &entry["pin"]) {
        (Some(domain), Value::Null) if domain.ends_with(".kettu.sh") => None,
        (None, Value::String(text)) if url.port().is_some() => {
            Some(URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()?)
        }
        _ => return None,
    };
    if origin == MAIN {
        return None;
    }
    let name = [&entry["names"][language], &entry["name"], &entry["id"]]
        .iter()
        .find_map(|label| sanitize_str(label.as_str()?, 64))?;
    let slot = match entry.get("group") {
        None => "community",
        Some(v) if v == "official" => "official",
        Some(v) if v == "community" => "community",
        _ => return None,
    };
    Some(Region {
        origin,
        pin,
        name,
        slot,
    })
}

pub(super) fn select(list: &Value, community: bool, official: bool, language: &str) -> Vec<Region> {
    let mut selected = Vec::new();
    let Some(entries) = list["regions"].as_array() else {
        return selected;
    };
    let country = list["place"]["country"].as_str();
    let mut ids = HashSet::new();
    let mut origins = HashSet::new();
    let mut candidates = Vec::new();
    for entry in entries.iter().take(48) {
        let Some(id) = entry["id"].as_str() else {
            continue;
        };
        if !is_region_id(id) || id == "main" || ids.contains(id) {
            continue;
        }
        let Some(region) = candidate(entry, language) else {
            continue;
        };
        let penalty = match entry.get("penaltyMs") {
            Some(value) => match json_safe_u64(value) {
                Some(ms @ 0..=60_000) => ms,
                _ => continue,
            },
            None => 0,
        };
        if !origins.insert(region.origin.clone()) {
            continue;
        }
        ids.insert(id);
        let local = entry["country"].as_str();
        let domestic = country.is_some() && local == country && penalty == 0;
        let overseas = country.is_some() && local.is_some() && local != country;
        candidates.push((!domestic, penalty, overseas, region));
    }
    // Prefer up to two clean local routes in list order, then one cross-country backup.
    candidates.sort_by_key(|(other, penalty, ..)| (*other, *penalty));
    for (slot, enabled) in [("community", community), ("official", official)] {
        if !enabled {
            continue;
        }
        let mut routes = candidates
            .iter()
            .filter(|(_, _, _, region)| region.slot == slot);
        selected.extend(routes.by_ref().take(2).map(|(_, _, _, node)| node.clone()));
        if let Some((_, _, _, backup)) = routes.find(|(_, _, abroad, _)| *abroad) {
            selected.push(backup.clone());
        }
    }
    selected
}
