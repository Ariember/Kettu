//! Resolve an enabled relay before loading an OAuth grant. Probe /v1 without
//! credentials and bind the authorized connection to the ordered destinations
//! and encrypted key file used for that probe.
#[cfg(test)]
mod tests;
use super::super::{
    InboundConfig, WebhookIngress,
    connector::{ConnectorConfig, ConnectorTarget, probe_allowed},
    read_safe_json,
};
use super::*;
use crate::desktop::account::{
    oauth::{self, Access},
    vault::SecretBytes,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    sync::Arc,
    time::Duration,
};

type ResultOf<T> = Result<T, &'static str>;
const MAX_RELAYS: usize = 8;
const MAX_INFO: u64 = 64 * 1024;
const RECHECK_MS: i64 = 10 * 60_000;

#[derive(Clone, PartialEq, Eq)]
struct Endpoint {
    id: String,
    origin: String,
    pin: Option<String>,
}

fn endpoint(id: &str, row: &Value) -> ResultOf<Endpoint> {
    let raw = row["url"]
        .as_str()
        .ok_or("invalid_request")?
        .trim()
        .trim_end_matches('/');
    if !is_valid_own_relay_origin(raw) || !super::super::is_relay_id(id) {
        return Err("invalid_request");
    }
    let parsed = reqwest::Url::parse(raw).map_err(|_| "invalid_request")?;
    let origin = parsed.origin().ascii_serialization();
    if !is_valid_own_relay_origin(&origin) || parsed.path() != "/" || parsed.port() == Some(0) {
        return Err("invalid_request");
    }
    if parsed.scheme() == "http"
        && !parsed
            .host_str()
            .and_then(|s| s.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .is_some_and(|a| a.is_loopback())
    {
        return Err("operation_restricted");
    }
    let pin = match &row["pin"] {
        Value::Null => None,
        Value::String(pin)
            if parsed.scheme() == "https"
                && pin.len() == 43
                && URL_SAFE_NO_PAD.decode(pin).is_ok_and(|v| v.len() == 32) =>
        {
            Some(pin.clone())
        }
        _ => return Err("invalid_request"),
    };
    Ok(Endpoint {
        id: id.into(),
        origin,
        pin,
    })
}

fn ordered(raw: &Value) -> ResultOf<Vec<Endpoint>> {
    let config = parse_target_settings(raw)?;
    if config.has_custom_proxy {
        return Err("operation_restricted");
    }
    let remote = raw
        .get("hosting")
        .filter(|v| !v.is_null())
        .unwrap_or(&raw["remote"]);
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    if let Some(rows) = remote["ownRelays"].as_array()
        && !rows.is_empty()
    {
        if rows.len() > MAX_RELAYS {
            return Err("invalid_request");
        }
        for row in rows {
            let id = row["id"].as_str().ok_or("invalid_request")?;
            if !seen.insert(id) {
                return Err("invalid_request");
            }
            if row["enabled"] == true {
                result.push(endpoint(id, row)?);
            }
        }
    } else if config.has_scoped_own_relay {
        result.push(endpoint("default", &remote["ownRelay"])?);
    }
    if let Some(id) = remote["webhookRelayId"].as_str() {
        result.retain(|v| v.id == id);
    }
    if let Some(order) = remote["relayOrder"].as_array() {
        result.sort_by_key(|row| {
            order
                .iter()
                .position(|s| s.as_str().and_then(|v| v.strip_prefix("own:")) == Some(&row.id))
                .unwrap_or(usize::MAX)
        });
    }
    Ok(result)
}

struct Candidates {
    endpoints: Vec<Endpoint>,
    keys: HashMap<String, SecretBytes>,
    fingerprint: [u8; 32],
}

fn valid_key(key: &[u8]) -> bool {
    (16..=512).contains(&key.len()) && key.iter().all(|b| (0x21..=0x7e).contains(b))
}

fn candidates(profile: &Path, raw: &Value, cipher: &dyn CredentialCipher) -> ResultOf<Candidates> {
    if !validate_profile_root_strict(profile)? || !cipher.available() || cipher.plain_text() {
        return Err("operation_restricted");
    }
    let mut endpoints = ordered(raw)?;
    if endpoints.is_empty() {
        return Err("webhook_relay_unavailable");
    }
    let doc = read_safe_json(profile, &["remote", "relay-access-key.json"], 96 * 1024)?
        .ok_or("auth_required")?;
    if doc["encrypted"] != true || doc["plainText"] != false {
        return Err("operation_restricted");
    }
    let field = match doc["version"].as_u64() {
        Some(1) => "privateKey",
        Some(2) => "keys",
        _ => return Err("unsupported_version"),
    };
    let sealed = doc[field]
        .as_str()
        .filter(|s| s.len() <= 64 * 1024)
        .ok_or("request_failed")?;
    let bytes = STANDARD.decode(sealed).map_err(|_| "request_failed")?;
    let plain = SecretBytes::new(cipher.decrypt(&bytes).map_err(|_| "request_failed")?);
    let keys = if field == "privateKey" {
        HashMap::from([("default".to_owned(), plain)])
    } else {
        let entries: HashMap<String, String> =
            serde_json::from_slice(plain.as_bytes()).map_err(|_| "request_failed")?;
        entries
            .into_iter()
            .map(|(id, value)| (id, SecretBytes::new(value.into_bytes())))
            .collect()
    };
    if keys
        .iter()
        .any(|(id, k)| !super::super::is_relay_id(id) || !valid_key(k.as_bytes()))
    {
        return Err("request_failed");
    }
    endpoints.retain(|e| keys.contains_key(&e.id));
    if endpoints.is_empty() {
        return Err("auth_required");
    }
    let mut hash = Sha256::new();
    hash.update(sealed.as_bytes());
    for endpoint in &endpoints {
        for field in [
            endpoint.id.as_str(),
            &endpoint.origin,
            endpoint.pin.as_deref().unwrap_or(""),
        ] {
            hash.update([0]);
            hash.update(field.as_bytes());
        }
    }
    Ok(Candidates {
        endpoints,
        keys,
        fingerprint: hash.finalize().into(),
    })
}

pub(in crate::desktop::bots::inbound) fn can_probe(
    profile: &Path,
    raw: &Value,
    cipher: &dyn CredentialCipher,
) -> bool {
    candidates(profile, raw, cipher).is_ok()
}

fn capability(body: &Value) -> ResultOf<bool> {
    if body["relay"] != "kettu"
        || body["protocol"] != 1
        || body.get("regions").is_some_and(|v| !v.is_array())
    {
        return Err("webhook_probe_failed");
    }
    Ok(body["features"]
        .as_array()
        .is_some_and(|features| features.iter().take(16).any(|v| v == "webhooks")))
}

fn probe(endpoint: &Endpoint) -> ResultOf<bool> {
    let url = reqwest::Url::parse(&format!("{}/v1", endpoint.origin))
        .map_err(|_| "operation_restricted")?;
    if !probe_allowed(&url) {
        return Err("operation_restricted");
    }
    let mut builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(3));
    if let Some(pin) = &endpoint.pin {
        builder = builder.use_preconfigured_tls(pin::config(pin).ok_or("operation_restricted")?);
    }
    let http = builder.build().map_err(|_| "webhook_probe_failed")?;
    let response = http.get(url).send().map_err(|_| "webhook_probe_failed")?;
    if response.status() != reqwest::StatusCode::OK {
        return Err("webhook_probe_failed");
    }
    let mut bytes = Vec::new();
    response
        .take(MAX_INFO + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "webhook_probe_failed")?;
    if bytes.len() as u64 > MAX_INFO {
        return Err("webhook_probe_failed");
    }
    capability(&serde_json::from_slice(&bytes).map_err(|_| "webhook_probe_failed")?)
}

impl Candidates {
    fn select(&self) -> ResultOf<Option<Endpoint>> {
        // Probe in parallel with one timeout for all configured relays. Priority
        // follows relayOrder even if a lower-priority endpoint answered first.
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for endpoint in &self.endpoints {
                workers.push((
                    endpoint,
                    std::thread::Builder::new()
                        .name("webhook-probe".into())
                        .spawn_scoped(scope, move || probe(endpoint))
                        .map_err(|_| "webhook_probe_failed")?,
                ));
            }
            let mut selected = None;
            let mut failed = false;
            for (endpoint, worker) in workers {
                match worker.join() {
                    Ok(Ok(true)) if selected.is_none() => selected = Some(endpoint.clone()),
                    Ok(Ok(_)) => {}
                    _ => failed = true,
                }
            }
            if failed && selected.is_none() {
                Err("webhook_probe_failed")
            } else {
                Ok(selected)
            }
        })
    }
}

enum Credential {
    Official(Arc<Access>),
    Own(Endpoint),
}

pub struct Grant {
    credential: Credential,
    fingerprint: Option<[u8; 32]>,
    pub expires_at: i64,
}

impl Grant {
    pub fn acquire(
        profile: &Path,
        raw: &Value,
        refused: Option<&Self>,
        now: i64,
    ) -> ResultOf<Self> {
        let ingress = InboundConfig::parse(profile, raw)?.ingress;
        let review_at = now.saturating_add(RECHECK_MS);
        let mut fingerprint = None;
        if matches!(
            ingress,
            WebhookIngress::OwnRelay | WebhookIngress::OfficialOrOwnRelay
        ) {
            let routes = candidates(profile, raw, &SystemCredentialCipher)?;
            fingerprint = Some(routes.fingerprint);
            if let Some(endpoint) = routes.select()? {
                return Ok(Self {
                    credential: Credential::Own(endpoint),
                    fingerprint,
                    expires_at: review_at,
                });
            }
        }
        if !matches!(
            ingress,
            WebhookIngress::OfficialConnectors | WebhookIngress::OfficialOrOwnRelay
        ) {
            return Err("webhook_relay_unavailable");
        }
        let refused = refused.and_then(|grant| match &grant.credential {
            Credential::Official(access) => Some(access.as_ref()),
            Credential::Own(_) => None,
        });
        let access = oauth::access(profile, raw, refused)?;
        let expires_at = if fingerprint.is_some() {
            access.expires_at.min(review_at)
        } else {
            access.expires_at
        };
        Ok(Self {
            credential: Credential::Official(access),
            fingerprint,
            expires_at,
        })
    }

    pub fn is_expired_at(&self, now: i64) -> bool {
        now >= self.expires_at
    }

    fn revalidate(
        &self,
        profile: &Path,
        raw: &Value,
        cipher: &dyn CredentialCipher,
    ) -> ResultOf<Option<Candidates>> {
        let ingress = InboundConfig::parse(profile, raw)?.ingress;
        let routes = if matches!(
            ingress,
            WebhookIngress::OwnRelay | WebhookIngress::OfficialOrOwnRelay
        ) {
            Some(candidates(profile, raw, cipher)?)
        } else {
            None
        };
        if routes.as_ref().map(|c| c.fingerprint) != self.fingerprint {
            return Err("webhook_registration_changed");
        }
        match &self.credential {
            Credential::Official(access) => {
                if !matches!(
                    ingress,
                    WebhookIngress::OfficialConnectors | WebhookIngress::OfficialOrOwnRelay
                ) || !matches!(read_account_state(profile),AccountLoadState::SignedIn(account) if access.matches_account(&account.profile.id))
                {
                    return Err("webhook_registration_changed");
                }
            }
            Credential::Own(endpoint) => {
                if !routes
                    .as_ref()
                    .is_some_and(|r| r.endpoints.contains(endpoint))
                {
                    return Err("webhook_registration_changed");
                }
            }
        }
        Ok(routes)
    }

    pub fn current(&self, profile: &Path, raw: &Value) -> bool {
        self.revalidate(profile, raw, &SystemCredentialCipher)
            .is_ok()
    }

    pub fn connector(
        &self,
        profile: &Path,
        raw: &Value,
        entries: Vec<String>,
    ) -> ResultOf<(ConnectorConfig, ConnectorTarget)> {
        self.connector_with(profile, raw, entries, &SystemCredentialCipher)
    }

    fn connector_with(
        &self,
        profile: &Path,
        raw: &Value,
        entries: Vec<String>,
        cipher: &dyn CredentialCipher,
    ) -> ResultOf<(ConnectorConfig, ConnectorTarget)> {
        let routes = self.revalidate(profile, raw, cipher)?;
        let mut config = ConnectorConfig::default();
        let target = match &self.credential {
            Credential::Official(access) => {
                let target = official(
                    profile,
                    validate_profile_root_strict(profile)?,
                    parse_target_settings(raw)?,
                    Some(access.token.as_str().map_err(|_| "request_failed")?),
                    cipher,
                    process_env,
                )?
                .ok_or("webhook_registration_changed")?;
                ConnectorTarget::new(
                    target.url,
                    SecretBytes::new(target.token.into_bytes()),
                    target.host_id,
                    entries,
                )
            }
            Credential::Own(endpoint) => {
                let token = routes
                    .ok_or("webhook_registration_changed")?
                    .keys
                    .remove(&endpoint.id)
                    .ok_or("auth_required")?;
                config.allow_insecure_loopback = endpoint.origin.starts_with("http://");
                let host_id = load_or_create_host_id(profile)?;
                ConnectorTarget::new(endpoint.origin.clone(), token, host_id, entries)
                    .with_tls_pin(endpoint.pin.clone())
            }
        };
        Ok((config, target))
    }
}
