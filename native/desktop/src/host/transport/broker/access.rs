//! Native broker access service (`service: "access"`).
//! Ports `native/desktop/preview/live-access.ts` with real disk-backed device grant
//! inspection/forgetting, session-scoped device revocation, and managed SSH lease and
//! loopback port-forward inspection, revocation, and stopping.
//! Enforces strict visible-session scoping, whitelist field projection, single-target
//! validation, revision conflict checks, and zero secret exposure.

use super::*;
use serde_json::Map;
use std::collections::HashSet;

mod store;
pub(super) use store::{read_device_leases, write_device_leases};
#[cfg(test)]
mod tests;

const MAX_SAFE: u64 = (1 << 53) - 1;
const MAX_DEVICE_ID_CHARS: usize = 256;
const MAX_DEVICE_LABEL_CHARS: usize = 120;
const MAX_OBJECT_ID_CHARS: usize = 128;
const MAX_LABEL_CHARS: usize = 80;
const MAX_ALIAS_CHARS: usize = 64;
const MAX_SESSION_TITLE_CHARS: usize = 100;
pub(super) const MAX_DEVICES: usize = 500;
const MAX_LEASES: usize = 200;
const MAX_FORWARDS: usize = 100;
const MAX_VISIBLE_ALIASES: usize = 32;

const LIST_KEYS: &[&str] = &["action"];
const FORGET_DEVICE_KEYS: &[&str] = &["action", "deviceId", "expectedRevision"];
const REVOKE_DEVICE_KEYS: &[&str] = &["action", "deviceId", "expectedRevision"];
const REVOKE_LEASE_KEYS: &[&str] = &["action", "leaseId", "expectedRevision"];
const STOP_FORWARD_KEYS: &[&str] = &["action", "forwardId", "expectedRevision"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireAllowedDevice {
    id: String,
    platform: &'static str,
    label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireSshLease {
    id: String,
    agent_name: String,
    server_aliases: Vec<String>,
    server_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    group_label: Option<String>,
    tier: &'static str,
    level: &'static str,
    created_at: u64,
    expires_at: Option<u64>,
    is_current_session: bool,
    session_title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireSshForward {
    id: String,
    server_alias: String,
    remote_host: &'static str,
    remote_port: u16,
    local_host: &'static str,
    local_port: u16,
    created_at: u64,
    is_current_session: bool,
    session_title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum WireSection<T> {
    Ok { items: Vec<T> },
    Unavailable { error: &'static str },
    Error { error: &'static str },
}

impl<T> WireSection<T> {
    fn error_code(&self) -> Option<&'static str> {
        match self {
            Self::Ok { .. } => None,
            Self::Unavailable { error } | Self::Error { error } => Some(*error),
        }
    }

    fn is_error(&self) -> bool {
        matches!(self, Self::Error { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotBody {
    active_session_bound: bool,
    active_session_title: Option<String>,
    remote_pairing_supported: bool,
    devices: WireSection<WireAllowedDevice>,
    leases: WireSection<WireSshLease>,
    forwards: WireSection<WireSshForward>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireAccessSnapshot {
    revision: u64,
    #[serde(flatten)]
    body: SnapshotBody,
}

struct StoredSshLease {
    id: String,
    session_id: String,
    agent_name: String,
    server_ids: Vec<String>,
    server_aliases: Vec<String>,
    group_label: Option<String>,
    tier: String,
    level: String,
    created_at: i64,
    expires_at: Option<i64>,
    on_revoke: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct StoredSshForward {
    id: String,
    session_id: String,
    server_alias: String,
    remote_host: String,
    remote_port: u16,
    local_host: String,
    local_port: u16,
    created_at: i64,
    on_stop: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Default)]
pub(super) struct State {
    closed: bool,
    revision: u64,
    #[cfg(test)]
    last_row_id: Option<usize>,
    last_body: Option<SnapshotBody>,
    cached_devices: Option<WireSection<WireAllowedDevice>>,
    cached_leases: Option<WireSection<WireSshLease>>,
    cached_forwards: Option<WireSection<WireSshForward>>,
    leases: Vec<StoredSshLease>,
    forwards: Vec<StoredSshForward>,
    revoked_device_grants: HashSet<(String, String)>,
}

enum ParsedRequest {
    List,
    Refresh,
    ForgetDevice {
        device_id: String,
        expected_revision: Option<u64>,
    },
    RevokeDevice {
        device_id: String,
        expected_revision: Option<u64>,
    },
    RevokeLease {
        lease_id: String,
        expected_revision: Option<u64>,
    },
    StopForward {
        forward_id: String,
        expected_revision: Option<u64>,
    },
}

fn safe_error_code(code: &'static str) -> &'static str {
    match code {
        "invalid_request"
        | "invalid_session_id"
        | "unexpected_field"
        | "session_not_started"
        | "session_busy"
        | "session_closed"
        | "agent_unavailable"
        | "auth_required"
        | "operation_restricted"
        | "not_found"
        | "conflict"
        | "unsupported_op"
        | "request_failed" => code,
        _ => "request_failed",
    }
}

fn classify_failure<T>(code: &'static str) -> WireSection<T> {
    let safe = safe_error_code(code);
    if matches!(
        safe,
        "operation_restricted" | "agent_unavailable" | "unsupported_op"
    ) {
        WireSection::Unavailable { error: safe }
    } else {
        WireSection::Error { error: safe }
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_with_trailing_word_boundary(haystack_lower: &str, needle: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    let nlen = needle.len();
    let mut start = 0;
    while let Some(pos) = haystack_lower[start..].find(needle) {
        let end = start + pos + nlen;
        if end == bytes.len() || !is_word_byte(bytes[end]) {
            return true;
        }
        start += pos + 1;
    }
    false
}

fn starts_with_uri_scheme(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let Some(first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    let Some(colon) = bytes.iter().position(|&b| b == b':') else {
        return false;
    };
    bytes[1..colon]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'+' | b'.' | b'-'))
        && bytes.get(colon + 1..colon + 3) == Some(b"//")
}

fn has_sensitive_marker(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    contains_with_trailing_word_boundary(&lower, "-----begin")
        || contains_with_trailing_word_boundary(&lower, "ssh-rsa")
        || contains_with_trailing_word_boundary(&lower, "ssh-ed25519")
        || contains_with_trailing_word_boundary(&lower, "ssh-dss")
        || lower.contains("ecdsa-sha2-")
        || starts_with_uri_scheme(&lower)
}

fn truncate_utf16(value: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in value.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    value[..end].to_owned()
}

pub(super) fn parse_device_platform(value: &str) -> Option<(&'static str, &str)> {
    if value.is_empty() || value.len() > MAX_DEVICE_ID_CHARS {
        return None;
    }
    let (platform, rest) = if let Some(rest) = value.strip_prefix("ios-sim:") {
        ("ios-sim", rest)
    } else if let Some(rest) = value.strip_prefix("ios:") {
        ("ios", rest)
    } else if let Some(rest) = value.strip_prefix("android:") {
        ("android", rest)
    } else if let Some(rest) = value.strip_prefix("avd:") {
        ("avd", rest)
    } else {
        return None;
    };
    if rest.is_empty()
        || !rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-' | b'@'))
    {
        return None;
    }
    Some((platform, rest))
}

fn is_valid_exact_object_id(raw: &str) -> bool {
    if raw.is_empty()
        || raw.encode_utf16().count() > MAX_OBJECT_ID_CHARS
        || raw.trim() != raw
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    if raw.contains('*') || raw.eq_ignore_ascii_case("all") {
        return false;
    }
    true
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> ResultOf<()> {
    if obj.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("unexpected_field");
    }
    Ok(())
}

fn parse_optional_revision(obj: &Map<String, Value>) -> ResultOf<Option<u64>> {
    let Some(val) = obj.get("expectedRevision") else {
        return Ok(None);
    };
    let n = val.as_u64().ok_or("invalid_request")?;
    if !(1..=MAX_SAFE).contains(&n) {
        return Err("invalid_request");
    }
    Ok(Some(n))
}

fn parse_device_id_param(value: Option<&Value>) -> ResultOf<String> {
    let raw = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if parse_device_platform(raw).is_none() {
        return Err("invalid_request");
    }
    Ok(raw.to_owned())
}

fn parse_exact_object_id_param(value: Option<&Value>) -> ResultOf<String> {
    let raw = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_valid_exact_object_id(raw) {
        return Err("invalid_request");
    }
    Ok(raw.to_owned())
}

fn parse_request(id: usize, data: &Value) -> ResultOf<ParsedRequest> {
    if !u64::try_from(id).is_ok_and(|n| n <= MAX_SAFE) {
        return Err("invalid_session_id");
    }
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    match action {
        "list" => {
            check_allowed_keys(obj, LIST_KEYS)?;
            Ok(ParsedRequest::List)
        }
        "refresh" => {
            check_allowed_keys(obj, LIST_KEYS)?;
            Ok(ParsedRequest::Refresh)
        }
        "forgetDevice" => {
            check_allowed_keys(obj, FORGET_DEVICE_KEYS)?;
            let expected_revision = parse_optional_revision(obj)?;
            let device_id = parse_device_id_param(obj.get("deviceId"))?;
            Ok(ParsedRequest::ForgetDevice {
                device_id,
                expected_revision,
            })
        }
        "revokeDevice" => {
            check_allowed_keys(obj, REVOKE_DEVICE_KEYS)?;
            let expected_revision = parse_optional_revision(obj)?;
            let device_id = parse_device_id_param(obj.get("deviceId"))?;
            Ok(ParsedRequest::RevokeDevice {
                device_id,
                expected_revision,
            })
        }
        "revokeLease" => {
            check_allowed_keys(obj, REVOKE_LEASE_KEYS)?;
            let expected_revision = parse_optional_revision(obj)?;
            let lease_id = parse_exact_object_id_param(obj.get("leaseId"))?;
            Ok(ParsedRequest::RevokeLease {
                lease_id,
                expected_revision,
            })
        }
        "stopForward" => {
            check_allowed_keys(obj, STOP_FORWARD_KEYS)?;
            let expected_revision = parse_optional_revision(obj)?;
            let forward_id = parse_exact_object_id_param(obj.get("forwardId"))?;
            Ok(ParsedRequest::StopForward {
                forward_id,
                expected_revision,
            })
        }
        _ => Err("invalid_request"),
    }
}

fn parse_safe_timestamp(value: i64) -> ResultOf<u64> {
    let n = u64::try_from(value).map_err(|_| "request_failed")?;
    if n > MAX_SAFE {
        return Err("request_failed");
    }
    Ok(n)
}

fn parse_safe_port(port: u16) -> ResultOf<u16> {
    if port == 0 {
        return Err("request_failed");
    }
    Ok(port)
}

fn parse_safe_label(value: &str, max_chars: usize) -> ResultOf<String> {
    if value.chars().any(char::is_control) {
        return Err("request_failed");
    }
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() || has_sensitive_marker(&normalized) {
        return Err("request_failed");
    }
    Ok(truncate_utf16(&normalized, max_chars))
}

fn sanitize_session_title(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let replaced: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let cleaned = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return None;
    }
    Some(truncate_utf16(&cleaned, MAX_SESSION_TITLE_CHARS))
}

fn project_allowed_devices(raw_ids: &[String]) -> ResultOf<Vec<WireAllowedDevice>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw_ids {
        let (platform, rest) = parse_device_platform(item).ok_or("request_failed")?;
        if !seen.insert(item.as_str()) {
            continue;
        }
        let label = rest[..rest.len().min(MAX_DEVICE_LABEL_CHARS)].to_owned();
        out.push(WireAllowedDevice {
            id: item.clone(),
            platform,
            label,
        });
        if out.len() >= MAX_DEVICES {
            break;
        }
    }
    Ok(out)
}

fn project_leases(
    leases: &[StoredSshLease],
    resume: &Resume,
    titles: &HashMap<String, Option<String>>,
    active_session_id: Option<&str>,
    now: i64,
) -> ResultOf<Vec<WireSshLease>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in leases {
        if item.expires_at.is_some_and(|exp| exp <= now) {
            continue;
        }
        if !resume.has_session(&item.session_id) {
            continue;
        }
        if !is_valid_exact_object_id(&item.id) {
            return Err("request_failed");
        }
        if !seen.insert(item.id.as_str()) {
            continue;
        }
        let tier = match item.tier.as_str() {
            "standard" => "standard",
            "production" => "production",
            _ => return Err("request_failed"),
        };
        let level = match item.level.as_str() {
            "read" => "read",
            "exec" => "exec",
            _ => return Err("request_failed"),
        };
        let mut server_aliases = Vec::new();
        for alias in &item.server_aliases {
            server_aliases.push(parse_safe_label(alias, MAX_ALIAS_CHARS)?);
            if server_aliases.len() >= MAX_VISIBLE_ALIASES {
                break;
            }
        }
        let server_count = item.server_ids.len().max(item.server_aliases.len());
        let agent_name = parse_safe_label(&item.agent_name, MAX_LABEL_CHARS)?;
        let created_at = parse_safe_timestamp(item.created_at)?;
        let expires_at = match item.expires_at {
            None => None,
            Some(ts) => Some(parse_safe_timestamp(ts)?),
        };
        let group_label = match item.group_label.as_deref() {
            None | Some("") => None,
            Some(raw) => Some(parse_safe_label(raw, MAX_LABEL_CHARS)?),
        };
        let session_title = sanitize_session_title(
            titles
                .get(&item.session_id)
                .and_then(|title| title.as_deref()),
        );
        out.push(WireSshLease {
            id: item.id.clone(),
            agent_name,
            server_aliases,
            server_count,
            group_label,
            tier,
            level,
            created_at,
            expires_at,
            is_current_session: active_session_id.is_some_and(|sid| sid == item.session_id),
            session_title,
        });
        if out.len() >= MAX_LEASES {
            break;
        }
    }
    Ok(out)
}

fn project_forwards(
    forwards: &[StoredSshForward],
    resume: &Resume,
    titles: &HashMap<String, Option<String>>,
    active_session_id: Option<&str>,
) -> ResultOf<Vec<WireSshForward>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in forwards {
        if !resume.has_session(&item.session_id) {
            continue;
        }
        if !is_valid_exact_object_id(&item.id) {
            return Err("request_failed");
        }
        if !seen.insert(item.id.as_str()) {
            continue;
        }
        let remote_host = match item.remote_host.as_str() {
            "127.0.0.1" => "127.0.0.1",
            "::1" => "::1",
            "localhost" => "localhost",
            _ => return Err("request_failed"),
        };
        if item.local_host != "127.0.0.1" {
            return Err("request_failed");
        }
        let session_title = sanitize_session_title(
            titles
                .get(&item.session_id)
                .and_then(|title| title.as_deref()),
        );
        out.push(WireSshForward {
            id: item.id.clone(),
            server_alias: parse_safe_label(&item.server_alias, MAX_ALIAS_CHARS)?,
            remote_host,
            remote_port: parse_safe_port(item.remote_port)?,
            local_host: "127.0.0.1",
            local_port: parse_safe_port(item.local_port)?,
            created_at: parse_safe_timestamp(item.created_at)?,
            is_current_session: active_session_id.is_some_and(|sid| sid == item.session_id),
            session_title,
        });
        if out.len() >= MAX_FORWARDS {
            break;
        }
    }
    Ok(out)
}

impl State {
    fn check_expected_revision(&self, expected: Option<u64>) -> ResultOf<()> {
        if let Some(expected) = expected
            && self.revision > 0
            && expected != self.revision
        {
            return Err("conflict");
        }
        Ok(())
    }

    fn prune_expired_leases(&mut self, now: i64) {
        self.leases
            .retain(|lease| lease.expires_at.is_none_or(|exp| exp > now));
    }

    fn commit_snapshot(
        &mut self,
        body: SnapshotBody,
        always_increment: bool,
    ) -> ResultOf<Option<WireAccessSnapshot>> {
        if !always_increment && self.last_body.as_ref() == Some(&body) {
            return Ok(None);
        }
        if self.revision >= MAX_SAFE {
            return Err("conflict");
        }
        self.revision += 1;
        self.cached_devices = Some(body.devices.clone());
        self.cached_leases = Some(body.leases.clone());
        self.cached_forwards = Some(body.forwards.clone());
        self.last_body = Some(body.clone());
        Ok(Some(WireAccessSnapshot {
            revision: self.revision,
            body,
        }))
    }

    fn had_cached_device(&self, device_id: &str) -> bool {
        matches!(
            &self.cached_devices,
            Some(WireSection::Ok { items }) if items.iter().any(|item| item.id == device_id)
        )
    }

    fn had_cached_lease(&self, lease_id: &str) -> bool {
        matches!(
            &self.cached_leases,
            Some(WireSection::Ok { items }) if items.iter().any(|item| item.id == lease_id)
        )
    }

    fn had_cached_forward(&self, forward_id: &str) -> bool {
        matches!(
            &self.cached_forwards,
            Some(WireSection::Ok { items }) if items.iter().any(|item| item.id == forward_id)
        )
    }

    fn read_snapshot(
        &mut self,
        path: &Path,
        resume: &Resume,
        row_id: usize,
        now: i64,
    ) -> ResultOf<WireAccessSnapshot> {
        #[cfg(test)]
        {
            self.last_row_id = Some(row_id);
        }
        self.prune_expired_leases(now);

        let visible_ids: HashSet<&str> =
            resume.sessions.iter().map(|(id, _)| id.as_str()).collect();
        let titles = store::read_session_titles(path, &visible_ids);
        let active_session_id = resume.bound(row_id);
        let active_session_title = active_session_id.and_then(|sid| {
            sanitize_session_title(titles.get(sid).and_then(|title| title.as_deref()))
        });

        let devices =
            match store::read_allowed_devices(path).and_then(|ids| project_allowed_devices(&ids)) {
                Ok(items) => WireSection::Ok { items },
                Err(code) => classify_failure(code),
            };
        let leases = match project_leases(&self.leases, resume, &titles, active_session_id, now) {
            Ok(items) => WireSection::Ok { items },
            Err(code) => classify_failure(code),
        };
        let forwards = match project_forwards(&self.forwards, resume, &titles, active_session_id) {
            Ok(items) => WireSection::Ok { items },
            Err(code) => classify_failure(code),
        };

        if let (Some(dev_err), Some(lease_err), Some(fwd_err)) = (
            devices.error_code(),
            leases.error_code(),
            forwards.error_code(),
        ) {
            let code = if devices.is_error() {
                dev_err
            } else if leases.is_error() {
                lease_err
            } else if forwards.is_error() {
                fwd_err
            } else {
                dev_err
            };
            return Err(code);
        }

        let body = SnapshotBody {
            active_session_bound: active_session_id.is_some(),
            active_session_title,
            remote_pairing_supported: false,
            devices,
            leases,
            forwards,
        };
        self.commit_snapshot(body, true)?.ok_or("request_failed")
    }

    fn forget_device(
        &mut self,
        path: &Path,
        resume: &Resume,
        row_id: usize,
        device_id: &str,
        expected_revision: Option<u64>,
        now: i64,
        on_device_revoked: &mut impl FnMut(Option<&str>, &str),
    ) -> ResultOf<WireAccessSnapshot> {
        self.check_expected_revision(expected_revision)?;
        let current = store::read_allowed_devices(path)?;
        if !current.iter().any(|item| item == device_id) {
            return Err(if self.had_cached_device(device_id) {
                "conflict"
            } else {
                "not_found"
            });
        }
        let remaining: Vec<String> = current
            .into_iter()
            .filter(|item| item != device_id)
            .collect();
        store::write_allowed_devices(path, &remaining)?;
        // The grant has already changed even if refreshing the UI snapshot fails.
        on_device_revoked(None, device_id);

        let next = self.read_snapshot(path, resume, row_id, now)?;
        match &next.body.devices {
            WireSection::Ok { items } => {
                if items.iter().any(|item| item.id == device_id) {
                    return Err("request_failed");
                }
            }
            WireSection::Unavailable { error } | WireSection::Error { error } => {
                return Err(*error);
            }
        }
        Ok(next)
    }

    fn revoke_device(
        &mut self,
        path: &Path,
        resume: &Resume,
        row_id: usize,
        device_id: &str,
        expected_revision: Option<u64>,
        now: i64,
        on_device_revoked: &mut impl FnMut(Option<&str>, &str),
    ) -> ResultOf<WireAccessSnapshot> {
        self.check_expected_revision(expected_revision)?;
        let session_id = resolve_writable_bound_session(path, resume, row_id)?;
        let current = store::read_allowed_devices(path)?;
        if !current.iter().any(|item| item == device_id) {
            return Err(if self.had_cached_device(device_id) {
                "conflict"
            } else {
                "not_found"
            });
        }
        self.revoked_device_grants
            .insert((session_id.clone(), device_id.to_owned()));
        on_device_revoked(Some(&session_id), device_id);
        self.read_snapshot(path, resume, row_id, now)
    }

    fn revoke_lease(
        &mut self,
        path: &Path,
        resume: &Resume,
        row_id: usize,
        lease_id: &str,
        expected_revision: Option<u64>,
        now: i64,
    ) -> ResultOf<WireAccessSnapshot> {
        self.check_expected_revision(expected_revision)?;
        self.prune_expired_leases(now);
        let Some(pos) = self.leases.iter().position(|item| item.id == lease_id) else {
            return Err(if self.had_cached_lease(lease_id) {
                "conflict"
            } else {
                "not_found"
            });
        };
        if !resume.has_session(&self.leases[pos].session_id) {
            return Err("operation_restricted");
        }
        let removed = self.leases.remove(pos);
        if let Some(callback) = removed.on_revoke {
            callback();
        }
        self.read_snapshot(path, resume, row_id, now)
    }

    fn stop_forward(
        &mut self,
        path: &Path,
        resume: &Resume,
        row_id: usize,
        forward_id: &str,
        expected_revision: Option<u64>,
        now: i64,
    ) -> ResultOf<WireAccessSnapshot> {
        self.check_expected_revision(expected_revision)?;
        let Some(pos) = self.forwards.iter().position(|item| item.id == forward_id) else {
            return Err(if self.had_cached_forward(forward_id) {
                "conflict"
            } else {
                "not_found"
            });
        };
        if !resume.has_session(&self.forwards[pos].session_id) {
            return Err("operation_restricted");
        }
        let removed = self.forwards.remove(pos);
        if let Some(callback) = removed.on_stop {
            callback();
        }
        self.read_snapshot(path, resume, row_id, now)
    }

    #[cfg(test)]
    fn handle_at(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        data: &Value,
        now: i64,
    ) -> ResultOf<Value> {
        self.handle_at_with_hook(path, resume, id, data, now, |_, _| {})
    }

    fn handle_at_with_hook(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        data: &Value,
        now: i64,
        mut on_device_revoked: impl FnMut(Option<&str>, &str),
    ) -> ResultOf<Value> {
        if self.closed {
            return Err("operation_restricted");
        }
        let request = parse_request(id, data)?;
        let snapshot = match request {
            ParsedRequest::List | ParsedRequest::Refresh => {
                self.read_snapshot(path, resume, id, now)
            }
            ParsedRequest::ForgetDevice {
                device_id,
                expected_revision,
            } => self.forget_device(
                path,
                resume,
                id,
                &device_id,
                expected_revision,
                now,
                &mut on_device_revoked,
            ),
            ParsedRequest::RevokeDevice {
                device_id,
                expected_revision,
            } => self.revoke_device(
                path,
                resume,
                id,
                &device_id,
                expected_revision,
                now,
                &mut on_device_revoked,
            ),
            ParsedRequest::RevokeLease {
                lease_id,
                expected_revision,
            } => self.revoke_lease(path, resume, id, &lease_id, expected_revision, now),
            ParsedRequest::StopForward {
                forward_id,
                expected_revision,
            } => self.stop_forward(path, resume, id, &forward_id, expected_revision, now),
        }
        .map_err(safe_error_code)?;
        serde_json::to_value(snapshot).map_err(|_| "request_failed")
    }

    #[cfg(test)]
    fn push_ssh_update(
        &mut self,
        path: &Path,
        resume: &Resume,
        responses: &Sender<Event>,
        now: i64,
    ) -> ResultOf<bool> {
        if self.closed || self.last_body.is_none() {
            return Ok(false);
        }
        let Some(cached_devices) = self.cached_devices.clone() else {
            return Ok(false);
        };
        let visible_ids: HashSet<&str> =
            resume.sessions.iter().map(|(id, _)| id.as_str()).collect();
        let titles = store::read_session_titles(path, &visible_ids);
        let active_session_id = self.last_row_id.and_then(|row_id| resume.bound(row_id));
        let active_session_title = active_session_id.and_then(|sid| {
            sanitize_session_title(titles.get(sid).and_then(|title| title.as_deref()))
        });
        let leases = match project_leases(&self.leases, resume, &titles, active_session_id, now) {
            Ok(items) => WireSection::Ok { items },
            Err(code) => classify_failure(code),
        };
        let forwards = match project_forwards(&self.forwards, resume, &titles, active_session_id) {
            Ok(items) => WireSection::Ok { items },
            Err(code) => classify_failure(code),
        };
        let body = SnapshotBody {
            active_session_bound: active_session_id.is_some(),
            active_session_title,
            remote_pairing_supported: false,
            devices: cached_devices,
            leases,
            forwards,
        };
        let Some(snapshot) = self.commit_snapshot(body, false)? else {
            return Ok(false);
        };
        let payload = serde_json::to_value(snapshot).map_err(|_| "request_failed")?;
        services::notify(responses, "access", vec![payload])?;
        Ok(true)
    }
}

fn resolve_writable_bound_session(path: &Path, resume: &Resume, row_id: usize) -> ResultOf<String> {
    let key = row_id.to_string();
    let Some(row) = resume.rows.get(&key) else {
        return Err("session_not_started");
    };
    if row["op"] != "open" {
        return Err("session_not_started");
    }
    let Some(session_id) = row["session"].as_str() else {
        return Err("session_not_started");
    };
    if !resume.has_session(session_id) {
        return Err("operation_restricted");
    }
    store::check_session_writable(path, session_id)?;
    Ok(session_id.to_owned())
}

impl Local {
    pub(super) fn access_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let mut revoked: Option<(Option<String>, String)> = None;
        let reply = self.access.handle_at_with_hook(
            path,
            resume,
            id,
            data,
            now_ms(),
            |session_id, device_id| {
                revoked = Some((session_id.map(str::to_owned), device_id.to_owned()));
            },
        );
        if let Some((session_id, device_id)) = revoked {
            self.stop_device_leases(path, resume, session_id.as_deref(), &device_id, responses)?;
        }
        reply
    }
}
