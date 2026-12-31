//! Wire request parsing, host/address/listen/relay validation, and text
//! sanitization matching `live-hosting.ts`, `live-hosting-settings.ts`, and
//! `src/shared/remote/*`.

use std::collections::HashSet;
use std::net::Ipv6Addr;
use std::path::Path;
use std::sync::OnceLock;

use base64::Engine as _;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::fs_safe::{INVALID_REQUEST, UNEXPECTED_FIELD};

pub(super) const MIN_OWN_PORT: u16 = 1024;
pub(super) const MAX_OWN_ADDRESSES: usize = 10;
pub(super) const MAX_LISTED_ADDRESSES: usize = 64;
pub(super) const MAX_LISTEN_TARGETS: usize = 16;
pub(super) const MAX_INTERFACE_NAME: usize = 256;
pub(super) const DEVICE_NAME_CHARS: usize = 64;
pub(super) const MAX_DEVICE_FIELD: usize = 64;
pub(super) const MAX_OWN_RELAY_NAME_CHARS: usize = 64;
pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub(super) const INBOX_MIN_FREE_BYTES_MAX: u64 = 1024 * 1024 * 1024 * 1024;
pub(super) const MAX_LABEL_CHARS: usize = 128;
pub(super) const MAX_PLATFORM_CHARS: usize = 64;
pub(super) const MAX_ADDRESS_CHARS: usize = 300;
const MAX_HOST_NAME: usize = 253;
const MAX_NAME_INPUT: usize = 1024;

const PAIRING_LINK_PREFIX: &str = "https://kettu.sh/pair#";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DirectAddress {
    pub(super) host: String,
    pub(super) port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DirectListenTarget {
    Interface {
        interface: String,
        family: Option<String>,
    },
    Address {
        address: String,
    },
}

impl DirectListenTarget {
    pub(super) fn listen_text(&self) -> String {
        match self {
            Self::Address { address } => address.clone(),
            Self::Interface {
                interface,
                family: Some(family),
            } => format!("{interface}/{family}"),
            Self::Interface {
                interface,
                family: None,
            } => interface.clone(),
        }
    }

    pub(super) fn to_json(&self) -> Value {
        match self {
            Self::Address { address } => json!({ "address": address }),
            Self::Interface {
                interface,
                family: Some(family),
            } => json!({ "interface": interface, "family": family }),
            Self::Interface {
                interface,
                family: None,
            } => json!({ "interface": interface }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DirectUnavailable {
    pub(super) target: String,
    pub(super) reason: &'static str,
}

impl DirectUnavailable {
    pub(super) fn to_json(&self) -> Value {
        json!({ "target": self.target, "reason": self.reason })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DirectStatus {
    Off,
    Listening {
        port: u16,
        addresses: Vec<DirectAddress>,
        on: Option<Vec<String>>,
        unavailable: Vec<DirectUnavailable>,
    },
    Failed {
        port: u16,
        reason: &'static str,
        unavailable: Vec<DirectUnavailable>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RelayDraft {
    pub(super) id: Option<String>,
    pub(super) url: String,
    pub(super) pin: Option<String>,
    pub(super) name: Option<String>,
    pub(super) key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MoveTarget {
    Delta(i8),
    Slot(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum HostingEdit {
    RelayMode(String),
    Name(Option<String>),
    PreventSleep(String),
    Direct(bool),
    DirectWeb(bool),
    Discoverable(bool),
    Port(u16),
    InboxMinFree(u64),
    AddAddress(DirectAddress),
    RemoveAddress(DirectAddress),
    Listen(Option<Vec<DirectListenTarget>>),
    InboxDir(Option<String>),
    AllowUserForwards(bool),
    AllowLanForwards(bool),
    InboxConfirm(bool),
    Pool { slot: String, value: bool },
    Move { slot: String, target: MoveTarget },
    AddRelay(RelayDraft),
    UpdateRelay(RelayDraft),
    RemoveRelay(String),
    WebhookRelayId(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ParsedRequest {
    Status,
    Presence {
        present: bool,
    },
    Configure {
        edit: HostingEdit,
        revision: Option<u64>,
    },
    RetryRelay,
    Measure,
    RefreshPorts,
    ListenChoices,
    Discovery,
    AnswerInbox,
    DisconnectForwards,
    DisconnectDevice,
    Start,
    Stop,
    Invite,
    Cancel,
    Answer,
    Revoke {
        device_id: String,
        revision: u64,
    },
    RenameDevice {
        device_id: String,
        name: String,
        revision: u64,
    },
    DeviceActivity {
        device_id: String,
    },
    Reset,
    DirectWeb {
        enabled: bool,
        revision: u64,
    },
    CopyOrDisplay,
    ShortCode,
}

pub(super) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(super) fn truncate_utf16(s: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for ch in s.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

pub(super) fn json_safe_i64(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return (n.unsigned_abs() <= MAX_SAFE_INTEGER).then_some(n);
    }
    if let Some(n) = value.as_u64() {
        return (n <= MAX_SAFE_INTEGER).then_some(n as i64);
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && (-(MAX_SAFE_INTEGER as f64)..=(MAX_SAFE_INTEGER as f64)).contains(&f)
    {
        return Some(f as i64);
    }
    None
}

pub(super) fn json_safe_u64(value: &Value) -> Option<u64> {
    let n = json_safe_i64(value)?;
    (n >= 0).then_some(n as u64)
}

pub(super) fn require_positive_int(value: Option<&Value>) -> Result<u64, &'static str> {
    let n = value.and_then(json_safe_u64).ok_or(INVALID_REQUEST)?;
    if n < 1 {
        return Err(INVALID_REQUEST);
    }
    Ok(n)
}

pub(super) fn parse_port_val(value: &Value) -> Option<u16> {
    let n = json_safe_u64(value)?;
    (1..=65535).contains(&n).then_some(n as u16)
}

pub(super) fn has_control_or_surrogate(value: &str) -> bool {
    value.chars().any(char::is_control)
}

pub(super) fn has_sensitive_marker(value: &str) -> bool {
    static MARKER: OnceLock<Regex> = OnceLock::new();
    if value.to_ascii_lowercase().contains(PAIRING_LINK_PREFIX) {
        return true;
    }
    let re = MARKER.get_or_init(|| {
        Regex::new(r"(?i)-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-")
            .expect("valid sensitive marker regex")
    });
    re.is_match(value)
}

pub(super) fn sanitize_text(raw: Option<&Value>, max_chars: usize) -> Option<String> {
    let text = raw?.as_str()?;
    sanitize_str(text, max_chars)
}

pub(super) fn sanitize_str(text: &str, max_chars: usize) -> Option<String> {
    let replaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() || has_sensitive_marker(&cleaned) {
        return None;
    }
    if utf16_len(&cleaned) > max_chars {
        Some(truncate_utf16(&cleaned, max_chars))
    } else {
        Some(cleaned)
    }
}

pub(super) fn is_device_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn is_device_name(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= DEVICE_NAME_CHARS
        && !value.chars().any(|c| c < ' ')
}

pub(super) fn is_device_field(value: &str) -> bool {
    !value.is_empty() && utf16_len(value) <= MAX_DEVICE_FIELD
}

pub(super) fn is_device_model(value: &str) -> bool {
    value.is_empty() || (is_device_field(value) && !value.chars().any(|c| c < ' '))
}

pub(super) fn normalize_device_name(value: &str) -> Option<String> {
    if utf16_len(value) > MAX_NAME_INPUT {
        return None;
    }
    let filtered: String = value
        .chars()
        .filter(|&c| c >= ' ' && c != '\u{007f}')
        .collect();
    let trimmed = filtered.trim();
    let cut: String = trimmed.chars().take(DEVICE_NAME_CHARS).collect();
    let final_name = cut.trim();
    (!final_name.is_empty()).then(|| final_name.to_owned())
}

pub(super) fn is_own_relay_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let first = bytes[0];
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub(super) fn is_relay_group(value: &str) -> bool {
    value == "official" || value == "community"
}

pub(super) fn is_slot(value: &str) -> bool {
    is_relay_group(value) || value.strip_prefix("own:").is_some_and(is_own_relay_id)
}

pub(super) fn is_access_key(value: &str) -> bool {
    (16..=512).contains(&value.len()) && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

pub(super) fn is_relay_pin(value: &str) -> bool {
    if value.len() % 4 == 1
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return false;
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(value)
        .is_ok_and(|bytes| bytes.len() == 32)
}

pub(super) fn normalize_own_relay_name(value: Option<&Value>) -> Result<Option<String>, ()> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > MAX_OWN_RELAY_NAME_CHARS
                || trimmed.chars().any(char::is_control)
            {
                return Err(());
            }
            Ok(Some(trimmed.to_owned()))
        }
        Some(_) => Err(()),
    }
}

pub(super) fn is_ipv4(value: &str) -> bool {
    let mut count = 0usize;
    for part in value.split('.') {
        count += 1;
        if count > 4 || part.is_empty() || part.len() > 3 {
            return false;
        }
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if part.parse::<u8>().is_err() {
            return false;
        }
    }
    count == 4
}

pub(super) fn is_direct_host(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_HOST_NAME {
        return false;
    }
    if is_ipv4(value) {
        return true;
    }
    if value.contains(':') {
        return value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
            && value.parse::<Ipv6Addr>().is_ok();
    }
    let labels: Vec<&str> = value.split('.').collect();
    let Some(last) = labels.last() else {
        return false;
    };
    if last.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    labels.iter().all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && bytes[0] != b'-'
            && bytes[bytes.len() - 1] != b'-'
            && bytes
                .iter()
                .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

pub(super) fn parse_direct_address_val(value: &Value) -> Option<DirectAddress> {
    let obj = value.as_object()?;
    let host = obj.get("host")?.as_str()?;
    let port = parse_port_val(obj.get("port")?)?;
    is_direct_host(host).then(|| DirectAddress {
        host: host.to_owned(),
        port,
    })
}

pub(super) fn parse_address(text: &str) -> Option<DirectAddress> {
    let trimmed = text.trim();
    let (host, port_str) = if let Some(rest) = trimmed.strip_prefix('[') {
        let (h, after) = rest.split_once("]:")?;
        if h.is_empty() || h.contains(']') {
            return None;
        }
        (h, after)
    } else {
        let (h, p) = trimmed.rsplit_once(':')?;
        if h.is_empty()
            || h.chars()
                .any(|c| c.is_whitespace() || matches!(c, ':' | '/' | '[' | ']'))
        {
            return None;
        }
        (h, p)
    };
    if !(1..=5).contains(&port_str.len()) || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 || !is_direct_host(host) {
        return None;
    }
    Some(DirectAddress {
        host: host.to_owned(),
        port,
    })
}

pub(super) fn address_key(addr: &DirectAddress) -> String {
    format!("{} {}", addr.host.to_ascii_lowercase(), addr.port)
}

pub(super) fn address_text(addr: &DirectAddress) -> String {
    if addr.host.contains(':') {
        format!("[{}]:{}", addr.host, addr.port)
    } else {
        format!("{}:{}", addr.host, addr.port)
    }
}

pub(super) fn canonical_ip(value: &str) -> Option<String> {
    if is_ipv4(value) {
        return Some(value.to_owned());
    }
    if !value.contains(':') || !is_direct_host(value) {
        return None;
    }
    let ip: Ipv6Addr = value.parse().ok()?;
    Some(format_whatwg_ipv6(ip))
}

fn format_whatwg_ipv6(ip: Ipv6Addr) -> String {
    let segs = ip.segments();
    let mut best_start = None;
    let mut best_len = 0usize;
    let mut cur_start = None;
    let mut cur_len = 0usize;
    for (i, &seg) in segs.iter().enumerate() {
        if seg == 0 {
            if cur_start.is_none() {
                cur_start = Some(i);
                cur_len = 1;
            } else {
                cur_len += 1;
            }
            if cur_len > best_len && cur_len >= 2 {
                best_start = cur_start;
                best_len = cur_len;
            }
        } else {
            cur_start = None;
            cur_len = 0;
        }
    }
    let mut out = String::new();
    let mut i = 0;
    while i < 8 {
        if best_start == Some(i) {
            out.push_str("::");
            i += best_len;
            continue;
        }
        if i > 0 && !out.ends_with("::") {
            out.push(':');
        }
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{:x}", segs[i]);
        i += 1;
    }
    out
}

pub(super) fn is_listen_address(value: &str) -> bool {
    let Some(ip) = canonical_ip(value) else {
        return false;
    };
    if !ip.contains(':') {
        let first = ip
            .split('.')
            .next()
            .and_then(|p| p.parse::<u8>().ok())
            .unwrap_or(0);
        return first > 0 && first < 224;
    }
    if ip == "::" || ip.starts_with("::ffff:") {
        return false;
    }
    if ip.starts_with("ff")
        || ip.starts_with("fe8")
        || ip.starts_with("fe9")
        || ip.starts_with("fea")
        || ip.starts_with("feb")
    {
        return false;
    }
    true
}

fn is_interface_name(value: &str) -> bool {
    !value.is_empty()
        && utf16_len(value) <= MAX_INTERFACE_NAME
        && value.trim() == value
        && !value
            .chars()
            .any(|c| c <= '\u{001f}' || c == '\u{007f}' || c == '/' || c == ',')
}

pub(super) fn parse_listen_target(value: &Value) -> Option<DirectListenTarget> {
    let obj = value.as_object()?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "interface" | "family" | "address") {
            return None;
        }
    }
    if let Some(addr_val) = obj.get("address") {
        if obj.contains_key("interface") || obj.contains_key("family") {
            return None;
        }
        let addr = addr_val.as_str()?;
        if !is_listen_address(addr) {
            return None;
        }
        return Some(DirectListenTarget::Address {
            address: canonical_ip(addr)?,
        });
    }
    let name = obj.get("interface")?.as_str()?;
    if !is_interface_name(name) {
        return None;
    }
    match obj.get("family") {
        None => Some(DirectListenTarget::Interface {
            interface: name.to_owned(),
            family: None,
        }),
        Some(Value::String(fam)) if fam == "ipv4" || fam == "ipv6" => {
            Some(DirectListenTarget::Interface {
                interface: name.to_owned(),
                family: Some(fam.clone()),
            })
        }
        _ => None,
    }
}

pub(super) fn check_listen(value: &Value) -> Result<Option<Vec<DirectListenTarget>>, ()> {
    if value.is_null() {
        return Ok(None);
    }
    let arr = value.as_array().ok_or(())?;
    if arr.len() > MAX_LISTEN_TARGETS {
        return Err(());
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::with_capacity(arr.len());
    for entry in arr {
        let target = parse_listen_target(entry).ok_or(())?;
        let key = target.listen_text();
        if !seen.insert(key) {
            return Err(());
        }
        out.push(target);
    }
    Ok(Some(out))
}

pub(super) fn parse_direct_status(value: &Value) -> Option<DirectStatus> {
    let obj = value.as_object()?;
    let state = obj.get("state")?.as_str()?;
    if state == "off" {
        return Some(DirectStatus::Off);
    }
    let unavailable = match obj.get("unavailable") {
        None => Vec::new(),
        Some(val) => parse_unavailable_list(val)?,
    };
    let port = parse_port_val(obj.get("port")?)?;
    if state == "failed" {
        let reason = parse_failure_reason(obj.get("reason")?.as_str()?)?;
        return Some(DirectStatus::Failed {
            port,
            reason,
            unavailable,
        });
    }
    if state != "listening" {
        return None;
    }
    let on = match obj.get("on") {
        None => None,
        Some(val) => {
            let arr = val.as_array()?;
            if arr.len() > MAX_LISTED_ADDRESSES {
                return None;
            }
            let mut list = Vec::with_capacity(arr.len());
            for item in arr {
                let host = item.as_str()?;
                if !is_direct_host(host) {
                    return None;
                }
                list.push(host.to_owned());
            }
            Some(list)
        }
    };
    let raw_addrs = obj.get("addresses")?.as_array()?;
    if raw_addrs.len() > MAX_LISTED_ADDRESSES {
        return None;
    }
    let mut addresses = Vec::with_capacity(raw_addrs.len());
    for item in raw_addrs {
        addresses.push(parse_direct_address_val(item)?);
    }
    Some(DirectStatus::Listening {
        port,
        addresses,
        on,
        unavailable,
    })
}

fn parse_failure_reason(reason: &str) -> Option<&'static str> {
    match reason {
        "port_in_use" => Some("port_in_use"),
        "not_permitted" => Some("not_permitted"),
        "address_missing" => Some("address_missing"),
        "other" => Some("other"),
        _ => None,
    }
}

fn parse_unavailable_list(value: &Value) -> Option<Vec<DirectUnavailable>> {
    let arr = value.as_array()?;
    if arr.len() > MAX_LISTED_ADDRESSES {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object()?;
        let target = obj.get("target")?.as_str()?;
        let reason = parse_failure_reason(obj.get("reason")?.as_str()?)?;
        out.push(DirectUnavailable {
            target: target.to_owned(),
            reason,
        });
    }
    Some(out)
}

pub(super) struct ParsedOrigin {
    pub(super) origin: String,
    pub(super) scheme: &'static str,
    pub(super) hostname: String,
    pub(super) path_and_rest: String,
}

pub(super) fn parse_http_url(input: &str) -> Option<ParsedOrigin> {
    let (scheme, rest) = if let Some(r) = strip_ascii_prefix(input, "https://") {
        ("https", r)
    } else if let Some(r) = strip_ascii_prefix(input, "http://") {
        ("http", r)
    } else {
        return None;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let path_and_rest = &rest[authority_end..];
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }
    let (host_display, hostname, port_opt) = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']')?;
        let raw_ip = &after_open[..close];
        let tail = &after_open[close + 1..];
        let port_opt = parse_optional_origin_port(tail)?;
        let ip: Ipv6Addr = raw_ip.parse().ok()?;
        let canon = format_whatwg_ipv6(ip);
        (format!("[{canon}]"), canon, port_opt)
    } else {
        let (raw_host, port_opt) = match authority.rsplit_once(':') {
            Some((h, p)) => {
                if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let port: u16 = p.parse().ok()?;
                if port == 0 {
                    return None;
                }
                (h, Some(port))
            }
            None => (authority, None),
        };
        if raw_host.is_empty()
            || raw_host.contains(':')
            || raw_host.bytes().any(|b| b <= 0x20 || b >= 0x7f)
        {
            return None;
        }
        let lower = raw_host.to_ascii_lowercase();
        let valid_host = is_ipv4(&lower) || is_valid_origin_domain(&lower);
        if !valid_host {
            return None;
        }
        (lower.clone(), lower, port_opt)
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    let origin = match port_opt {
        Some(p) if p != default_port => format!("{scheme}://{host_display}:{p}"),
        _ => format!("{scheme}://{host_display}"),
    };
    Some(ParsedOrigin {
        origin,
        scheme,
        hostname,
        path_and_rest: path_and_rest.to_owned(),
    })
}

fn parse_optional_origin_port(tail: &str) -> Option<Option<u16>> {
    if tail.is_empty() {
        return Some(None);
    }
    let port_str = tail.strip_prefix(':')?;
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    (port != 0).then_some(Some(port))
}

fn is_valid_origin_domain(host: &str) -> bool {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() || trimmed.len() > MAX_HOST_NAME {
        return false;
    }
    trimmed.split('.').all(|label| {
        let b = label.as_bytes();
        !b.is_empty()
            && b.len() <= 63
            && b[0] != b'-'
            && b[b.len() - 1] != b'-'
            && b.iter()
                .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    })
}

fn strip_ascii_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

pub(super) fn relay_origin(url: &str) -> Option<String> {
    Some(parse_http_url(url)?.origin)
}

pub(super) fn own_relay_problem(url: &str) -> Option<&'static str> {
    let Some(parsed) = parse_http_url(url) else {
        return Some("address");
    };
    if parsed.origin != url {
        return Some("address");
    }
    let host = parsed.hostname.trim_end_matches('.');
    if host == "kettu.sh"
        || host.ends_with(".kettu.sh")
        || host == "kettu.page"
        || host.ends_with(".kettu.page")
    {
        return Some("kettu");
    }
    if parsed.scheme == "http" && !is_loopback_hostname(host) {
        return Some("http");
    }
    None
}

fn is_loopback_hostname(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") || host == "::1" {
        return true;
    }
    is_ipv4(host) && host.starts_with("127.")
}

struct ParsedRelayLink {
    url: String,
    key: Option<String>,
    pin: Option<String>,
}

fn parse_relay_link(text: &str) -> Option<ParsedRelayLink> {
    let trimmed = text.trim();
    let (address, fragment) = match trimmed.split_once('#') {
        Some((a, f)) => (a, Some(f)),
        None => (trimmed, None),
    };
    let parsed = parse_http_url(address)?;
    if !parsed.path_and_rest.is_empty() && parsed.path_and_rest != "/" {
        return None;
    }
    let Some(frag) = fragment else {
        return Some(ParsedRelayLink {
            url: parsed.origin,
            key: None,
            pin: None,
        });
    };
    let mut key = None;
    let mut pin = None;
    for pair in frag.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = decode_form_component(k)?;
        let v = decode_form_component(v)?;
        if k == "key" && key.is_none() {
            key = Some(v);
        } else if k == "pin" && pin.is_none() {
            pin = Some(v);
        }
    }
    if let Some(ref k) = key
        && !is_access_key(k)
    {
        return None;
    }
    if let Some(ref p) = pin
        && !is_relay_pin(p)
    {
        return None;
    }
    Some(ParsedRelayLink {
        url: parsed.origin,
        key,
        pin,
    })
}

fn decode_form_component(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = hex_digit(bytes[i + 1])?;
                let lo = hex_digit(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

fn parse_device_id_param(value: Option<&Value>) -> Result<String, &'static str> {
    let s = value.and_then(Value::as_str).ok_or(INVALID_REQUEST)?;
    if !is_device_id(s) {
        return Err(INVALID_REQUEST);
    }
    Ok(s.to_owned())
}

fn parse_start_port(value: Option<&Value>) -> Result<Option<u16>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let port = parse_port_val(val).ok_or(INVALID_REQUEST)?;
    if port < MIN_OWN_PORT {
        return Err(INVALID_REQUEST);
    }
    Ok(Some(port))
}

fn has_scheme_prefix(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once("://") else {
        return false;
    };
    let bytes = scheme.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_alphabetic()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
}

fn parse_relay_draft(field: &str, raw: &Value) -> Result<RelayDraft, &'static str> {
    let owned_obj;
    let data = if field == "addRelay"
        && let Some(addr) = raw.as_str()
    {
        let mut m = Map::new();
        m.insert("address".to_owned(), Value::String(addr.to_owned()));
        owned_obj = m;
        &owned_obj
    } else {
        raw.as_object().ok_or(INVALID_REQUEST)?
    };
    for key in data.keys() {
        if !matches!(key.as_str(), "id" | "address" | "name" | "key") {
            return Err(INVALID_REQUEST);
        }
    }
    let id = if field == "updateRelay" {
        let s = data
            .get("id")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        if !is_own_relay_id(s) {
            return Err(INVALID_REQUEST);
        }
        Some(s.to_owned())
    } else {
        if data.contains_key("id") {
            return Err(INVALID_REQUEST);
        }
        None
    };
    let address = data
        .get("address")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if utf16_len(address) > 2048 || address.contains(['\0', '\r', '\n']) {
        return Err(INVALID_REQUEST);
    }
    let raw_key = match data.get("key") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) if utf16_len(s) <= 2048 => s.trim(),
        Some(_) => return Err(INVALID_REQUEST),
    };
    let alias = normalize_own_relay_name(data.get("name")).map_err(|()| INVALID_REQUEST)?;
    let raw_address = address.trim();
    let candidate = if has_scheme_prefix(raw_address) {
        raw_address.to_owned()
    } else {
        format!("https://{raw_address}")
    };
    let target = parse_relay_link(&candidate).ok_or(INVALID_REQUEST)?;
    if let Some(problem) = own_relay_problem(&target.url) {
        return Err(match problem {
            "address" => "relay_address",
            "kettu" => "relay_kettu",
            "http" => "relay_http",
            _ => INVALID_REQUEST,
        });
    }
    let key_is_url = strip_ascii_prefix(raw_key, "https://").is_some()
        || strip_ascii_prefix(raw_key, "http://").is_some();
    let link = if key_is_url {
        let parsed_link = parse_relay_link(raw_key).ok_or(INVALID_REQUEST)?;
        if parsed_link.key.is_none()
            || parsed_link.url != target.url
            || (target.pin.is_some() && target.pin != parsed_link.pin)
        {
            return Err(INVALID_REQUEST);
        }
        Some(parsed_link)
    } else {
        None
    };
    let pin = link
        .as_ref()
        .and_then(|l| l.pin.clone())
        .or(target.pin.clone());
    if pin.is_some() && !target.url.starts_with("https:") {
        return Err(INVALID_REQUEST);
    }
    let typed = link
        .as_ref()
        .and_then(|l| l.key.as_deref())
        .unwrap_or(raw_key);
    let key = target
        .key
        .clone()
        .or_else(|| (!typed.is_empty()).then(|| typed.to_owned()));
    if let Some(ref k) = key
        && !is_access_key(k)
    {
        return Err(INVALID_REQUEST);
    }
    if field == "addRelay" && key.is_none() {
        return Err(INVALID_REQUEST);
    }
    if let Some(ref tk) = target.key
        && !typed.is_empty()
        && typed != tk
    {
        return Err(INVALID_REQUEST);
    }
    Ok(RelayDraft {
        id,
        url: target.url,
        pin,
        name: alias,
        key,
    })
}

fn parse_hosting_edit(data: &Map<String, Value>) -> Result<HostingEdit, &'static str> {
    let field = data
        .get("field")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    let needs_slot = field == "pool" || field == "move";
    if data.get("confirmed").and_then(Value::as_bool) != Some(true)
        || (!needs_slot && data.contains_key("slot"))
    {
        return Err(INVALID_REQUEST);
    }
    let value = data.get("value").ok_or(INVALID_REQUEST)?;
    match field {
        "relayMode" => {
            let mode = value.as_str().ok_or(INVALID_REQUEST)?;
            if mode == "priority" || mode == "auto" {
                return Ok(HostingEdit::RelayMode(mode.to_owned()));
            }
        }
        "name" => match value {
            Value::Null => return Ok(HostingEdit::Name(None)),
            Value::String(s)
                if is_device_name(s)
                    && !has_control_or_surrogate(s)
                    && !has_sensitive_marker(s) =>
            {
                return Ok(HostingEdit::Name(Some(s.clone())));
            }
            _ => {}
        },
        "preventSleep" => {
            let mode = value.as_str().ok_or(INVALID_REQUEST)?;
            if matches!(mode, "off" | "ac" | "always") {
                return Ok(HostingEdit::PreventSleep(mode.to_owned()));
            }
        }
        "direct" => {
            if let Some(b) = value.as_bool() {
                return Ok(HostingEdit::Direct(b));
            }
        }
        "directWeb" => {
            if let Some(b) = value.as_bool() {
                return Ok(HostingEdit::DirectWeb(b));
            }
        }
        "allowUserForwards" => {
            if let Some(b) = value.as_bool() {
                return Ok(HostingEdit::AllowUserForwards(b));
            }
        }
        "allowLanForwards" => {
            if let Some(b) = value.as_bool() {
                return Ok(HostingEdit::AllowLanForwards(b));
            }
        }
        "inboxConfirm" => {
            if let Some(b) = value.as_bool() {
                return Ok(HostingEdit::InboxConfirm(b));
            }
        }
        "discoverable" => {
            if let Some(b) = value.as_bool() {
                return Ok(HostingEdit::Discoverable(b));
            }
        }
        "addAddress" | "removeAddress" => {
            if let Some(s) = value.as_str()
                && utf16_len(s) <= 300
                && let Some(addr) = parse_address(s)
            {
                return Ok(if field == "addAddress" {
                    HostingEdit::AddAddress(addr)
                } else {
                    HostingEdit::RemoveAddress(addr)
                });
            }
        }
        "listen" => {
            if let Ok(listen) = check_listen(value) {
                return Ok(HostingEdit::Listen(listen));
            }
        }
        "inboxDir" => match value {
            Value::Null => return Ok(HostingEdit::InboxDir(None)),
            Value::String(s)
                if utf16_len(s) <= 4096
                    && Path::new(s).is_absolute()
                    && !s.chars().any(char::is_control)
                    && !s.split(['/', '\\']).any(|seg| seg == "..") =>
            {
                return Ok(HostingEdit::InboxDir(Some(s.clone())));
            }
            _ => {}
        },
        "inboxMinFree" => {
            if let Some(n) = json_safe_u64(value)
                && n <= INBOX_MIN_FREE_BYTES_MAX
            {
                return Ok(HostingEdit::InboxMinFree(n));
            }
        }
        "port" => {
            if let Some(p) = parse_port_val(value)
                && p >= MIN_OWN_PORT
            {
                return Ok(HostingEdit::Port(p));
            }
        }
        "pool" | "move" => {
            let slot = data
                .get("slot")
                .and_then(Value::as_str)
                .filter(|s| is_slot(s))
                .ok_or(INVALID_REQUEST)?;
            if field == "pool" {
                if let Some(b) = value.as_bool() {
                    return Ok(HostingEdit::Pool {
                        slot: slot.to_owned(),
                        value: b,
                    });
                }
            } else {
                if let Some(n) = json_safe_i64(value)
                    && (n == -1 || n == 1)
                {
                    return Ok(HostingEdit::Move {
                        slot: slot.to_owned(),
                        target: MoveTarget::Delta(n as i8),
                    });
                }
                if let Some(target_slot) = value.as_str()
                    && is_slot(target_slot)
                {
                    return Ok(HostingEdit::Move {
                        slot: slot.to_owned(),
                        target: MoveTarget::Slot(target_slot.to_owned()),
                    });
                }
            }
        }
        "addRelay" => return Ok(HostingEdit::AddRelay(parse_relay_draft(field, value)?)),
        "updateRelay" => return Ok(HostingEdit::UpdateRelay(parse_relay_draft(field, value)?)),
        "removeRelay" => {
            if let Some(id) = value.as_str()
                && is_own_relay_id(id)
            {
                return Ok(HostingEdit::RemoveRelay(id.to_owned()));
            }
        }
        "webhookRelayId" => match value {
            Value::Null => return Ok(HostingEdit::WebhookRelayId(None)),
            Value::String(id) if is_own_relay_id(id) => {
                return Ok(HostingEdit::WebhookRelayId(Some(id.clone())));
            }
            _ => {}
        },
        _ => {}
    }
    Err(INVALID_REQUEST)
}

pub(super) fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    match action {
        "status" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::Status)
        }
        "presence" => {
            check_allowed_keys(obj, &["action", "present"])?;
            let present = obj
                .get("present")
                .and_then(Value::as_bool)
                .ok_or(INVALID_REQUEST)?;
            Ok(ParsedRequest::Presence { present })
        }
        "configure" => {
            check_allowed_keys(
                obj,
                &["action", "confirmed", "field", "value", "slot", "revision"],
            )?;
            let edit = parse_hosting_edit(obj)?;
            let revision = if obj.contains_key("revision") {
                Some(require_positive_int(obj.get("revision"))?)
            } else {
                None
            };
            Ok(ParsedRequest::Configure { edit, revision })
        }
        "retryRelay" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::RetryRelay)
        }
        "measure" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::Measure)
        }
        "refreshPorts" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::RefreshPorts)
        }
        "listenChoices" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::ListenChoices)
        }
        "discovery" | "answerInbox" => {
            check_allowed_keys(obj, &["action", "requestId", "accept"])?;
            let _ = obj
                .get("accept")
                .and_then(Value::as_bool)
                .ok_or(INVALID_REQUEST)?;
            let _ = require_positive_int(obj.get("requestId"))?;
            Ok(if action == "discovery" {
                ParsedRequest::Discovery
            } else {
                ParsedRequest::AnswerInbox
            })
        }
        "disconnectForwards" => {
            check_allowed_keys(obj, &["action", "revision", "confirmed"])?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            let _ = require_positive_int(obj.get("revision"))?;
            Ok(ParsedRequest::DisconnectForwards)
        }
        "disconnectDevice" => {
            check_allowed_keys(obj, &["action", "deviceId", "confirmed", "revision"])?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            let _ = parse_device_id_param(obj.get("deviceId"))?;
            let _ = require_positive_int(obj.get("revision"))?;
            Ok(ParsedRequest::DisconnectDevice)
        }
        "start" => {
            check_allowed_keys(obj, &["action", "confirmed", "port"])?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            let _ = parse_start_port(obj.get("port"))?;
            Ok(ParsedRequest::Start)
        }
        "stop" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::Stop)
        }
        "invite" => {
            check_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::Invite)
        }
        "cancel" => {
            check_allowed_keys(obj, &["action", "codeId"])?;
            let _ = require_positive_int(obj.get("codeId"))?;
            Ok(ParsedRequest::Cancel)
        }
        "answer" => {
            check_allowed_keys(obj, &["action", "codeId", "requestId", "accept"])?;
            let _ = obj
                .get("accept")
                .and_then(Value::as_bool)
                .ok_or(INVALID_REQUEST)?;
            let _ = require_positive_int(obj.get("codeId"))?;
            let _ = require_positive_int(obj.get("requestId"))?;
            Ok(ParsedRequest::Answer)
        }
        "directWeb" => {
            check_allowed_keys(obj, &["action", "enabled", "confirmed", "revision"])?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            let enabled = obj
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or(INVALID_REQUEST)?;
            Ok(ParsedRequest::DirectWeb {
                enabled,
                revision: require_positive_int(obj.get("revision"))?,
            })
        }
        "reset" => {
            check_allowed_keys(obj, &["action", "revision", "confirmed"])?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            let _ = require_positive_int(obj.get("revision"))?;
            Ok(ParsedRequest::Reset)
        }
        "deviceActivity" => {
            check_allowed_keys(obj, &["action", "deviceId"])?;
            Ok(ParsedRequest::DeviceActivity {
                device_id: parse_device_id_param(obj.get("deviceId"))?,
            })
        }
        "renameDevice" => {
            check_allowed_keys(obj, &["action", "deviceId", "name", "revision"])?;
            let raw_name = obj
                .get("name")
                .and_then(Value::as_str)
                .ok_or(INVALID_REQUEST)?;
            let name = normalize_device_name(raw_name).ok_or(INVALID_REQUEST)?;
            if name != raw_name.trim()
                || has_control_or_surrogate(raw_name)
                || has_sensitive_marker(&name)
            {
                return Err(INVALID_REQUEST);
            }
            Ok(ParsedRequest::RenameDevice {
                device_id: parse_device_id_param(obj.get("deviceId"))?,
                name,
                revision: require_positive_int(obj.get("revision"))?,
            })
        }
        "revoke" => {
            check_allowed_keys(obj, &["action", "deviceId", "confirmed", "revision"])?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            Ok(ParsedRequest::Revoke {
                device_id: parse_device_id_param(obj.get("deviceId"))?,
                revision: require_positive_int(obj.get("revision"))?,
            })
        }
        "shortCode" => {
            check_allowed_keys(obj, &["action", "codeId", "confirmed"])?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            let _ = require_positive_int(obj.get("codeId"))?;
            Ok(ParsedRequest::ShortCode)
        }
        "copy" | "display" => {
            check_allowed_keys(obj, &["action", "codeId", "browserIndex", "linkRevision"])?;
            let _ = require_positive_int(obj.get("codeId"))?;
            if obj.contains_key("browserIndex") || obj.contains_key("linkRevision") {
                let _ = obj
                    .get("browserIndex")
                    .and_then(json_safe_u64)
                    .ok_or(INVALID_REQUEST)?;
                let _ = require_positive_int(obj.get("linkRevision"))?;
            }
            Ok(ParsedRequest::CopyOrDisplay)
        }
        _ => Err(INVALID_REQUEST),
    }
}

/// Masks common secret patterns in text shown in `deviceActivity` titles,
/// matching `src/shared/log/redact.ts`.
pub(super) fn redact_log_text(text: &str) -> String {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        vec![
            (
                Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)")
                    .unwrap(),
                "<redacted>",
            ),
            (
                Regex::new(r"\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}").unwrap(),
                "$1 <redacted>",
            ),
            (Regex::new(r"\bsk-[A-Za-z0-9_-]{16,}").unwrap(), "<redacted>"),
            (
                Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})")
                    .unwrap(),
                "<redacted>",
            ),
            (
                Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").unwrap(),
                "<redacted>",
            ),
            (
                Regex::new(r"\beyJ[A-Za-z0-9_-]{8,2048}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}")
                    .unwrap(),
                "<redacted>",
            ),
            (
                Regex::new(r#"(?i)(\b(?:api[_ -]?key|secret|token|passw(?:or)?d|pwd|credential|access[_ -]?key|private[_ -]?key)\b["']?\s*[:=]\s*["']?)[^\s"',;{}\[\]]+"#)
                    .unwrap(),
                "${1}<redacted>",
            ),
        ]
    });
    let mut out = text.to_owned();
    for (re, replacement) in rules {
        out = re.replace_all(&out, *replacement).into_owned();
    }
    if out.contains("://") && out.contains('@') {
        static URL_PASS: OnceLock<Regex> = OnceLock::new();
        let re = URL_PASS.get_or_init(|| {
            Regex::new(r"(?i)\b([a-z][a-z0-9+.-]{0,31}://[^\s:/@\x22']+:)\S+?@").unwrap()
        });
        out = re.replace_all(&out, "${1}<redacted>@").into_owned();
    }
    out
}
