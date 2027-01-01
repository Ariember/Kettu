//! Profile-based webhook connector target resolver for the desktop broker.
//!
//! Corresponds to `WebhookConnector` target/hostId resolution in
//! `src/agent-host/host.ts`, `webhookHostId` in `src/agent-host/bots/webhooks.ts`,
//! and GPUI `account_context` in `native/desktop/preview/live-bot-account-context.ts`.
//!
//! `remote/account.json` persists only the OAuth refresh token (`The access token
//! is never written down` in `src/host-services/account/store.ts`). Official target
//! resolution therefore returns `Err("auth_required")` before any side effects when
//! no live OAuth access token is supplied, and never substitutes the refresh token
//! as a connector bearer token.

pub(super) mod pin;
mod relay;
#[cfg(test)]
mod tests;
pub use relay::Grant;
pub(super) use relay::can_probe;

use std::env;
use std::fmt::{self, Write as _};
use std::fs;
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::desktop::account::store::{
    AccountLoadState, MAX_STORED_TOKEN_CHARS, REQUEST_FAILED, account_file, check_profile_dir,
    check_store_file, is_symlink_or_reparse, json_i64_opt, opt_bool_field, read_account_state,
    read_checked_file, utf16_len, write_file_atomic,
};
use crate::desktop::account::vault::{
    CredentialCipher, SystemCredentialCipher, open_account_token,
};

pub const DEFAULT_OFFICIAL_CONNECTORS_URL: &str = "https://connectors.kettu.sh";

const OFFICIAL_CONNECTOR_ORIGINS: &[&str] = &[DEFAULT_OFFICIAL_CONNECTORS_URL];
const CONNECTORS_URL_ENV: &str = "KETTU_CONNECTORS_URL";
const PROXY_ENV_VARS: &[&str] = &[
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
];
const WEBHOOK_HOST_FILE: &str = "bot-webhooks.json";
const MAX_WEBHOOK_HOST_FILE_BYTES: u64 = 16 * 1024;
const MAX_URL_CHARS: usize = 2048;

/// Resolved outbound connector target without entry IDs or transport state.
///
/// Callers obtain authorized webhook entry IDs separately from `InboundGate`.
/// `Debug` omits `token` so credentials never leak into diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub url: String,
    pub token: String,
    pub host_id: String,
}

impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Target")
            .field("url", &self.url)
            .field("host_id", &self.host_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EnvVar {
    Unset,
    Text(String),
    NonUtf8,
}

fn process_env(key: &str) -> EnvVar {
    match env::var_os(key) {
        None => EnvVar::Unset,
        Some(raw) => match raw.into_string() {
            Ok(text) => EnvVar::Text(text),
            Err(_) => EnvVar::NonUtf8,
        },
    }
}

/// Resolves the outbound webhook connector target from `profile` and raw
/// `settings.json`.
///
/// Returns:
/// - `Ok(None)` when cloud/onboarding is off or no account is signed in (and no
///   own relay is configured), without reading credentials or mutating disk.
/// - Precise domain errors (`invalid_path`, `invalid_request`, `unsupported_version`,
///   `operation_restricted`, `auth_required`, `request_failed`) strictly before
///   any side effects when settings/paths are invalid, a proxy or own/pinned relay
///   is configured, the official connector origin override is outside the strict
///   allowlist, OS credentials are unreadable, or official login requires an OAuth
///   access token.
pub fn resolve(profile: &Path, raw: &Value) -> Result<Option<Target>, &'static str> {
    resolve_with_cipher_and_env(profile, raw, None, &SystemCredentialCipher, process_env)
}

/// Bind the temporary bearer to the profile again after the asynchronous
/// OAuth exchange. Do not register an old user's entries on a new account.
pub fn connector_target(
    profile: &Path,
    raw: &Value,
    access: &crate::desktop::account::oauth::Access,
    entries: Vec<String>,
) -> Result<super::connector::ConnectorTarget, &'static str> {
    let account = match read_account_state(profile) {
        AccountLoadState::SignedIn(account) => account,
        AccountLoadState::SignedOut => return Err("auth_required"),
        AccountLoadState::Unavailable => return Err("request_failed"),
    };
    if !access.matches_account(&account.profile.id) {
        return Err("auth_required");
    }
    let target = resolve_with_official_token(
        profile,
        raw,
        access.token.as_str().map_err(|_| "invalid_request")?,
    )?
    .ok_or("auth_required")?;
    Ok(super::connector::ConnectorTarget::new(
        target.url,
        super::SecretBytes::new(target.token.into_bytes()),
        target.host_id,
        entries,
    ))
}

/// Resolves the official connector target using a caller-supplied live OAuth
/// access token after running all profile, settings, route, proxy, allowlist,
/// and OS credential preflight checks.
///
/// Atomically persists a stable `bot-webhooks.json` `hostId` only after every
/// preflight succeeds. Rejects any token that matches the stored refresh token.
pub fn resolve_with_official_token(
    profile: &Path,
    raw: &Value,
    official_access_token: &str,
) -> Result<Option<Target>, &'static str> {
    resolve_with_cipher_and_env(
        profile,
        raw,
        Some(official_access_token),
        &SystemCredentialCipher,
        process_env,
    )
}

pub(crate) fn resolve_with_cipher_and_env<F>(
    profile: &Path,
    raw: &Value,
    official_access_token: Option<&str>,
    cipher: &dyn CredentialCipher,
    env_lookup: F,
) -> Result<Option<Target>, &'static str>
where
    F: Fn(&str) -> EnvVar,
{
    let profile_exists = validate_profile_root_strict(profile)?;
    let settings = parse_target_settings(raw)?;

    // Own-relay routes require live capability probing and may use TLS pins;
    // never downgrade them to official connectors.
    if settings.has_scoped_own_relay {
        return Err("operation_restricted");
    }

    official(
        profile,
        profile_exists,
        settings,
        official_access_token,
        cipher,
        env_lookup,
    )
}

fn official(
    profile: &Path,
    profile_exists: bool,
    settings: TargetSettings,
    official_access_token: Option<&str>,
    cipher: &dyn CredentialCipher,
    env_lookup: impl Fn(&str) -> EnvVar,
) -> Result<Option<Target>, &'static str> {
    if !settings.cloud_effective || !profile_exists {
        return Ok(None);
    }

    check_store_file(&account_file(profile))?;
    let stored = match read_account_state(profile) {
        AccountLoadState::SignedOut => return Ok(None),
        AccountLoadState::Unavailable => return Err("request_failed"),
        AccountLoadState::SignedIn(account) => account,
    };

    // A cold account has no bearer to send. Proxy settings can only block
    // dispatch after OAuth supplies one, and must still precede any writes.
    if settings.has_custom_proxy || (official_access_token.is_some() && has_proxy_env(&env_lookup))
    {
        return Err("operation_restricted");
    }

    let url = resolve_official_connector_origin(env_lookup(CONNECTORS_URL_ENV))?;

    let access_token = {
        let refresh_bytes = open_account_token(&stored, cipher)?;
        let refresh_text = refresh_bytes.as_str().map_err(|_| "request_failed")?;
        if !validate_token_value(refresh_text) {
            return Err("request_failed");
        }
        let Some(access_token) = official_access_token else {
            return Err("auth_required");
        };
        if !validate_token_value(access_token) {
            return Err("invalid_request");
        }
        if super::ct_eq(access_token.as_bytes(), refresh_text.as_bytes()) {
            return Err("operation_restricted");
        }
        access_token
    };

    let host_id = load_or_create_host_id(profile)?;
    Ok(Some(Target {
        url,
        token: access_token.to_owned(),
        host_id,
    }))
}

#[derive(Clone, Copy, Debug)]
struct TargetSettings {
    cloud_effective: bool,
    has_scoped_own_relay: bool,
    has_custom_proxy: bool,
}

fn validate_profile_root_strict(profile: &Path) -> Result<bool, &'static str> {
    let Some(text) = profile.to_str() else {
        return Err("invalid_path");
    };
    if text.trim().is_empty()
        || !profile.is_absolute()
        || text.contains('\0')
        || text.chars().any(char::is_control)
    {
        return Err("invalid_path");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

fn parse_target_settings(raw: &Value) -> Result<TargetSettings, &'static str> {
    let map = match raw {
        Value::Null => {
            return Ok(TargetSettings {
                cloud_effective: true,
                has_scoped_own_relay: false,
                has_custom_proxy: false,
            });
        }
        Value::Object(map) => map,
        _ => return Err("invalid_request"),
    };

    if opt_bool_field(map, "unread", false).map_err(|_| "invalid_request")? {
        return Err("invalid_request");
    }
    if let Some(version) = map.get("version")
        && !version.is_null()
    {
        match json_i64_opt(Some(version)) {
            Some(1) => {}
            Some(_) => return Err("unsupported_version"),
            None => return Err("invalid_request"),
        }
    }

    let onboarded = match map.get("onboarding") {
        None | Some(Value::Null) => true,
        Some(Value::Object(ob)) => {
            let done = opt_bool_field(ob, "done", false).map_err(|_| "invalid_request")?;
            let step = match ob.get("step") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                Some(_) => return Err("invalid_request"),
            };
            done || matches!(step, "sign-in" | "agents")
        }
        Some(_) => return Err("invalid_request"),
    };

    let cloud_enabled = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(cloud)) => {
            opt_bool_field(cloud, "enabled", true).map_err(|_| "invalid_request")?
        }
        Some(_) => return Err("invalid_request"),
    };

    let has_custom_proxy =
        parse_proxy_flag(map.get("networkProxy"))? || parse_proxy_flag(map.get("proxy"))?;

    validate_optional_object(map.get("hosting"))?;
    validate_optional_object(map.get("remote"))?;
    let remote_obj = map
        .get("hosting")
        .filter(|v| !v.is_null())
        .or_else(|| map.get("remote").filter(|v| !v.is_null()))
        .and_then(Value::as_object);

    let has_scoped_own_relay = match remote_obj {
        None => false,
        Some(remote) => parse_scoped_own_relay(remote)?,
    };

    Ok(TargetSettings {
        cloud_effective: onboarded && cloud_enabled,
        has_scoped_own_relay,
        has_custom_proxy,
    })
}

fn validate_optional_object(val: Option<&Value>) -> Result<(), &'static str> {
    match val {
        None | Some(Value::Null) | Some(Value::Object(_)) => Ok(()),
        Some(_) => Err("invalid_request"),
    }
}

fn parse_proxy_flag(val: Option<&Value>) -> Result<bool, &'static str> {
    let Some(val) = val.filter(|v| !v.is_null()) else {
        return Ok(false);
    };
    let obj = val.as_object().ok_or("invalid_request")?;
    if obj.contains_key("sealedUrl") || obj.contains_key("url") {
        return Ok(true);
    }
    match obj.get("mode").and_then(Value::as_str) {
        Some("environment" | "off") if obj.len() == 1 => Ok(false),
        Some("custom" | "direct") => Ok(true),
        _ => Err("invalid_request"),
    }
}

fn parse_scoped_own_relay(remote: &Map<String, Value>) -> Result<bool, &'static str> {
    let _ = opt_bool_field(remote, "officialRelay", true).map_err(|_| "invalid_request")?;
    let _ = opt_bool_field(remote, "communityRelay", true).map_err(|_| "invalid_request")?;

    let mut legacy_relay_own = false;
    if let Some(v) = remote.get("relay")
        && !v.is_null()
    {
        if v.is_boolean() {
        } else if let Some(s) = v.as_str()
            && matches!(s, "kettu" | "own" | "off")
        {
            legacy_relay_own = s == "own";
        } else {
            return Err("invalid_request");
        }
    }

    let webhook_relay_id = match remote.get("webhookRelayId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if super::is_relay_id(s) => Some(s.as_str()),
        Some(_) => return Err("invalid_request"),
    };

    let mut enabled_own_ids: Vec<&str> = Vec::new();
    let mut has_nonempty_own_relays = false;
    if let Some(val) = remote.get("ownRelays")
        && !val.is_null()
    {
        let arr = val.as_array().ok_or("invalid_request")?;
        has_nonempty_own_relays = !arr.is_empty();
        for item in arr {
            let rec = item.as_object().ok_or("invalid_request")?;
            if let Some(pin) = rec.get("pin")
                && !pin.is_null()
                && !pin.is_string()
            {
                return Err("invalid_request");
            }
            let enabled = opt_bool_field(rec, "enabled", false).map_err(|_| "invalid_request")?;
            let id = rec
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| *id == "default" || super::is_relay_id(id));
            if enabled
                && let Some(id) = id
                && rec
                    .get("url")
                    .and_then(Value::as_str)
                    .is_some_and(is_valid_own_relay_origin)
            {
                enabled_own_ids.push(id);
            }
        }
    }

    let legacy_enabled = match remote.get("ownRelayEnabled") {
        None | Some(Value::Null) => legacy_relay_own,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("invalid_request"),
    };
    if let Some(own) = remote.get("ownRelay")
        && !own.is_null()
    {
        let rec = own.as_object().ok_or("invalid_request")?;
        if let Some(pin) = rec.get("pin")
            && !pin.is_null()
            && !pin.is_string()
        {
            return Err("invalid_request");
        }
        let own_inner_enabled =
            opt_bool_field(rec, "enabled", false).map_err(|_| "invalid_request")?;
        if !has_nonempty_own_relays
            && (legacy_enabled || own_inner_enabled)
            && rec
                .get("url")
                .and_then(Value::as_str)
                .is_some_and(is_valid_own_relay_origin)
        {
            enabled_own_ids.push("default");
        }
    }

    Ok(
        webhook_relay_id.map_or(!enabled_own_ids.is_empty(), |target| {
            enabled_own_ids.contains(&target)
        }),
    )
}

fn has_proxy_env<F>(env_lookup: &F) -> bool
where
    F: Fn(&str) -> EnvVar,
{
    PROXY_ENV_VARS.iter().any(|key| match env_lookup(key) {
        EnvVar::Unset => false,
        EnvVar::NonUtf8 => true,
        EnvVar::Text(val) => !val.trim().is_empty(),
    })
}

/// Validates the official connector origin strictly against the allowlist.
/// Never downgrades an explicit non-allowlisted override to the default URL.
fn resolve_official_connector_origin(raw: EnvVar) -> Result<String, &'static str> {
    let text = match raw {
        EnvVar::Unset => return Ok(DEFAULT_OFFICIAL_CONNECTORS_URL.to_owned()),
        EnvVar::NonUtf8 => return Err("operation_restricted"),
        EnvVar::Text(s) => s,
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_OFFICIAL_CONNECTORS_URL.to_owned());
    }
    if trimmed.len() > MAX_URL_CHARS
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '?' | '#' | '@'))
    {
        return Err("operation_restricted");
    }
    let no_slash = trimmed.trim_end_matches('/');
    let rest = if no_slash.len() >= 8 && no_slash.as_bytes()[..8].eq_ignore_ascii_case(b"https://")
    {
        &no_slash[8..]
    } else {
        return Err("operation_restricted");
    };
    if rest.is_empty() || rest.contains('/') {
        return Err("operation_restricted");
    }
    let host = match rest.split_once(':') {
        None => rest,
        Some((h, "443")) => h,
        Some(_) => return Err("operation_restricted"),
    };
    let canonical = format!("https://{}", host.to_ascii_lowercase());
    if OFFICIAL_CONNECTOR_ORIGINS.contains(&canonical.as_str()) {
        Ok(canonical)
    } else {
        Err("operation_restricted")
    }
}

fn is_valid_own_relay_origin(raw: &str) -> bool {
    let trimmed = raw.trim().trim_end_matches('/');
    if !super::valid_origin(trimmed) {
        return false;
    }
    let (is_http, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (false, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (true, r)
    } else {
        return false;
    };
    if rest.contains(['/', '?', '#', '\\']) {
        return false;
    }
    let Some(host) = extract_authority_host(rest) else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    let clean = lower.trim_end_matches('.');
    if clean.is_empty()
        || clean == "kettu.sh"
        || clean.ends_with(".kettu.sh")
        || clean == "kettu.page"
        || clean.ends_with(".kettu.page")
    {
        return false;
    }
    if is_http && !is_loopback_host(clean) {
        return false;
    }
    true
}

fn extract_authority_host(authority: &str) -> Option<&str> {
    if authority.is_empty() {
        return None;
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let (host, tail) = after_open.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        if tail.is_empty() {
            return Some(host);
        }
        let port = tail.strip_prefix(':')?.parse::<u16>().ok()?;
        return (port != 0).then_some(host);
    }
    match authority.split_once(':') {
        None => Some(authority),
        Some((host, port_str)) if !host.is_empty() && !port_str.contains(':') => {
            let port = port_str.parse::<u16>().ok()?;
            (port != 0).then_some(host)
        }
        Some(_) => None,
    }
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn validate_token_value(token: &str) -> bool {
    let len = utf16_len(token);
    (1..=MAX_STORED_TOKEN_CHARS).contains(&len)
        && token.trim() == token
        && !token.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub(crate) fn is_valid_webhook_host_id(value: &str) -> bool {
    value.strip_prefix("wh-").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn webhook_host_file(profile: &Path) -> PathBuf {
    profile.join(WEBHOOK_HOST_FILE)
}

/// Reads `<profile>/bot-webhooks.json` or atomically generates a stable
/// `wh-<32 lowercase hex>` host ID matching `webhookHostId` in
/// `src/agent-host/bots/webhooks.ts`.
///
/// Path restrictions and oversized/unreadable files fail with domain errors
/// strictly before any write.
fn load_or_create_host_id(profile: &Path) -> Result<String, &'static str> {
    check_profile_dir(profile)?;
    let file = webhook_host_file(profile);
    check_store_file(&file)?;

    let existing = read_checked_file(&file, MAX_WEBHOOK_HOST_FILE_BYTES).map_err(|err| {
        if matches!(
            err.kind(),
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData
        ) {
            "operation_restricted"
        } else {
            REQUEST_FAILED
        }
    })?;
    if let Some(bytes) = existing
        && let Ok(text) = String::from_utf8(bytes)
    {
        let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
        if let Ok(raw) = serde_json::from_str::<Value>(trimmed)
            && let Some(id) = raw
                .as_object()
                .and_then(|obj| obj.get("hostId"))
                .and_then(Value::as_str)
            && is_valid_webhook_host_id(id)
        {
            return Ok(id.to_owned());
        }
    }

    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| REQUEST_FAILED)?;
    let mut host_id = String::with_capacity(35);
    host_id.push_str("wh-");
    for byte in random {
        let _ = write!(&mut host_id, "{byte:02x}");
    }

    let payload = format!("{}\n", json!({ "hostId": host_id }));
    write_file_atomic(&file, payload.as_bytes())?;
    Ok(host_id)
}
