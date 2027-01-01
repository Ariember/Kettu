//! Exchange an account grant for a short-lived relay credential off the broker.
//! Only the fixed account endpoint may receive the OAuth bearer.

mod regions;
#[cfg(test)]
mod tests;

use super::super::{fs_safe::now_unix_ms, parse::json_safe_u64, store::peek_account_id};
use crate::desktop::account::{SecretBytes, oauth, vault::zero_bytes};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::blocking::{Client, Response};
use serde_json::Value;
use std::{io::Read, path::Path, time::Duration};
use time::{OffsetDateTime, format_description::well_known::Rfc2822};

const EXCHANGE: &str = "https://www.kettu.sh/api/v1/relay/token";
pub(super) use regions::MAIN;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Region {
    pub(super) origin: String,
    pub(super) pin: Option<[u8; 32]>,
    pub(super) name: String,
    pub(super) slot: &'static str,
}

pub(super) struct Grant {
    pub(super) token: SecretBytes,
    pub(super) expires_at: u64,
    pub(super) community: bool,
    pub(super) official: bool,
}

fn check_account(profile: &Path, account: &str) -> Result<(), &'static str> {
    match peek_account_id(profile) {
        None => Err("signed_out"),
        Some(current) if current != account => Err("account_changed"),
        Some(_) => Ok(()),
    }
}

fn body(response: Response) -> Option<Value> {
    const LIMIT: usize = 72 * 1024;
    if response.headers().contains_key("location") {
        return None;
    }
    let mut bytes = Vec::new();
    let read = response.take((LIMIT + 1) as u64).read_to_end(&mut bytes);
    let value = match read {
        Ok(len) if len <= LIMIT => serde_json::from_slice(&bytes).ok(),
        _ => None,
    };
    zero_bytes(&mut bytes);
    value
}

fn groups(value: &Value) -> Option<(bool, bool)> {
    let groups = value.as_array()?;
    let community = groups.iter().any(|group| group == "community");
    let official = groups.iter().any(|group| group == "official");
    (community || official).then_some((community, official))
}

// The account service may include entitlements only in the relay token.
// This is a routing hint. Authentication remains the relay's responsibility.
fn token_groups(token: &str) -> Option<(bool, bool)> {
    let (payload, signature) = token.strip_prefix("kr1.")?.split_once('.')?;
    if signature.is_empty() || signature.contains('.') || payload.len() > 1024 {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    groups(&claims["g"])
}

fn server_time(date: &str) -> Option<u64> {
    let parsed = OffsetDateTime::parse(date, &Rfc2822).ok()?;
    u64::try_from(parsed.unix_timestamp())
        .ok()?
        .checked_mul(1000)
}

fn parse(mut data: Value, now: u64, server: Option<u64>) -> Result<Grant, &'static str> {
    let Some(Value::String(text)) = data.as_object_mut().and_then(|obj| obj.remove("token")) else {
        return Err("unavailable");
    };
    let token = SecretBytes::new(text.into_bytes());
    let text = token.as_str().map_err(|_| "unavailable")?;
    if text.is_empty()
        || text.len() > 4096
        || text.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("unavailable");
    }
    let expiry = json_safe_u64(&data["expiresAt"]).ok_or("unavailable")?;
    let lifetime = match data["expiresIn"].as_f64() {
        Some(seconds) if seconds > 0.0 => (seconds * 1000.0) as u64,
        _ => expiry.saturating_sub(server.unwrap_or(now)),
    };
    let expires_at = now
        .checked_add(lifetime)
        .filter(|end| *end > now && *end <= 9_007_199_254_740_991)
        .ok_or("unauthorized")?;
    // A valid relay grant always covers community. Only premium needs an explicit group.
    let (_, official) = groups(&data["relayGroups"])
        .or_else(|| groups(&data["relay_groups"]))
        .or_else(|| token_groups(text))
        .unwrap_or((true, false));
    Ok(Grant {
        token,
        expires_at,
        community: true,
        official,
    })
}

fn exchange(
    client: &Client,
    profile: &Path,
    raw: &Value,
    account: &str,
) -> Result<Grant, &'static str> {
    let auth_error = |e| match e {
        "operation_restricted" => "unauthorized",
        "conflict" => "account_changed",
        _ => "unavailable",
    };
    let mut access = oauth::access(profile, raw, None).map_err(auth_error)?;
    for attempt in 0..2 {
        check_account(profile, account)?;
        if !access.matches_account(account) {
            return Err("account_changed");
        }
        let response = client
            .post(EXCHANGE)
            .header("accept", "application/json")
            .timeout(Duration::from_secs(15))
            .bearer_auth(access.token.as_str().map_err(|_| "unauthorized")?)
            .send()
            .map_err(|_| "unavailable")?;
        match response.status().as_u16() {
            401 if attempt == 0 => {
                if !body(response).is_some_and(|value| value["error"] == "invalid_token") {
                    return Err("unauthorized");
                }
                check_account(profile, account)?;
                access = oauth::access(profile, raw, Some(&access)).map_err(auth_error)?;
            }
            401 | 403 => return Err("unauthorized"),
            404 | 501 => return Err("unsupported"),
            200..=299 => {
                let server = response
                    .headers()
                    .get("date")
                    .and_then(|h| server_time(h.to_str().ok()?));
                let grant = parse(
                    body(response).ok_or("unavailable")?,
                    now_unix_ms() as u64,
                    server,
                )?;
                if grant.token.as_bytes() == access.token.as_bytes() {
                    return Err("unauthorized");
                }
                return Ok(grant);
            }
            _ => return Err("unavailable"),
        }
    }
    Err("unauthorized")
}

pub(super) fn load(config: &super::Config) -> Result<Grant, &'static str> {
    if !config.cloud || !(config.community || config.official) {
        return Err("cloud_disabled");
    }
    let account = config.account.as_deref().ok_or("signed_out")?;
    check_account(&config.profile, account)?;
    let (client, _) = oauth::build_https_client(&config.raw).map_err(|_| "unavailable")?;
    let grant = exchange(&client, &config.profile, &config.raw, account)?;
    check_account(&config.profile, account)?;
    Ok(grant)
}

pub(super) fn main_region() -> Region {
    Region {
        origin: regions::MAIN.into(),
        pin: None,
        name: "Oinas".into(),
        slot: "community",
    }
}

pub(super) fn regional_nodes(
    config: &super::Config,
    official: bool,
    language: &str,
    serial: u64,
) -> Result<(Vec<Region>, u64), &'static str> {
    let (client, _) = oauth::build_https_client(&config.raw).map_err(|_| "regions")?;
    let list = regions::fetch(&client, serial).ok_or("regions")?;
    let serial = json_safe_u64(&list["serial"]).ok_or("regions")?;
    Ok((
        regions::select(&list, config.community, official, language),
        serial,
    ))
}
