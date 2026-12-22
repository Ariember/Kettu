//! Cross-platform parsers and aggregation rules for Linux procfs/sysfs/cgroup,
//! macOS `ioreg`/`netstat`/`pmset`/`osascript`, and Windows `netstat -e`/power/battery.

use std::collections::HashMap;
#[cfg(any(target_os = "linux", test))]
use std::collections::HashSet;

use serde_json::Value;

#[cfg(any(windows, test))]
use super::HostPowerLoadOutput;
use super::{
    AppleSmartBatteryOutput, HostBatteryOutput, MAX_SAFE_INTEGER_U64, MAX_SANE_MILLIWATTS,
    MAX_SANE_WATTS, RaplSampleData, build_host_power_load, round_watts, sane_watts,
};
#[cfg(any(target_os = "linux", test))]
use super::{BatteryPowerOutput, CgroupMemoryOutput, state_by_share};

#[cfg(any(target_os = "linux", test))]
const SECTOR_BYTES: u64 = 512;

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Default, Clone)]
pub(super) struct PowerSupplyRaw {
    pub supply_type: String,
    pub online: Option<String>,
    pub status: Option<String>,
    pub capacity: Option<String>,
    pub energy_now: Option<String>,
    pub energy_full: Option<String>,
    pub power_now: Option<String>,
    pub charge_now: Option<String>,
    pub charge_full: Option<String>,
    pub current_now: Option<String>,
    pub voltage_now: Option<String>,
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WindowsBatteryRateReading {
    pub charging: bool,
    pub discharging: bool,
    /// Signed rate in milliwatts from `BATTERY_STATUS.Rate`, or `None` for unknown/invalid.
    pub rate_mw: Option<i32>,
}

fn parse_safe_u64(raw: Option<&str>) -> Option<u64> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value = trimmed.parse::<u64>().ok()?;
    (value <= MAX_SAFE_INTEGER_U64).then_some(value)
}

#[cfg(any(target_os = "linux", test))]
fn parse_u64_ascii(raw: Option<&str>) -> Option<u64> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

#[cfg(any(target_os = "linux", test))]
fn parse_i64_ascii(raw: Option<&str>) -> Option<i64> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value = trimmed.parse::<i64>().ok()?;
    (value.unsigned_abs() <= MAX_SAFE_INTEGER_U64).then_some(value)
}

#[cfg(any(target_os = "linux", test))]
fn parse_f64_opt(raw: Option<&str>) -> Option<f64> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value = trimmed.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

fn is_indexed_prefix(name: &str, prefix: &str) -> bool {
    let Some(suffix) = name.strip_prefix(prefix) else {
        return false;
    };
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
}

fn upsert_counter(out: &mut Vec<(String, u64, u64)>, key: String, first: u64, second: u64) {
    if let Some(existing) = out.iter_mut().find(|(k, _, _)| k == &key) {
        existing.1 = first;
        existing.2 = second;
    } else {
        out.push((key, first, second));
    }
}

fn extract_ascii_digits_after(text: &str, needle: &str) -> Option<u64> {
    let start = text.find(needle)? + needle.len();
    let rest = &text[start..];
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    parse_safe_u64(Some(&rest[..digits_len]))
}

fn extract_ioreg_id(block: &str) -> Option<String> {
    let bytes = block.as_bytes();
    let mut i = 0;
    while i + 5 <= bytes.len() {
        let word_start = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if word_start
            && bytes[i].eq_ignore_ascii_case(&b'i')
            && bytes[i + 1].eq_ignore_ascii_case(&b'd')
            && bytes[i + 2] == b' '
            && bytes[i + 3] == b'0'
            && bytes[i + 4].eq_ignore_ascii_case(&b'x')
        {
            let hex_start = i + 5;
            let hex_len = bytes[hex_start..]
                .iter()
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            if hex_len > 0 {
                return Some(block[i + 3..hex_start + hex_len].to_string());
            }
        }
        i += 1;
    }
    None
}

/// Parses `ioreg -c IOBlockStorageDriver -r -k Statistics -d 1` into per-driver read/write bytes.
pub(super) fn parse_ioreg(text: &str) -> Vec<(String, u64, u64)> {
    let mut values = Vec::new();
    for block in text.split("+-o ").skip(1) {
        let Some(id) = extract_ioreg_id(block) else {
            continue;
        };
        let Some(read) = extract_ascii_digits_after(block, "\"Bytes (Read)\"=") else {
            continue;
        };
        let Some(written) = extract_ascii_digits_after(block, "\"Bytes (Write)\"=") else {
            continue;
        };
        upsert_counter(&mut values, id, read, written);
    }
    values
}

/// Parses macOS `netstat -ibn` `<Link#` rows for physical `en<n>` interfaces.
pub(super) fn parse_netstat(text: &str) -> Vec<(String, u64, u64)> {
    let mut values = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 8 || !fields[2].starts_with("<Link#") {
            continue;
        }
        let name = fields[0].strip_suffix('*').unwrap_or(fields[0]);
        if !is_indexed_prefix(name, "en") {
            continue;
        }
        let Some(received) = parse_safe_u64(Some(fields[fields.len() - 5])) else {
            continue;
        };
        let Some(sent) = parse_safe_u64(Some(fields[fields.len() - 2])) else {
            continue;
        };
        upsert_counter(&mut values, name.to_string(), received, sent);
    }
    values
}

/// Parses Windows `netstat -e`, taking the first row with a non-digit label and two counters.
pub(super) fn parse_netstat_e(text: &str) -> Vec<(String, u64, u64)> {
    for line in text.lines() {
        // Labels are localized. Split by whitespace without indexing into UTF-8 characters.
        let mut words = line.split_whitespace().rev();
        let (Some(d2), Some(d1), Some(label)) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        if !d1
            .bytes()
            .chain(d2.bytes())
            .all(|byte| byte.is_ascii_digit())
            || std::iter::once(label)
                .chain(words)
                .any(|word| word.bytes().any(|b| b.is_ascii_digit()))
        {
            continue;
        }
        return match (parse_safe_u64(Some(d1)), parse_safe_u64(Some(d2))) {
            (Some(received), Some(sent)) => vec![("all".to_string(), received, sent)],
            _ => Vec::new(),
        };
    }
    Vec::new()
}

fn extract_pmset_percent(line: &str) -> Option<u32> {
    let bytes = line.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'%' {
            continue;
        }
        let mut start = idx;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        if start < idx
            && let Ok(value) = line[start..idx].parse::<u32>()
        {
            return Some(value);
        }
    }
    None
}

fn extract_pmset_remaining_minutes(line: &str) -> Option<u32> {
    let pos = line.find(" remaining")?;
    let prefix = &line[..pos];
    let bytes = prefix.as_bytes();
    if bytes.len() < 4 {
        return None;
    }
    let min_start = bytes.len() - 2;
    if !bytes[min_start].is_ascii_digit() || !bytes[min_start + 1].is_ascii_digit() {
        return None;
    }
    if bytes[min_start - 1] != b':' {
        return None;
    }
    let mut hour_start = min_start - 1;
    while hour_start > 0 && bytes[hour_start - 1].is_ascii_digit() {
        hour_start -= 1;
    }
    if hour_start == min_start - 1 {
        return None;
    }
    let hours = prefix[hour_start..min_start - 1].parse::<u32>().ok()?;
    let mins = prefix[min_start..].parse::<u32>().ok()?;
    hours.checked_mul(60)?.checked_add(mins)
}

/// Parses macOS `pmset -g batt` for an internal battery.
pub(super) fn parse_pmset(text: &str) -> Option<HostBatteryOutput> {
    let line = text.lines().find(|row| row.contains("-InternalBattery"))?;
    let percent = extract_pmset_percent(line);
    let after_tab = line.find('\t').map(|idx| &line[idx + 1..]).unwrap_or(line);
    let state = after_tab
        .split(';')
        .nth(1)
        .map(|field| field.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let on_battery =
        text.to_ascii_lowercase().contains("'battery power'") || state == "discharging";
    let charging = !on_battery && (state == "charging" || state == "finishing charge");
    let minutes_left =
        extract_pmset_remaining_minutes(line).filter(|&mins| mins > 0 && (on_battery || charging));
    Some(HostBatteryOutput {
        percent,
        charging,
        on_battery,
        minutes_left,
    })
}

/// Parses signed 64-bit integers from IOKit, converting unsigned two's-complement 64-bit
/// values back to signed integers within JS safe-integer precision.
pub(super) fn parse_signed_int64(raw: Option<&str>) -> Option<i64> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value = if let Some(digits) = trimmed.strip_prefix('-') {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        trimmed.parse::<i64>().ok()?
    } else {
        if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        trimmed.parse::<u64>().ok()? as i64
    };
    (value.unsigned_abs() <= MAX_SAFE_INTEGER_U64).then_some(value)
}

fn mac_top_field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let quoted = format!("\"{key}\"");
    for line in text.lines() {
        let trimmed_end = line.trim_end_matches('\r');
        let Some(first_non_ws) = trimmed_end.find(|c: char| !c.is_ascii_whitespace()) else {
            continue;
        };
        if first_non_ws == 0 {
            continue;
        }
        let rest = &trimmed_end[first_non_ws..];
        let Some(after_key) = rest.strip_prefix(&quoted) else {
            continue;
        };
        let after_key = after_key.trim_start();
        let Some(after_eq) = after_key.strip_prefix('=') else {
            continue;
        };
        return Some(after_eq.trim());
    }
    None
}

fn mac_bool(raw: Option<&str>) -> Option<bool> {
    match raw {
        Some("Yes") => Some(true),
        Some("No") => Some(false),
        _ => None,
    }
}

fn mac_telemetry_dict(text: &str) -> Option<&str> {
    let rest = mac_top_field(text, "PowerTelemetryData")?;
    let inside = rest.strip_prefix('{')?;
    let end = inside.find('}')?;
    Some(&inside[..end])
}

fn mac_dict_field(dict: &str, key: &str) -> Option<i64> {
    let needle = format!("\"{key}\"");
    let start = dict.find(&needle)? + needle.len();
    let after_eq = dict[start..].trim_start().strip_prefix('=')?.trim_start();
    let bytes = after_eq.as_bytes();
    let mut len = 0;
    if bytes.first() == Some(&b'-') {
        len = 1;
    }
    while len < bytes.len() && bytes[len].is_ascii_digit() {
        len += 1;
    }
    if len == 0 || (len == 1 && bytes[0] == b'-') {
        return None;
    }
    parse_signed_int64(Some(&after_eq[..len]))
}

/// Parses `ioreg -rc AppleSmartBattery -d 1` into unprivileged system and battery power readings.
pub(super) fn parse_apple_smart_battery(text: &str) -> AppleSmartBatteryOutput {
    if !text.contains("AppleSmartBattery") {
        return AppleSmartBatteryOutput {
            absent: true,
            power: None,
        };
    }

    let battery_installed = mac_bool(mac_top_field(text, "BatteryInstalled"));
    let external_connected = mac_bool(mac_top_field(text, "ExternalConnected"));
    let is_charging = mac_bool(mac_top_field(text, "IsCharging"));
    let telemetry = mac_telemetry_dict(text);

    let mut battery_watts: Option<f64> = None;
    let mut battery_state: Option<&'static str> = None;
    if battery_installed != Some(false) {
        let voltage_mv = parse_signed_int64(mac_top_field(text, "Voltage"))
            .or_else(|| parse_signed_int64(mac_top_field(text, "AppleRawBatteryVoltage")));
        let amperage_ma = parse_signed_int64(mac_top_field(text, "InstantAmperage"))
            .or_else(|| parse_signed_int64(mac_top_field(text, "Amperage")));
        let mut signed_battery_watts: Option<f64> = None;
        if let (Some(v), Some(a)) = (voltage_mv, amperage_ma)
            && v > 0
        {
            signed_battery_watts = Some((v as f64 * a as f64) / 1_000_000.0);
        } else if let Some(dict) = telemetry
            && let Some(mw) = mac_dict_field(dict, "BatteryPower")
            && mw.unsigned_abs() <= u64::from(MAX_SANE_MILLIWATTS)
        {
            signed_battery_watts = Some(mw as f64 / 1_000.0);
        }

        if let Some(signed_w) = signed_battery_watts
            && signed_w.is_finite()
            && signed_w.abs() <= MAX_SANE_WATTS
        {
            let magnitude = round_watts(signed_w.abs());
            battery_watts = Some(magnitude);
            battery_state = if magnitude == 0.0 {
                Some("idle")
            } else if signed_w > 0.0 {
                Some("charging")
            } else {
                Some("discharging")
            };
        }
    }

    let mut system_watts: Option<f64> = None;
    if let Some(dict) = telemetry {
        if let Some(load_mw) = mac_dict_field(dict, "SystemLoad")
            && load_mw > 0
            && load_mw as u64 <= u64::from(MAX_SANE_MILLIWATTS)
        {
            system_watts = Some(load_mw as f64 / 1_000.0);
        } else if let Some(in_mw) = mac_dict_field(dict, "SystemPowerIn")
            && in_mw > 0
            && in_mw as u64 <= u64::from(MAX_SANE_MILLIWATTS)
            && external_connected == Some(true)
            && is_charging != Some(true)
            && battery_state == Some("idle")
        {
            system_watts = Some(in_mw as f64 / 1_000.0);
        }
    }

    AppleSmartBatteryOutput {
        absent: false,
        power: build_host_power_load(system_watts, None, battery_watts, battery_state),
    }
}

/// Parses JSON array output from macOS `osascript` volume available capacity probe.
pub(super) fn parse_mac_available(text: &str, count: usize) -> Result<Vec<Option<u64>>, String> {
    let parsed: Value = serde_json::from_str(text)
        .map_err(|_| "Invalid macOS purgeable space JSON output".to_string())?;
    let Some(items) = parsed.as_array() else {
        return Ok(vec![None; count]);
    };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let value = items.get(i).and_then(Value::as_f64).and_then(|v| {
            if v.is_finite() && v > 0.0 && v <= MAX_SAFE_INTEGER_U64 as f64 {
                Some(v.round() as u64)
            } else {
                None
            }
        });
        out.push(value);
    }
    Ok(out)
}

/// Computes CPU package power in watts between two consecutive Linux RAPL snapshots.
pub(super) fn rapl_watts(
    from: Option<&RaplSampleData>,
    to: Option<&RaplSampleData>,
) -> Option<f64> {
    let (from, to) = (from?, to?);
    if to.at <= from.at {
        return None;
    }
    let seconds = (to.at - from.at) as f64 / 1_000.0;
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let before_map: HashMap<&str, (u64, Option<u64>)> = from
        .packages
        .iter()
        .map(|(k, pkg)| (k.as_str(), (pkg.energy_uj, pkg.max_energy_range_uj)))
        .collect();

    let mut total_delta_uj: u128 = 0;
    let mut shared: u32 = 0;
    for (key, after) in &to.packages {
        let Some(&(before_uj, before_max)) = before_map.get(key.as_str()) else {
            continue;
        };
        let delta_uj: u128 = if after.energy_uj >= before_uj {
            u128::from(after.energy_uj - before_uj)
        } else {
            let max_range = after
                .max_energy_range_uj
                .filter(|&v| v > 0)
                .or_else(|| before_max.filter(|&v| v > 0))?;
            if before_uj <= max_range && after.energy_uj <= max_range {
                u128::from(max_range - before_uj) + u128::from(after.energy_uj)
            } else {
                return None;
            }
        };
        total_delta_uj = total_delta_uj.saturating_add(delta_uj);
        shared += 1;
    }
    if shared == 0 || total_delta_uj == 0 {
        return None;
    }
    sane_watts(Some((total_delta_uj as f64) / 1_000_000.0 / seconds), false)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = parse_u64_ascii(rest.split_whitespace().next());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = parse_u64_ascii(rest.split_whitespace().next());
        }
        if total_kb.is_some() && avail_kb.is_some() {
            break;
        }
    }
    let total = total_kb?.checked_mul(1024)?;
    let avail = avail_kb?.checked_mul(1024)?;
    if total == 0 {
        return None;
    }
    Some((total, avail))
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_proc_stat_cpu(text: &str) -> Option<(u64, u64)> {
    let line = text
        .lines()
        .find(|row| row.starts_with("cpu ") || row.starts_with("cpu\t"))?;
    let mut parts = line.split_whitespace();
    let _label = parts.next()?;
    let user = parse_u64_ascii(parts.next())?;
    let nice = parse_u64_ascii(parts.next())?;
    let system = parse_u64_ascii(parts.next())?;
    let idle = parse_u64_ascii(parts.next())?;
    let iowait = parse_u64_ascii(parts.next()).unwrap_or(0);
    let irq = parse_u64_ascii(parts.next()).unwrap_or(0);
    let softirq = parse_u64_ascii(parts.next()).unwrap_or(0);
    let steal = parse_u64_ascii(parts.next()).unwrap_or(0);
    let busy = user
        .saturating_add(nice)
        .saturating_add(system)
        .saturating_add(irq)
        .saturating_add(softirq)
        .saturating_add(steal);
    let total = busy.saturating_add(idle).saturating_add(iowait);
    Some((busy, total))
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_cpu_max(text: &str) -> Option<f64> {
    let mut parts = text.split_whitespace();
    let quota_str = parts.next()?;
    if quota_str == "max" {
        return None;
    }
    let quota = quota_str.parse::<f64>().ok()?;
    let period = match parts.next() {
        Some(raw) => raw.parse::<f64>().ok()?,
        None => 100_000.0,
    };
    if !period.is_finite() || period <= 0.0 {
        return None;
    }
    let cores = quota / period;
    (cores.is_finite() && cores > 0.0).then_some(cores)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_cpu_usage(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("usage_usec")
            && rest.starts_with(|c: char| c.is_ascii_whitespace())
        {
            return parse_u64_ascii(rest.split_whitespace().next());
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_cgroup_memory(
    max: &str,
    current: &str,
    stat_text: &str,
) -> Option<CgroupMemoryOutput> {
    let limit = max.trim();
    if limit == "max" {
        return None;
    }
    let total = parse_u64_ascii(Some(limit))?;
    let now = parse_u64_ascii(Some(current))?;
    if total == 0 {
        return None;
    }
    let mut inactive = 0u64;
    for line in stat_text.lines() {
        if let Some(rest) = line.strip_prefix("inactive_file")
            && rest.starts_with(|c: char| c.is_ascii_whitespace())
            && let Some(val) = parse_u64_ascii(rest.split_whitespace().next())
        {
            inactive = val;
            break;
        }
    }
    let used = now.saturating_sub(inactive).min(total);
    let available = ((total.saturating_sub(used)) as f64 / total as f64) * 100.0;
    Some(CgroupMemoryOutput {
        used,
        total,
        state: state_by_share(available),
    })
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_diskstats(text: &str, disks: &HashSet<String>) -> Vec<(String, u64, u64)> {
    let mut values = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(&name) = fields.get(2) else {
            continue;
        };
        if !disks.contains(name) {
            continue;
        }
        let Some(read_sectors) = parse_safe_u64(fields.get(5).copied()) else {
            continue;
        };
        let Some(write_sectors) = parse_safe_u64(fields.get(9).copied()) else {
            continue;
        };
        if let (Some(read_bytes), Some(write_bytes)) = (
            read_sectors.checked_mul(SECTOR_BYTES),
            write_sectors.checked_mul(SECTOR_BYTES),
        ) {
            upsert_counter(&mut values, name.to_string(), read_bytes, write_bytes);
        }
    }
    values
}

#[cfg(any(target_os = "linux", test))]
fn is_major_minor(device: &str) -> bool {
    let Some((major, minor)) = device.split_once(':') else {
        return false;
    };
    !major.is_empty()
        && !minor.is_empty()
        && major.bytes().all(|b| b.is_ascii_digit())
        && minor.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_io_stat(text: &str) -> Vec<(String, u64, u64)> {
    let mut values = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(device) = parts.next() else {
            continue;
        };
        if !is_major_minor(device) {
            continue;
        }
        let mut rbytes = None;
        let mut wbytes = None;
        for pair in parts {
            if let Some(raw) = pair.strip_prefix("rbytes=") {
                rbytes = parse_safe_u64(Some(raw));
            } else if let Some(raw) = pair.strip_prefix("wbytes=") {
                wbytes = parse_safe_u64(Some(raw));
            }
        }
        if let (Some(read), Some(written)) = (rbytes, wbytes) {
            upsert_counter(&mut values, device.to_string(), read, written);
        }
    }
    values
}

#[cfg(any(target_os = "linux", test))]
fn is_loopback(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("lo") else {
        return false;
    };
    rest.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_net_dev(
    text: &str,
    physical: Option<&HashSet<String>>,
) -> Vec<(String, u64, u64)> {
    let mut values = Vec::new();
    for line in text.lines() {
        let Some((left, right)) = line.split_once(':') else {
            continue;
        };
        let name = left.trim();
        if name.is_empty() {
            continue;
        }
        if let Some(allowed) = physical {
            if !allowed.contains(name) {
                continue;
            }
        } else if is_loopback(name) {
            continue;
        }
        let fields: Vec<&str> = right.split_whitespace().collect();
        let Some(received) = parse_safe_u64(fields.first().copied()) else {
            continue;
        };
        let Some(sent) = parse_safe_u64(fields.get(8).copied()) else {
            continue;
        };
        upsert_counter(&mut values, name.to_string(), received, sent);
    }
    values
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_supplies(supplies: &[PowerSupplyRaw]) -> Option<HostBatteryOutput> {
    let batteries: Vec<&PowerSupplyRaw> = supplies
        .iter()
        .filter(|supply| supply.supply_type.trim() == "Battery")
        .collect();
    if batteries.is_empty() {
        return None;
    }

    let mut now = 0.0f64;
    let mut full = 0.0f64;
    let mut rate = 0.0f64;
    let mut capacities = 0.0f64;
    let mut counted = 0u32;

    for battery in &batteries {
        let energy = parse_f64_opt(battery.energy_now.as_deref())
            .or_else(|| parse_f64_opt(battery.charge_now.as_deref()));
        let top = parse_f64_opt(battery.energy_full.as_deref())
            .or_else(|| parse_f64_opt(battery.charge_full.as_deref()));
        let flow = parse_f64_opt(battery.power_now.as_deref())
            .or_else(|| parse_f64_opt(battery.current_now.as_deref()));
        if let (Some(e), Some(t)) = (energy, top)
            && t > 0.0
        {
            now += e;
            full += t;
        }
        if let Some(f) = flow {
            rate += f.abs();
        }
        if let Some(cap) = parse_f64_opt(battery.capacity.as_deref()) {
            capacities += cap;
            counted += 1;
        }
    }

    let statuses: Vec<&str> = batteries
        .iter()
        .map(|battery| battery.status.as_deref().map(str::trim).unwrap_or(""))
        .collect();
    let mains: Vec<&PowerSupplyRaw> = supplies
        .iter()
        .filter(|supply| supply.supply_type.trim() == "Mains")
        .collect();
    let on_mains = mains
        .iter()
        .any(|supply| supply.online.as_deref().map(str::trim) == Some("1"));
    let discharging = statuses.contains(&"Discharging");
    let on_battery = if !mains.is_empty() {
        !on_mains && discharging
    } else {
        discharging
    };
    let charging = !on_battery && statuses.contains(&"Charging");

    let percent = if full > 0.0 {
        Some(((now / full) * 100.0).round().clamp(0.0, 100.0) as u32)
    } else if counted > 0 {
        Some((capacities / counted as f64).round().clamp(0.0, 100.0) as u32)
    } else {
        None
    };

    let minutes_left = if rate > 0.0 && full > 0.0 {
        let raw_mins = if on_battery {
            Some(((now / rate) * 60.0).round())
        } else if charging {
            Some((((full - now) / rate) * 60.0).round())
        } else {
            None
        };
        raw_mins.and_then(|m| {
            if m.is_finite() && m > 0.0 && m <= u32::MAX as f64 {
                Some(m as u32)
            } else {
                None
            }
        })
    } else {
        None
    };

    Some(HostBatteryOutput {
        percent,
        charging,
        on_battery,
        minutes_left,
    })
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_supplies_power(supplies: &[PowerSupplyRaw]) -> Option<BatteryPowerOutput> {
    let batteries: Vec<&PowerSupplyRaw> = supplies
        .iter()
        .filter(|supply| supply.supply_type.trim() == "Battery")
        .collect();
    if batteries.is_empty() {
        return None;
    }

    let mains: Vec<&PowerSupplyRaw> = supplies
        .iter()
        .filter(|supply| supply.supply_type.trim() == "Mains")
        .collect();
    let on_mains = mains
        .iter()
        .any(|supply| supply.online.as_deref().map(str::trim) == Some("1"));

    let mut net_watts = 0.0f64;
    let mut measured = 0u32;

    for battery in &batteries {
        let raw_watts = if let Some(power_uw) = parse_i64_ascii(battery.power_now.as_deref()) {
            Some(power_uw as f64 / 1_000_000.0)
        } else if let (Some(voltage_uv), Some(current_ua)) = (
            parse_i64_ascii(battery.voltage_now.as_deref()),
            parse_i64_ascii(battery.current_now.as_deref()),
        ) && voltage_uv > 0
        {
            Some((voltage_uv as f64 * current_ua as f64) / 1_000_000_000_000.0)
        } else {
            None
        };

        let Some(raw_watts) = raw_watts else {
            continue;
        };
        if !raw_watts.is_finite() || raw_watts.abs() > MAX_SANE_WATTS {
            continue;
        }

        let status = battery.status.as_deref().map(str::trim).unwrap_or("");
        let magnitude = raw_watts.abs();
        match status {
            "Charging" => {
                net_watts += magnitude;
                measured += 1;
            }
            "Discharging" => {
                net_watts -= magnitude;
                measured += 1;
            }
            "Full" | "Not charging" => {
                if round_watts(magnitude) == 0.0 {
                    measured += 1;
                } else if raw_watts < 0.0 {
                    net_watts -= magnitude;
                    measured += 1;
                } else {
                    net_watts += magnitude;
                    measured += 1;
                }
            }
            _ => {
                if round_watts(magnitude) == 0.0 {
                    measured += 1;
                } else if raw_watts < 0.0 || (!mains.is_empty() && !on_mains) {
                    net_watts -= magnitude;
                    measured += 1;
                }
            }
        }
    }

    if measured == 0 {
        return None;
    }
    let battery_watts = sane_watts(Some(net_watts.abs()), true)?;
    let battery_state = if battery_watts == 0.0 {
        "idle"
    } else if net_watts > 0.0 {
        "charging"
    } else {
        "discharging"
    };
    Some(BatteryPowerOutput {
        battery_watts,
        battery_state,
    })
}

#[cfg(any(windows, test))]
pub(super) fn parse_windows_power_status(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    battery_life_time_secs: u32,
) -> super::WindowsBatteryOutput {
    // 255 = unknown, bit 7 (128) = no system battery.
    if battery_flag == 255 || (battery_flag & 128) != 0 {
        return super::WindowsBatteryOutput {
            supported: true,
            present: false,
            battery: None,
        };
    }

    let on_battery = ac_line_status == 0;
    // Bit 3 (8) = charging.
    let charging = !on_battery && (battery_flag & 8) != 0;
    let percent = (battery_life_percent <= 100).then_some(u32::from(battery_life_percent));
    let minutes_left =
        if on_battery && battery_life_time_secs != u32::MAX && battery_life_time_secs > 0 {
            let mins = ((battery_life_time_secs as f64) / 60.0).round() as u32;
            (mins > 0).then_some(mins)
        } else {
            None
        };

    super::WindowsBatteryOutput {
        supported: true,
        present: true,
        battery: Some(HostBatteryOutput {
            percent,
            charging,
            on_battery,
            minutes_left,
        }),
    }
}

#[cfg(any(windows, test))]
pub(super) fn aggregate_windows_battery_rates(
    readings: &[WindowsBatteryRateReading],
) -> Option<HostPowerLoadOutput> {
    let mut net_mw: i64 = 0;
    let mut measured = 0u32;

    for reading in readings {
        let Some(rate) = reading.rate_mw else {
            continue;
        };
        // `BATTERY_UNKNOWN_RATE` is `0x8000_0000` (`i32::MIN`).
        if rate == i32::MIN {
            continue;
        }
        let abs_mw = rate.unsigned_abs();
        if abs_mw > MAX_SANE_MILLIWATTS {
            continue;
        }

        if reading.charging && !reading.discharging {
            if rate < 0 {
                continue;
            }
            net_mw += i64::from(abs_mw);
            measured += 1;
        } else if reading.discharging && !reading.charging {
            net_mw -= i64::from(abs_mw);
            measured += 1;
        } else if !reading.charging && !reading.discharging {
            if rate == 0 {
                measured += 1;
            } else if rate > 0 {
                net_mw += i64::from(abs_mw);
                measured += 1;
            } else {
                net_mw -= i64::from(abs_mw);
                measured += 1;
            }
        }
    }

    if measured == 0 {
        return None;
    }
    let watts = (net_mw.unsigned_abs() as f64) / 1_000.0;
    let rounded = sane_watts(Some(watts), true)?;
    let state = if rounded == 0.0 {
        "idle"
    } else if net_mw > 0 {
        "charging"
    } else {
        "discharging"
    };
    build_host_power_load(None, None, Some(rounded), Some(state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_load::RaplPackageData;

    #[test]
    fn parses_ioreg_netstat_and_netstat_e() {
        let ioreg = "\
+-o IOBlockStorageDriver  <class IOBlockStorageDriver, id 0x1000003a1, registered>
    \"Statistics\" = {\"Bytes (Read)\"=123456,\"Bytes (Write)\"=654321}
+-o IOBlockStorageDriver  <class IOBlockStorageDriver, id 0x1000003a2, registered>
    \"Statistics\" = {\"Bytes (Read)\"=100}
";
        assert_eq!(
            parse_ioreg(ioreg),
            vec![("0x1000003a1".to_string(), 123_456, 654_321)]
        );

        let netstat = "\
Name       Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll
lo0        16384 <Link#1>                        100000     0   99999999   100000     0   99999999     0
en0*       1500  <Link#4>      aa:bb:cc:dd:ee:ff   1200     0    1000000      800     0     500000     0
en1        1500  <Link#5>                           200     0     250000      100     0      50000     0
utun0      1380  <Link#8>                           999     0     999999      999     0     999999     0
en0        1500  192.168.1     192.168.1.10        1200     0    1000000      800     0     500000     0
";
        assert_eq!(
            parse_netstat(netstat),
            vec![
                ("en0".to_string(), 1_000_000, 500_000),
                ("en1".to_string(), 250_000, 50_000),
            ]
        );

        let netstat_e_en = "Interface Statistics\r\n\r\n                           Received            Sent\r\n\r\nBytes                 12345     6789\r\nUnicast packets               1000            500\r\n";
        assert_eq!(
            parse_netstat_e(netstat_e_en),
            vec![("all".to_string(), 12_345, 6_789)]
        );
        let netstat_e_zh = "接口统计\r\n\r\n字节                  987654     123456\r\n";
        assert_eq!(
            parse_netstat_e(netstat_e_zh),
            vec![("all".to_string(), 987_654, 123_456)]
        );
        assert!(parse_netstat_e("Interface Statistics\r\n").is_empty());
    }

    #[test]
    fn parses_pmset_and_apple_smart_battery() {
        let discharging = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1234)\t45%; discharging; 3:12 remaining present: true\n";
        assert_eq!(
            parse_pmset(discharging),
            Some(HostBatteryOutput {
                percent: Some(45),
                charging: false,
                on_battery: true,
                minutes_left: Some(192),
            })
        );

        let charged = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1234)\t100%; charged; 0:00 remaining present: true\n";
        assert_eq!(
            parse_pmset(charged),
            Some(HostBatteryOutput {
                percent: Some(100),
                charging: false,
                on_battery: false,
                minutes_left: None,
            })
        );
        assert_eq!(parse_pmset("Now drawing from 'AC Power'\n"), None);

        // Unsigned two's-complement 64-bit value (-1500 mA).
        assert_eq!(
            parse_signed_int64(Some("18446744073709550116")),
            Some(-1500)
        );
        assert_eq!(parse_signed_int64(Some("-2500")), Some(-2500));

        let mac_batt = "\
+-o AppleSmartBattery  <class AppleSmartBattery>
    \"BatteryInstalled\" = Yes
    \"ExternalConnected\" = No
    \"IsCharging\" = No
    \"Voltage\" = 12000
    \"InstantAmperage\" = 18446744073709550116
    \"PowerTelemetryData\" = {\"SystemLoad\"=22400,\"SystemPowerIn\"=0}
";
        let parsed = parse_apple_smart_battery(mac_batt);
        assert!(!parsed.absent);
        assert_eq!(
            parsed.power,
            Some(HostPowerLoadOutput {
                system_watts: Some(22.4),
                cpu_watts: None,
                battery_watts: Some(18.0),
                battery_state: Some("discharging"),
            })
        );

        // SystemPowerIn only counts when external power is connected and battery is idle.
        let idle_ac = "\
+-o AppleSmartBattery  <class AppleSmartBattery>
    \"BatteryInstalled\" = Yes
    \"ExternalConnected\" = Yes
    \"IsCharging\" = No
    \"Voltage\" = 12000
    \"InstantAmperage\" = 0
    \"PowerTelemetryData\" = {\"SystemPowerIn\"=15200}
";
        let parsed_ac = parse_apple_smart_battery(idle_ac);
        assert_eq!(
            parsed_ac.power,
            Some(HostPowerLoadOutput {
                system_watts: Some(15.2),
                cpu_watts: None,
                battery_watts: Some(0.0),
                battery_state: Some("idle"),
            })
        );

        let absent = parse_apple_smart_battery("");
        assert!(absent.absent);
        assert!(absent.power.is_none());
    }

    #[test]
    fn computes_rapl_watts_including_wraparound_and_guards() {
        let from = RaplSampleData {
            at: 1_000,
            packages: vec![(
                "intel-rapl:0".to_string(),
                RaplPackageData {
                    energy_uj: 95_000_000,
                    max_energy_range_uj: Some(100_000_000),
                },
            )],
        };
        let to = RaplSampleData {
            at: 3_000,
            packages: vec![(
                "intel-rapl:0".to_string(),
                RaplPackageData {
                    energy_uj: 25_000_000,
                    max_energy_range_uj: Some(100_000_000),
                },
            )],
        };
        assert_eq!(rapl_watts(Some(&from), Some(&to)), Some(15.0));

        // Counter reset without max_energy_range_uj returns None.
        let no_max_from = RaplSampleData {
            at: 1_000,
            packages: vec![(
                "intel-rapl:0".to_string(),
                RaplPackageData {
                    energy_uj: 50_000_000,
                    max_energy_range_uj: None,
                },
            )],
        };
        let no_max_to = RaplSampleData {
            at: 3_000,
            packages: vec![(
                "intel-rapl:0".to_string(),
                RaplPackageData {
                    energy_uj: 10_000_000,
                    max_energy_range_uj: None,
                },
            )],
        };
        assert_eq!(rapl_watts(Some(&no_max_from), Some(&no_max_to)), None);
        assert_eq!(rapl_watts(None, Some(&to)), None);
    }

    #[test]
    fn parses_meminfo_and_proc_stat() {
        let mem = "MemTotal:       16384000 kB\nMemFree:         1000000 kB\nMemAvailable:    4096000 kB\n";
        assert_eq!(
            parse_meminfo(mem),
            Some((16_384_000 * 1024, 4_096_000 * 1024))
        );
        assert_eq!(parse_meminfo("MemTotal: 0 kB\nMemAvailable: 0 kB\n"), None);
        assert_eq!(parse_meminfo("MemTotal: 1000 kB\n"), None);

        let stat = "cpu  100 20 50 1000 30 5 10 15 0 0\ncpu0 50 10 25 500 15 2 5 7 0 0\n";
        assert_eq!(parse_proc_stat_cpu(stat), Some((200, 1230)));
    }

    #[test]
    fn parses_cgroup_cpu_memory_and_io() {
        assert_eq!(parse_cpu_max("max 100000\n"), None);
        assert_eq!(parse_cpu_max("250000 100000\n"), Some(2.5));
        assert_eq!(
            parse_cpu_usage("usage_usec 987654\nuser_usec 500\n"),
            Some(987_654)
        );

        assert_eq!(
            parse_cgroup_memory("max\n", "100\n", "inactive_file 50\n"),
            None
        );
        let mem = parse_cgroup_memory(
            "1000000000\n",
            "850000000\n",
            "anon 100\ninactive_file 50000000\n",
        )
        .expect("cgroup memory should parse");
        assert_eq!(mem.used, 800_000_000);
        assert_eq!(mem.total, 1_000_000_000);
        assert_eq!(mem.state, "plenty");

        let io =
            "8:0 rbytes=1024 wbytes=2048 rios=1\nmalformed line\n259:0 rbytes=500 wbytes=750\n";
        assert_eq!(
            parse_io_stat(io),
            vec![
                ("8:0".to_string(), 1024, 2048),
                ("259:0".to_string(), 500, 750),
            ]
        );
    }

    #[test]
    fn parses_diskstats_and_net_dev() {
        let disks = HashSet::from(["nvme0n1".to_string(), "sda".to_string()]);
        let diskstats = "\
 259       0 nvme0n1 10 0 100 0 20 0 250 0 0 0 0
 259       1 nvme0n1p1 10 0 100 0 20 0 250 0 0 0 0
   8       0 sda 1 0 4 0 2 0 8 0 0 0 0
";
        assert_eq!(
            parse_diskstats(diskstats, &disks),
            vec![
                ("nvme0n1".to_string(), 51_200, 128_000),
                ("sda".to_string(), 2_048, 4_096),
            ]
        );

        let netdev = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 999999   100 0 0 0 0 0 0 999999 100 0 0 0 0 0 0
  eth0: 12345    10  0 0 0 0 0 0 67890  20  0 0 0 0 0 0
  tun0: 55555    10  0 0 0 0 0 0 44444  20  0 0 0 0 0 0
";
        let physical = HashSet::from(["eth0".to_string()]);
        assert_eq!(
            parse_net_dev(netdev, Some(&physical)),
            vec![("eth0".to_string(), 12_345, 67_890)]
        );
        assert_eq!(
            parse_net_dev(netdev, None),
            vec![
                ("eth0".to_string(), 12_345, 67_890),
                ("tun0".to_string(), 55_555, 44_444),
            ]
        );
    }

    #[test]
    fn parses_linux_supplies_and_power() {
        let supplies = vec![
            PowerSupplyRaw {
                supply_type: "Mains\n".to_string(),
                online: Some("0\n".to_string()),
                ..PowerSupplyRaw::default()
            },
            PowerSupplyRaw {
                supply_type: "Battery\n".to_string(),
                status: Some("Discharging\n".to_string()),
                energy_now: Some("30000000\n".to_string()),
                energy_full: Some("60000000\n".to_string()),
                power_now: Some("15000000\n".to_string()),
                ..PowerSupplyRaw::default()
            },
        ];
        let battery = parse_supplies(&supplies).expect("battery should parse");
        assert_eq!(
            battery,
            HostBatteryOutput {
                percent: Some(50),
                charging: false,
                on_battery: true,
                minutes_left: Some(120),
            }
        );

        let power = parse_supplies_power(&supplies).expect("battery power should parse");
        assert_eq!(power.battery_watts, 15.0);
        assert_eq!(power.battery_state, "discharging");

        // Fallback to voltage_now * current_now when power_now is absent.
        let vc_supplies = vec![PowerSupplyRaw {
            supply_type: "Battery".to_string(),
            status: Some("Charging".to_string()),
            voltage_now: Some("12000000".to_string()),
            current_now: Some("2000000".to_string()),
            ..PowerSupplyRaw::default()
        }];
        let vc_power = parse_supplies_power(&vc_supplies).expect("V*I battery power should parse");
        assert_eq!(vc_power.battery_watts, 24.0);
        assert_eq!(vc_power.battery_state, "charging");
    }

    #[test]
    fn parses_windows_power_status_and_battery_rates() {
        // Desktop without battery.
        let desktop = parse_windows_power_status(1, 128, 255, u32::MAX);
        assert!(desktop.supported);
        assert!(!desktop.present);
        assert!(desktop.battery.is_none());

        // Laptop discharging with estimate.
        let discharging = parse_windows_power_status(0, 1, 64, 5400);
        assert!(discharging.present);
        assert_eq!(
            discharging.battery,
            Some(HostBatteryOutput {
                percent: Some(64),
                charging: false,
                on_battery: true,
                minutes_left: Some(90),
            })
        );

        // Laptop on AC charging.
        let charging = parse_windows_power_status(1, 9, 82, u32::MAX);
        assert_eq!(
            charging.battery,
            Some(HostBatteryOutput {
                percent: Some(82),
                charging: true,
                on_battery: false,
                minutes_left: None,
            })
        );

        // Aggregate rates ignore BATTERY_UNKNOWN_RATE (i32::MIN) and implausible spikes.
        assert_eq!(
            aggregate_windows_battery_rates(&[
                WindowsBatteryRateReading {
                    charging: false,
                    discharging: true,
                    rate_mw: Some(i32::MIN),
                },
                WindowsBatteryRateReading {
                    charging: true,
                    discharging: false,
                    rate_mw: Some(3_000_000),
                },
            ]),
            None
        );

        let discharging_power = aggregate_windows_battery_rates(&[WindowsBatteryRateReading {
            charging: false,
            discharging: true,
            rate_mw: Some(-18_450),
        }])
        .expect("discharging power should parse");
        assert_eq!(discharging_power.battery_watts, Some(18.5));
        assert_eq!(discharging_power.battery_state, Some("discharging"));
        assert_eq!(discharging_power.system_watts, None);
        assert_eq!(discharging_power.cpu_watts, None);

        let idle_power = aggregate_windows_battery_rates(&[WindowsBatteryRateReading {
            charging: false,
            discharging: false,
            rate_mw: Some(0),
        }])
        .expect("idle battery power should parse");
        assert_eq!(idle_power.battery_watts, Some(0.0));
        assert_eq!(idle_power.battery_state, Some("idle"));
    }
}
