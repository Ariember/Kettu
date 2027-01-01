//! Local `networkProxy`, `browserProxy`, `setNetworkProxy`, and
//! `setBrowserProxy` handlers matching
//! `native/desktop/preview/live-network-preferences.ts`.
//!
//! Authenticated proxy URLs are sealed with the platform credential cipher
//! before persisting to `settings.json`, and credentials are never returned
//! in read/write replies.

use std::path::Path;
use std::sync::OnceLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use regex::Regex;
use reqwest::Url;
use serde_json::{Map, Value, json};

use crate::desktop::account::vault::{
    CredentialCipher, SecretBytes, SystemCredentialCipher, zero_bytes,
};

use super::persist::{REQUEST_FAILED, prepare_raw_for_write, write_settings_json};
use super::{has_control_char, utf16_len};

const MAX_PROXY_URL_CHARS: usize = 4_096;
const MAX_NO_PROXY_CHARS: usize = 4_096;
const MAX_SEALED_ENVELOPE_BYTES: usize = 128 * 1024;

pub(super) fn handle_proxy_read(
    raw: &Value,
    data: &Map<String, Value>,
    browser: bool,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    handle_proxy_read_with(raw, data, browser, &SystemCredentialCipher)
}

pub(super) fn handle_proxy_read_with(
    raw: &Value,
    data: &Map<String, Value>,
    browser: bool,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    let key = if browser {
        "browserProxy"
    } else {
        "networkProxy"
    };
    let Some(stored) = raw.get(key) else {
        let mode = if browser { "follow" } else { "environment" };
        return Ok((json!({ "mode": mode }), None));
    };
    let obj = stored.as_object().ok_or(REQUEST_FAILED)?;
    if browser && obj.get("mode").and_then(Value::as_str) == Some("direct") && obj.len() == 1 {
        return Ok((json!({ "mode": "direct" }), None));
    }
    for k in obj.keys() {
        let allowed = match k.as_str() {
            "url" | "sealedUrl" | "noProxy" => true,
            "applyToBrowser" if !browser => true,
            _ => false,
        };
        if !allowed {
            return Err(REQUEST_FAILED);
        }
    }
    if let Some(v) = obj.get("applyToBrowser")
        && !v.is_boolean()
    {
        return Err(REQUEST_FAILED);
    }
    let no_proxy = obj
        .get("noProxy")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    if !check_no_proxy(no_proxy) {
        return Err(REQUEST_FAILED);
    }

    let (endpoint, authenticated) = if let Some(sealed_val) = obj.get("sealedUrl") {
        if obj.contains_key("url") {
            return Err(REQUEST_FAILED);
        }
        let sealed = sealed_val.as_str().ok_or(REQUEST_FAILED)?;
        let secret = unseal_proxy_url(sealed, cipher)?;
        let url_str = secret.as_str().map_err(|_| REQUEST_FAILED)?;
        let parsed = parse_proxy_url(url_str).ok_or(REQUEST_FAILED)?;
        if !parsed.authenticated {
            return Err(REQUEST_FAILED);
        }
        (parsed.endpoint, true)
    } else {
        let url = obj
            .get("url")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        let parsed = parse_proxy_url(url).ok_or(REQUEST_FAILED)?;
        if parsed.authenticated {
            return Err(REQUEST_FAILED);
        }
        (parsed.endpoint, false)
    };

    let mut out = Map::new();
    out.insert("mode".into(), Value::String("custom".into()));
    out.insert("url".into(), Value::String(endpoint));
    out.insert("noProxy".into(), Value::String(no_proxy.trim().to_owned()));
    out.insert("authenticated".into(), Value::Bool(authenticated));
    if !browser && obj.get("applyToBrowser") == Some(&Value::Bool(true)) {
        out.insert("applyToBrowser".into(), Value::Bool(true));
    }
    Ok((Value::Object(out), None))
}

pub(super) fn handle_proxy_write(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    browser: bool,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    handle_proxy_write_with(
        profile,
        raw,
        snapshot,
        data,
        browser,
        &SystemCredentialCipher,
    )
}

pub(super) fn handle_proxy_write_with(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    browser: bool,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let key = if browser {
        "browserProxy"
    } else {
        "networkProxy"
    };
    let mode = data.get("mode").and_then(Value::as_str);

    if mode != Some("custom") {
        let valid_mode = if browser {
            matches!(mode, Some("follow" | "direct"))
        } else {
            mode == Some("environment")
        };
        if !valid_mode {
            return Err("invalid_request");
        }
        if data.keys().any(|k| k != "action" && k != "mode") {
            return Err("unexpected_field");
        }
        let mode_str = mode.expect("validated above");

        let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
        if browser && mode_str == "direct" {
            next_raw.insert(key.into(), json!({ "mode": "direct" }));
        } else {
            next_raw.remove(key);
        }
        let next_rev = next_snap
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_add(1);
        next_snap.insert("revision".into(), Value::from(next_rev));

        let next_raw_val = Value::Object(next_raw);
        write_settings_json(profile, &next_raw_val)?;
        return Ok((
            json!({ "mode": mode_str }),
            Some((next_raw_val, Value::Object(next_snap))),
        ));
    }

    for k in data.keys() {
        let allowed = match k.as_str() {
            "action" | "mode" | "url" | "noProxy" | "keepUrl" => true,
            "applyToBrowser" if !browser => true,
            _ => false,
        };
        if !allowed {
            return Err("unexpected_field");
        }
    }

    let apply_to_browser = match data.get("applyToBrowser") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("invalid_request"),
    };

    let no_proxy = data
        .get("noProxy")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !check_no_proxy(no_proxy) {
        return Err("invalid_request");
    }

    let keep_url = match data.get("keepUrl") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err("invalid_request"),
    };

    let requested_url = data
        .get("url")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    enum StoredUrlField {
        Plain(String),
        Sealed(String),
    }

    let (stored_field, endpoint, authenticated) = if keep_url {
        let Some(stored) = raw.get(key).and_then(Value::as_object) else {
            return Err("invalid_request");
        };
        if let Some(sealed_val) = stored.get("sealedUrl") {
            let sealed = sealed_val.as_str().ok_or(REQUEST_FAILED)?;
            let secret = unseal_proxy_url(sealed, cipher)?;
            let url_str = secret.as_str().map_err(|_| REQUEST_FAILED)?;
            let parsed = parse_proxy_url(url_str).ok_or(REQUEST_FAILED)?;
            if !parsed.authenticated || requested_url != parsed.endpoint {
                return Err("invalid_request");
            }
            (
                StoredUrlField::Sealed(sealed.to_owned()),
                parsed.endpoint,
                true,
            )
        } else {
            let Some(stored_url) = stored.get("url").and_then(Value::as_str) else {
                return Err("invalid_request");
            };
            let parsed = parse_proxy_url(stored_url).ok_or("invalid_request")?;
            if parsed.authenticated || requested_url != parsed.endpoint {
                return Err("invalid_request");
            }
            (
                StoredUrlField::Plain(parsed.normalized_url),
                parsed.endpoint,
                false,
            )
        }
    } else {
        let parsed = parse_proxy_url(requested_url).ok_or("invalid_request")?;
        if parsed.authenticated {
            let sealed = seal_proxy_url(&parsed.normalized_url, cipher)?;
            (StoredUrlField::Sealed(sealed), parsed.endpoint, true)
        } else {
            (
                StoredUrlField::Plain(parsed.normalized_url),
                parsed.endpoint,
                false,
            )
        }
    };

    let clean_no_proxy = no_proxy.trim().to_owned();

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let mut stored_obj = Map::new();
    match stored_field {
        StoredUrlField::Plain(url) => {
            stored_obj.insert("url".into(), Value::String(url));
        }
        StoredUrlField::Sealed(sealed) => {
            stored_obj.insert("sealedUrl".into(), Value::String(sealed));
        }
    }
    stored_obj.insert("noProxy".into(), Value::String(clean_no_proxy.clone()));
    if !browser && apply_to_browser {
        stored_obj.insert("applyToBrowser".into(), Value::Bool(true));
    }
    next_raw.insert(key.into(), Value::Object(stored_obj));

    let next_rev = next_snap
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;

    let mut reply = Map::new();
    reply.insert("mode".into(), Value::String("custom".into()));
    reply.insert("url".into(), Value::String(endpoint));
    reply.insert("noProxy".into(), Value::String(clean_no_proxy));
    reply.insert("authenticated".into(), Value::Bool(authenticated));
    if !browser && apply_to_browser {
        reply.insert("applyToBrowser".into(), Value::Bool(true));
    }
    Ok((
        Value::Object(reply),
        Some((next_raw_val, Value::Object(next_snap))),
    ))
}

/// Resolves an active custom `networkProxy` (plain or sealed) for local
/// child-process environment configuration (such as `gh auth status`).
/// Returns `Ok(None)` when no custom network proxy is configured.
pub(super) fn resolve_network_proxy_env(
    raw: &Value,
) -> Result<Option<(SecretBytes, String)>, &'static str> {
    resolve_network_proxy_env_with(raw, &SystemCredentialCipher)
}

pub(super) fn resolve_network_proxy_env_with(
    raw: &Value,
    cipher: &dyn CredentialCipher,
) -> Result<Option<(SecretBytes, String)>, &'static str> {
    let Some(obj) = raw.get("networkProxy").and_then(Value::as_object) else {
        return Ok(None);
    };
    if obj.is_empty() {
        return Ok(None);
    }
    let no_proxy = obj
        .get("noProxy")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    if !check_no_proxy(no_proxy) {
        return Err(REQUEST_FAILED);
    }
    if let Some(sealed_val) = obj.get("sealedUrl") {
        let sealed = sealed_val.as_str().ok_or(REQUEST_FAILED)?;
        let secret = unseal_proxy_url(sealed, cipher)?;
        let url_str = secret.as_str().map_err(|_| REQUEST_FAILED)?;
        let parsed = parse_proxy_url(url_str).ok_or(REQUEST_FAILED)?;
        if !parsed.authenticated {
            return Err(REQUEST_FAILED);
        }
        return Ok(Some((secret, no_proxy.trim().to_owned())));
    }
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    let parsed = parse_proxy_url(url).ok_or(REQUEST_FAILED)?;
    if parsed.authenticated {
        return Err(REQUEST_FAILED);
    }
    Ok(Some((
        SecretBytes::new(parsed.normalized_url.into_bytes()),
        no_proxy.trim().to_owned(),
    )))
}

fn ensure_protected(cipher: &dyn CredentialCipher) -> Result<(), &'static str> {
    if cipher.plain_text() || !cipher.available() {
        return Err("operation_restricted");
    }
    Ok(())
}

fn seal_proxy_url(url: &str, cipher: &dyn CredentialCipher) -> Result<String, &'static str> {
    ensure_protected(cipher)?;
    let mut raw_bytes = url.as_bytes().to_vec();
    let encrypted = cipher.encrypt(&raw_bytes);
    zero_bytes(&mut raw_bytes);
    let protected = encrypted?;
    if protected.is_empty() || protected.len() > MAX_SEALED_ENVELOPE_BYTES {
        return Err(REQUEST_FAILED);
    }
    Ok(B64.encode(protected))
}

fn unseal_proxy_url(
    sealed: &str,
    cipher: &dyn CredentialCipher,
) -> Result<SecretBytes, &'static str> {
    if sealed.is_empty() || sealed.len() > MAX_SEALED_ENVELOPE_BYTES * 2 {
        return Err(REQUEST_FAILED);
    }
    let bytes = B64.decode(sealed).map_err(|_| REQUEST_FAILED)?;
    if bytes.is_empty() || bytes.len() > MAX_SEALED_ENVELOPE_BYTES || B64.encode(&bytes) != sealed {
        return Err(REQUEST_FAILED);
    }
    ensure_protected(cipher)?;
    let plain = cipher.decrypt(&bytes).map_err(|_| REQUEST_FAILED)?;
    Ok(SecretBytes::new(plain))
}

fn check_no_proxy(raw: &str) -> bool {
    if utf16_len(raw) > MAX_NO_PROXY_CHARS || has_control_char(raw) {
        return false;
    }
    static NO_PROXY_RE: OnceLock<Regex> = OnceLock::new();
    let re = NO_PROXY_RE.get_or_init(|| {
        Regex::new(r"^[\p{L}\p{M}\p{N}*._,\[\]: /%-]*$").expect("valid no_proxy regex")
    });
    re.is_match(raw)
}

struct ParsedProxyUrl {
    normalized_url: String,
    endpoint: String,
    authenticated: bool,
}

/// Validates and normalizes a custom proxy URL matching `checkCustomProxyUrl`
/// and `endpointUrl` in `src/shared/settings.ts` and
/// `native/desktop/preview/live-network-preferences.ts`.
fn parse_proxy_url(raw: &str) -> Option<ParsedProxyUrl> {
    if utf16_len(raw) > MAX_PROXY_URL_CHARS || has_control_char(raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || trimmed.contains(['?', '#', '\\'])
    {
        return None;
    }
    let (scheme_raw, rest) = trimmed.split_once("://")?;
    if scheme_raw.is_empty()
        || !scheme_raw.as_bytes()[0].is_ascii_alphabetic()
        || !scheme_raw.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "http" | "https" | "socks" | "socks4" | "socks5"
    ) {
        return None;
    }
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() || authority.contains('/') {
        return None;
    }

    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str().filter(|h| !h.is_empty())?;
    if parsed.query().is_some()
        || parsed.fragment().is_some()
        || !(parsed.path().is_empty() || parsed.path() == "/")
    {
        return None;
    }
    if parsed.port() == Some(0) {
        return None;
    }
    // Reject explicit `:0` even for non-special schemes if parser normalized it.
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let explicit_port = if let Some(after) = host_port.strip_prefix('[') {
        after.split_once("]:").map(|(_, p)| p)
    } else {
        host_port.rsplit_once(':').map(|(_, p)| p)
    };
    if let Some(p) = explicit_port
        && (p.is_empty()
            || !p.bytes().all(|b| b.is_ascii_digit())
            || p.parse::<u16>().ok() == Some(0))
    {
        return None;
    }

    let authenticated = !parsed.username().is_empty() || parsed.password().is_some();
    if authenticated && matches!(scheme.as_str(), "socks" | "socks4" | "socks5") {
        return None;
    }

    let default_port = match scheme.as_str() {
        "http" => Some(80u16),
        "https" => Some(443u16),
        _ => None,
    };
    let port_opt = parsed.port().filter(|p| default_port != Some(*p));
    let endpoint = match port_opt {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    let normalized_url = trimmed.strip_suffix('/').unwrap_or(trimmed).to_owned();
    Some(ParsedProxyUrl {
        normalized_url,
        endpoint,
        authenticated,
    })
}
