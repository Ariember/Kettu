//! Official Ed25519 manifest verification, canonical JSON serialization, dual-route URL
//! resolution, and compatibility validation matching `src/host-services/native-plugins/manifest.ts`,
//! `src/host-services/update-sources.ts`, and `native/desktop/preview/live-native.ts`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use reqwest::Url;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Map, Value};
use subtle::ConstantTimeEq;

use super::parse::{ComponentFailureReason, DownloadRoute};

pub const REMOTE_DESKTOP_PLUGIN_ID: &str = "sh.kettu.remote-desktop";
pub const REMOTE_DESKTOP_IPC_PROTOCOL_VERSION: u32 = 4;

pub(super) const DOWNLOADS_URL: &str = "https://download.kettu.sh";
pub(super) const PLUGINS_GITHUB_RELEASES_URL: &str = "https://github.com/KettuAI/plugins/releases";
pub(super) const RELEASES_URL: &str = "https://github.com/Ariember/Oinas/releases";
pub(super) const NATIVE_PLUGINS_MANIFEST_FILE: &str = "native-plugins-manifest.json";

const MANIFEST_SIGNING_DOMAIN: &str = "kettu-native-plugins-manifest-v1\n";
const CHANNEL_MANIFEST_SIGNING_DOMAIN: &str = "kettu-native-plugin-channel-v1\n";

pub(super) const MAX_NATIVE_BINARY_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const MAX_MANIFEST_BYTES: u64 = 512 * 1024;
const MAX_MANIFEST_PLUGINS: usize = 64;
const MAX_URL_LEN: usize = 2048;

pub(super) const PLACEHOLDER_SHA256: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Official Ed25519 release public keys (raw 32-byte base64), synced with
/// `src/host-services/update-keys.json`.
pub(super) const RELEASE_KEYS: &[&str] = &[
    "mbjyfCLJHNberjr8TWr/k/YbSXQTTchNtEYaGqfS21I=",
    "KQ/ndn+tsvHi6WILWZFVuhMpM96vLjLXmvXmV1ehydc=",
];

pub(super) const OFFICIAL_REMOTE_DESKTOP_PERMISSIONS: &[&str] =
    &["remote.hosts", "remote.stream", "desktop.control"];

const VALID_PLATFORMS: &[&str] = &["darwin", "win32", "linux"];
const VALID_ARCHES: &[&str] = &["arm64", "x64"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DownloadUrls {
    pub(super) mirror: Option<String>,
    pub(super) github: Option<String>,
    pub(super) direct: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ManifestEntry {
    pub(super) id: String,
    pub(super) version: String,
    pub(super) official: bool,
    pub(super) headless: Option<bool>,
    pub(super) permissions: Vec<String>,
    pub(super) platforms: Vec<String>,
    pub(super) arches: Option<Vec<String>>,
    pub(super) binary_name: String,
    pub(super) size_bytes: u64,
    pub(super) sha256: String,
    pub(super) urls: DownloadUrls,
    pub(super) min_protocol_version: u32,
    pub(super) max_protocol_version: u32,
    pub(super) min_kettu_version: Option<String>,
    pub(super) signature: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SignedReleaseManifest {
    pub(super) plugins: Vec<ManifestEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SignedChannelManifest {
    pub(super) releases: Vec<ManifestEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ManifestVerifyError {
    Untrusted,
    Invalid,
    VersionMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceKind {
    Mirror,
    Github,
    Direct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CandidateUrl {
    pub(super) url: String,
}

/// Validates a reverse-domain native plugin ID with no path traversal.
pub(super) fn is_native_plugin_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 3 || bytes.len() > 128 {
        return false;
    }
    if value.contains("..") || value.contains('/') || value.contains('\\') {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes.iter().all(|&b| is_alnum(b) || b == b'.' || b == b'-')
}

/// Validates a version segment used in `<baseDir>/<pluginId>/<version>`.
pub(super) fn is_safe_version_segment(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || value.contains("..") {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

/// Validates an executable filename with no separators, spaces, or control chars.
pub(super) fn is_safe_native_binary_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 || name == "." || name == ".." {
        return false;
    }
    !name.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    })
}

/// Checks whether `value` is a lowercase 64-character hexadecimal SHA-256 string.
pub(super) fn is_sha256_hex_lower(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Constant-time comparison of two lowercase 64-char SHA-256 hex strings.
pub(super) fn sha256_equals(actual: &str, expected: &str) -> bool {
    let actual_lower = actual.to_ascii_lowercase();
    let expected_lower = expected.to_ascii_lowercase();
    if !is_sha256_hex_lower(&actual_lower) || !is_sha256_hex_lower(&expected_lower) {
        return false;
    }
    bool::from(actual_lower.as_bytes().ct_eq(expected_lower.as_bytes()))
}

/// Validates that `value` is an HTTPS URL without credentials, whitespace, backslashes, or controls.
pub(super) fn is_safe_https_url(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_URL_LEN {
        return false;
    }
    if value
        .chars()
        .any(|c| c.is_whitespace() || c == '\\' || c.is_control())
    {
        return false;
    }
    let Ok(parsed) = Url::parse(value) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

/// Decodes a 64-byte Ed25519 signature from standard base64 or base64url.
pub(super) fn decode_ed25519_signature(encoded: &str) -> Option<[u8; 64]> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    let decoded = if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        STANDARD.decode(trimmed).ok()?
    } else if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        URL_SAFE_NO_PAD
            .decode(trimmed)
            .or_else(|_| URL_SAFE.decode(trimmed))
            .ok()?
    } else {
        return None;
    };
    decoded.try_into().ok()
}

/// Verifies an Ed25519 signature against any of the trusted raw 32-byte base64 public keys.
pub(super) fn verify_signature(message: &[u8], signature: &[u8; 64], keys: &[String]) -> bool {
    for raw_key in keys {
        let Ok(key_bytes) = STANDARD.decode(raw_key.trim()) else {
            continue;
        };
        if key_bytes.len() != 32 {
            continue;
        }
        let key = UnparsedPublicKey::new(&ED25519, &key_bytes);
        if key.verify(message, signature).is_ok() {
            return true;
        }
    }
    false
}

/// Verifies an entry-level Ed25519 binary signature (`<binaryName>\n` + raw binary bytes).
pub(super) fn verify_entry_binary_signature(
    binary_name: &str,
    bytes: &[u8],
    signature: &str,
    keys: &[String],
) -> bool {
    let Some(sig) = decode_ed25519_signature(signature) else {
        return false;
    };
    let mut message = Vec::with_capacity(binary_name.len() + 1 + bytes.len());
    message.extend_from_slice(binary_name.as_bytes());
    message.push(b'\n');
    message.extend_from_slice(bytes);
    verify_signature(&message, &sig, keys)
}

/// Produces canonical JSON matching JS `canonicalJson` (UTF-16 code unit key order, no spaces).
pub(super) fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_json(value, &mut out);
    out
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            if let Ok(serialized) = serde_json::to_string(value) {
                out.push_str(&serialized);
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
                if let Ok(serialized_key) = serde_json::to_string(key) {
                    out.push_str(&serialized_key);
                }
                out.push(':');
                write_canonical_json(val, out);
            }
            out.push('}');
        }
    }
}

pub(super) fn release_manifest_signing_bytes(unsigned: &Value) -> Vec<u8> {
    let mut out = Vec::from(MANIFEST_SIGNING_DOMAIN.as_bytes());
    out.extend_from_slice(canonical_json(unsigned).as_bytes());
    out
}

pub(super) fn channel_manifest_signing_bytes(unsigned: &Value) -> Vec<u8> {
    let mut out = Vec::from(CHANNEL_MANIFEST_SIGNING_DOMAIN.as_bytes());
    out.extend_from_slice(canonical_json(unsigned).as_bytes());
    out
}

fn is_valid_locale_tag(lang: &str) -> bool {
    let mut parts = lang.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    if !(2..=3).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    parts.all(|seg| (2..=8).contains(&seg.len()) && seg.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn validate_locales(raw: Option<&Value>) -> bool {
    let Some(val) = raw else {
        return true;
    };
    let Some(map) = val.as_object() else {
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

fn parse_download_urls(raw: &Value) -> Option<DownloadUrls> {
    let obj = raw.as_object()?;
    let mut mirror = None;
    let mut github = None;
    let mut direct = None;
    for key in ["mirror", "github", "direct"] {
        let Some(val) = obj.get(key) else {
            continue;
        };
        let url = val.as_str()?;
        if !is_safe_https_url(url) {
            return None;
        }
        match key {
            "mirror" => mirror = Some(url.to_owned()),
            "github" => github = Some(url.to_owned()),
            "direct" => direct = Some(url.to_owned()),
            _ => {}
        }
    }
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
    if obj.get("runtimeTier")?.as_u64() != Some(3) {
        return None;
    }
    let category = obj.get("category")?.as_str()?;
    if category.trim().is_empty() {
        return None;
    }

    let platforms_arr = obj.get("platforms")?.as_array()?;
    if platforms_arr.is_empty() {
        return None;
    }
    let mut platforms = Vec::new();
    for item in platforms_arr {
        let p = item.as_str()?;
        if !VALID_PLATFORMS.contains(&p) {
            return None;
        }
        if !platforms.iter().any(|seen| seen == p) {
            platforms.push(p.to_owned());
        }
    }

    let arches = if let Some(val) = obj.get("arches") {
        let arr = val.as_array()?;
        if arr.is_empty() {
            return None;
        }
        let mut parsed = Vec::new();
        for item in arr {
            let a = item.as_str()?;
            if !VALID_ARCHES.contains(&a) {
                return None;
            }
            if !parsed.iter().any(|seen| seen == a) {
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
    if !is_sha256_hex_lower(sha256) {
        return None;
    }

    let urls = parse_download_urls(obj.get("urls")?)?;

    let min_proto = obj.get("minProtocolVersion")?.as_u64()?;
    let max_proto = obj.get("maxProtocolVersion")?.as_u64()?;
    if min_proto < 1 || max_proto < min_proto || max_proto > u32::MAX as u64 {
        return None;
    }

    let signature = if let Some(val) = obj.get("signature") {
        let sig = val.as_str()?;
        decode_ed25519_signature(sig)?;
        Some(sig.to_owned())
    } else {
        None
    };

    for opt_str in ["signingIdentity", "license"] {
        if let Some(val) = obj.get(opt_str)
            && !val.is_string()
        {
            return None;
        }
    }
    for opt_bool in ["notarized", "headless", "streamBus"] {
        if let Some(val) = obj.get(opt_bool)
            && !val.is_boolean()
        {
            return None;
        }
    }

    let min_kettu_version = if let Some(val) = obj.get("minKettuVersion") {
        let ver = val.as_str()?;
        if !is_safe_version_segment(ver) {
            return None;
        }
        Some(ver.to_owned())
    } else {
        None
    };

    let mut permissions = Vec::new();
    if let Some(val) = obj.get("permissions") {
        let arr = val.as_array()?;
        if arr.len() > 32 {
            return None;
        }
        for item in arr {
            let perm = item.as_str()?;
            if !OFFICIAL_REMOTE_DESKTOP_PERMISSIONS.contains(&perm) {
                return None;
            }
            if !permissions.iter().any(|seen| seen == perm) {
                permissions.push(perm.to_owned());
            }
        }
    }

    if !validate_locales(obj.get("locales")) {
        return None;
    }

    if let Some(val) = obj.get("releaseNotes") {
        let map = val.as_object()?;
        for note in map.values() {
            let text = note.as_str()?;
            if text.len() > 2000 {
                return None;
            }
        }
    }

    Some(ManifestEntry {
        id: id.to_owned(),
        version: version.to_owned(),
        official,
        headless: obj.get("headless").and_then(Value::as_bool),
        permissions,
        platforms,
        arches,
        binary_name: binary_name.to_owned(),
        size_bytes,
        sha256: sha256.to_owned(),
        urls,
        min_protocol_version: min_proto as u32,
        max_protocol_version: max_proto as u32,
        min_kettu_version,
        signature,
    })
}

pub(super) fn is_entry_compatible(
    entry: &ManifestEntry,
    platform: &str,
    arch: &str,
    headless_only: bool,
) -> bool {
    if headless_only && entry.headless != Some(true) {
        return false;
    }
    if !entry.platforms.iter().any(|p| p == platform) {
        return false;
    }
    if let Some(arches) = &entry.arches
        && !arches.is_empty()
        && !arches.iter().any(|a| a == arch)
    {
        return false;
    }
    true
}

fn entry_targets(entry: &ManifestEntry) -> Vec<String> {
    let default_arches: Vec<String> = VALID_ARCHES.iter().map(|s| (*s).to_owned()).collect();
    let arches = entry.arches.as_deref().unwrap_or(&default_arches);
    let mut out = Vec::new();
    for platform in &entry.platforms {
        for arch in arches {
            out.push(format!("{platform}-{arch}"));
        }
    }
    out
}

fn strip_signature(obj: &Map<String, Value>) -> Value {
    let mut unsigned = Map::new();
    for (k, v) in obj {
        if k != "signature" {
            unsigned.insert(k.clone(), v.clone());
        }
    }
    Value::Object(unsigned)
}

/// Verifies a release-scoped signed manifest (v1).
/// Signature verification runs on the raw unmodified JSON before entry normalization.
pub(super) fn verify_release_manifest(
    raw: &Value,
    keys: &[String],
    expected_kettu_version: Option<&str>,
) -> Result<SignedReleaseManifest, ManifestVerifyError> {
    let Some(obj) = raw.as_object() else {
        return Err(ManifestVerifyError::Invalid);
    };
    let Some(kettu_version) = obj.get("kettuVersion").and_then(Value::as_str) else {
        return Err(ManifestVerifyError::Invalid);
    };
    if !is_safe_version_segment(kettu_version) {
        return Err(ManifestVerifyError::Invalid);
    }
    let Some(released_at) = obj.get("releasedAt").and_then(Value::as_str) else {
        return Err(ManifestVerifyError::Invalid);
    };
    if released_at.trim().is_empty() {
        return Err(ManifestVerifyError::Invalid);
    }
    let Some(signature) = obj.get("signature").and_then(Value::as_str) else {
        return Err(ManifestVerifyError::Untrusted);
    };
    let Some(sig_bytes) = decode_ed25519_signature(signature) else {
        return Err(ManifestVerifyError::Untrusted);
    };
    let Some(raw_plugins) = obj.get("plugins").and_then(Value::as_array) else {
        return Err(ManifestVerifyError::Invalid);
    };
    if raw_plugins.len() > MAX_MANIFEST_PLUGINS {
        return Err(ManifestVerifyError::Invalid);
    }

    let unsigned = strip_signature(obj);
    let payload = release_manifest_signing_bytes(&unsigned);
    if !verify_signature(&payload, &sig_bytes, keys) {
        return Err(ManifestVerifyError::Untrusted);
    }

    let mut seen_targets: HashMap<String, (String, HashSet<String>)> = HashMap::new();
    let mut plugins = Vec::with_capacity(raw_plugins.len());
    for item in raw_plugins {
        let Some(parsed) = parse_manifest_entry(item) else {
            return Err(ManifestVerifyError::Invalid);
        };
        let targets = entry_targets(&parsed);
        if let Some((ver, seen)) = seen_targets.get_mut(&parsed.id) {
            if *ver != parsed.version || targets.iter().any(|t| seen.contains(t)) {
                return Err(ManifestVerifyError::Invalid);
            }
            seen.extend(targets);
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
        return Err(ManifestVerifyError::VersionMismatch);
    }

    Ok(SignedReleaseManifest { plugins })
}

/// Verifies an independent plugin channel manifest (schema v2).
/// Signature verification runs on the raw unmodified JSON before entry normalization.
pub(super) fn verify_channel_manifest(
    raw: &Value,
    keys: &[String],
    expected_plugin_id: Option<&str>,
) -> Result<SignedChannelManifest, ManifestVerifyError> {
    let Some(obj) = raw.as_object() else {
        return Err(ManifestVerifyError::Invalid);
    };
    if obj.get("schemaVersion").and_then(Value::as_u64) != Some(2) {
        return Err(ManifestVerifyError::Invalid);
    }
    let Some(plugin_id) = obj.get("pluginId").and_then(Value::as_str) else {
        return Err(ManifestVerifyError::Invalid);
    };
    if !is_native_plugin_id(plugin_id) {
        return Err(ManifestVerifyError::Invalid);
    }
    if let Some(expected) = expected_plugin_id
        && plugin_id != expected
    {
        return Err(ManifestVerifyError::Invalid);
    }
    let Some(released_at) = obj.get("releasedAt").and_then(Value::as_str) else {
        return Err(ManifestVerifyError::Invalid);
    };
    if released_at.trim().is_empty() {
        return Err(ManifestVerifyError::Invalid);
    }
    let Some(signature) = obj.get("signature").and_then(Value::as_str) else {
        return Err(ManifestVerifyError::Untrusted);
    };
    let Some(sig_bytes) = decode_ed25519_signature(signature) else {
        return Err(ManifestVerifyError::Untrusted);
    };
    let Some(raw_releases) = obj.get("releases").and_then(Value::as_array) else {
        return Err(ManifestVerifyError::Invalid);
    };
    if raw_releases.is_empty() || raw_releases.len() > MAX_MANIFEST_PLUGINS {
        return Err(ManifestVerifyError::Invalid);
    }

    let unsigned = strip_signature(obj);
    let payload = channel_manifest_signing_bytes(&unsigned);
    if !verify_signature(&payload, &sig_bytes, keys) {
        return Err(ManifestVerifyError::Untrusted);
    }

    let mut releases = Vec::with_capacity(raw_releases.len());
    for item in raw_releases {
        let Some(parsed) = parse_manifest_entry(item) else {
            return Err(ManifestVerifyError::Invalid);
        };
        if parsed.id != plugin_id {
            return Err(ManifestVerifyError::Invalid);
        }
        releases.push(parsed);
    }

    Ok(SignedChannelManifest { releases })
}

/// Compares two semver strings matching `compareNativePluginVersions` in `src/shared/native-plugins.ts`.
pub(super) fn compare_native_plugin_versions(a: &str, b: &str) -> Ordering {
    let parsed_a = parse_semver(a.trim());
    let parsed_b = parse_semver(b.trim());
    let (Some(sa), Some(sb)) = (parsed_a, parsed_b) else {
        return a.cmp(b);
    };
    for idx in 0..3 {
        let ord = sa.core[idx].cmp(&sb.core[idx]);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    match (sa.pre, sb.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(pa), Some(pb)) => {
            let ia: Vec<&str> = pa.split('.').collect();
            let ib: Vec<&str> = pb.split('.').collect();
            for i in 0..ia.len().max(ib.len()) {
                match (ia.get(i), ib.get(i)) {
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(x), Some(y)) if x == y => continue,
                    (Some(x), Some(y)) => {
                        let nx = x.bytes().all(|b| b.is_ascii_digit()) && !x.is_empty();
                        let ny = y.bytes().all(|b| b.is_ascii_digit()) && !y.is_empty();
                        if nx && ny {
                            if let (Ok(ax), Ok(ay)) = (x.parse::<u128>(), y.parse::<u128>()) {
                                return ax.cmp(&ay);
                            }
                        }
                        if nx != ny {
                            return if nx {
                                Ordering::Less
                            } else {
                                Ordering::Greater
                            };
                        }
                        return x.cmp(y);
                    }
                    (None, None) => break,
                }
            }
            Ordering::Equal
        }
    }
}

struct ParsedSemver<'a> {
    core: [u64; 3],
    pre: Option<&'a str>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemver<'_>> {
    let (core_str, pre) = match raw.split_once('-') {
        Some((c, p)) => {
            if p.is_empty()
                || p.len() > 64
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            {
                return None;
            }
            (c, Some(p))
        }
        None => (raw, None),
    };
    let mut parts = core_str.split('.');
    let major = parse_semver_num(parts.next()?)?;
    let minor = parse_semver_num(parts.next()?)?;
    let patch = parse_semver_num(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(ParsedSemver {
        core: [major, minor, patch],
        pre,
    })
}

fn parse_semver_num(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse().ok()
}

/// Selects the highest-version compatible release from a verified channel manifest.
pub(super) fn select_compatible_channel_release(
    manifest: &SignedChannelManifest,
    platform: &str,
    arch: &str,
    host_protocol_version: Option<u32>,
    app_version: &str,
) -> Option<ManifestEntry> {
    let mut compatible: Vec<ManifestEntry> = manifest
        .releases
        .iter()
        .filter(|entry| {
            if !is_entry_compatible(entry, platform, arch, false) {
                return false;
            }
            if let Some(proto) = host_protocol_version
                && (proto < entry.min_protocol_version || proto > entry.max_protocol_version)
            {
                return false;
            }
            if let Some(min_kettu) = &entry.min_kettu_version
                && !app_version.is_empty()
                && app_version != "0.0.0"
                && compare_native_plugin_versions(app_version, min_kettu) == Ordering::Less
            {
                return false;
            }
            true
        })
        .cloned()
        .collect();
    compatible.sort_by(|a, b| compare_native_plugin_versions(&b.version, &a.version));
    compatible.into_iter().next()
}

/// Validates compatibility of a verified Remote Desktop entry against the running host.
pub(super) fn validate_verified_remote_desktop_entry(
    entry: &ManifestEntry,
    installed_version: &str,
    app_version: &str,
    expected_binary_name: &str,
    host_protocol_version: Option<u32>,
) -> Result<ManifestEntry, ComponentFailureReason> {
    if entry.id != REMOTE_DESKTOP_PLUGIN_ID {
        return Err(ComponentFailureReason::SignatureInvalid);
    }
    if !entry.official || entry.sha256.eq_ignore_ascii_case(PLACEHOLDER_SHA256) {
        return Err(ComponentFailureReason::SignatureInvalid);
    }
    if entry.version != installed_version {
        return Err(ComponentFailureReason::VersionMismatch);
    }
    if entry.binary_name != expected_binary_name {
        return Err(ComponentFailureReason::VerificationFailed);
    }
    if let Some(proto) = host_protocol_version
        && (proto < entry.min_protocol_version || proto > entry.max_protocol_version)
    {
        return Err(ComponentFailureReason::VersionMismatch);
    }
    if let Some(min_kettu) = &entry.min_kettu_version
        && !app_version.is_empty()
        && app_version != "0.0.0"
        && compare_native_plugin_versions(app_version, min_kettu) == Ordering::Less
    {
        return Err(ComponentFailureReason::VersionMismatch);
    }
    Ok(entry.clone())
}

/// Re-verifies a cached `.signed-manifest.json` (either schema v2 channel manifest or v1
/// release manifest) and matches `installed_version` for `sh.kettu.remote-desktop`.
pub(super) fn match_cached_signed_manifest(
    raw: &Value,
    installed_version: &str,
    keys: &[String],
    app_version: &str,
    platform: &str,
    arch: &str,
    expected_binary_name: &str,
    host_protocol_version: Option<u32>,
) -> Result<ManifestEntry, ComponentFailureReason> {
    let Some(obj) = raw.as_object() else {
        return Err(ComponentFailureReason::SignatureInvalid);
    };

    if obj.get("schemaVersion").and_then(Value::as_u64) == Some(2) {
        let verified =
            verify_channel_manifest(raw, keys, Some(REMOTE_DESKTOP_PLUGIN_ID)).map_err(|err| {
                match err {
                    ManifestVerifyError::Untrusted => ComponentFailureReason::SignatureInvalid,
                    ManifestVerifyError::Invalid | ManifestVerifyError::VersionMismatch => {
                        ComponentFailureReason::VerificationFailed
                    }
                }
            })?;
        let exact = verified
            .releases
            .iter()
            .find(|entry| {
                entry.id == REMOTE_DESKTOP_PLUGIN_ID
                    && is_entry_compatible(entry, platform, arch, false)
                    && entry.version == installed_version
            })
            .ok_or(ComponentFailureReason::VersionMismatch)?;
        return validate_verified_remote_desktop_entry(
            exact,
            installed_version,
            app_version,
            expected_binary_name,
            host_protocol_version,
        );
    }

    if obj.contains_key("kettuVersion") || obj.contains_key("plugins") {
        let verified =
            verify_release_manifest(raw, keys, Some(app_version)).map_err(|err| match err {
                ManifestVerifyError::Untrusted => ComponentFailureReason::SignatureInvalid,
                ManifestVerifyError::VersionMismatch => ComponentFailureReason::VersionMismatch,
                ManifestVerifyError::Invalid => ComponentFailureReason::VerificationFailed,
            })?;
        let matching = verified
            .plugins
            .iter()
            .find(|entry| {
                entry.id == REMOTE_DESKTOP_PLUGIN_ID
                    && is_entry_compatible(entry, platform, arch, false)
            })
            .ok_or(ComponentFailureReason::VersionMismatch)?;
        return validate_verified_remote_desktop_entry(
            matching,
            installed_version,
            app_version,
            expected_binary_name,
            host_protocol_version,
        );
    }

    Err(ComponentFailureReason::SignatureInvalid)
}

pub(super) fn plugin_channel_latest_tag(plugin_id: &str) -> String {
    let stripped = plugin_id.strip_prefix("sh.kettu.").unwrap_or(plugin_id);
    let slug: String = stripped
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("{slug}-latest")
}

/// Resolves channel manifest candidate URLs in preference order (mirror then GitHub, or GitHub-only).
pub(super) fn resolve_channel_manifest_urls(
    plugin_id: &str,
    route: &DownloadRoute,
) -> Vec<CandidateUrl> {
    let tag = plugin_channel_latest_tag(plugin_id);
    let github = CandidateUrl {
        url: format!("{PLUGINS_GITHUB_RELEASES_URL}/download/{tag}/manifest.json"),
    };
    if route.github_only() {
        return vec![github];
    }
    let mirror = CandidateUrl {
        url: format!("{DOWNLOADS_URL}/native-plugins/{plugin_id}/latest/manifest.json"),
    };
    vec![mirror, github]
}

/// Resolves release-scoped manifest candidate URLs in preference order.
pub(super) fn resolve_release_manifest_urls(
    kettu_version: &str,
    route: &DownloadRoute,
) -> Vec<CandidateUrl> {
    let github = CandidateUrl {
        url: format!("{RELEASES_URL}/download/v{kettu_version}/{NATIVE_PLUGINS_MANIFEST_FILE}"),
    };
    if route.github_only() {
        return vec![github];
    }
    let mirror = CandidateUrl {
        url: format!("{DOWNLOADS_URL}/download/v{kettu_version}/{NATIVE_PLUGINS_MANIFEST_FILE}"),
    };
    vec![mirror, github]
}

/// Resolves binary download candidate URLs respecting `DownloadRoute` and HTTPS safety.
pub(super) fn resolve_binary_urls(urls: &DownloadUrls, route: &DownloadRoute) -> Vec<CandidateUrl> {
    let order: &[SourceKind] = if route.github_only() {
        &[SourceKind::Github, SourceKind::Direct]
    } else {
        &[SourceKind::Mirror, SourceKind::Github, SourceKind::Direct]
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for &kind in order {
        let candidate = match kind {
            SourceKind::Mirror => urls.mirror.as_deref(),
            SourceKind::Github => urls.github.as_deref(),
            SourceKind::Direct => urls.direct.as_deref(),
        };
        if let Some(url) = candidate
            && is_safe_https_url(url)
            && seen.insert(url.to_owned())
        {
            out.push(CandidateUrl {
                url: url.to_owned(),
            });
        }
    }
    out
}

pub(super) fn default_release_keys() -> Vec<String> {
    RELEASE_KEYS.iter().map(|k| (*k).to_owned()).collect()
}

pub(super) fn updater_user_agent(app_version: &str, platform: &str, arch: &str) -> String {
    format!("Oinas/{app_version} ({platform}; {arch})")
}
