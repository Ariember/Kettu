//! Pure, upstream-aligned parser and validator for `kettu://` deep links.
//! Mirrors `src/shared/deep-links.ts` and `src/shared/provider-links.ts`:
//! - Read-only navigation: `kettu://session/<id>`, `kettu://session/<host>/<id>`,
//!   `kettu://session/<id>?host=<host>`, `kettu://project?path=...` / `?id=...` / `?name=...` / `/<id>`.
//! - One-click model provider import: `kettu://provider/import?...#key=...`.
//!
//! Security invariants:
//! - Embedded secrets (`#key=`, `?key=`, `data.key`) are never logged.
//! - Navigation links reject credentials, ports, fragments, traversal segments, and unknown params.
//! - Project resolution is strictly read-only against already-registered projects.

use crate::{
    base64::decode_base64,
    providers_live::{AuthKind, Protocol},
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

pub(crate) const KETTU_URL_PREFIX: &str = "kettu://";

/// Hard cap on navigation deep-link length (`NAVIGATION_DEEP_LINK_MAX_CHARS`).
pub(crate) const NAVIGATION_DEEP_LINK_MAX_CHARS: usize = 4_096;
/// Hard cap on provider import deep-link length (`PROVIDER_IMPORT_LINK_MAX_CHARS`).
pub(crate) const PROVIDER_IMPORT_LINK_MAX_CHARS: usize = 16_384;

const MAX_SESSION_ID_CHARS: usize = 200;
const MAX_HOST_ID_CHARS: usize = 128;
const MAX_PROJECT_PATH_CHARS: usize = 1_024;
const MAX_PROJECT_ID_CHARS: usize = 256;

const PROVIDER_MAX_URL_CHARS: usize = 2_048;
const PROVIDER_MAX_NAME_CHARS: usize = 80;
const PROVIDER_MAX_MODELS: usize = 128;
const PROVIDER_MAX_MODEL_ID_CHARS: usize = 160;
const PROVIDER_MAX_KEY_BYTES: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NavigationTarget {
    Session {
        session_id: String,
        host_id: Option<String>,
    },
    Project {
        path: Option<String>,
        id: Option<String>,
        host_id: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavigationError {
    NotNavigationLink,
    TooLong,
    InvalidUrl,
    MissingTarget,
    InvalidTarget,
    InvalidParams,
}

impl NavigationError {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NotNavigationLink => "not_navigation_link",
            Self::TooLong => "too_long",
            Self::InvalidUrl => "invalid_url",
            Self::MissingTarget => "missing_target",
            Self::InvalidTarget => "invalid_target",
            Self::InvalidParams => "invalid_params",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProviderImportLink {
    pub preset_id: Option<String>,
    pub route_id: Option<String>,
    pub name: Option<String>,
    pub base_url: Option<String>,
    pub endpoints: BTreeMap<Protocol, String>,
    pub auth_kind: Option<AuthKind>,
    pub models: Vec<String>,
    pub api_key: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProviderImportError {
    NotProviderImport,
    TooLong,
    InvalidUrl,
    InvalidData,
    MissingTarget,
    InvalidEndpoint,
    InvalidAuth,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParsedDeepLink {
    Ignored,
    Unsupported,
    Navigation(NavigationTarget),
    InvalidNavigation(NavigationError),
    ProviderImport(ProviderImportLink),
    InvalidProviderImport(ProviderImportError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectResolution<T> {
    Matched(T),
    NotFound,
    Ambiguous,
}

/// True when `raw` starts with `kettu://` (ASCII case-insensitive).
pub(crate) fn is_kettu_deep_link(raw: &str) -> bool {
    raw.trim()
        .get(..KETTU_URL_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(KETTU_URL_PREFIX))
}

/// Returns a log-safe summary (`kettu://<host><path>`) with no query, fragment, or secrets.
pub(crate) fn redact_kettu_deep_link(raw: &str) -> String {
    let trimmed = raw.trim();
    if !is_kettu_deep_link(trimmed) {
        return "[non-kettu-url]".to_owned();
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return format!("{KETTU_URL_PREFIX}[invalid]");
    };
    let Some(host) = parsed.host_str() else {
        return format!("{KETTU_URL_PREFIX}[invalid]");
    };
    let host = host.to_ascii_lowercase();
    let pathname = parsed.path().trim_end_matches('/');
    let safe_path = if host == "session" {
        let stripped = pathname.trim_start_matches('/');
        if let Some((_, tail)) = stripped.rsplit_once('/') {
            format!("/[host]/{tail}")
        } else {
            pathname.to_owned()
        }
    } else {
        pathname.to_owned()
    };
    format!("{KETTU_URL_PREFIX}{host}{safe_path}")
}

/// Top-level dispatcher matching upstream `createDeepLinkDispatcher.handle`.
pub(crate) fn parse_deep_link(raw: &str) -> ParsedDeepLink {
    if !is_kettu_deep_link(raw) {
        return ParsedDeepLink::Ignored;
    }
    match parse_navigation_deep_link(raw) {
        Ok(target) => return ParsedDeepLink::Navigation(target),
        Err(NavigationError::NotNavigationLink) => {}
        Err(reason) => return ParsedDeepLink::InvalidNavigation(reason),
    }
    match parse_provider_import_link(raw) {
        Ok(draft) => ParsedDeepLink::ProviderImport(draft),
        Err(ProviderImportError::NotProviderImport) => ParsedDeepLink::Unsupported,
        Err(reason) => ParsedDeepLink::InvalidProviderImport(reason),
    }
}

fn has_control_chars(value: &str) -> bool {
    value.bytes().any(|b| b <= 0x1f || b == 0x7f)
}

fn strip_control_chars(value: &str) -> String {
    value
        .chars()
        .filter(|&c| {
            let code = c as u32;
            code > 0x1f && code != 0x7f
        })
        .collect()
}

fn is_windows_absolute(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return true;
    }
    if let Some(rest) = value.strip_prefix("\\\\") {
        let mut parts = rest.split(['\\', '/']);
        if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
            return !server.is_empty() && !share.is_empty();
        }
    }
    false
}

fn has_traversal_segment(value: &str) -> bool {
    value.split(['/', '\\']).any(|seg| seg == "..")
}

fn has_dot_segment(value: &str) -> bool {
    value.split('/').any(|seg| seg == "." || seg == "..")
}

fn is_valid_identifier(value: &str, max_chars: usize) -> bool {
    let char_count = value.chars().count();
    if value.is_empty() || char_count > max_chars {
        return false;
    }
    if has_control_chars(value) {
        return false;
    }
    if value.contains('/') || value.contains('\\') {
        return false;
    }
    if value == "." || value == ".." || value.contains("..") {
        return false;
    }
    value.trim() == value
}

fn is_valid_project_path(value: &str) -> bool {
    let char_count = value.chars().count();
    if value.is_empty() || char_count > MAX_PROJECT_PATH_CHARS {
        return false;
    }
    if has_control_chars(value) || has_traversal_segment(value) {
        return false;
    }
    value.starts_with('/') || is_windows_absolute(value)
}

fn is_valid_provider_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        return false;
    }
    bytes
        .iter()
        .all(|&b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

fn percent_decode_utf8(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_single_segment(pathname: &str) -> Option<String> {
    let trimmed = pathname.trim_matches('/');
    if trimmed.is_empty() {
        return Some(String::new());
    }
    if trimmed.contains('/') {
        return None;
    }
    percent_decode_utf8(trimmed)
}

fn decode_base64url_utf8(encoded: &str) -> Option<String> {
    let compact: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    let mut standard: String = compact
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();
    match standard.len() % 4 {
        0 => {}
        1 => return None,
        rem => {
            for _ in 0..(4 - rem) {
                standard.push('=');
            }
        }
    }
    let bytes = decode_base64(&standard, PROVIDER_IMPORT_LINK_MAX_CHARS)?;
    String::from_utf8(bytes).ok()
}

/// Parses `a=b&c=d` from a URL fragment without turning `+` into space so base64-style API
/// keys in `#key=...` remain intact.
fn parse_fragment_params(fragment: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let body = fragment.strip_prefix('#').unwrap_or(fragment);
    if body.is_empty() {
        return out;
    }
    for part in body.split('&') {
        if part.is_empty() {
            continue;
        }
        let Some((raw_name, raw_value)) = part.split_once('=') else {
            continue;
        };
        if raw_name.is_empty() {
            continue;
        }
        let name = percent_decode_utf8(raw_name)
            .unwrap_or_else(|| raw_name.to_owned())
            .trim()
            .to_owned();
        if name.is_empty() {
            continue;
        }
        let value = percent_decode_utf8(raw_value).unwrap_or_else(|| raw_value.to_owned());
        out.insert(name, value);
    }
    out
}

fn query_values(parsed: &Url, key: &str) -> Vec<String> {
    parsed
        .query_pairs()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .collect()
}

fn parse_optional_host(parsed: &Url) -> Result<Option<String>, NavigationError> {
    let values = query_values(parsed, "host");
    if values.is_empty() {
        return Ok(None);
    }
    if values.len() > 1 {
        return Err(NavigationError::InvalidParams);
    }
    let host_id = values[0].trim();
    if !is_valid_identifier(host_id, MAX_HOST_ID_CHARS) {
        return Err(NavigationError::InvalidParams);
    }
    Ok(Some(host_id.to_owned()))
}

pub(crate) fn parse_navigation_deep_link(raw: &str) -> Result<NavigationTarget, NavigationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !is_kettu_deep_link(trimmed) {
        return Err(NavigationError::NotNavigationLink);
    }
    if trimmed.chars().count() > NAVIGATION_DEEP_LINK_MAX_CHARS {
        return Err(NavigationError::TooLong);
    }
    if has_control_chars(trimmed) {
        return Err(NavigationError::InvalidUrl);
    }

    let parsed = Url::parse(trimmed).map_err(|_| NavigationError::InvalidUrl)?;
    let host = parsed
        .host_str()
        .ok_or(NavigationError::NotNavigationLink)?
        .to_ascii_lowercase();
    if host != "session" && host != "project" {
        return Err(NavigationError::NotNavigationLink);
    }

    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.port().is_some() {
        return Err(NavigationError::InvalidUrl);
    }
    if parsed.fragment().is_some_and(|f| !f.is_empty()) {
        return Err(NavigationError::InvalidParams);
    }

    // Reject raw dot-segment traversal before URL normalization collapses `/..`.
    let after_scheme = &trimmed[KETTU_URL_PREFIX.len()..];
    let raw_authority_and_path = after_scheme.split(['?', '#']).next().unwrap_or_default();
    let raw_pathname = raw_authority_and_path
        .find('/')
        .map(|idx| &raw_authority_and_path[idx..])
        .unwrap_or("");
    if has_traversal_segment(raw_pathname) || has_dot_segment(raw_pathname) {
        return Err(NavigationError::InvalidTarget);
    }

    if host == "session" {
        for (key, _) in parsed.query_pairs() {
            if key != "host" {
                return Err(NavigationError::InvalidParams);
            }
        }
        let query_host = parse_optional_host(&parsed)?;
        let path_trimmed = parsed.path().trim_matches('/');
        let parts: Vec<&str> = if path_trimmed.is_empty() {
            Vec::new()
        } else {
            path_trimmed.split('/').collect()
        };
        let (path_host, raw_session_seg) = match parts.as_slice() {
            [] => return Err(NavigationError::MissingTarget),
            [session_seg] => (None, *session_seg),
            [host_seg, session_seg] => {
                let decoded_host =
                    percent_decode_utf8(host_seg).ok_or(NavigationError::InvalidTarget)?;
                if !is_valid_identifier(&decoded_host, MAX_HOST_ID_CHARS) {
                    return Err(NavigationError::InvalidTarget);
                }
                if query_host.is_some() {
                    return Err(NavigationError::InvalidParams);
                }
                (Some(decoded_host), *session_seg)
            }
            _ => return Err(NavigationError::InvalidTarget),
        };
        let session_id =
            percent_decode_utf8(raw_session_seg).ok_or(NavigationError::InvalidTarget)?;
        if !is_valid_identifier(&session_id, MAX_SESSION_ID_CHARS) {
            return Err(NavigationError::InvalidTarget);
        }
        return Ok(NavigationTarget::Session {
            session_id,
            host_id: path_host.or(query_host),
        });
    }

    // `kettu://project`
    for (key, _) in parsed.query_pairs() {
        if !matches!(key.as_ref(), "path" | "id" | "name" | "host") {
            return Err(NavigationError::InvalidParams);
        }
    }
    let host_id = parse_optional_host(&parsed)?;
    let path_vals = query_values(&parsed, "path");
    let id_vals = query_values(&parsed, "id");
    let name_vals = query_values(&parsed, "name");
    if path_vals.len() > 1 || id_vals.len() > 1 || name_vals.len() > 1 {
        return Err(NavigationError::InvalidParams);
    }
    let segment = decode_single_segment(parsed.path()).ok_or(NavigationError::InvalidTarget)?;
    let target_sources = usize::from(!path_vals.is_empty())
        + usize::from(!id_vals.is_empty())
        + usize::from(!name_vals.is_empty())
        + usize::from(!segment.is_empty());
    if target_sources == 0 {
        return Err(NavigationError::MissingTarget);
    }
    if target_sources > 1 {
        return Err(NavigationError::InvalidParams);
    }

    if let Some(raw_path) = path_vals.first() {
        let project_path = raw_path.trim();
        if !is_valid_project_path(project_path) {
            return Err(NavigationError::InvalidTarget);
        }
        return Ok(NavigationTarget::Project {
            path: Some(project_path.to_owned()),
            id: None,
            host_id,
        });
    }

    let raw_id = id_vals
        .first()
        .or_else(|| name_vals.first())
        .map(String::as_str)
        .unwrap_or(segment.as_str())
        .trim();
    if raw_id.is_empty()
        || raw_id.chars().count() > MAX_PROJECT_ID_CHARS
        || has_control_chars(raw_id)
        || has_traversal_segment(raw_id)
        || raw_id == "."
        || raw_id == ".."
    {
        return Err(NavigationError::InvalidTarget);
    }
    Ok(NavigationTarget::Project {
        path: None,
        id: Some(raw_id.to_owned()),
        host_id,
    })
}

fn validate_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > PROVIDER_MAX_URL_CHARS
        || has_control_chars(trimmed)
    {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    Some(trimmed.trim_end_matches('/').to_owned())
}

fn sanitize_models_str(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in raw.split(',') {
        let id = part.trim();
        if id.is_empty()
            || id.chars().count() > PROVIDER_MAX_MODEL_ID_CHARS
            || has_control_chars(id)
        {
            continue;
        }
        if seen.insert(id.to_owned()) {
            out.push(id.to_owned());
            if out.len() >= PROVIDER_MAX_MODELS {
                break;
            }
        }
    }
    out
}

fn sanitize_models_value(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::String(s)) => sanitize_models_str(s),
        Some(Value::Array(items)) => {
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for item in items {
                let Some(s) = item.as_str() else { continue };
                let id = s.trim();
                if id.is_empty()
                    || id.chars().count() > PROVIDER_MAX_MODEL_ID_CHARS
                    || has_control_chars(id)
                {
                    continue;
                }
                if seen.insert(id.to_owned()) {
                    out.push(id.to_owned());
                    if out.len() >= PROVIDER_MAX_MODELS {
                        break;
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

fn sanitize_api_key(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || has_control_chars(trimmed) || trimmed.len() > PROVIDER_MAX_KEY_BYTES {
        return None;
    }
    Some(trimmed.to_owned())
}

fn sanitize_name(raw: Option<&str>) -> Option<String> {
    let cleaned = strip_control_chars(raw?).trim().to_owned();
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned.chars().take(PROVIDER_MAX_NAME_CHARS).collect())
}

pub(crate) fn parse_provider_import_link(
    raw: &str,
) -> Result<ProviderImportLink, ProviderImportError> {
    let trimmed = raw.trim();
    if !is_kettu_deep_link(trimmed) {
        return Err(ProviderImportError::NotProviderImport);
    }
    if trimmed.chars().count() > PROVIDER_IMPORT_LINK_MAX_CHARS {
        return Err(ProviderImportError::TooLong);
    }
    if has_control_chars(trimmed) {
        return Err(ProviderImportError::InvalidUrl);
    }

    let parsed = Url::parse(trimmed).map_err(|_| ProviderImportError::InvalidUrl)?;
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let path = parsed.path().to_ascii_lowercase();
    let path = path.trim_end_matches('/');
    if host != "provider" || path != "/import" {
        return Err(ProviderImportError::NotProviderImport);
    }

    let query_first = |key: &str| -> Option<String> {
        parsed
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    let fragment = parsed
        .fragment()
        .map(parse_fragment_params)
        .unwrap_or_default();

    let data_obj = if let Some(data_raw) = query_first("data")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let decoded = decode_base64url_utf8(&data_raw).ok_or(ProviderImportError::InvalidData)?;
        let val: Value =
            serde_json::from_str(&decoded).map_err(|_| ProviderImportError::InvalidData)?;
        let Value::Object(map) = val else {
            return Err(ProviderImportError::InvalidData);
        };
        Some(map)
    } else {
        None
    };

    let pick_str = |query_keys: &[&str], data_keys: &[&str]| -> Option<String> {
        for key in query_keys {
            if let Some(val) = query_first(key) {
                let t = val.trim();
                if !t.is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
        if let Some(obj) = &data_obj {
            for key in data_keys {
                if let Some(val) = obj.get(*key).and_then(Value::as_str) {
                    let t = val.trim();
                    if !t.is_empty() {
                        return Some(t.to_owned());
                    }
                }
            }
        }
        None
    };

    let preset_id = match pick_str(&["preset", "presetId"], &["preset", "presetId"]) {
        Some(val) => {
            let norm = val.to_ascii_lowercase();
            if !is_valid_provider_id(&norm) {
                return Err(ProviderImportError::InvalidData);
            }
            Some(norm)
        }
        None => None,
    };

    let route_id = match pick_str(&["route", "routeId"], &["route", "routeId"]) {
        Some(val) => {
            let norm = val.to_ascii_lowercase();
            if !is_valid_provider_id(&norm) {
                return Err(ProviderImportError::InvalidData);
            }
            Some(norm)
        }
        None => None,
    };

    let name = sanitize_name(pick_str(&["name"], &["name"]).as_deref());

    let auth_kind = match pick_str(&["auth", "authKind"], &["auth", "authKind"]) {
        Some(val) => match val.to_ascii_lowercase().as_str() {
            "bearer" => Some(AuthKind::Bearer),
            "x-api-key" => Some(AuthKind::XApiKey),
            "none" => Some(AuthKind::None),
            _ => return Err(ProviderImportError::InvalidAuth),
        },
        None => None,
    };

    let base_url = match pick_str(
        &["baseUrl", "base_url", "url"],
        &["baseUrl", "base_url", "url"],
    ) {
        Some(val) => Some(validate_http_url(&val).ok_or(ProviderImportError::InvalidEndpoint)?),
        None => None,
    };

    let mut endpoints = BTreeMap::new();
    let data_endpoints = data_obj
        .as_ref()
        .and_then(|obj| obj.get("endpoints"))
        .and_then(Value::as_object);
    let proto_aliases: [(Protocol, &[&str]); 4] = [
        (Protocol::Anthropic, &["anthropic"]),
        (Protocol::Chat, &["chat", "openai"]),
        (Protocol::Responses, &["responses"]),
        (Protocol::Gemini, &["gemini"]),
    ];
    for (proto, aliases) in proto_aliases {
        let mut raw_val = None;
        for alias in aliases {
            if let Some(val) = query_first(alias) {
                let t = val.trim();
                if !t.is_empty() {
                    raw_val = Some(t.to_owned());
                    break;
                }
            }
        }
        if raw_val.is_none()
            && let Some(ep_obj) = data_endpoints
        {
            for alias in aliases {
                if let Some(val) = ep_obj.get(*alias).and_then(Value::as_str) {
                    let t = val.trim();
                    if !t.is_empty() {
                        raw_val = Some(t.to_owned());
                        break;
                    }
                }
            }
        }
        if raw_val.is_none()
            && let Some(obj) = &data_obj
        {
            for alias in aliases {
                if let Some(val) = obj.get(*alias).and_then(Value::as_str) {
                    let t = val.trim();
                    if !t.is_empty() {
                        raw_val = Some(t.to_owned());
                        break;
                    }
                }
            }
        }
        if let Some(val) = raw_val {
            let valid = validate_http_url(&val).ok_or(ProviderImportError::InvalidEndpoint)?;
            endpoints.insert(proto, valid);
        }
    }

    let models = match query_first("models") {
        Some(raw_models) if !raw_models.trim().is_empty() => sanitize_models_str(&raw_models),
        _ => sanitize_models_value(data_obj.as_ref().and_then(|obj| obj.get("models"))),
    };

    let fragment_key = fragment
        .get("key")
        .or_else(|| fragment.get("apiKey"))
        .or_else(|| fragment.get("api_key"))
        .map(String::as_str);
    let query_key = query_first("key")
        .or_else(|| query_first("apiKey"))
        .or_else(|| query_first("api_key"));
    let data_key = data_obj.as_ref().and_then(|obj| {
        obj.get("key")
            .or_else(|| obj.get("apiKey"))
            .or_else(|| obj.get("api_key"))
            .and_then(Value::as_str)
    });
    let api_key = sanitize_api_key(fragment_key.or(query_key.as_deref()).or(data_key));

    if preset_id.is_none() && base_url.is_none() && endpoints.is_empty() {
        return Err(ProviderImportError::MissingTarget);
    }

    Ok(ProviderImportLink {
        preset_id,
        route_id,
        name,
        base_url,
        endpoints,
        auth_kind,
        models,
        api_key,
    })
}

/// Normalizes a project path for read-only equality comparison across trailing slashes and
/// Windows separators (mirrors `normalizeNavigationProjectPath`).
pub(crate) fn normalize_navigation_project_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if is_windows_absolute(trimmed) {
        let mut forward = String::with_capacity(trimmed.len());
        let mut prev_slash = false;
        for ch in trimmed.chars() {
            let mapped = if ch == '\\' { '/' } else { ch };
            if mapped == '/' {
                if !prev_slash || forward.len() < 2 {
                    forward.push('/');
                }
                prev_slash = true;
            } else {
                prev_slash = false;
                forward.push(mapped);
            }
        }
        let bytes = forward.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && forward[2..].chars().all(|c| c == '/')
        {
            return format!("{}:/", (bytes[0] as char).to_ascii_lowercase());
        }
        return forward.trim_end_matches('/').to_ascii_lowercase();
    }
    if trimmed == "/" {
        return "/".to_owned();
    }
    trimmed.trim_end_matches('/').to_owned()
}

fn path_basename(raw: &str) -> &str {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
}

pub(crate) struct RegisteredProjectRef<'a> {
    pub path: &'a str,
    pub name: &'a str,
    pub folders: &'a [String],
}

/// Resolves a `kettu://project` target strictly against already-registered projects.
pub(crate) fn resolve_registered_project_target<'a>(
    projects: &[RegisteredProjectRef<'a>],
    target_path: Option<&str>,
    target_id: Option<&str>,
) -> ProjectResolution<&'a str> {
    if let Some(path) = target_path {
        let needle = normalize_navigation_project_path(path);
        if let Some(p) = projects
            .iter()
            .find(|p| normalize_navigation_project_path(p.path) == needle)
        {
            return ProjectResolution::Matched(p.path);
        }
        if let Some(p) = projects.iter().find(|p| {
            p.folders
                .iter()
                .any(|f| normalize_navigation_project_path(f) == needle)
        }) {
            return ProjectResolution::Matched(p.path);
        }
        return ProjectResolution::NotFound;
    }

    let Some(raw_id) = target_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return ProjectResolution::NotFound;
    };

    if is_valid_project_path(raw_id) {
        let needle = normalize_navigation_project_path(raw_id);
        if let Some(p) = projects
            .iter()
            .find(|p| normalize_navigation_project_path(p.path) == needle)
            .or_else(|| {
                projects.iter().find(|p| {
                    p.folders
                        .iter()
                        .any(|f| normalize_navigation_project_path(f) == needle)
                })
            })
        {
            return ProjectResolution::Matched(p.path);
        }
    }

    let lower = raw_id.to_lowercase();
    let matches: Vec<&'a str> = projects
        .iter()
        .filter(|p| {
            p.name.trim().to_lowercase() == lower || path_basename(p.path).to_lowercase() == lower
        })
        .map(|p| p.path)
        .collect();
    match matches.as_slice() {
        [only] => ProjectResolution::Matched(only),
        [] => ProjectResolution::NotFound,
        _ => ProjectResolution::Ambiguous,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base64::encode_base64;

    #[test]
    fn parses_session_and_project_navigation_links() {
        assert_eq!(
            parse_deep_link("kettu://session/sess-123"),
            ParsedDeepLink::Navigation(NavigationTarget::Session {
                session_id: "sess-123".into(),
                host_id: None,
            })
        );
        assert_eq!(
            parse_deep_link("KETTU://session/host_abc/sess_42"),
            ParsedDeepLink::Navigation(NavigationTarget::Session {
                session_id: "sess_42".into(),
                host_id: Some("host_abc".into()),
            })
        );
        assert_eq!(
            parse_deep_link("kettu://session/sess_42?host=local"),
            ParsedDeepLink::Navigation(NavigationTarget::Session {
                session_id: "sess_42".into(),
                host_id: Some("local".into()),
            })
        );
        assert_eq!(
            parse_deep_link("kettu://project?path=%2FUsers%2Fdev%2Fkettu"),
            ParsedDeepLink::Navigation(NavigationTarget::Project {
                path: Some("/Users/dev/kettu".into()),
                id: None,
                host_id: None,
            })
        );
        assert_eq!(
            parse_deep_link("kettu://project/Kettu?host=h1"),
            ParsedDeepLink::Navigation(NavigationTarget::Project {
                path: None,
                id: Some("Kettu".into()),
                host_id: Some("h1".into()),
            })
        );
    }

    #[test]
    fn rejects_invalid_or_unsafe_navigation_links() {
        assert_eq!(
            parse_deep_link("kettu://session/host_a/sess_1?host=host_b"),
            ParsedDeepLink::InvalidNavigation(NavigationError::InvalidParams)
        );
        assert_eq!(
            parse_deep_link("kettu://session/sess_1?prompt=run"),
            ParsedDeepLink::InvalidNavigation(NavigationError::InvalidParams)
        );
        assert_eq!(
            parse_deep_link("kettu://session/sess_1#frag"),
            ParsedDeepLink::InvalidNavigation(NavigationError::InvalidParams)
        );
        assert_eq!(
            parse_deep_link("kettu://session/../secret"),
            ParsedDeepLink::InvalidNavigation(NavigationError::InvalidTarget)
        );
        assert_eq!(
            parse_deep_link("kettu://user:pass@session/sess_1"),
            ParsedDeepLink::InvalidNavigation(NavigationError::InvalidUrl)
        );
        assert_eq!(
            parse_deep_link("kettu://project?path=relative/dir"),
            ParsedDeepLink::InvalidNavigation(NavigationError::InvalidTarget)
        );
        assert_eq!(
            parse_deep_link("kettu://project?path=/a/b&id=foo"),
            ParsedDeepLink::InvalidNavigation(NavigationError::InvalidParams)
        );
        assert_eq!(
            parse_deep_link("kettu://artifact/art_01M8YG41KWYR99RSENN8EMKZHW"),
            ParsedDeepLink::Unsupported
        );
        assert_eq!(parse_deep_link("https://kettu.sh"), ParsedDeepLink::Ignored);
    }

    #[test]
    fn parses_provider_import_with_fragment_secret_and_base64_data() {
        let secret = "sk-abc+def/123==";
        let parsed = parse_deep_link(&format!(
            "kettu://provider/import?preset=deepseek&route=cn&models=deepseek-chat,deepseek-reasoner#key={secret}"
        ));
        let ParsedDeepLink::ProviderImport(draft) = parsed else {
            panic!("expected provider import, got {parsed:?}");
        };
        assert_eq!(draft.preset_id.as_deref(), Some("deepseek"));
        assert_eq!(draft.route_id.as_deref(), Some("cn"));
        assert_eq!(draft.models, vec!["deepseek-chat", "deepseek-reasoner"]);
        assert_eq!(draft.api_key.as_deref(), Some(secret));

        let payload = serde_json::json!({
            "name": "My Proxy",
            "baseUrl": "https://api.example.com/v1/",
            "auth": "x-api-key",
            "key": "sk-from-data",
            "models": ["m1", "m2"]
        })
        .to_string();
        let b64 = encode_base64(payload.as_bytes())
            .replace('+', "-")
            .replace('/', "_")
            .trim_end_matches('=')
            .to_owned();
        let custom = parse_deep_link(&format!("kettu://provider/import?data={b64}"));
        let ParsedDeepLink::ProviderImport(custom_draft) = custom else {
            panic!("expected custom provider import, got {custom:?}");
        };
        assert_eq!(custom_draft.name.as_deref(), Some("My Proxy"));
        assert_eq!(
            custom_draft.base_url.as_deref(),
            Some("https://api.example.com/v1")
        );
        assert_eq!(custom_draft.auth_kind, Some(AuthKind::XApiKey));
        assert_eq!(custom_draft.api_key.as_deref(), Some("sk-from-data"));
        assert_eq!(custom_draft.models, vec!["m1", "m2"]);

        assert_eq!(
            parse_deep_link("kettu://provider/import?baseUrl=javascript:alert(1)#key=sk-bad"),
            ParsedDeepLink::InvalidProviderImport(ProviderImportError::InvalidEndpoint)
        );
        assert_eq!(
            parse_deep_link("kettu://provider/import?name=NoTarget"),
            ParsedDeepLink::InvalidProviderImport(ProviderImportError::MissingTarget)
        );
    }

    #[test]
    fn redacts_deep_link_secrets_and_resolves_registered_projects_read_only() {
        assert_eq!(
            redact_kettu_deep_link("kettu://provider/import?preset=deepseek#key=sk-secret-123"),
            "kettu://provider/import"
        );
        assert_eq!(
            redact_kettu_deep_link("kettu://session/host_xyz/sess_9?host=ignored"),
            "kettu://session/[host]/sess_9"
        );

        let folders_a = vec![r"E:\code\Kettu\packages\app".to_owned()];
        let projects = vec![
            RegisteredProjectRef {
                path: r"E:\code\Kettu",
                name: "Kettu",
                folders: &folders_a,
            },
            RegisteredProjectRef {
                path: "/srv/other",
                name: "Other",
                folders: &[],
            },
        ];
        assert_eq!(
            resolve_registered_project_target(&projects, Some("e:/code/kettu/"), None),
            ProjectResolution::Matched(r"E:\code\Kettu")
        );
        assert_eq!(
            resolve_registered_project_target(
                &projects,
                Some(r"E:\code\Kettu\packages\app\"),
                None
            ),
            ProjectResolution::Matched(r"E:\code\Kettu")
        );
        assert_eq!(
            resolve_registered_project_target(&projects, None, Some("kettu")),
            ProjectResolution::Matched(r"E:\code\Kettu")
        );
        assert_eq!(
            resolve_registered_project_target(&projects, Some("/unregistered/dir"), None),
            ProjectResolution::NotFound
        );
    }
}
