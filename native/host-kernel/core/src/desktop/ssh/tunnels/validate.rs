//! Shared validation, host classification, sanitization, and error mapping for
//! native remote TCP forwarding and loopback port discovery.
//!
//! Grounded in:
//! - `src/shared/network-host.ts`
//! - `src/shared/remote/user-forwards.ts`
//! - `src/shared/remote-settings-inputs.ts`
//! - `native/desktop/preview/live-remote-tunnels.ts`

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const LOOPBACK_V4: &str = "127.0.0.1";
pub const LOOPBACK_V6: &str = "::1";
pub const MAX_USER_FORWARDS_PER_DEVICE: usize = 64;
pub const MAX_DISCOVERED_PORTS: usize = 512;
pub const MAX_PROCESS_NAME_CHARS: usize = 64;
pub const MAX_ACTIVE_FORWARDS: usize = 64;
pub const MAX_HOST_ID_CHARS: usize = 128;
pub const MAX_TUNNEL_ID_CHARS: usize = 128;
pub const MAX_TARGET_CHARS: usize = 256;
pub const MAX_LABEL_CHARS: usize = 80;
pub const MAX_ERROR_MESSAGE_CHARS: usize = 1024;
pub const MAX_SAFE_JS_INT: u64 = 9_007_199_254_740_991;

/// Known wire `PortErrorCode` values from `src/shared/remote/data-lane.ts`.
pub const KNOWN_PORT_ERROR_CODES: &[&str] = &[
    "invalid_params",
    "unknown_method",
    "unsupported",
    "not_found",
    "busy",
    "restricted",
    "forbidden",
    "terminal_not_allowed",
    "agent_unavailable",
    "auth_required",
    "agent_error",
    "git_error",
    "conflict",
    "host_restarted",
    "window_revoked",
    "unavailable",
    "host_offline",
    "timeout",
    "internal",
];

const PRIVATE_DNS_SUFFIXES: &[&str] = &[
    "local",
    "internal",
    "localdomain",
    "lan",
    "home",
    "corp",
    "intranet",
    "private",
    "localnet",
    "test",
];

const SPECIAL_USE_DNS_SUFFIXES: &[&str] = &["arpa", "onion", "invalid", "alt"];

/// Transport path used to reach a paired remote host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TunnelVia {
    Direct,
    Relay,
}

impl TunnelVia {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Relay => "relay",
        }
    }
}

/// Wire `PortError` carried on `lane.ack`, `stream.cancel`, and host-admin RPC failures.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PortError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl PortError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            log: None,
            data: None,
        }
    }

    pub fn is_unsupported_rpc(&self) -> bool {
        matches!(self.code.as_str(), "unknown_method" | "unsupported")
    }
}

impl std::fmt::Display for PortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for PortError {}

/// Maps a `PortError` to the safe desktop wire error code from `live-remote-tunnels.ts`.
pub fn map_tunnel_error_code(error: &PortError) -> &'static str {
    match error.code.as_str() {
        "forbidden" | "restricted" | "operation_restricted" => "operation_restricted",
        "busy" | "session_busy" => "session_busy",
        "invalid_params" | "invalid_request" => "invalid_request",
        "unexpected_field" => "unexpected_field",
        "not_found" => "not_found",
        "unavailable" | "agent_unavailable" => "agent_unavailable",
        "unknown_method" | "unsupported" | "unsupported_op" => "unsupported_op",
        "session_closed" => "session_closed",
        "invalid_session_id" => "invalid_session_id",
        "timeout" => "timeout",
        _ => "request_failed",
    }
}

/// Validates whether a string is a known wire `PortErrorCode`.
pub fn is_known_port_error_code(code: &str) -> bool {
    KNOWN_PORT_ERROR_CODES.contains(&code)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAddressKind {
    Loopback,
    Unspecified,
    PrivateLan,
    LinkLocal,
    Cgnat,
    Special,
    PrivateHostname,
    Public,
    Hostname,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassifiedHost {
    pub kind: HostAddressKind,
    pub canonical_ip: Option<String>,
    pub family: Option<u8>,
    pub has_zone: bool,
    pub bracketed: bool,
    pub non_standard_ipv4_embedding: bool,
}

impl ClassifiedHost {
    const fn invalid() -> Self {
        Self {
            kind: HostAddressKind::Invalid,
            canonical_ip: None,
            family: None,
            has_zone: false,
            bracketed: false,
            non_standard_ipv4_embedding: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomForwardTarget {
    pub remote_host: Option<String>,
    pub remote_port: u16,
}

/// Discovered loopback listening port (`core:ports` and `forwards.listPorts`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredLoopbackPort {
    pub host: String,
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
}

/// Active host-side or projected client-side user forward tunnel entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveUserForwardTunnel {
    pub id: String,
    pub device_id: String,
    pub device_name: String,
    pub host: String,
    pub port: u16,
    pub via: TunnelVia,
    pub opened_at: u64,
}

/// Public client tunnel summary returned by `ClientForwardsManager::open` / `list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteForwardTunnel {
    pub id: String,
    pub host_id: String,
    pub local_host: String,
    pub local_port: u16,
    pub remote_port: u16,
    pub created_at: u64,
}

/// Detailed client tunnel record returned in desktop wire snapshots (`ClientForwardTunnel`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientForwardTunnel {
    pub id: String,
    pub host_id: String,
    pub local_host: String,
    pub local_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
    pub via: TunnelVia,
    pub created_at: u64,
}

pub fn is_loopback_literal(host: &str) -> bool {
    host == LOOPBACK_V4 || host == LOOPBACK_V6
}

pub fn is_valid_forward_port(port: u16) -> bool {
    port >= 1
}

pub fn parse_json_u64(value: Option<&Value>) -> Option<u64> {
    let val = value?;
    if let Some(n) = val.as_u64() {
        return (n <= MAX_SAFE_JS_INT).then_some(n);
    }
    if let Some(n) = val.as_i64() {
        return (n >= 0 && (n as u64) <= MAX_SAFE_JS_INT).then_some(n as u64);
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= MAX_SAFE_JS_INT as f64
    {
        return Some(f as u64);
    }
    None
}

pub fn parse_strict_id(value: Option<&Value>, max_len: usize) -> Result<String, &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    let utf16_len = s.encode_utf16().count();
    if s.is_empty()
        || utf16_len > max_len
        || s.trim() != s
        || s.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("invalid_request");
    }
    Ok(s.to_string())
}

pub fn parse_generation(value: Option<&Value>) -> Result<u64, &'static str> {
    let n = parse_json_u64(value).ok_or("invalid_request")?;
    if n < 1 {
        return Err("invalid_request");
    }
    Ok(n)
}

fn parse_ipv4_part(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(digits) = part.strip_prefix("0x") {
        if digits.is_empty()
            || !digits
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        let trimmed = digits.trim_start_matches('0');
        let trimmed = if trimmed.is_empty() { "0" } else { trimmed };
        if trimmed.len() > 8 {
            return None;
        }
        return u32::from_str_radix(trimmed, 16).ok();
    }
    if part.len() > 1 && part.starts_with('0') {
        if !part.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return None;
        }
        let trimmed = part.trim_start_matches('0');
        let trimmed = if trimmed.is_empty() { "0" } else { trimmed };
        if trimmed.len() > 11 {
            return None;
        }
        return u32::from_str_radix(trimmed, 8).ok();
    }
    let bytes = part.as_bytes();
    if bytes.len() > 10 {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    part.parse::<u32>().ok()
}

fn parse_ipv4_octets(text: &str) -> Option<[u8; 4]> {
    let body = if text.len() > 1 && text.ends_with('.') && !text.ends_with("..") {
        &text[..text.len() - 1]
    } else {
        text
    };
    let parts: Vec<&str> = body.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut nums = Vec::with_capacity(parts.len());
    for part in parts {
        nums.push(parse_ipv4_part(part)?);
    }
    for &n in &nums[..nums.len() - 1] {
        if n > 255 {
            return None;
        }
    }
    let last = nums[nums.len() - 1];
    match nums.len() {
        4 => {
            if last > 255 {
                return None;
            }
            Some([nums[0] as u8, nums[1] as u8, nums[2] as u8, last as u8])
        }
        3 => {
            if last > 0xffff {
                return None;
            }
            Some([
                nums[0] as u8,
                nums[1] as u8,
                ((last >> 8) & 0xff) as u8,
                (last & 0xff) as u8,
            ])
        }
        2 => {
            if last > 0x00ff_ffff {
                return None;
            }
            Some([
                nums[0] as u8,
                ((last >> 16) & 0xff) as u8,
                ((last >> 8) & 0xff) as u8,
                (last & 0xff) as u8,
            ])
        }
        1 => Some([
            ((last >> 24) & 0xff) as u8,
            ((last >> 16) & 0xff) as u8,
            ((last >> 8) & 0xff) as u8,
            (last & 0xff) as u8,
        ]),
        _ => None,
    }
}

fn parse_strict_dotted_ipv4(text: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut octets = [0u8; 4];
    for (slot, part) in octets.iter_mut().zip(parts) {
        let bytes = part.as_bytes();
        if bytes.is_empty() || bytes.len() > 3 {
            return None;
        }
        if bytes.len() > 1 && bytes[0] == b'0' {
            return None;
        }
        if !bytes.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let val = part.parse::<u16>().ok()?;
        if val > 255 {
            return None;
        }
        *slot = val as u8;
    }
    Some(octets)
}

fn parse_hex_groups(part: &str) -> Option<Vec<u16>> {
    if part.is_empty() {
        return Some(Vec::new());
    }
    let mut groups = Vec::new();
    for seg in part.split(':') {
        if seg.is_empty()
            || seg.len() > 4
            || !seg.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        groups.push(u16::from_str_radix(seg, 16).ok()?);
    }
    Some(groups)
}

fn parse_ipv6(text: &str) -> Option<([u16; 8], bool)> {
    if !text.contains(':') {
        return None;
    }
    let (addr, has_zone) = match text.find('%') {
        Some(pct) => {
            let zone = &text[pct + 1..];
            if zone.is_empty() || zone.contains('%') {
                return None;
            }
            (&text[..pct], true)
        }
        None => (text, false),
    };

    let (prefix, v4_groups, expected_prefix_groups) = if addr.contains('.') {
        let last_colon = addr.rfind(':')?;
        let octets = parse_strict_dotted_ipv4(&addr[last_colon + 1..])?;
        let v4 = vec![
            ((octets[0] as u16) << 8) | (octets[1] as u16),
            ((octets[2] as u16) << 8) | (octets[3] as u16),
        ];
        let before = &addr[..=last_colon];
        let prefix = if before.ends_with("::") {
            before
        } else {
            &addr[..last_colon]
        };
        (prefix, v4, 6usize)
    } else {
        (addr, Vec::new(), 8usize)
    };

    let halves: Vec<&str> = prefix.split("::").collect();
    if halves.len() > 2 {
        return None;
    }

    let mut groups = Vec::with_capacity(8);
    if halves.len() == 1 {
        if prefix.is_empty() {
            return None;
        }
        let parsed = parse_hex_groups(halves[0])?;
        if parsed.len() != expected_prefix_groups {
            return None;
        }
        groups.extend_from_slice(&parsed);
    } else {
        let left = parse_hex_groups(halves[0])?;
        let right = parse_hex_groups(halves[1])?;
        let missing = expected_prefix_groups.checked_sub(left.len() + right.len())?;
        if missing < 1 {
            return None;
        }
        groups.extend_from_slice(&left);
        groups.extend(std::iter::repeat_n(0u16, missing));
        groups.extend_from_slice(&right);
    }
    groups.extend_from_slice(&v4_groups);
    if groups.len() != 8 {
        return None;
    }
    let mut out = [0u16; 8];
    out.copy_from_slice(&groups);
    Some((out, has_zone))
}

fn format_ipv6_canonical(groups: &[u16; 8]) -> String {
    let mut best_start = None;
    let mut best_len = 0usize;
    let mut cur_start = None;
    let mut cur_len = 0usize;

    for (i, &g) in groups.iter().enumerate() {
        if g == 0 {
            if cur_start.is_none() {
                cur_start = Some(i);
            }
            cur_len += 1;
            if cur_len > best_len {
                best_start = cur_start;
                best_len = cur_len;
            }
        } else {
            cur_start = None;
            cur_len = 0;
        }
    }

    if best_len < 2 {
        return groups
            .iter()
            .map(|g| format!("{g:x}"))
            .collect::<Vec<_>>()
            .join(":");
    }

    let start = best_start.unwrap_or(0);
    let before = groups[..start]
        .iter()
        .map(|g| format!("{g:x}"))
        .collect::<Vec<_>>()
        .join(":");
    let after = groups[start + best_len..]
        .iter()
        .map(|g| format!("{g:x}"))
        .collect::<Vec<_>>()
        .join(":");
    format!("{before}::{after}")
}

fn classify_ipv4_octets(octets: [u8; 4]) -> HostAddressKind {
    let [a, b, c, _] = octets;
    if a == 0 {
        return HostAddressKind::Unspecified;
    }
    if a == 127 {
        return HostAddressKind::Loopback;
    }
    if a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) {
        return HostAddressKind::PrivateLan;
    }
    if a == 169 && b == 254 {
        return HostAddressKind::LinkLocal;
    }
    if a == 100 && (64..=127).contains(&b) {
        return HostAddressKind::Cgnat;
    }
    if (a == 192 && b == 0 && c == 0) || a >= 224 {
        return HostAddressKind::Special;
    }
    HostAddressKind::Public
}

fn classify_ipv6_groups(groups: [u16; 8], has_zone: bool, bracketed: bool) -> ClassifiedHost {
    let [g0, g1, g2, g3, g4, g5, g6, g7] = groups;

    if g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0 && g6 == 0 {
        if g7 == 0 {
            return ClassifiedHost {
                kind: HostAddressKind::Unspecified,
                canonical_ip: Some("::".to_string()),
                family: Some(6),
                has_zone,
                bracketed,
                non_standard_ipv4_embedding: false,
            };
        }
        if g7 == 1 {
            return ClassifiedHost {
                kind: HostAddressKind::Loopback,
                canonical_ip: Some("::1".to_string()),
                family: Some(6),
                has_zone,
                bracketed,
                non_standard_ipv4_embedding: false,
            };
        }
    }

    // IPv4-mapped IPv6 (::ffff:0:0/96).
    if g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0xffff {
        let octets = [
            ((g6 >> 8) & 0xff) as u8,
            (g6 & 0xff) as u8,
            ((g7 >> 8) & 0xff) as u8,
            (g7 & 0xff) as u8,
        ];
        return ClassifiedHost {
            kind: classify_ipv4_octets(octets),
            canonical_ip: Some(format!(
                "{}.{}.{}.{}",
                octets[0], octets[1], octets[2], octets[3]
            )),
            family: Some(4),
            has_zone,
            bracketed,
            non_standard_ipv4_embedding: false,
        };
    }

    // Deprecated IPv4-compatible, SIIT, and well-known NAT64 prefixes.
    let is_v4_compat = g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0;
    let is_v4_translated = g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0xffff && g5 == 0;
    let is_nat64 = g0 == 0x0064 && g1 == 0xff9b && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0;
    if is_v4_compat || is_v4_translated || is_nat64 {
        let octets = [
            ((g6 >> 8) & 0xff) as u8,
            (g6 & 0xff) as u8,
            ((g7 >> 8) & 0xff) as u8,
            (g7 & 0xff) as u8,
        ];
        let embedded = classify_ipv4_octets(octets);
        let kind = match embedded {
            HostAddressKind::Loopback | HostAddressKind::Unspecified => embedded,
            _ => HostAddressKind::Special,
        };
        return ClassifiedHost {
            kind,
            canonical_ip: Some(format_ipv6_canonical(&groups)),
            family: Some(6),
            has_zone,
            bracketed,
            non_standard_ipv4_embedding: true,
        };
    }

    let canonical_ip = Some(format_ipv6_canonical(&groups));
    let kind = if (g0 & 0xfe00) == 0xfc00 {
        HostAddressKind::PrivateLan
    } else if (g0 & 0xffc0) == 0xfe80 {
        HostAddressKind::LinkLocal
    } else if (g0 & 0xff00) == 0xff00
        || (g0 & 0xffc0) == 0xfec0
        || (g0 == 0x0064 && g1 == 0xff9b && g2 == 0x0001)
        || (g0 == 0x0100 && g1 == 0 && g2 == 0 && g3 == 0)
    {
        HostAddressKind::Special
    } else {
        HostAddressKind::Public
    };

    ClassifiedHost {
        kind,
        canonical_ip,
        family: Some(6),
        has_zone,
        bracketed,
        non_standard_ipv4_embedding: false,
    }
}

fn is_valid_host_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

fn is_numeric_or_hex_label(label: &str) -> bool {
    if label.is_empty() {
        return false;
    }
    if label.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(rest) = label.strip_prefix("0x") {
        return rest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    }
    false
}

/// Classifies a host string matching `classifyHost` in `src/shared/network-host.ts`.
pub fn classify_host(raw: &str) -> ClassifiedHost {
    if raw.is_empty()
        || raw.len() > 255
        || raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || !raw.is_ascii()
    {
        return ClassifiedHost::invalid();
    }

    let lower_owned = raw.to_ascii_lowercase();
    let mut lower = lower_owned.as_str();
    let mut bracketed = false;
    if let Some(stripped) = lower.strip_prefix('[') {
        let Some(inner) = stripped.strip_suffix(']') else {
            return ClassifiedHost::invalid();
        };
        if inner.contains('[') || inner.contains(']') {
            return ClassifiedHost::invalid();
        }
        lower = inner;
        bracketed = true;
    } else if lower.contains('[') || lower.contains(']') {
        return ClassifiedHost::invalid();
    }

    if lower.contains(':') {
        let Some((groups, has_zone)) = parse_ipv6(lower) else {
            return ClassifiedHost::invalid();
        };
        return classify_ipv6_groups(groups, has_zone, bracketed);
    }

    if bracketed || lower.contains('%') {
        return ClassifiedHost::invalid();
    }

    if let Some(octets) = parse_ipv4_octets(lower) {
        return ClassifiedHost {
            kind: classify_ipv4_octets(octets),
            canonical_ip: Some(format!(
                "{}.{}.{}.{}",
                octets[0], octets[1], octets[2], octets[3]
            )),
            family: Some(4),
            has_zone: false,
            bracketed: false,
            non_standard_ipv4_embedding: false,
        };
    }

    let host = if lower.len() > 1 && lower.ends_with('.') && !lower.ends_with("..") {
        &lower[..lower.len() - 1]
    } else {
        lower
    };
    if host.is_empty() || host.len() > 253 {
        return ClassifiedHost::invalid();
    }
    let labels: Vec<&str> = host.split('.').collect();
    if !labels.iter().all(|label| is_valid_host_label(label)) {
        return ClassifiedHost::invalid();
    }
    let last_label = labels[labels.len() - 1];
    if is_numeric_or_hex_label(last_label) {
        return ClassifiedHost::invalid();
    }

    let kind = if host == "localhost" || host.ends_with(".localhost") {
        HostAddressKind::Loopback
    } else if host == "home.arpa" || host.ends_with(".home.arpa") {
        HostAddressKind::PrivateHostname
    } else if SPECIAL_USE_DNS_SUFFIXES.contains(&last_label) {
        HostAddressKind::Special
    } else if labels.len() == 1 || PRIVATE_DNS_SUFFIXES.contains(&last_label) {
        HostAddressKind::PrivateHostname
    } else {
        HostAddressKind::Hostname
    };

    ClassifiedHost {
        kind,
        canonical_ip: None,
        family: None,
        has_zone: false,
        bracketed: false,
        non_standard_ipv4_embedding: false,
    }
}

pub fn is_loopback_forward_host(raw: &str) -> bool {
    classify_host(raw).kind == HostAddressKind::Loopback
}

/// Validates a loopback, RFC1918/ULA LAN IP literal, or hostname for port forwarding,
/// matching `isValidForwardHost` in `src/shared/remote/user-forwards.ts`.
pub fn is_valid_forward_host(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > 253 {
        return false;
    }
    let classified = classify_host(raw);
    if matches!(
        classified.kind,
        HostAddressKind::Invalid | HostAddressKind::Unspecified
    ) || classified.bracketed
        || classified.has_zone
        || classified.non_standard_ipv4_embedding
    {
        return false;
    }
    matches!(
        classified.kind,
        HostAddressKind::Loopback
            | HostAddressKind::PrivateLan
            | HostAddressKind::Hostname
            | HostAddressKind::PrivateHostname
    )
}

/// Parses `port` or `host:port` matching `parseCustomForwardTarget` in
/// `src/shared/remote-settings-inputs.ts`.
pub fn parse_custom_forward_target(raw: &str, allow_lan: bool) -> Option<CustomForwardTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let port = trimmed.parse::<u16>().ok()?;
        return is_valid_forward_port(port).then_some(CustomForwardTarget {
            remote_host: None,
            remote_port: port,
        });
    }
    let idx = trimmed.rfind(':')?;
    if idx == 0 {
        return None;
    }
    let raw_host = &trimmed[..idx];
    let host = raw_host
        .strip_prefix('[')
        .unwrap_or(raw_host)
        .strip_suffix(']')
        .unwrap_or_else(|| raw_host.strip_prefix('[').unwrap_or(raw_host))
        .trim();
    let port_text = &trimmed[idx + 1..];
    if host.is_empty() || port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port_text.parse::<u16>().ok()?;
    if !is_valid_forward_port(port) {
        return None;
    }
    let is_loopback = matches!(host, "127.0.0.1" | "::1" | "localhost");
    if !is_loopback && !allow_lan {
        return None;
    }
    let remote_host = if host == "localhost" {
        LOOPBACK_V4.to_string()
    } else {
        host.to_string()
    };
    Some(CustomForwardTarget {
        remote_host: Some(remote_host),
        remote_port: port,
    })
}

/// Strips paths, CLI arguments, hex escapes, and control characters from a process name,
/// matching `sanitizeProcessName` in `src/shared/remote/user-forwards.ts`.
pub fn sanitize_process_name(raw: &str) -> Option<String> {
    let mut unescaped = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1] == b'x'
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 2]), hex_nibble(bytes[i + 3]))
        {
            unescaped.push(char::from((hi << 4) | lo));
            i += 4;
            continue;
        }
        let ch = raw[i..].chars().next()?;
        unescaped.push(ch);
        i += ch.len_utf8();
    }

    let first_token = unescaped.trim().split_whitespace().next()?;
    let base = match first_token.rfind(['/', '\\']) {
        Some(sep) => &first_token[sep + 1..],
        None => first_token,
    };
    let cleaned: String = base
        .chars()
        .filter(|&c| {
            let code = c as u32;
            code >= 0x20 && code != 0x7f
        })
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned.chars().take(MAX_PROCESS_NAME_CHARS).collect())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Sanitizes untrusted display labels matching `sanitizeLabel` in `live-remote-tunnels.ts`.
pub fn sanitize_label(raw: &str, fallback: &str) -> String {
    let mut replaced = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() || matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}') {
            replaced.push(' ');
        } else {
            replaced.push(ch);
        }
    }
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return fallback.to_string();
    }
    let truncated: String = collapsed.chars().take(MAX_LABEL_CHARS).collect();
    truncated.trim_end().to_string()
}

/// Sanitizes, deduplicates, bounds, and sorts discovered loopback ports.
pub fn sanitize_ports(raw: &[DiscoveredLoopbackPort]) -> Vec<DiscoveredLoopbackPort> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in raw {
        if !is_loopback_literal(&entry.host) || !is_valid_forward_port(entry.port) {
            continue;
        }
        let key = (entry.host.clone(), entry.port);
        if !seen.insert(key) {
            continue;
        }
        let process = entry.process.as_deref().and_then(sanitize_process_name);
        out.push(DiscoveredLoopbackPort {
            host: entry.host.clone(),
            port: entry.port,
            process,
        });
        if out.len() >= MAX_DISCOVERED_PORTS {
            break;
        }
    }
    out.sort_by(|a, b| a.port.cmp(&b.port).then_with(|| a.host.cmp(&b.host)));
    out
}

/// Parses and validates a JSON array returned over Data Lane `core:ports`.
pub fn parse_discovered_loopback_ports(value: &Value) -> Option<Vec<DiscoveredLoopbackPort>> {
    let items = value.as_array()?;
    if items.len() > MAX_DISCOVERED_PORTS {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let obj = item.as_object()?;
        let host = obj.get("host")?.as_str()?;
        if !is_loopback_literal(host) {
            return None;
        }
        let port_num = parse_json_u64(obj.get("port"))?;
        if !(1..=65_535).contains(&port_num) {
            return None;
        }
        let process = match obj.get("process") {
            None => None,
            Some(v) => {
                let raw = v.as_str()?;
                Some(sanitize_process_name(raw)?)
            }
        };
        out.push(DiscoveredLoopbackPort {
            host: host.to_string(),
            port: port_num as u16,
            process,
        });
    }
    Some(out)
}

/// Sanitizes and caps active forward rows matching `sanitizeActiveForwards` in `live-remote-tunnels.ts`.
pub fn sanitize_active_forwards(raw: &[ActiveUserForwardTunnel]) -> Vec<ActiveUserForwardTunnel> {
    let mut out = Vec::new();
    for item in raw {
        if !is_valid_forward_port(item.port) {
            continue;
        }
        let id = sanitize_label(&item.id, "");
        let device_id = sanitize_label(&item.device_id, "");
        let host = sanitize_label(&item.host, "");
        if id.is_empty() || device_id.is_empty() || host.is_empty() {
            continue;
        }
        let device_name = sanitize_label(&item.device_name, &device_id);
        out.push(ActiveUserForwardTunnel {
            id,
            device_id,
            device_name,
            host,
            port: item.port,
            via: item.via,
            opened_at: item.opened_at,
        });
        if out.len() >= MAX_ACTIVE_FORWARDS {
            break;
        }
    }
    out
}

pub fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
