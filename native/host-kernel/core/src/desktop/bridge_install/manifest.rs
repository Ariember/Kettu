//! Signed manifest parsing, Ed25519 verification, URL routing, and
//! compatibility checks for the official protocol bridge component.

use std::collections::{HashMap, HashSet};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL},
};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Map, Value};
use subtle::ConstantTimeEq;

use super::{
    BridgeReason, DOWNLOADS_URL, DownloadRoute, GITHUB_RELEASES_URL, MAX_NATIVE_BINARY_BYTES,
    NATIVE_PLUGINS_MANIFEST_FILE, PLACEHOLDER_SHA256, PROTOCOL_BRIDGE_PLUGIN_ID,
    PROTOCOL_BRIDGE_PROTOCOL_VERSION,
};

pub(super) const MANIFEST_SIGNING_DOMAIN: &str = "kettu-native-plugins-manifest-v1\n";
pub(super) const CHANNEL_MANIFEST_SIGNING_DOMAIN: &str = "kettu-native-plugin-channel-v1\n";
pub(super) const MAX_MANIFEST_PLUGINS: usize = 64;
const MAX_URL_LEN: usize = 2048;

const VALID_PLATFORMS: &[&str] = &["darwin", "win32", "linux"];
const VALID_ARCHES: &[&str] = &["arm64", "x64"];
const VALID_PERMISSIONS: &[&str] = &["remote.hosts", "remote.stream", "desktop.control"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadUrls {
    pub mirror: Option<String>,
    pub github: Option<String>,
    pub direct: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub official: bool,
    pub category: String,
    pub headless: Option<bool>,
    pub platforms: Vec<String>,
    pub arches: Option<Vec<String>>,
    pub binary_name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub urls: DownloadUrls,
    pub min_protocol_version: u64,
    pub max_protocol_version: u64,
    pub min_kettu_version: Option<String>,
    pub signature: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedReleaseManifest {
    pub kettu_version: String,
    pub released_at: String,
    pub plugins: Vec<ManifestEntry>,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedChannelManifest {
    pub plugin_id: String,
    pub released_at: String,
    pub releases: Vec<ManifestEntry>,
    pub signature: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestFailureKind {
    Untrusted,
    Invalid,
    VersionMismatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadSourceKind {
    Mirror,
    Github,
    Direct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateUrl {
    pub source: DownloadSourceKind,
    pub url: String,
}

pub fn is_native_plugin_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 3 || bytes.len() > 128 {
        return false;
    }
    if value.contains("..") || value.contains('/') || value.contains('\\') {
        return false;
    }
    let is_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let is_mid = |b: u8| is_edge(b) || b == b'.' || b == b'-';
    is_edge(bytes[0]) && is_edge(bytes[bytes.len() - 1]) && bytes.iter().all(|&b| is_mid(b))
}

pub fn is_safe_version_segment(version: &str) -> bool {
    let bytes = version.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || version.contains("..") {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

pub fn is_safe_native_binary_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 || name == "." || name == ".." {
        return false;
    }
    !name.chars().any(|c| {
        matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            || c.is_whitespace()
            || c.is_control()
    })
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn sha256_eq_ct(actual: &str, expected: &str) -> bool {
    if !is_sha256_hex(actual) || !is_sha256_hex(expected) {
        return false;
    }
    actual.as_bytes().ct_eq(expected.as_bytes()).into()
}

pub fn is_safe_https_url(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_URL_LEN {
        return false;
    }
    if value
        .chars()
        .any(|c| c.is_whitespace() || c == '\\' || c.is_control())
    {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(value) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

pub fn decode_ed25519_signature(encoded: &str) -> Option<[u8; 64]> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    let is_std = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
    let decoded = if is_std {
        B64_STD.decode(trimmed).ok()?
    } else if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        B64_URL.decode(trimmed).ok()?
    } else {
        return None;
    };
    decoded.try_into().ok()
}

pub fn verify_ed25519_signature(message: &[u8], signature: &[u8; 64], keys: &[String]) -> bool {
    keys.iter().any(|raw_key| {
        let Ok(key_bytes) = B64_STD.decode(raw_key.trim()) else {
            return false;
        };
        if key_bytes.len() != 32 {
            return false;
        }
        UnparsedPublicKey::new(&ED25519, &key_bytes)
            .verify(message, signature)
            .is_ok()
    })
}

pub fn update_file_message(binary_name: &str, bytes: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(binary_name.len() + 1 + bytes.len());
    msg.extend_from_slice(binary_name.as_bytes());
    msg.push(b'\n');
    msg.extend_from_slice(bytes);
    msg
}

pub fn verify_entry_binary_signature(
    binary_name: &str,
    bytes: &[u8],
    signature: &str,
    keys: &[String],
) -> bool {
    let Some(sig) = decode_ed25519_signature(signature) else {
        return false;
    };
    let msg = update_file_message(binary_name, bytes);
    verify_ed25519_signature(&msg, &sig, keys)
}

/// Deterministic canonical JSON matching TypeScript `canonicalJson`.
/// Object keys are sorted by UTF-16 code units (matching JS `<` ordering)
/// regardless of whether `serde_json/preserve_order` is enabled in the workspace.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_json(value, &mut out);
    out
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            if let Ok(s) = serde_json::to_string(value) {
                out.push_str(&s);
            }
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (idx, (key, val)) in entries.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                if let Ok(k) = serde_json::to_string(key) {
                    out.push_str(&k);
                }
                out.push(':');
                write_canonical_json(val, out);
            }
            out.push('}');
        }
    }
}

pub fn release_manifest_signing_bytes(unsigned: &Value) -> Vec<u8> {
    let canonical = canonical_json(unsigned);
    let mut buf = Vec::with_capacity(MANIFEST_SIGNING_DOMAIN.len() + canonical.len());
    buf.extend_from_slice(MANIFEST_SIGNING_DOMAIN.as_bytes());
    buf.extend_from_slice(canonical.as_bytes());
    buf
}

pub fn channel_manifest_signing_bytes(unsigned: &Value) -> Vec<u8> {
    let canonical = canonical_json(unsigned);
    let mut buf = Vec::with_capacity(CHANNEL_MANIFEST_SIGNING_DOMAIN.len() + canonical.len());
    buf.extend_from_slice(CHANNEL_MANIFEST_SIGNING_DOMAIN.as_bytes());
    buf.extend_from_slice(canonical.as_bytes());
    buf
}

fn is_valid_locale_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    if !(2..=3).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    parts.all(|seg| (2..=8).contains(&seg.len()) && seg.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn validate_locales(raw: &Value) -> bool {
    let Some(map) = raw.as_object() else {
        return false;
    };
    for (lang, item) in map {
        if !is_valid_locale_tag(lang) {
            return false;
        }
        let Some(obj) = item.as_object() else {
            return false;
        };
        if !obj.get("title").is_some_and(Value::is_string)
            || !obj.get("description").is_some_and(Value::is_string)
        {
            return false;
        }
        if let Some(summary) = obj.get("summary")
            && !summary.is_string()
        {
            return false;
        }
    }
    true
}

fn validate_release_notes(raw: &Value) -> bool {
    let Some(map) = raw.as_object() else {
        return false;
    };
    map.values()
        .all(|v| v.as_str().is_some_and(|s| s.encode_utf16().count() <= 2000))
}

fn parse_download_urls(raw: &Value) -> Option<DownloadUrls> {
    let obj = raw.as_object()?;
    let read_opt = |key: &str| -> Result<Option<String>, ()> {
        match obj.get(key) {
            None => Ok(None),
            Some(val) => {
                let s = val.as_str().ok_or(())?;
                if !is_safe_https_url(s) {
                    return Err(());
                }
                Ok(Some(s.to_owned()))
            }
        }
    };
    let mirror = read_opt("mirror").ok()?;
    let github = read_opt("github").ok()?;
    let direct = read_opt("direct").ok()?;
    if mirror.is_none() && github.is_none() && direct.is_none() {
        return None;
    }
    Some(DownloadUrls {
        mirror,
        github,
        direct,
    })
}

fn parse_manifest_entry(raw: &Value) -> Option<ManifestEntry> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_str()?;
    if !is_native_plugin_id(id) {
        return None;
    }
    let name = obj.get("name")?.as_str()?;
    if name.trim().is_empty() {
        return None;
    }
    let version = obj.get("version")?.as_str()?;
    if !is_safe_version_segment(version) {
        return None;
    }
    let publisher = obj.get("publisher")?.as_str()?;
    if publisher.trim().is_empty() {
        return None;
    }
    let official = obj.get("official")?.as_bool()?;
    if obj.get("runtimeTier")?.as_u64()? != 3 {
        return None;
    }
    let category = obj.get("category")?.as_str()?;
    if category.trim().is_empty() {
        return None;
    }

    let raw_platforms = obj.get("platforms")?.as_array()?;
    if raw_platforms.is_empty() {
        return None;
    }
    let mut platforms = Vec::with_capacity(raw_platforms.len());
    let mut seen_platforms = HashSet::new();
    for item in raw_platforms {
        let p = item.as_str()?;
        if !VALID_PLATFORMS.contains(&p) {
            return None;
        }
        if seen_platforms.insert(p) {
            platforms.push(p.to_owned());
        }
    }

    let arches = if let Some(raw_arches) = obj.get("arches") {
        let arr = raw_arches.as_array()?;
        if arr.is_empty() {
            return None;
        }
        let mut parsed = Vec::with_capacity(arr.len());
        let mut seen = HashSet::new();
        for item in arr {
            let a = item.as_str()?;
            if !VALID_ARCHES.contains(&a) {
                return None;
            }
            if seen.insert(a) {
                parsed.push(a.to_owned());
            }
        }
        Some(parsed)
    } else {
        None
    };

    let binary_name = obj.get("binaryName")?.as_str()?;
    if !is_safe_native_binary_name(binary_name) {
        return None;
    }
    let size_bytes = obj.get("sizeBytes")?.as_u64()?;
    if size_bytes == 0 || size_bytes > MAX_NATIVE_BINARY_BYTES {
        return None;
    }
    let sha256 = obj.get("sha256")?.as_str()?;
    if !is_sha256_hex(sha256) {
        return None;
    }
    let urls = parse_download_urls(obj.get("urls")?)?;
    let min_protocol_version = obj.get("minProtocolVersion")?.as_u64()?;
    let max_protocol_version = obj.get("maxProtocolVersion")?.as_u64()?;
    if min_protocol_version < 1 || max_protocol_version < min_protocol_version {
        return None;
    }

    let signature = if let Some(sig_val) = obj.get("signature") {
        let sig = sig_val.as_str()?;
        decode_ed25519_signature(sig)?;
        Some(sig.to_owned())
    } else {
        None
    };
    if let Some(v) = obj.get("signingIdentity")
        && !v.is_string()
    {
        return None;
    }
    if let Some(v) = obj.get("license")
        && !v.is_string()
    {
        return None;
    }
    if let Some(v) = obj.get("notarized")
        && !v.is_boolean()
    {
        return None;
    }
    let headless = match obj.get("headless") {
        None => None,
        Some(v) => Some(v.as_bool()?),
    };
    if let Some(v) = obj.get("streamBus")
        && !v.is_boolean()
    {
        return None;
    }
    let min_kettu_version = match obj.get("minKettuVersion") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_safe_version_segment(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    if let Some(raw_perms) = obj.get("permissions") {
        let arr = raw_perms.as_array()?;
        if arr.len() > 32
            || !arr.iter().all(|item| {
                item.as_str()
                    .is_some_and(|s| VALID_PERMISSIONS.contains(&s))
            })
        {
            return None;
        }
    }
    if let Some(raw_locales) = obj.get("locales")
        && !validate_locales(raw_locales)
    {
        return None;
    }
    if let Some(raw_notes) = obj.get("releaseNotes")
        && !validate_release_notes(raw_notes)
    {
        return None;
    }

    Some(ManifestEntry {
        id: id.to_owned(),
        name: name.to_owned(),
        version: version.to_owned(),
        publisher: publisher.to_owned(),
        official,
        category: category.to_owned(),
        headless,
        platforms,
        arches,
        binary_name: binary_name.to_owned(),
        size_bytes,
        sha256: sha256.to_owned(),
        urls,
        min_protocol_version,
        max_protocol_version,
        min_kettu_version,
        signature,
    })
}

fn entry_targets(entry: &ManifestEntry) -> Vec<String> {
    let default_arches = [String::from("arm64"), String::from("x64")];
    let arches: &[String] = entry.arches.as_deref().unwrap_or(&default_arches);
    let mut out = Vec::with_capacity(entry.platforms.len() * arches.len());
    for platform in &entry.platforms {
        for arch in arches {
            out.push(format!("{platform}-{arch}"));
        }
    }
    out
}

pub fn is_entry_compatible(entry: &ManifestEntry, platform: &str, arch: &str) -> bool {
    if !entry.platforms.iter().any(|p| p == platform) {
        return false;
    }
    if let Some(arches) = entry.arches.as_deref()
        && !arches.is_empty()
    {
        return arches.iter().any(|a| a == arch);
    }
    true
}

fn unsigned_copy(obj: &Map<String, Value>) -> Value {
    let mut copy = Map::with_capacity(obj.len().saturating_sub(1));
    for (k, v) in obj {
        if k != "signature" {
            copy.insert(k.clone(), v.clone());
        }
    }
    Value::Object(copy)
}

pub fn verify_release_manifest(
    raw: &Value,
    keys: &[String],
    expected_kettu_version: Option<&str>,
) -> Result<SignedReleaseManifest, ManifestFailureKind> {
    let obj = raw.as_object().ok_or(ManifestFailureKind::Invalid)?;
    let kettu_version = obj
        .get("kettuVersion")
        .and_then(Value::as_str)
        .filter(|v| is_safe_version_segment(v))
        .ok_or(ManifestFailureKind::Invalid)?;
    let released_at = obj
        .get("releasedAt")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or(ManifestFailureKind::Invalid)?;
    let raw_sig = obj
        .get("signature")
        .and_then(Value::as_str)
        .ok_or(ManifestFailureKind::Untrusted)?;
    let sig_bytes = decode_ed25519_signature(raw_sig).ok_or(ManifestFailureKind::Untrusted)?;
    let raw_plugins = obj
        .get("plugins")
        .and_then(Value::as_array)
        .filter(|arr| arr.len() <= MAX_MANIFEST_PLUGINS)
        .ok_or(ManifestFailureKind::Invalid)?;

    // Verify signature on the raw unmodified object before field normalization.
    let signing_bytes = release_manifest_signing_bytes(&unsigned_copy(obj));
    if !verify_ed25519_signature(&signing_bytes, &sig_bytes, keys) {
        return Err(ManifestFailureKind::Untrusted);
    }

    let mut seen_targets: HashMap<String, (String, HashSet<String>)> = HashMap::new();
    let mut plugins = Vec::with_capacity(raw_plugins.len());
    for item in raw_plugins {
        let parsed = parse_manifest_entry(item).ok_or(ManifestFailureKind::Invalid)?;
        let targets = entry_targets(&parsed);
        if let Some((seen_version, seen_set)) = seen_targets.get_mut(&parsed.id) {
            if seen_version != &parsed.version || targets.iter().any(|t| seen_set.contains(t)) {
                return Err(ManifestFailureKind::Invalid);
            }
            for target in targets {
                seen_set.insert(target);
            }
        } else {
            seen_targets.insert(
                parsed.id.clone(),
                (parsed.version.clone(), targets.into_iter().collect()),
            );
        }
        plugins.push(parsed);
    }

    if let Some(expected) = expected_kettu_version
        && kettu_version != expected
    {
        return Err(ManifestFailureKind::VersionMismatch);
    }

    Ok(SignedReleaseManifest {
        kettu_version: kettu_version.to_owned(),
        released_at: released_at.to_owned(),
        plugins,
        signature: raw_sig.to_owned(),
    })
}

pub fn verify_channel_manifest(
    raw: &Value,
    keys: &[String],
    expected_plugin_id: Option<&str>,
) -> Result<SignedChannelManifest, ManifestFailureKind> {
    let obj = raw.as_object().ok_or(ManifestFailureKind::Invalid)?;
    if obj.get("schemaVersion").and_then(Value::as_u64) != Some(2) {
        return Err(ManifestFailureKind::Invalid);
    }
    let plugin_id = obj
        .get("pluginId")
        .and_then(Value::as_str)
        .filter(|id| is_native_plugin_id(id))
        .ok_or(ManifestFailureKind::Invalid)?;
    if let Some(expected) = expected_plugin_id
        && plugin_id != expected
    {
        return Err(ManifestFailureKind::Invalid);
    }
    let released_at = obj
        .get("releasedAt")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or(ManifestFailureKind::Invalid)?;
    let raw_sig = obj
        .get("signature")
        .and_then(Value::as_str)
        .ok_or(ManifestFailureKind::Untrusted)?;
    let sig_bytes = decode_ed25519_signature(raw_sig).ok_or(ManifestFailureKind::Untrusted)?;
    let raw_releases = obj
        .get("releases")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty() && arr.len() <= MAX_MANIFEST_PLUGINS)
        .ok_or(ManifestFailureKind::Invalid)?;

    let signing_bytes = channel_manifest_signing_bytes(&unsigned_copy(obj));
    if !verify_ed25519_signature(&signing_bytes, &sig_bytes, keys) {
        return Err(ManifestFailureKind::Untrusted);
    }

    let mut releases = Vec::with_capacity(raw_releases.len());
    for item in raw_releases {
        let parsed = parse_manifest_entry(item).ok_or(ManifestFailureKind::Invalid)?;
        if parsed.id != plugin_id {
            return Err(ManifestFailureKind::Invalid);
        }
        releases.push(parsed);
    }

    Ok(SignedChannelManifest {
        plugin_id: plugin_id.to_owned(),
        released_at: released_at.to_owned(),
        releases,
        signature: raw_sig.to_owned(),
    })
}

pub fn validate_bridge_entry_compatibility(
    entry: &ManifestEntry,
    installed_version: &str,
    expected_binary_name: &str,
    pinned_bridge_version: &str,
) -> Result<(), BridgeReason> {
    if entry.id != PROTOCOL_BRIDGE_PLUGIN_ID {
        return Err(BridgeReason::SignatureInvalid);
    }
    if !entry.official || entry.sha256.eq_ignore_ascii_case(PLACEHOLDER_SHA256) {
        return Err(BridgeReason::SignatureInvalid);
    }
    if entry.version != installed_version || entry.version != pinned_bridge_version {
        return Err(BridgeReason::VersionMismatch);
    }
    if entry.binary_name != expected_binary_name {
        return Err(BridgeReason::VerificationFailed);
    }
    if PROTOCOL_BRIDGE_PROTOCOL_VERSION < entry.min_protocol_version
        || PROTOCOL_BRIDGE_PROTOCOL_VERSION > entry.max_protocol_version
    {
        return Err(BridgeReason::VersionMismatch);
    }
    Ok(())
}

pub fn match_cached_signed_manifest(
    raw: &Value,
    installed_version: &str,
    keys: &[String],
    platform: &str,
    arch: &str,
    expected_binary_name: &str,
    pinned_bridge_version: &str,
) -> Result<ManifestEntry, BridgeReason> {
    let obj = raw.as_object().ok_or(BridgeReason::SignatureInvalid)?;
    if obj.get("schemaVersion").and_then(Value::as_u64) == Some(2) {
        let verified = verify_channel_manifest(raw, keys, Some(PROTOCOL_BRIDGE_PLUGIN_ID))
            .map_err(|kind| match kind {
                ManifestFailureKind::Untrusted => BridgeReason::SignatureInvalid,
                ManifestFailureKind::Invalid | ManifestFailureKind::VersionMismatch => {
                    BridgeReason::VerificationFailed
                }
            })?;
        let exact = verified
            .releases
            .into_iter()
            .find(|entry| {
                entry.id == PROTOCOL_BRIDGE_PLUGIN_ID
                    && is_entry_compatible(entry, platform, arch)
                    && entry.version == installed_version
            })
            .ok_or(BridgeReason::VersionMismatch)?;
        validate_bridge_entry_compatibility(
            &exact,
            installed_version,
            expected_binary_name,
            pinned_bridge_version,
        )?;
        return Ok(exact);
    }

    if obj.contains_key("kettuVersion") || obj.contains_key("plugins") {
        // Protocol bridge may reuse a cached official release manifest from an
        // earlier Oinas build when the pinned bridge version did not change.
        let verified = verify_release_manifest(raw, keys, None).map_err(|kind| match kind {
            ManifestFailureKind::Untrusted => BridgeReason::SignatureInvalid,
            ManifestFailureKind::VersionMismatch => BridgeReason::VersionMismatch,
            ManifestFailureKind::Invalid => BridgeReason::VerificationFailed,
        })?;
        let matching = verified
            .plugins
            .into_iter()
            .find(|entry| {
                entry.id == PROTOCOL_BRIDGE_PLUGIN_ID && is_entry_compatible(entry, platform, arch)
            })
            .ok_or(BridgeReason::VersionMismatch)?;
        validate_bridge_entry_compatibility(
            &matching,
            installed_version,
            expected_binary_name,
            pinned_bridge_version,
        )?;
        return Ok(matching);
    }

    Err(BridgeReason::SignatureInvalid)
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unreserved {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

pub fn release_file_url(base_url: &str, app_version: &str, file_name: &str) -> String {
    let base = base_url.trim_end_matches('/');
    format!(
        "{base}/download/v{}/{}",
        encode_uri_component(app_version),
        encode_uri_component(file_name)
    )
}

pub fn resolve_manifest_urls(app_version: &str, route: &DownloadRoute) -> Vec<CandidateUrl> {
    let github_only = route.download_source == "github" || !route.cloud_enabled;
    let github_url = release_file_url(
        GITHUB_RELEASES_URL,
        app_version,
        NATIVE_PLUGINS_MANIFEST_FILE,
    );
    if github_only {
        return vec![CandidateUrl {
            source: DownloadSourceKind::Github,
            url: github_url,
        }];
    }
    let mirror_url = release_file_url(DOWNLOADS_URL, app_version, NATIVE_PLUGINS_MANIFEST_FILE);
    if mirror_url == github_url {
        vec![CandidateUrl {
            source: DownloadSourceKind::Github,
            url: github_url,
        }]
    } else {
        vec![
            CandidateUrl {
                source: DownloadSourceKind::Mirror,
                url: mirror_url,
            },
            CandidateUrl {
                source: DownloadSourceKind::Github,
                url: github_url,
            },
        ]
    }
}

pub fn resolve_binary_urls(entry: &ManifestEntry, route: &DownloadRoute) -> Vec<CandidateUrl> {
    let github_only = route.download_source == "github" || !route.cloud_enabled;
    let order: &[DownloadSourceKind] = if github_only {
        &[DownloadSourceKind::Github, DownloadSourceKind::Direct]
    } else {
        &[
            DownloadSourceKind::Mirror,
            DownloadSourceKind::Github,
            DownloadSourceKind::Direct,
        ]
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for kind in order {
        let maybe_url = match kind {
            DownloadSourceKind::Mirror => entry.urls.mirror.as_deref(),
            DownloadSourceKind::Github => entry.urls.github.as_deref(),
            DownloadSourceKind::Direct => entry.urls.direct.as_deref(),
        };
        if let Some(url) = maybe_url
            && is_safe_https_url(url)
            && seen.insert(url.to_owned())
        {
            out.push(CandidateUrl {
                source: kind.clone(),
                url: url.to_owned(),
            });
        }
    }
    out
}

pub fn updater_user_agent(app_version: &str, platform: &str, arch: &str) -> String {
    format!("Oinas/{app_version} ({platform}; {arch})")
}
