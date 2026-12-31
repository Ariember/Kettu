//! Local `networkProxy`, `browserProxy`, `setNetworkProxy`, and
//! `setBrowserProxy` handlers matching
//! `native/desktop/preview/live-network-preferences.ts`.
//!
//! Sealed/authenticated proxies (inline `@` credentials or `keepUrl: true`
//! against an existing `sealedUrl`) always delegate to the Node host via
//! `Err("needs_host")` BEFORE any mutation so credentials stay protected by
//! the OS vault cipher.

use std::net::Ipv6Addr;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::persist::{prepare_raw_for_write, write_settings_json};
use super::{NEEDS_HOST, has_control_char, utf16_len};

const MAX_PROXY_URL_CHARS: usize = 2_048;
const MAX_NO_PROXY_CHARS: usize = 4_096;

pub(super) fn handle_proxy_read(
    raw: &Value,
    data: &Map<String, Value>,
    browser: bool,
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
    let obj = stored.as_object().ok_or(NEEDS_HOST)?;
    if obj.contains_key("sealedUrl") {
        // Sealed proxies hold encrypted credentials; delegate to Node host.
        return Err(NEEDS_HOST);
    }
    if browser && obj.get("mode").and_then(Value::as_str) == Some("direct") && obj.len() == 1 {
        return Ok((json!({ "mode": "direct" }), None));
    }
    let url = obj.get("url").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
    let no_proxy = obj
        .get("noProxy")
        .and_then(Value::as_str)
        .ok_or(NEEDS_HOST)?;
    let endpoint = match parse_plain_proxy_endpoint(url) {
        PlainProxyParse::Ok(ep) => ep,
        PlainProxyParse::NeedsHost | PlainProxyParse::Invalid => return Err(NEEDS_HOST),
    };
    if !matches!(check_no_proxy(no_proxy), NoProxyCheck::Ok) {
        return Err(NEEDS_HOST);
    }
    let mut out = Map::new();
    out.insert("mode".into(), Value::String("custom".into()));
    out.insert("url".into(), Value::String(endpoint));
    out.insert("noProxy".into(), Value::String(no_proxy.trim().to_owned()));
    out.insert("authenticated".into(), Value::Bool(false));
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
    match check_no_proxy(no_proxy) {
        NoProxyCheck::Ok => {}
        NoProxyCheck::NeedsHost => return Err(NEEDS_HOST),
        NoProxyCheck::Invalid => return Err("invalid_request"),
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

    let effective_url: String = if keep_url {
        let Some(stored) = raw.get(key).and_then(Value::as_object) else {
            return Err("invalid_request");
        };
        if stored.contains_key("sealedUrl") {
            // Preserving credentials on a sealed proxy requires the Node host cipher.
            return Err(NEEDS_HOST);
        }
        let Some(stored_url) = stored.get("url").and_then(Value::as_str) else {
            return Err("invalid_request");
        };
        let stored_endpoint = match parse_plain_proxy_endpoint(stored_url) {
            PlainProxyParse::Ok(ep) => ep,
            PlainProxyParse::NeedsHost => return Err(NEEDS_HOST),
            PlainProxyParse::Invalid => return Err("invalid_request"),
        };
        if requested_url != stored_endpoint {
            return Err("invalid_request");
        }
        stored_url.trim().to_owned()
    } else {
        if utf16_len(requested_url) > MAX_PROXY_URL_CHARS || has_control_char(requested_url) {
            return Err("invalid_request");
        }
        let trimmed = requested_url.trim();
        if trimmed.contains('@') {
            // Authenticated proxy URLs must be encrypted (or rejected for SOCKS) by Node.
            return Err(NEEDS_HOST);
        }
        trimmed.to_owned()
    };

    let endpoint = match parse_plain_proxy_endpoint(&effective_url) {
        PlainProxyParse::Ok(ep) => ep,
        PlainProxyParse::NeedsHost => return Err(NEEDS_HOST),
        PlainProxyParse::Invalid => return Err("invalid_request"),
    };
    let clean_no_proxy = no_proxy.trim().to_owned();

    let stored_url = effective_url
        .strip_suffix('/')
        .unwrap_or(&effective_url)
        .to_owned();

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let mut stored_obj = Map::new();
    stored_obj.insert("url".into(), Value::String(stored_url));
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
    reply.insert("authenticated".into(), Value::Bool(false));
    if !browser && apply_to_browser {
        reply.insert("applyToBrowser".into(), Value::Bool(true));
    }
    Ok((
        Value::Object(reply),
        Some((next_raw_val, Value::Object(next_snap))),
    ))
}

enum NoProxyCheck {
    Ok,
    NeedsHost,
    Invalid,
}

fn check_no_proxy(raw: &str) -> NoProxyCheck {
    if utf16_len(raw) > MAX_NO_PROXY_CHARS || has_control_char(raw) {
        return NoProxyCheck::Invalid;
    }
    for ch in raw.chars() {
        if ch.is_alphanumeric()
            || matches!(
                ch,
                '*' | '.' | '_' | ',' | '[' | ']' | ':' | ' ' | '/' | '%' | '-'
            )
        {
            continue;
        }
        if !ch.is_ascii() {
            // Combining marks (\p{M}) are valid in JS; delegate rather than reject.
            return NoProxyCheck::NeedsHost;
        }
        return NoProxyCheck::Invalid;
    }
    NoProxyCheck::Ok
}

enum PlainProxyParse {
    Ok(String),
    NeedsHost,
    Invalid,
}

/// Validates and normalizes a plain (unauthenticated) custom proxy URL to match
/// `endpointUrl()` (`protocol + "//" + host`), supporting ASCII hostnames, IPv4,
/// and bracketed IPv6 literals. Non-ASCII IDNs or inline credentials return
/// `NeedsHost` so Node's WHATWG URL parser / vault cipher handles them.
fn parse_plain_proxy_endpoint(raw: &str) -> PlainProxyParse {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || utf16_len(trimmed) > MAX_PROXY_URL_CHARS
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return PlainProxyParse::Invalid;
    }
    if trimmed.contains('@') {
        return PlainProxyParse::NeedsHost;
    }
    if trimmed.contains('?') || trimmed.contains('#') || trimmed.contains('\\') {
        return PlainProxyParse::Invalid;
    }
    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return PlainProxyParse::Invalid;
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "http" | "https" | "socks" | "socks4" | "socks5"
    ) {
        return PlainProxyParse::Invalid;
    }
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() || authority.contains('/') {
        return PlainProxyParse::Invalid;
    }
    if !authority.is_ascii() {
        return PlainProxyParse::NeedsHost;
    }

    let default_port = match scheme.as_str() {
        "http" => Some(80u16),
        "https" => Some(443u16),
        _ => None,
    };

    if let Some(bracket_rest) = authority.strip_prefix('[') {
        let Some((addr_raw, after)) = bracket_rest.split_once(']') else {
            return PlainProxyParse::Invalid;
        };
        let Ok(addr) = addr_raw.parse::<Ipv6Addr>() else {
            return PlainProxyParse::Invalid;
        };
        let port_opt = if after.is_empty() {
            None
        } else if let Some(port_str) = after.strip_prefix(':') {
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return PlainProxyParse::Invalid;
            }
            let Ok(port) = port_str.parse::<u16>() else {
                return PlainProxyParse::Invalid;
            };
            if port == 0 {
                return PlainProxyParse::Invalid;
            }
            Some(port)
        } else {
            return PlainProxyParse::Invalid;
        };
        let host = format!("[{addr}]");
        let formatted_host = match port_opt {
            Some(port) if default_port != Some(port) => format!("{host}:{port}"),
            _ => host,
        };
        return PlainProxyParse::Ok(format!("{scheme}://{formatted_host}"));
    }

    if authority.contains(['[', ']']) {
        return PlainProxyParse::Invalid;
    }

    let (host_raw, port_opt) = match authority.rsplit_once(':') {
        Some((h, p)) => {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return PlainProxyParse::Invalid;
            }
            let Ok(port) = p.parse::<u16>() else {
                return PlainProxyParse::Invalid;
            };
            if port == 0 {
                return PlainProxyParse::Invalid;
            }
            (h, Some(port))
        }
        None => (authority, None),
    };

    if host_raw.is_empty()
        || !host_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return PlainProxyParse::Invalid;
    }
    let host = host_raw.to_ascii_lowercase();
    let formatted_host = match port_opt {
        Some(port) if default_port != Some(port) => format!("{host}:{port}"),
        _ => host,
    };
    PlainProxyParse::Ok(format!("{scheme}://{formatted_host}"))
}
