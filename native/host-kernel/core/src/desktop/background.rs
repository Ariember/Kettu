//! Read-only profile inspection to decide whether the desktop app is truly idle
//! or needs the live Node host service now or at a scheduled future epoch ms.
//!
//! Runs on a dedicated non-UI thread (synchronous, no async). Treats every input
//! and on-disk file as untrusted, never writes to the profile, never exposes
//! credentials or paths in errors, and fails closed with `Err("needs_host")`
//! whenever exact fidelity or safety cannot be guaranteed locally.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

const NEEDS_HOST: &str = "needs_host";

const MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SMALL_JSON_BYTES: u64 = 4 * 1024 * 1024;
const MAX_REMINDERS_ID_CHARS: usize = 200;
const MAX_SESSIONS_VERSION: i64 = 1;
const MAX_ROUTINES_VERSION: i64 = 1;
const MAX_REMINDERS_VERSION: i64 = 1;
const MAX_PLUGINS_VERSION: i64 = 1;
const MAX_EXTERNAL_ACCOUNTS_VERSION: i64 = 1;
const MAX_RUNNING_SESSIONS_VERSION: i64 = 1;
const MAX_AGENT_PROCESSES_VERSION: i64 = 1;
const MAX_ACCOUNT_VERSION: i64 = 1;
const MAX_THREADS_DB_VERSION: i64 = 20;
const MAX_BOTS_DB_VERSION: i64 = 1;

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;
const SCHEDULE_HORIZON_MS: i64 = 5 * 366 * DAY_MS;
const EVERY_MIN_MINUTES: i64 = 5;
const EVERY_MAX_MINUTES: i64 = 720;
const MIN_PLUGIN_WAKE_MS: i64 = 60_000;
const CONTINUE_AFTER_RESET_MS: i64 = 30_000;
const UPDATE_RESUME_MAX_AGE_MS: i64 = 30 * MINUTE_MS;
const UPDATE_RESUME_FUTURE_SKEW_MS: i64 = MINUTE_MS;
const FILE_ACCESS_REOPEN_MAX_AGE_MS: i64 = 30 * MINUTE_MS;
const FILE_ACCESS_REOPEN_FUTURE_SKEW_MS: i64 = MINUTE_MS;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 200;

/// Evaluates whether the profile has active background services or upcoming
/// scheduled work that requires the live Node host.
///
/// - `Ok(None)`: truly idle (no live JS service needed now or in the future).
/// - `Ok(Some(now_ms))`: active background service or overdue/pending task
///   requires live JS now.
/// - `Ok(Some(epoch_ms))`: next scheduled due event (`epoch_ms > now_ms`).
/// - `Err("needs_host")`: fail-closed delegation when fidelity or safety
///   requires starting the full host.
pub fn background(profile: &Path, raw: &Value, now_ms: i64) -> Result<Option<i64>, &'static str> {
    background_with_tz(profile, raw, now_ms, &TzResolver::Local)
}

fn background_with_tz(
    profile: &Path,
    raw: &Value,
    now_ms: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    let settings = parse_settings(raw)?;

    // Validate profile root before any short-circuit so a symlinked or
    // unreadable profile always fails closed.
    let profile_exists = validate_profile_dir(profile)?;

    // Settings-driven background listeners that require the live Node host now.
    if settings.remote_enabled || settings.external_mcp_enabled || settings.cli_agents_enabled {
        return Ok(Some(now_ms));
    }

    if !profile_exists {
        return Ok(None);
    }

    // Immediate startup recovery markers and live local listeners on disk.
    if check_project_move(profile)?
        || check_update_resume(profile, now_ms)?
        || check_file_access_reopen(profile, now_ms)?
        || check_browser_connector(profile)?
        || check_running_sessions(profile)?
        || check_agent_processes(profile)?
    {
        return Ok(Some(now_ms));
    }

    // Account sign-in metadata (read-only; sign-in alone does not wake).
    let signed_in_account_id = read_signed_in_account_id(profile)?;

    // Encrypted config sync grant check (fail-closed if active sync preferences
    // exist on disk because DPAPI/keychain decryption stays in the host).
    check_sync_state(
        profile,
        settings.cloud_effective,
        signed_in_account_id.as_deref(),
    )?;

    let mut earliest: Option<i64> = None;

    // Sessions index: needed for at-limit continuations and reminder filtering.
    let sessions_info = load_sessions_and_check_continues(profile, &settings, now_ms)?;
    if let Some(due) = sessions_info.next_continue_at {
        if due <= now_ms {
            return Ok(Some(now_ms));
        }
        update_earliest(&mut earliest, due);
    }

    // Session reminders (pending non-archived reminders only).
    if let Some(due) = check_reminders(profile, &sessions_info, now_ms, tz)? {
        if due <= now_ms {
            return Ok(Some(now_ms));
        }
        update_earliest(&mut earliest, due);
    }

    // Routines (enabled schedules and one-time waits).
    if let Some(due) = check_routines(profile, now_ms, tz)? {
        if due <= now_ms {
            return Ok(Some(now_ms));
        }
        update_earliest(&mut earliest, due);
    }

    // Threads SQLite database (active routine runs, running/pending workflow
    // tasks, active autofix PR watches).
    if check_threads_db(profile)? {
        return Ok(Some(now_ms));
    }

    // Cross-host session dispatches waiting for remote completion/idle reports.
    if check_dispatches(profile)? {
        return Ok(Some(now_ms));
    }

    // Installed plugins (auto-start background scripts, background schedules,
    // native auto-start programs, and enabled bot-channel declarations).
    let plugins_info = load_plugins_and_check_background(profile, now_ms)?;
    if let Some(due) = plugins_info.next_due_at {
        if due <= now_ms {
            return Ok(Some(now_ms));
        }
        update_earliest(&mut earliest, due);
    }

    // Bots: external accounts, bot channels, webhooks, pending requests,
    // in-flight handoffs, and pending runtime work.
    let has_webhook_route =
        (settings.cloud_effective && signed_in_account_id.is_some()) || settings.own_relays_enabled;
    if check_bots(profile, &plugins_info, has_webhook_route)? {
        return Ok(Some(now_ms));
    }

    Ok(earliest)
}

fn update_earliest(slot: &mut Option<i64>, candidate: i64) {
    *slot = Some(match *slot {
        Some(prev) => prev.min(candidate),
        None => candidate,
    });
}

// ---------------------------------------------------------------------------
// Settings parsing (strict validation of relevant fields only)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtLimitMode {
    Wait,
    Swap,
    Stop,
}

struct ParsedSettings {
    cloud_effective: bool,
    remote_enabled: bool,
    own_relays_enabled: bool,
    external_mcp_enabled: bool,
    cli_agents_enabled: bool,
    continue_after_limit: bool,
    at_limit_modes: HashMap<String, AtLimitMode>,
}

fn parse_settings(raw: &Value) -> Result<ParsedSettings, &'static str> {
    let map = match raw {
        Value::Object(map) => map,
        Value::Null => {
            return Ok(ParsedSettings {
                cloud_effective: true,
                remote_enabled: false,
                own_relays_enabled: false,
                external_mcp_enabled: false,
                cli_agents_enabled: false,
                continue_after_limit: true,
                at_limit_modes: HashMap::new(),
            });
        }
        _ => return Err(NEEDS_HOST),
    };

    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err(NEEDS_HOST);
    }
    if let Some(version) = map.get("version")
        && version.as_i64() != Some(1)
    {
        return Err(NEEDS_HOST);
    }

    // onboarding + cloud -> effectiveDesktopCloudEnabled
    let onboarding_selected = match map.get("onboarding") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => {
            let done = match obj.get("done") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                _ => return Err(NEEDS_HOST),
            };
            let step = match obj.get("step") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                _ => return Err(NEEDS_HOST),
            };
            done || step == "sign-in" || step == "agents"
        }
        _ => return Err(NEEDS_HOST),
    };
    let cloud_enabled = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => opt_bool(obj.get("enabled"), true)?,
        _ => return Err(NEEDS_HOST),
    };
    let cloud_effective = onboarding_selected && cloud_enabled;

    // remote
    let (remote_enabled, own_relays_enabled) = match map.get("remote") {
        None | Some(Value::Null) => (false, false),
        Some(Value::Object(obj)) => {
            let enabled = opt_bool(obj.get("enabled"), false)?;
            let own_relays = has_enabled_own_relay(obj)?;
            (enabled, own_relays)
        }
        _ => return Err(NEEDS_HOST),
    };

    // mcp.kettu.external.enabled
    let external_mcp_enabled = match map.get("mcp") {
        None | Some(Value::Null) => false,
        Some(Value::Object(mcp)) => match mcp.get("kettu") {
            None | Some(Value::Null) => false,
            Some(Value::Object(kettu)) => match kettu.get("external") {
                None | Some(Value::Null) => false,
                Some(Value::Object(ext)) => opt_bool(ext.get("enabled"), false)?,
                _ => return Err(NEEDS_HOST),
            },
            _ => return Err(NEEDS_HOST),
        },
        _ => return Err(NEEDS_HOST),
    };

    // cli.agents.enabled
    let cli_agents_enabled = match map.get("cli") {
        None | Some(Value::Null) => false,
        Some(Value::Object(cli)) => match cli.get("agents") {
            None | Some(Value::Null) => false,
            Some(Value::Object(agents)) => opt_bool(agents.get("enabled"), false)?,
            _ => return Err(NEEDS_HOST),
        },
        _ => return Err(NEEDS_HOST),
    };

    // general.continueAfterLimit (defaults to true)
    let continue_after_limit = match map.get("general") {
        None | Some(Value::Null) => true,
        Some(Value::Object(general)) => opt_bool(general.get("continueAfterLimit"), true)?,
        _ => return Err(NEEDS_HOST),
    };

    // atLimit per-agent rules
    let mut at_limit_modes = HashMap::new();
    match map.get("atLimit") {
        None | Some(Value::Null) => {}
        Some(Value::Object(obj)) => {
            for (agent_id, rule_val) in obj {
                let Some(rule) = rule_val.as_object() else {
                    return Err(NEEDS_HOST);
                };
                if let Some(mode_str) = rule.get("mode").and_then(Value::as_str) {
                    let mode = match mode_str {
                        "wait" => AtLimitMode::Wait,
                        "swap" => AtLimitMode::Swap,
                        "stop" => AtLimitMode::Stop,
                        _ => return Err(NEEDS_HOST),
                    };
                    at_limit_modes.insert(agent_id.clone(), mode);
                }
            }
        }
        _ => return Err(NEEDS_HOST),
    }

    Ok(ParsedSettings {
        cloud_effective,
        remote_enabled,
        own_relays_enabled,
        external_mcp_enabled,
        cli_agents_enabled,
        continue_after_limit,
        at_limit_modes,
    })
}

fn has_enabled_own_relay(remote: &serde_json::Map<String, Value>) -> Result<bool, &'static str> {
    if let Some(val) = remote.get("ownRelays") {
        match val {
            Value::Null => {}
            Value::Array(arr) => {
                if !arr.is_empty() {
                    for entry in arr {
                        let Some(obj) = entry.as_object() else {
                            return Err(NEEDS_HOST);
                        };
                        if opt_bool(obj.get("enabled"), false)?
                            && obj
                                .get("url")
                                .and_then(Value::as_str)
                                .is_some_and(|u| !u.trim().is_empty())
                        {
                            return Ok(true);
                        }
                    }
                    return Ok(false);
                }
            }
            _ => return Err(NEEDS_HOST),
        }
    }
    let legacy_enabled = opt_bool(remote.get("ownRelayEnabled"), false)?;
    if legacy_enabled
        && let Some(Value::Object(own)) = remote.get("ownRelay")
        && own
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|u| !u.trim().is_empty())
    {
        return Ok(true);
    }
    Ok(false)
}

fn opt_bool(val: Option<&Value>, default: bool) -> Result<bool, &'static str> {
    match val {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(NEEDS_HOST),
    }
}

// ---------------------------------------------------------------------------
// Safe filesystem & read-only SQLite helpers
// ---------------------------------------------------------------------------

fn validate_profile_dir(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err(NEEDS_HOST);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(NEEDS_HOST),
    }
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

/// Resolves `parts` beneath `profile` while refusing symlinks at every step.
/// Returns `Ok(None)` if any component is missing.
fn resolve_safe_path(
    profile: &Path,
    parts: &[&str],
    expect_dir: bool,
) -> Result<Option<PathBuf>, &'static str> {
    if parts.is_empty() {
        return Err(NEEDS_HOST);
    }
    let mut cur = profile.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        if !is_safe_segment(part) {
            return Err(NEEDS_HOST);
        }
        cur.push(part);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(NEEDS_HOST);
                }
                if is_last {
                    if expect_dir && !meta.is_dir() {
                        return Err(NEEDS_HOST);
                    }
                    if !expect_dir && !meta.is_file() {
                        return Err(NEEDS_HOST);
                    }
                } else if !meta.is_dir() {
                    return Err(NEEDS_HOST);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(NEEDS_HOST),
        }
    }
    Ok(Some(cur))
}

fn read_safe_json(
    profile: &Path,
    parts: &[&str],
    max_bytes: u64,
) -> Result<Option<Value>, &'static str> {
    let Some(path) = resolve_safe_path(profile, parts, false)? else {
        return Ok(None);
    };
    let meta = fs::symlink_metadata(&path).map_err(|_| NEEDS_HOST)?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > max_bytes {
        return Err(NEEDS_HOST);
    }
    let file = fs::File::open(&path).map_err(|_| NEEDS_HOST)?;
    let mut buf = Vec::with_capacity(meta.len().min(65_536) as usize);
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut buf).map_err(|_| NEEDS_HOST)?;
    if buf.len() as u64 > max_bytes {
        return Err(NEEDS_HOST);
    }
    let parsed: Value = serde_json::from_slice(&buf).map_err(|_| NEEDS_HOST)?;
    Ok(Some(parsed))
}

fn read_safe_dir_names(
    profile: &Path,
    parts: &[&str],
) -> Result<Option<Vec<String>>, &'static str> {
    let Some(dir) = resolve_safe_path(profile, parts, true)? else {
        return Ok(None);
    };
    let entries = fs::read_dir(&dir).map_err(|_| NEEDS_HOST)?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| NEEDS_HOST)?;
        let name = entry.file_name();
        if let Some(s) = name.to_str()
            && is_safe_segment(s)
        {
            names.push(s.to_owned());
        }
    }
    Ok(Some(names))
}

fn open_readonly_sqlite(
    profile: &Path,
    parts: &[&str],
    max_user_version: i64,
) -> Result<Option<Connection>, &'static str> {
    let Some(path) = resolve_safe_path(profile, parts, false)? else {
        return Ok(None);
    };
    let conn = super::read_database(&path)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| NEEDS_HOST)?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| NEEDS_HOST)?;
    if version < 0 || version > max_user_version {
        return Err(NEEDS_HOST);
    }
    Ok(Some(conn))
}

fn sqlite_table_exists(conn: &Connection, table: &str) -> Result<bool, &'static str> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            rusqlite::params![table],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| NEEDS_HOST)?;
    Ok(found.is_some())
}

fn json_finite_i64(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    let f = v.as_f64()?;
    if !f.is_finite() || f < (i64::MIN as f64) || f > (i64::MAX as f64) {
        return None;
    }
    Some(f.trunc() as i64)
}

fn sha256_hex_prefix(input: &[u8], hex_chars: usize) -> String {
    let digest = Sha256::digest(input);
    let mut out = String::with_capacity(hex_chars);
    for byte in digest.iter() {
        if out.len() >= hex_chars {
            break;
        }
        let hi = (byte >> 4) & 0x0f;
        let lo = byte & 0x0f;
        out.push(hex_nibble(hi));
        if out.len() < hex_chars {
            out.push(hex_nibble(lo));
        }
    }
    out
}

fn hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => '0',
    }
}

// ---------------------------------------------------------------------------
// Startup recovery markers & local IPC listeners
// ---------------------------------------------------------------------------

fn check_project_move(profile: &Path) -> Result<bool, &'static str> {
    if resolve_safe_path(profile, &["state", "project-move-request.json"], false)?.is_some() {
        return Ok(true);
    }
    if resolve_safe_path(profile, &["state", "project-move", "plan.json"], false)?.is_some()
        || resolve_safe_path(profile, &["state", "project-move", "undo.json"], false)?.is_some()
    {
        return Ok(true);
    }
    Ok(false)
}

fn check_update_resume(profile: &Path, now_ms: i64) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(profile, &["update-resume.json"], MAX_SMALL_JSON_BYTES)? else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Ok(false);
    };
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Ok(false);
    }
    let Some(created_at) = json_finite_i64(obj.get("createdAt")).filter(|&t| t > 0) else {
        return Ok(false);
    };
    let Some(from_ver) = obj.get("fromVersion").and_then(Value::as_str) else {
        return Ok(false);
    };
    if from_ver.len() > 256 {
        return Ok(false);
    }
    let Some(sessions) = obj.get("sessions").and_then(Value::as_array) else {
        return Ok(false);
    };
    // Freshness matches src/shared/update-resume.ts::isFreshUpdateResume.
    if created_at > now_ms.saturating_add(UPDATE_RESUME_FUTURE_SKEW_MS)
        || now_ms.saturating_sub(created_at) > UPDATE_RESUME_MAX_AGE_MS
    {
        return Ok(false);
    }
    let has_valid = sessions.iter().any(|item| {
        item.as_object().is_some_and(|rec| {
            rec.get("sessionId")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty() && s.len() <= 256)
                && rec.get("waitingForUser").and_then(Value::as_bool).is_some()
        })
    });
    Ok(has_valid)
}

fn check_file_access_reopen(profile: &Path, now_ms: i64) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(profile, &["file-access-reopen.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Ok(false);
    };
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Ok(false);
    }
    let Some(created_at) = json_finite_i64(obj.get("createdAt")).filter(|&t| t > 0) else {
        return Ok(false);
    };
    if created_at > now_ms.saturating_add(FILE_ACCESS_REOPEN_FUTURE_SKEW_MS)
        || now_ms.saturating_sub(created_at) > FILE_ACCESS_REOPEN_MAX_AGE_MS
    {
        return Ok(false);
    }
    let has_items = obj
        .get("items")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    Ok(has_items)
}

fn check_browser_connector(profile: &Path) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["gpui-browser-connector.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    Ok(val
        .as_object()
        .and_then(|o| o.get("enabled"))
        .and_then(Value::as_bool)
        == Some(true))
}

fn check_running_sessions(profile: &Path) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "running-sessions.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if version < 1 || version > MAX_RUNNING_SESSIONS_VERSION {
        return Err(NEEDS_HOST);
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    Ok(!sessions.is_empty())
}

fn check_agent_processes(profile: &Path) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "agent-processes.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if version < 1 || version > MAX_AGENT_PROCESSES_VERSION {
        return Err(NEEDS_HOST);
    }
    let processes = obj
        .get("processes")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    Ok(!processes.is_empty())
}

// ---------------------------------------------------------------------------
// Account & Config Sync
// ---------------------------------------------------------------------------

fn read_signed_in_account_id(profile: &Path) -> Result<Option<String>, &'static str> {
    let Some(val) = read_safe_json(profile, &["remote", "account.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else {
        // Matches readAccount: invalid structure is treated as signed out when
        // host runs, but we fail closed only on unreadable/newer versions.
        return Ok(None);
    };
    let Some(version) = obj.get("version").and_then(Value::as_i64) else {
        return Ok(None);
    };
    if version != MAX_ACCOUNT_VERSION {
        return Ok(None);
    }
    let Some(token) = obj.get("token").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(subscription) = obj.get("subscription").and_then(Value::as_str) else {
        return Ok(None);
    };
    if token.is_empty()
        || token.len() > 8192
        || subscription.is_empty()
        || subscription.len() > 64
        || obj.get("encrypted").and_then(Value::as_bool).is_none()
        || obj.get("plainText").and_then(Value::as_bool).is_none()
    {
        return Ok(None);
    }
    let Some(prof) = obj.get("profile").and_then(Value::as_object) else {
        return Ok(None);
    };
    let Some(id) = prof.get("id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(email) = prof.get("email").and_then(Value::as_str) else {
        return Ok(None);
    };
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 1024
        || email.is_empty()
        || email.len() > 1024
        || trimmed.contains(['\r', '\n', '\0'])
    {
        return Ok(None);
    }
    Ok(Some(trimmed.to_owned()))
}

/// Checks whether encrypted config-sync preferences exist that `AccountService::resumeSync()`
/// would resume. Because `desktop-preferences.json` and `backend-*.json` are sealed with
/// the platform credential cipher (DPAPI/Keychain), we fail closed with `Err("needs_host")`
/// whenever a relevant preferences grant file exists.
fn check_sync_state(
    profile: &Path,
    cloud_effective: bool,
    signed_in_account_id: Option<&str>,
) -> Result<(), &'static str> {
    let Some(sync_entries) = read_safe_dir_names(profile, &["sync"])? else {
        return Ok(());
    };
    let has_backend_override = sync_entries
        .iter()
        .any(|name| name.starts_with("backend-") && name.ends_with(".json"));

    // Official cloud sync grant for the signed-in account.
    if cloud_effective && let Some(account_id) = signed_in_account_id {
        let dir_hash = sha256_hex_prefix(account_id.as_bytes(), 32);
        if resolve_safe_path(
            profile,
            &["sync", "accounts", &dir_hash, "desktop-preferences.json"],
            false,
        )?
        .is_some()
        {
            return Err(NEEDS_HOST);
        }
    }

    // Alternative destination (own-relay or plugin vault) can run even when
    // Kettu Cloud is off; check whether any local vault account dir has a grant.
    if has_backend_override
        && let Some(account_dirs) = read_safe_dir_names(profile, &["sync", "accounts"])?
    {
        for dir_name in account_dirs {
            if resolve_safe_path(
                profile,
                &["sync", "accounts", &dir_name, "desktop-preferences.json"],
                false,
            )?
            .is_some()
            {
                return Err(NEEDS_HOST);
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Sessions index & At-Limit scheduled continuations
// ---------------------------------------------------------------------------

struct SessionsInfo {
    /// Non-archived existing session IDs.
    active_ids: HashSet<String>,
    /// Earliest scheduled `lastTurn.continuesAt + CONTINUE_AFTER_RESET_MS`, if any.
    next_continue_at: Option<i64>,
}

fn load_sessions_and_check_continues(
    profile: &Path,
    settings: &ParsedSettings,
    now_ms: i64,
) -> Result<SessionsInfo, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)? else {
        return Ok(SessionsInfo {
            active_ids: HashSet::new(),
            next_continue_at: None,
        });
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if version < 1 || version > MAX_SESSIONS_VERSION {
        return Err(NEEDS_HOST);
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;

    // Build parent/archived lookup so descendant sessions inherit archived state.
    let mut parent_of: HashMap<&str, Option<&str>> = HashMap::with_capacity(sessions.len());
    let mut directly_archived: HashSet<&str> = HashSet::new();
    for item in sessions {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        let parent = rec.get("parentId").and_then(Value::as_str);
        parent_of.insert(id, parent);
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            directly_archived.insert(id);
        }
    }

    let is_archived = |id: &str| -> bool {
        let mut cur = Some(id);
        let mut hops = 0usize;
        while let Some(sid) = cur {
            if directly_archived.contains(sid) {
                return true;
            }
            hops += 1;
            if hops > 128 {
                break;
            }
            cur = parent_of.get(sid).copied().flatten();
        }
        false
    };

    let mut active_ids = HashSet::with_capacity(sessions.len());
    let mut next_continue_at: Option<i64> = None;

    for item in sessions {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        if is_archived(id) {
            continue;
        }
        active_ids.insert(id.to_owned());

        // Check AtLimitController::restoreOnLoad continuation eligibility.
        let origin = rec.get("origin").and_then(Value::as_str).unwrap_or("user");
        if origin == "subagent" {
            continue;
        }
        let Some(last_turn) = rec.get("lastTurn").and_then(Value::as_object) else {
            continue;
        };
        if !is_quota_limit_last_turn(last_turn) {
            continue;
        }
        let Some(continues_at) = json_finite_i64(last_turn.get("continuesAt")) else {
            continue;
        };

        let manual_continue = rec
            .get("manualContinue")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let may_wait = if manual_continue {
            true
        } else {
            let home_agent = rec
                .get("home")
                .and_then(Value::as_object)
                .and_then(|h| h.get("agentId"))
                .and_then(Value::as_str)
                .or_else(|| rec.get("agentId").and_then(Value::as_str));
            match home_agent.and_then(|aid| settings.at_limit_modes.get(aid)) {
                Some(AtLimitMode::Stop) => false,
                Some(AtLimitMode::Wait | AtLimitMode::Swap) => true,
                None => settings.continue_after_limit,
            }
        };
        if !may_wait {
            continue;
        }

        let due = continues_at.saturating_add(CONTINUE_AFTER_RESET_MS);
        let clamped = if due <= now_ms { now_ms } else { due };
        update_earliest(&mut next_continue_at, clamped);
    }

    Ok(SessionsInfo {
        active_ids,
        next_continue_at,
    })
}

fn is_quota_limit_last_turn(last_turn: &serde_json::Map<String, Value>) -> bool {
    match last_turn.get("reason").and_then(Value::as_str) {
        Some("limit") => true,
        Some("failed") => {
            last_turn.get("failureReason").and_then(Value::as_str) == Some("usage_limit")
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Session Reminders (state/reminders.json)
// ---------------------------------------------------------------------------

fn check_reminders(
    profile: &Path,
    sessions: &SessionsInfo,
    now_ms: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "reminders.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if version < 1 || version > MAX_REMINDERS_VERSION {
        return Err(NEEDS_HOST);
    }
    let reminders = obj
        .get("reminders")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;

    let mut earliest: Option<i64> = None;
    for raw_item in reminders {
        let Some(item) = raw_item.as_object() else {
            continue;
        };
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(session_id) = item.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        let Some(at_raw) = json_finite_i64(item.get("at")).filter(|&t| t > 0) else {
            continue;
        };
        let Some(_set_at) = json_finite_i64(item.get("setAt")).filter(|&t| t > 0) else {
            continue;
        };
        let Some(status) = item.get("status").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty()
            || id.len() > MAX_REMINDERS_ID_CHARS
            || session_id.is_empty()
            || session_id.len() > MAX_REMINDERS_ID_CHARS
        {
            continue;
        }
        // Only pending reminders for existing, non-archived sessions arm a timer.
        if status != "pending" || !sessions.active_ids.contains(session_id) {
            continue;
        }

        let effective_at = if let Some(wall) = item.get("wall").and_then(Value::as_str) {
            if let Some(civil) = parse_once_civil(wall) {
                resolve_local_wall_time(civil, tz)?.unwrap_or(at_raw)
            } else {
                at_raw
            }
        } else {
            at_raw
        };

        let clamped = if effective_at <= now_ms {
            now_ms
        } else {
            effective_at
        };
        update_earliest(&mut earliest, clamped);
    }

    Ok(earliest)
}

// ---------------------------------------------------------------------------
// Routines (state/routines.json) + schedule evaluation
// ---------------------------------------------------------------------------

fn check_routines(
    profile: &Path,
    now_ms: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "routines.json"], MAX_JSON_BYTES)? else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if version < 1 || version > MAX_ROUTINES_VERSION {
        return Err(NEEDS_HOST);
    }
    let routines = obj
        .get("routines")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;

    let mut earliest: Option<i64> = None;
    for item in routines {
        let Some(rec) = item.as_object() else {
            return Err(NEEDS_HOST);
        };
        let enabled = rec
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or(NEEDS_HOST)?;
        if !enabled {
            continue;
        }

        let checked_through = json_finite_i64(rec.get("checkedThrough")).ok_or(NEEDS_HOST)?;
        if checked_through < 0 {
            return Err(NEEDS_HOST);
        }

        let trigger = rec
            .get("trigger")
            .and_then(Value::as_object)
            .ok_or(NEEDS_HOST)?;
        if trigger.get("kind").and_then(Value::as_str) != Some("schedule") {
            return Err(NEEDS_HOST);
        }
        let schedule = trigger
            .get("schedule")
            .and_then(Value::as_object)
            .ok_or(NEEDS_HOST)?;

        // One-time routine with a persisted waiting run must be reviewed on boot.
        if schedule.get("kind").and_then(Value::as_str) == Some("once")
            && let Some(waiting) = rec.get("waiting").and_then(Value::as_object)
            && waiting.get("for").and_then(Value::as_str).is_some()
            && json_finite_i64(waiting.get("at")).is_some()
        {
            return Ok(Some(now_ms));
        }

        if let Some(due) = evaluate_routine_schedule(schedule, checked_through, now_ms, tz)? {
            if due <= now_ms {
                return Ok(Some(now_ms));
            }
            update_earliest(&mut earliest, due);
        }
    }

    Ok(earliest)
}

fn evaluate_routine_schedule(
    schedule: &serde_json::Map<String, Value>,
    checked_through: i64,
    now_ms: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    let kind = schedule
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(NEEDS_HOST)?;

    if kind == "every" {
        let minutes = schedule
            .get("minutes")
            .and_then(Value::as_i64)
            .ok_or(NEEDS_HOST)?;
        if !(EVERY_MIN_MINUTES..=EVERY_MAX_MINUTES).contains(&minutes) {
            return Err(NEEDS_HOST);
        }
        let from = json_finite_i64(schedule.get("from")).ok_or(NEEDS_HOST)?;
        if from < 0 {
            return Err(NEEDS_HOST);
        }
        let step = minutes.checked_mul(MINUTE_MS).ok_or(NEEDS_HOST)?;
        if has_every_occurrence_between(from, step, checked_through, now_ms) {
            return Ok(Some(now_ms));
        }
        let after = checked_through.max(now_ms);
        return Ok(next_every_after(from, step, after));
    }

    // Civil-time schedules (`once`, `weekly`, `cron`) support optional `timeZone`.
    // Without an IANA tzdb crate, only omitted (host local) and UTC/GMT zones can
    // be evaluated with exact fidelity; any other IANA zone delegates to Node.
    let zone = match schedule.get("timeZone") {
        None | Some(Value::Null) => ScheduleTz::Local(tz),
        Some(Value::String(name)) => {
            if is_utc_zone_name(name) {
                ScheduleTz::Utc
            } else {
                return Err(NEEDS_HOST);
            }
        }
        _ => return Err(NEEDS_HOST),
    };

    match kind {
        "once" => {
            let at_str = schedule
                .get("at")
                .and_then(Value::as_str)
                .ok_or(NEEDS_HOST)?;
            let civil = parse_once_civil(at_str).ok_or(NEEDS_HOST)?;
            let run_at = resolve_civil_instant(civil, zone)?;
            if run_at > checked_through && run_at <= now_ms {
                return Ok(Some(now_ms));
            }
            let after = checked_through.max(now_ms);
            if run_at > after {
                Ok(Some(run_at))
            } else {
                Ok(None)
            }
        }
        "weekly" => {
            let days_arr = schedule
                .get("days")
                .and_then(Value::as_array)
                .ok_or(NEEDS_HOST)?;
            if days_arr.is_empty() || days_arr.len() > 7 {
                return Err(NEEDS_HOST);
            }
            let mut days_mask: u8 = 0;
            for d in days_arr {
                let day = d.as_i64().ok_or(NEEDS_HOST)?;
                if !(0..=6).contains(&day) {
                    return Err(NEEDS_HOST);
                }
                let bit = 1u8 << (day as u8);
                if (days_mask & bit) != 0 {
                    return Err(NEEDS_HOST);
                }
                days_mask |= bit;
            }
            let time_str = schedule
                .get("time")
                .and_then(Value::as_str)
                .ok_or(NEEDS_HOST)?;
            let (hour, minute) = parse_clock_hm(time_str).ok_or(NEEDS_HOST)?;

            if now_ms > checked_through {
                let floor = checked_through.max(now_ms.saturating_sub(SCHEDULE_HORIZON_MS));
                if find_first_weekly(days_mask, hour, minute, floor, now_ms, zone)?.is_some() {
                    return Ok(Some(now_ms));
                }
            }
            let after = checked_through.max(now_ms);
            let until = after.saturating_add(SCHEDULE_HORIZON_MS);
            find_first_weekly(days_mask, hour, minute, after, until, zone)
        }
        "cron" => {
            let expr = schedule
                .get("expression")
                .and_then(Value::as_str)
                .ok_or(NEEDS_HOST)?;
            if expr.trim().is_empty() || expr.len() > 200 {
                return Err(NEEDS_HOST);
            }
            let cron = parse_cron(expr).ok_or(NEEDS_HOST)?;

            if now_ms > checked_through {
                let floor = checked_through.max(now_ms.saturating_sub(SCHEDULE_HORIZON_MS));
                if find_first_cron(&cron, floor, now_ms, zone)?.is_some() {
                    return Ok(Some(now_ms));
                }
            }
            let after = checked_through.max(now_ms);
            let until = after.saturating_add(SCHEDULE_HORIZON_MS);
            find_first_cron(&cron, after, until, zone)
        }
        _ => Err(NEEDS_HOST),
    }
}

fn is_utc_zone_name(name: &str) -> bool {
    matches!(
        name,
        "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Etc/GMT+0" | "Etc/GMT-0" | "Etc/GMT0"
    )
}

fn has_every_occurrence_between(from: i64, step: i64, after: i64, until: i64) -> bool {
    if until <= after || step <= 0 {
        return false;
    }
    let floor = after.max(until.saturating_sub(SCHEDULE_HORIZON_MS));
    match next_every_after(from, step, floor) {
        Some(at) => at <= until,
        None => false,
    }
}

fn next_every_after(from: i64, step: i64, after: i64) -> Option<i64> {
    if step <= 0 {
        return None;
    }
    let diff = after.checked_sub(from)?;
    let mut index = if diff < 0 {
        0i64
    } else {
        (diff / step).checked_add(1)?
    };
    loop {
        let offset = index.checked_mul(step)?;
        let at = from.checked_add(offset)?;
        if at > after {
            return Some(at);
        }
        index = index.checked_add(1)?;
    }
}

// ---------------------------------------------------------------------------
// Civil time, timezone resolution, and 5-field Cron matching
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum TzResolver {
    Local,
    #[cfg(test)]
    Custom(fn(OffsetDateTime) -> Result<UtcOffset, ()>),
}

impl TzResolver {
    fn offset_at(&self, utc: OffsetDateTime) -> Result<UtcOffset, &'static str> {
        match self {
            TzResolver::Local => UtcOffset::local_offset_at(utc).map_err(|_| NEEDS_HOST),
            #[cfg(test)]
            TzResolver::Custom(f) => f(utc).map_err(|_| NEEDS_HOST),
        }
    }
}

#[derive(Clone, Copy)]
enum ScheduleTz<'a> {
    Utc,
    Local(&'a TzResolver),
}

impl<'a> ScheduleTz<'a> {
    fn offset_at(&self, utc: OffsetDateTime) -> Result<UtcOffset, &'static str> {
        match self {
            ScheduleTz::Utc => Ok(UtcOffset::UTC),
            ScheduleTz::Local(tz) => tz.offset_at(utc),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CivilTime {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's civil-to-days algorithm).
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of `days_from_civil`: returns `(year, month, day)`.
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u8, d as u8)
}

/// Weekday matching JavaScript / schedule.ts: 0 = Sunday .. 6 = Saturday.
fn weekday_of_day(day_num: i64) -> u8 {
    (day_num + 4).rem_euclid(7) as u8
}

fn utc_ms_of_civil(c: CivilTime) -> i64 {
    let days = days_from_civil(c.year, c.month, c.day);
    days * DAY_MS + i64::from(c.hour) * HOUR_MS + i64::from(c.minute) * MINUTE_MS
}

fn parse_once_civil(s: &str) -> Option<CivilTime> {
    let b = s.as_bytes();
    if b.len() != 16 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' {
        return None;
    }
    let year: i32 = s.get(0..4)?.parse().ok()?;
    let month: u8 = s.get(5..7)?.parse().ok()?;
    let day: u8 = s.get(8..10)?.parse().ok()?;
    let hour: u8 = s.get(11..13)?.parse().ok()?;
    let minute: u8 = s.get(14..16)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
    {
        return None;
    }
    Some(CivilTime {
        year,
        month,
        day,
        hour,
        minute,
    })
}

fn parse_clock_hm(s: &str) -> Option<(u8, u8)> {
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return None;
    }
    let hour: u8 = s.get(0..2)?.parse().ok()?;
    let minute: u8 = s.get(3..5)?.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

fn offset_datetime_from_ms(ms: i64) -> Result<OffsetDateTime, &'static str> {
    let nanos = i128::from(ms).checked_mul(1_000_000).ok_or(NEEDS_HOST)?;
    OffsetDateTime::from_unix_timestamp_nanos(nanos).map_err(|_| NEEDS_HOST)
}

fn offset_ms_at(tz: ScheduleTz<'_>, utc_ms: i64) -> Result<i64, &'static str> {
    let dt = offset_datetime_from_ms(utc_ms)?;
    let off = tz.offset_at(dt)?;
    Ok(i64::from(off.whole_seconds()) * 1000)
}

fn wall_utc_ms_at(tz: ScheduleTz<'_>, utc_ms: i64) -> Result<i64, &'static str> {
    let dt = offset_datetime_from_ms(utc_ms)?;
    let off = tz.offset_at(dt)?;
    let local = dt.to_offset(off);
    let days = days_from_civil(local.year(), local.month() as u8, local.day());
    Ok(days * DAY_MS
        + i64::from(local.hour()) * HOUR_MS
        + i64::from(local.minute()) * MINUTE_MS
        + i64::from(local.second()) * 1000)
}

fn local_day_of(tz: ScheduleTz<'_>, utc_ms: i64) -> Result<i64, &'static str> {
    let dt = offset_datetime_from_ms(utc_ms)?;
    let off = tz.offset_at(dt)?;
    let local = dt.to_offset(off);
    Ok(days_from_civil(
        local.year(),
        local.month() as u8,
        local.day(),
    ))
}

/// Resolves a reminder's local `wall` time matching `reminders_live::local_moment`
/// and JS `new Date(y, m-1, d, h, min)`.
fn resolve_local_wall_time(c: CivilTime, tz: &TzResolver) -> Result<Option<i64>, &'static str> {
    let Ok(month) = Month::try_from(c.month) else {
        return Ok(None);
    };
    let Ok(date) = Date::from_calendar_date(c.year, month, c.day) else {
        return Ok(None);
    };
    let Ok(t) = Time::from_hms(c.hour, c.minute, 0) else {
        return Ok(None);
    };
    let wall = PrimitiveDateTime::new(date, t);
    let utc = wall.assume_utc();
    let before = tz.offset_at(utc.saturating_sub(time::Duration::DAY))?;
    let first = wall.assume_offset(before);
    let actual = tz.offset_at(first)?;
    let resolved = if actual == before {
        first
    } else {
        let adjusted = wall.assume_offset(actual);
        if tz.offset_at(adjusted)? == actual {
            adjusted
        } else {
            first.to_offset(actual)
        }
    };
    Ok(Some((resolved.unix_timestamp_nanos() / 1_000_000) as i64))
}

/// Resolves a civil schedule time in `tz`, matching `src/shared/schedule.ts::resolveCivil`:
/// - Repeated time (DST fall-back overlap): runs once at the earliest instant.
/// - Missing time (DST spring-forward gap): runs once at the gap's end.
fn resolve_civil_instant(c: CivilTime, tz: ScheduleTz<'_>) -> Result<i64, &'static str> {
    let nominal = utc_ms_of_civil(c);
    if matches!(tz, ScheduleTz::Utc) {
        return Ok(nominal);
    }

    let mut offsets: Vec<i64> = Vec::with_capacity(7);
    for hours in [-48i64, -24, -12, 0, 12, 24, 48] {
        let off = offset_ms_at(tz, nominal.saturating_add(hours * HOUR_MS))?;
        if !offsets.contains(&off) {
            offsets.push(off);
        }
    }

    let mut best_exact: Option<i64> = None;
    for &off in &offsets {
        let at = nominal.saturating_sub(off);
        if wall_utc_ms_at(tz, at)? == nominal {
            best_exact = Some(match best_exact {
                Some(prev) => prev.min(at),
                None => at,
            });
        }
    }
    if let Some(at) = best_exact {
        return Ok(at);
    }

    // DST spring-forward gap: binary search for the earliest instant whose wall clock >= nominal.
    let mut candidates: Vec<i64> = offsets
        .iter()
        .map(|&off| nominal.saturating_sub(off))
        .collect();
    candidates.sort_unstable();
    let mut low = *candidates.first().ok_or(NEEDS_HOST)?;
    let mut high = *candidates.last().ok_or(NEEDS_HOST)?;
    if wall_utc_ms_at(tz, low)? >= nominal {
        low = nominal.saturating_sub(48 * HOUR_MS);
    }
    for _ in 0..40 {
        if high - low <= 1 {
            break;
        }
        let mid = low + (high - low) / 2;
        if wall_utc_ms_at(tz, mid)? >= nominal {
            high = mid;
        } else {
            low = mid;
        }
    }
    Ok(high)
}

fn constant_day_offset(tz: ScheduleTz<'_>, day_num: i64) -> Result<Option<i64>, &'static str> {
    if matches!(tz, ScheduleTz::Utc) {
        return Ok(Some(0));
    }
    let midnight = day_num.saturating_mul(DAY_MS);
    let before = offset_ms_at(tz, midnight.saturating_sub(18 * HOUR_MS))?;
    let mid = offset_ms_at(tz, midnight.saturating_add(12 * HOUR_MS))?;
    if mid != before {
        return Ok(None);
    }
    let after = offset_ms_at(tz, midnight.saturating_add(42 * HOUR_MS))?;
    Ok(if after == before { Some(before) } else { None })
}

fn find_first_weekly(
    days_mask: u8,
    hour: u8,
    minute: u8,
    after: i64,
    until: i64,
    tz: ScheduleTz<'_>,
) -> Result<Option<i64>, &'static str> {
    if until <= after || days_mask == 0 {
        return Ok(None);
    }
    let start_day = local_day_of(tz, after)?.saturating_sub(1);
    let end_day = local_day_of(tz, until)?.saturating_add(1);
    for day in start_day..=end_day {
        let wd = weekday_of_day(day);
        if (days_mask & (1u8 << wd)) == 0 {
            continue;
        }
        let (year, month, d) = civil_from_days(day);
        let at = resolve_civil_instant(
            CivilTime {
                year,
                month,
                day: d,
                hour,
                minute,
            },
            tz,
        )?;
        if at <= after {
            continue;
        }
        if at > until {
            return Ok(None);
        }
        return Ok(Some(at));
    }
    Ok(None)
}

struct CronSpec {
    minutes: Vec<u8>,
    hours: Vec<u8>,
    dom_mask: u32,   // bits 1..=31
    month_mask: u16, // bits 1..=12
    dow_mask: u8,    // bits 0..=6
    dom_star: bool,
    dow_star: bool,
}

impl CronSpec {
    fn day_matches(&self, month: u8, day: u8, day_num: i64) -> bool {
        if (self.month_mask & (1u16 << month)) == 0 {
            return false;
        }
        let dom = (self.dom_mask & (1u32 << day)) != 0;
        let dow = (self.dow_mask & (1u8 << weekday_of_day(day_num))) != 0;
        if self.dom_star || self.dow_star {
            dom && dow
        } else {
            dom || dow
        }
    }
}

fn parse_cron(expression: &str) -> Option<CronSpec> {
    let trimmed = expression.trim();
    let lower = trimmed.to_ascii_lowercase();
    let expanded = match lower.as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        _ => {
            if trimmed.starts_with('@') {
                return None;
            }
            trimmed
        }
    };

    let fields: Vec<&str> = expanded.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }

    let minutes = parse_cron_field(fields[0], 0, 59, CronFieldKind::Number)?;
    let hours = parse_cron_field(fields[1], 0, 23, CronFieldKind::Number)?;
    let doms = parse_cron_field(fields[2], 1, 31, CronFieldKind::Number)?;
    let months = parse_cron_field(fields[3], 1, 12, CronFieldKind::Month)?;
    let dows = parse_cron_field(fields[4], 0, 7, CronFieldKind::DayOfWeek)?;

    let mut dom_mask = 0u32;
    for d in doms {
        dom_mask |= 1u32 << d;
    }
    let mut month_mask = 0u16;
    for m in months {
        month_mask |= 1u16 << m;
    }
    let mut dow_mask = 0u8;
    for w in dows {
        dow_mask |= 1u8 << (if w == 7 { 0 } else { w });
    }

    Some(CronSpec {
        minutes,
        hours,
        dom_mask,
        month_mask,
        dow_mask,
        dom_star: fields[2].contains('*'),
        dow_star: fields[4].contains('*'),
    })
}

#[derive(Clone, Copy)]
enum CronFieldKind {
    Number,
    Month,
    DayOfWeek,
}

fn parse_cron_value(raw: &str, min: u8, max: u8, kind: CronFieldKind) -> Option<u8> {
    let lower = raw.to_ascii_lowercase();
    let named = match kind {
        CronFieldKind::Number => None,
        CronFieldKind::Month => match lower.as_str() {
            "jan" => Some(1),
            "feb" => Some(2),
            "mar" => Some(3),
            "apr" => Some(4),
            "may" => Some(5),
            "jun" => Some(6),
            "jul" => Some(7),
            "aug" => Some(8),
            "sep" => Some(9),
            "oct" => Some(10),
            "nov" => Some(11),
            "dec" => Some(12),
            _ => None,
        },
        CronFieldKind::DayOfWeek => match lower.as_str() {
            "sun" => Some(0),
            "mon" => Some(1),
            "tue" => Some(2),
            "wed" => Some(3),
            "thu" => Some(4),
            "fri" => Some(5),
            "sat" => Some(6),
            _ => None,
        },
    };
    if let Some(v) = named {
        return Some(v);
    }
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value: u16 = raw.parse().ok()?;
    if value < u16::from(min) || value > u16::from(max) {
        return None;
    }
    Some(value as u8)
}

fn parse_cron_field(text: &str, min: u8, max: u8, kind: CronFieldKind) -> Option<Vec<u8>> {
    let mut set = [false; 64];
    for term in text.split(',') {
        if term.is_empty() {
            return None;
        }
        let mut slash = term.split('/');
        let body = slash.next()?;
        let step_str = slash.next();
        if slash.next().is_some() {
            return None;
        }
        let step: u8 = if let Some(s) = step_str {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n: u16 = s.parse().ok()?;
            if n < 1 || n > 63 {
                return None;
            }
            n as u8
        } else {
            1
        };

        let (from, to) = if body == "*" {
            (min, max)
        } else if let Some((a, b)) = body.split_once('-') {
            if b.contains('-') {
                return None;
            }
            let from = parse_cron_value(a, min, max, kind)?;
            let to = parse_cron_value(b, min, max, kind)?;
            if from > to {
                return None;
            }
            (from, to)
        } else {
            let v = parse_cron_value(body, min, max, kind)?;
            if step_str.is_some() { (v, max) } else { (v, v) }
        };

        let mut cur = from;
        while cur <= to {
            let norm = if matches!(kind, CronFieldKind::DayOfWeek) && cur == 7 {
                0
            } else {
                cur
            };
            set[usize::from(norm)] = true;
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    let values: Vec<u8> = (0u8..64).filter(|&i| set[usize::from(i)]).collect();
    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

fn find_first_cron(
    cron: &CronSpec,
    after: i64,
    until: i64,
    tz: ScheduleTz<'_>,
) -> Result<Option<i64>, &'static str> {
    if until <= after {
        return Ok(None);
    }
    let start_day = local_day_of(tz, after)?.saturating_sub(1);
    let end_day = local_day_of(tz, until)?.saturating_add(1);
    let after_wall = wall_utc_ms_at(tz, after)?;

    for day in start_day..=end_day {
        let (year, month, d) = civil_from_days(day);
        if !cron.day_matches(month, d, day) {
            continue;
        }
        let day_offset = constant_day_offset(tz, day)?;
        let mut best_on_day: Option<i64> = None;
        for &hour in &cron.hours {
            for &minute in &cron.minutes {
                let civil = CivilTime {
                    year,
                    month,
                    day: d,
                    hour,
                    minute,
                };
                let nominal = utc_ms_of_civil(civil);
                if nominal < after_wall.saturating_sub(3 * HOUR_MS) {
                    continue;
                }
                let at = match day_offset {
                    Some(off) => nominal.saturating_sub(off),
                    None => resolve_civil_instant(civil, tz)?,
                };
                if at <= after || at > until {
                    continue;
                }
                best_on_day = Some(match best_on_day {
                    Some(prev) => prev.min(at),
                    None => at,
                });
                if day_offset.is_some() {
                    // Constant offset preserves chronological order within the day.
                    return Ok(best_on_day);
                }
            }
        }
        if best_on_day.is_some() {
            return Ok(best_on_day);
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Threads SQLite (state/threads.db)
// ---------------------------------------------------------------------------

fn check_threads_db(profile: &Path) -> Result<bool, &'static str> {
    let Some(conn) =
        open_readonly_sqlite(profile, &["state", "threads.db"], MAX_THREADS_DB_VERSION)?
    else {
        return Ok(false);
    };

    // 1. Active routine runs needing startup reconciliation.
    if sqlite_table_exists(&conn, "routine_runs")? {
        let mut stmt = conn
            .prepare(
                "SELECT 1 FROM routine_runs \
                 WHERE status IN ('queued', 'starting', 'running', 'waiting') LIMIT 1",
            )
            .map_err(|_| NEEDS_HOST)?;
        if stmt.exists([]).map_err(|_| NEEDS_HOST)? {
            return Ok(true);
        }
    }

    // 2. Running workflow tasks, or ended/cancelled tasks with pending remote stops.
    if sqlite_table_exists(&conn, "workflow_tasks")? {
        let mut running_stmt = conn
            .prepare("SELECT 1 FROM workflow_tasks WHERE status = 'running' LIMIT 1")
            .map_err(|_| NEEDS_HOST)?;
        if running_stmt.exists([]).map_err(|_| NEEDS_HOST)? {
            return Ok(true);
        }

        let mut stops_stmt = conn
            .prepare(
                "SELECT json FROM workflow_tasks \
                 WHERE status != 'running' AND json LIKE '%pendingRemoteStops%'",
            )
            .map_err(|_| NEEDS_HOST)?;
        let rows = stops_stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| NEEDS_HOST)?;
        for row in rows {
            let json_text = row.map_err(|_| NEEDS_HOST)?;
            let parsed: Value = serde_json::from_str(&json_text).map_err(|_| NEEDS_HOST)?;
            if parsed
                .get("pendingRemoteStops")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty())
            {
                return Ok(true);
            }
        }
    }

    // 3. Active AutoFix PR watches (`watching`, `fixing`, or `pushed`).
    if sqlite_table_exists(&conn, "autofix_watches")? {
        let mut stmt = conn
            .prepare(
                "SELECT 1 FROM autofix_watches \
                 WHERE phase IN ('watching', 'fixing', 'pushed') LIMIT 1",
            )
            .map_err(|_| NEEDS_HOST)?;
        if stmt.exists([]).map_err(|_| NEEDS_HOST)? {
            return Ok(true);
        }
    }

    Ok(false)
}

// ---------------------------------------------------------------------------
// Cross-host Dispatches (state/dispatches.json)
// ---------------------------------------------------------------------------

fn check_dispatches(profile: &Path) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "dispatches.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err(NEEDS_HOST);
    }
    let Some(dispatches) = obj.get("dispatches").and_then(Value::as_array) else {
        return Ok(false);
    };
    for item in dispatches {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let valid_ids = rec.get("id").and_then(Value::as_str).is_some()
            && rec.get("originSessionId").and_then(Value::as_str).is_some()
            && rec.get("targetHostId").and_then(Value::as_str).is_some()
            && rec.get("targetSessionId").and_then(Value::as_str).is_some();
        if !valid_ids {
            continue;
        }
        let settled = rec.get("settled").and_then(Value::as_bool).unwrap_or(false);
        let awaiting_idle = rec
            .get("awaitingIdle")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !settled || awaiting_idle {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------
// Installed Plugins (state/kettu-plugins.json + per-plugin background.json)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum InstalledBotChannelMode {
    Shared,
    Connections,
    Legacy,
}

struct PluginsInfo {
    /// Earliest plugin background wake timestamp (or `now_ms` if immediate).
    next_due_at: Option<i64>,
    /// Enabled bot channels keyed by `plugin:<pluginId>:<channelId>`.
    bot_channels: HashMap<String, InstalledBotChannelMode>,
}

fn load_plugins_and_check_background(
    profile: &Path,
    now_ms: i64,
) -> Result<PluginsInfo, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "kettu-plugins.json"], MAX_JSON_BYTES)?
    else {
        return Ok(PluginsInfo {
            next_due_at: None,
            bot_channels: HashMap::new(),
        });
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if version < 1 || version > MAX_PLUGINS_VERSION {
        return Err(NEEDS_HOST);
    }
    let plugins = obj
        .get("plugins")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;

    let mut next_due_at: Option<i64> = None;
    let mut bot_channels = HashMap::new();

    for (plugin_id, raw_record) in plugins {
        let Some(rec) = raw_record.as_object() else {
            return Err(NEEDS_HOST);
        };
        let enabled = rec.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        if !enabled {
            continue;
        }
        let Some(contents) = rec.get("contents").and_then(Value::as_object) else {
            return Err(NEEDS_HOST);
        };

        // 1. Native auto-start program (`contents.programs.start == "auto"`).
        if let Some(programs) = contents.get("programs").and_then(Value::as_object)
            && programs.get("start").and_then(Value::as_str) == Some("auto")
        {
            update_earliest(&mut next_due_at, now_ms);
        }

        let permissions: Vec<&str> = contents
            .get("permissions")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();

        // 2. Installed bot channels for plugins holding `bots.bridge`.
        if permissions.contains(&"bots.bridge")
            && let Some(channels) = contents.get("botChannels").and_then(Value::as_array)
        {
            for ch in channels {
                let Some(ch_obj) = ch.as_object() else {
                    continue;
                };
                let Some(ch_id) = ch_obj.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if ch_id.is_empty() {
                    continue;
                }
                let mode = if ch_obj.get("connection").is_some_and(|v| !v.is_null()) {
                    InstalledBotChannelMode::Connections
                } else {
                    let caps = ch_obj.get("capabilities").and_then(Value::as_object);
                    let shared_app = caps
                        .and_then(|c| c.get("sharedApp"))
                        .and_then(Value::as_bool)
                        == Some(true);
                    let direct =
                        caps.and_then(|c| c.get("direct")).and_then(Value::as_bool) == Some(true);
                    let pairing_false =
                        caps.and_then(|c| c.get("pairing")).and_then(Value::as_bool) == Some(false);
                    if shared_app || (!direct && pairing_false) {
                        InstalledBotChannelMode::Shared
                    } else {
                        InstalledBotChannelMode::Legacy
                    }
                };
                let key = format!("plugin:{plugin_id}:{ch_id}");
                bot_channels.insert(key, mode);
            }
        }

        // 3. Background scripts and schedules (`contents.script` + `background` permission).
        let has_script = contents
            .get("script")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if has_script && permissions.contains(&"background") {
            let declared_bg = contents.get("background").and_then(Value::as_object);
            if let Some(bg) = declared_bg
                && bg.get("start").and_then(Value::as_bool) == Some(true)
            {
                update_earliest(&mut next_due_at, now_ms);
                continue;
            }
            if let Some(due) =
                check_plugin_background_schedules(profile, plugin_id, declared_bg, now_ms)?
            {
                update_earliest(&mut next_due_at, due);
            }
        }
    }

    Ok(PluginsInfo {
        next_due_at,
        bot_channels,
    })
}

fn check_plugin_background_schedules(
    profile: &Path,
    plugin_id: &str,
    declared_bg: Option<&serde_json::Map<String, Value>>,
    now_ms: i64,
) -> Result<Option<i64>, &'static str> {
    if !is_safe_segment(plugin_id) {
        return Err(NEEDS_HOST);
    }
    let mut declared_map: HashMap<&str, i64> = HashMap::new();
    if let Some(bg) = declared_bg
        && let Some(schedules) = bg.get("schedules").and_then(Value::as_array)
    {
        for item in schedules {
            if let Some(obj) = item.as_object()
                && let Some(name) = obj.get("name").and_then(Value::as_str)
                && let Some(every) = json_finite_i64(obj.get("every"))
                && every >= MIN_PLUGIN_WAKE_MS
            {
                declared_map.insert(name, every);
            }
        }
    }

    let kept_val = read_safe_json(
        profile,
        &["marketplace", "kettu-plugins", plugin_id, "background.json"],
        MAX_SMALL_JSON_BYTES,
    )?;

    let mut cancelled: HashSet<String> = HashSet::new();
    let mut kept_names: HashMap<String, (Option<i64>, i64, bool)> = HashMap::new();

    if let Some(val) = kept_val {
        let Some(root) = val.as_object() else {
            return Err(NEEDS_HOST);
        };
        if let Some(bg) = root.get("background").and_then(Value::as_object) {
            if let Some(arr) = bg.get("cancelled").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        cancelled.insert(s.to_owned());
                    }
                }
            }
            if let Some(scheds) = bg.get("schedules").and_then(Value::as_object) {
                for (name, item) in scheds {
                    let Some(obj) = item.as_object() else {
                        continue;
                    };
                    let Some(next_at) = json_finite_i64(obj.get("nextAt")) else {
                        continue;
                    };
                    let every = match obj.get("every") {
                        Some(Value::Null) => None,
                        other => match json_finite_i64(other) {
                            Some(e) if e >= MIN_PLUGIN_WAKE_MS => Some(e),
                            _ => continue,
                        },
                    };
                    let own = obj.get("own").and_then(Value::as_bool).unwrap_or(false);
                    kept_names.insert(name.clone(), (every, next_at, own));
                }
            }
        }
    }

    let mut earliest: Option<i64> = None;

    // Persisted schedules still active (script-owned or still declared in manifest).
    for (name, (every, next_at, own)) in &kept_names {
        let still_valid = if *own {
            true
        } else {
            declared_map
                .get(name.as_str())
                .is_some_and(|&decl_every| *every == Some(decl_every))
                && !cancelled.contains(name)
        };
        if still_valid {
            let clamped = if *next_at <= now_ms { now_ms } else { *next_at };
            update_earliest(&mut earliest, clamped);
        }
    }

    // Newly declared manifest schedules not cancelled and not already persisted with same interval.
    for (name, every) in declared_map {
        if cancelled.contains(name) {
            continue;
        }
        let already_kept = kept_names
            .get(name)
            .is_some_and(|(kept_every, _, own)| *own || *kept_every == Some(every));
        if !already_kept {
            let due = now_ms.saturating_add(every);
            update_earliest(&mut earliest, due);
        }
    }

    Ok(earliest)
}

// ---------------------------------------------------------------------------
// Bots, External Accounts, Bot Channels, Webhooks, and Pending Bot Work
// ---------------------------------------------------------------------------

struct LoadedBot {
    id: String,
    agent_id: String,
    paused: bool,
    private: bool,
    external_receive_off: bool,
    enabled_channels: HashSet<String>,
    has_enabled_webhook: bool,
}

fn check_bots(
    profile: &Path,
    plugins: &PluginsInfo,
    has_webhook_route: bool,
) -> Result<bool, &'static str> {
    let bots = load_bots(profile)?;
    let bots_by_id: HashMap<&str, &LoadedBot> = bots.iter().map(|b| (b.id.as_str(), b)).collect();

    // 1. Bot webhooks require live WebhookConnector when a route is available.
    if has_webhook_route && bots.iter().any(|b| b.has_enabled_webhook) {
        return Ok(true);
    }

    // 2. External Bot accounts (`external/accounts.json`) that actively receive.
    if check_external_bot_accounts(profile, &bots)? {
        return Ok(true);
    }

    // 3. Enabled plugin Bot channels (`state/bots-channels.json`).
    if check_bot_channels(profile, plugins, &bots, &bots_by_id)? {
        return Ok(true);
    }

    // 4. Open/pending Bot requests in `state/bots.db` and fallback `state/bots-requests.json`.
    if check_bots_db(profile)? || check_bots_requests_file(profile)? {
        return Ok(true);
    }

    // 5. In-flight local/remote Bot handoffs and pending runtime state.
    if check_bots_handoffs(profile)?
        || check_bots_remote_handoffs(profile)?
        || check_bots_runtime(profile)?
    {
        return Ok(true);
    }

    Ok(false)
}

fn is_bot_dir_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("bot-") else {
        return false;
    };
    (6..=24).contains(&rest.len())
        && rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn load_bots(profile: &Path) -> Result<Vec<LoadedBot>, &'static str> {
    let Some(entries) = read_safe_dir_names(profile, &["bots"])? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for entry in entries {
        if !is_bot_dir_name(&entry) {
            continue;
        }
        let Some(val) =
            read_safe_json(profile, &["bots", &entry, "bot.json"], MAX_SMALL_JSON_BYTES)?
        else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(agent_id) = obj.get("agentId").and_then(Value::as_str) else {
            continue;
        };
        if id != entry {
            continue;
        }
        let paused = obj.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let private = obj
            .get("collab")
            .and_then(Value::as_object)
            .and_then(|c| c.get("private"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let external_receive_off = obj
            .get("external")
            .and_then(Value::as_object)
            .and_then(|e| e.get("receiveOff"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut enabled_channels = HashSet::new();
        if let Some(channels) = obj.get("channels").and_then(Value::as_object) {
            for (ch_key, binding) in channels {
                if binding
                    .as_object()
                    .and_then(|b| b.get("enabled"))
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    enabled_channels.insert(ch_key.clone());
                }
            }
        }

        let has_enabled_webhook =
            obj.get("webhooks")
                .and_then(Value::as_array)
                .is_some_and(|hooks| {
                    hooks.iter().any(|h| {
                        h.as_object()
                            .and_then(|o| o.get("enabled"))
                            .and_then(Value::as_bool)
                            == Some(true)
                    })
                });

        out.push(LoadedBot {
            id: id.to_owned(),
            agent_id: agent_id.to_owned(),
            paused,
            private,
            external_receive_off,
            enabled_channels,
            has_enabled_webhook,
        });
    }
    Ok(out)
}

fn check_external_bot_accounts(profile: &Path, bots: &[LoadedBot]) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["external", "accounts.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > MAX_EXTERNAL_ACCOUNTS_VERSION
    {
        return Err(NEEDS_HOST);
    }
    let accounts = obj
        .get("accounts")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    for item in accounts {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(agent_id) = rec.get("agentId").and_then(Value::as_str) else {
            continue;
        };
        // Matches ExternalBots::receives(agentId): !bot.paused && !bot.external.receiveOff.
        if bots
            .iter()
            .any(|b| b.agent_id == agent_id && !b.paused && !b.external_receive_off)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_bot_channels(
    profile: &Path,
    plugins: &PluginsInfo,
    bots: &[LoadedBot],
    bots_by_id: &HashMap<&str, &LoadedBot>,
) -> Result<bool, &'static str> {
    if plugins.bot_channels.is_empty() || bots.is_empty() {
        return Ok(false);
    }
    let Some(val) = read_safe_json(
        profile,
        &["state", "bots-channels.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj.get("version").and_then(Value::as_i64).unwrap_or(0);
    if version > 3 {
        return Err(NEEDS_HOST);
    }

    // Shared-app channels (version 2 or 3).
    if (version == 2 || version == 3)
        && let Some(configs) = obj.get("configs").and_then(Value::as_object)
    {
        for (ch_key, cfg_val) in configs {
            if plugins.bot_channels.get(ch_key) != Some(&InstalledBotChannelMode::Shared) {
                continue;
            }
            let Some(cfg) = cfg_val.as_object() else {
                continue;
            };
            if cfg.get("enabled").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let default_bot_id = cfg.get("defaultBotId").and_then(Value::as_str);
            let any_bot_allows = bots.iter().any(|b| {
                if b.private {
                    return false;
                }
                if b.enabled_channels.contains(ch_key) {
                    return true;
                }
                default_bot_id == Some(b.id.as_str())
            });
            if any_bot_allows {
                return Ok(true);
            }
        }
    }

    // Per-Bot connection channels (version 3).
    if version == 3
        && let Some(connections) = obj.get("connections").and_then(Value::as_object)
    {
        for conn_val in connections.values() {
            let Some(conn) = conn_val.as_object() else {
                continue;
            };
            let Some(bot_id) = conn.get("botId").and_then(Value::as_str) else {
                continue;
            };
            let Some(ch_key) = conn.get("channelKey").and_then(Value::as_str) else {
                continue;
            };
            if plugins.bot_channels.get(ch_key) != Some(&InstalledBotChannelMode::Connections) {
                continue;
            }
            if let Some(bot) = bots_by_id.get(bot_id)
                && bot.enabled_channels.contains(ch_key)
            {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

fn is_bot_request_active(req: &Value) -> Result<bool, &'static str> {
    let Some(obj) = req.as_object() else {
        return Err(NEEDS_HOST);
    };
    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .ok_or(NEEDS_HOST)?;
    // Non-terminal statuses (`received`, `queued`, `running`, `waiting_user`, etc.)
    // represent active/pending work that requires BotManager recovery/draining.
    if !matches!(status, "delivered" | "failed" | "cancelled" | "expired") {
        return Ok(true);
    }
    // Terminal request with active delivery triage or running delivery step.
    if obj.get("archivedAt").is_none_or(Value::is_null)
        && obj.get("supersededBy").is_none_or(Value::is_null)
        && let Some(delivery) = obj.get("delivery").and_then(Value::as_object)
    {
        if delivery.get("triaging").and_then(Value::as_bool) == Some(true) {
            return Ok(true);
        }
        if let Some(steps) = delivery.get("steps").and_then(Value::as_array)
            && steps.iter().any(|step| {
                step.as_object()
                    .and_then(|s| s.get("state"))
                    .and_then(Value::as_str)
                    == Some("running")
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_bots_db(profile: &Path) -> Result<bool, &'static str> {
    let Some(conn) = open_readonly_sqlite(profile, &["state", "bots.db"], MAX_BOTS_DB_VERSION)?
    else {
        return Ok(false);
    };
    if !sqlite_table_exists(&conn, "requests")? {
        return Ok(false);
    }
    let mut stmt = conn
        .prepare("SELECT json FROM requests WHERE open = 1")
        .map_err(|_| NEEDS_HOST)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| NEEDS_HOST)?;
    for row in rows {
        let json_text = row.map_err(|_| NEEDS_HOST)?;
        let parsed: Value = serde_json::from_str(&json_text).map_err(|_| NEEDS_HOST)?;
        if is_bot_request_active(&parsed)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_bots_requests_file(profile: &Path) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "bots-requests.json"], MAX_JSON_BYTES)?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let requests = obj
        .get("requests")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    for item in requests {
        if is_bot_request_active(item)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_bots_handoffs(profile: &Path) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "bots-handoffs.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let has_active = obj
        .get("handoffs")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    Ok(has_active)
}

fn check_bots_remote_handoffs(profile: &Path) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "bots-remote-handoffs.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err(NEEDS_HOST);
    }
    let has_outbound = obj
        .get("outbound")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    Ok(has_outbound)
}

fn check_bots_runtime(profile: &Path) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "bots-runtime.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };

    let map_has_non_empty_array = |key: &str| -> bool {
        obj.get(key).and_then(Value::as_object).is_some_and(|map| {
            map.values()
                .any(|v| v.as_array().is_some_and(|arr| !arr.is_empty()))
        })
    };
    let array_non_empty = |key: &str| -> bool {
        obj.get(key)
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
    };

    if map_has_non_empty_array("pendingReports")
        || map_has_non_empty_array("channelWaiting")
        || map_has_non_empty_array("mainTurnQueues")
        || array_non_empty("mainTurnArmed")
        || array_non_empty("chatTurnArmed")
        || array_non_empty("siblingOpeningTurns")
        || array_non_empty("heldCleanups")
    {
        return Ok(true);
    }

    // Check webhookSessions.*.waiting queues.
    if let Some(ws) = obj.get("webhookSessions").and_then(Value::as_object) {
        for entry in ws.values() {
            if entry
                .as_object()
                .and_then(|e| e.get("waiting"))
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty())
            {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

// ---------------------------------------------------------------------------
// Focused unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempProfile {
        dir: PathBuf,
    }

    impl TempProfile {
        fn new(label: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-bg-test-{}-{}-{}",
                std::process::id(),
                label,
                n
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp profile dir");
            Self { dir }
        }

        fn write(&self, rel: &str, content: &str) {
            let path = self.dir.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(path, content).expect("write test file");
        }

        fn write_json(&self, rel: &str, val: &Value) {
            self.write(rel, &serde_json::to_string(val).expect("serialize json"));
        }

        fn path(&self) -> &Path {
            &self.dir
        }
    }

    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn utc_tz() -> TzResolver {
        TzResolver::Custom(|_| Ok(UtcOffset::UTC))
    }

    // 2026-06-15T12:00:00Z
    const NOW: i64 = 1_781_524_800_000;

    #[test]
    fn empty_profile_and_harmless_defaults_are_idle() {
        let p = TempProfile::new("defaults");
        let defaults = json!({
            "version": 1,
            "cloud": { "enabled": true, "marketplaceCatalog": false },
            "onboarding": { "done": true, "step": "agents" },
            "general": {
                "background": true,
                "openAtLogin": true,
                "restoreLastSession": true,
                "continueAfterLimit": true,
                "autoResumeAfterUpdate": true,
                "archiveInactiveDays": 30
            },
            "git": { "backgroundFetch": true },
            "updates": {
                "automatic": "download",
                "autoUpdateSafeExtensions": true,
                "checkAgents": true
            },
            "remote": {
                "enabled": false,
                "direct": { "enabled": true },
                "relay": true,
                "communityRelay": true,
                "discoverable": true
            },
            "mcp": { "kettu": { "off": [], "external": { "enabled": false, "httpEnabled": true, "port": 0 } } },
            "cli": { "agents": { "enabled": false } }
        });

        assert_eq!(
            background_with_tz(p.path(), &defaults, NOW, &utc_tz()),
            Ok(None)
        );
        assert_eq!(
            background_with_tz(p.path(), &Value::Null, NOW, &utc_tz()),
            Ok(None)
        );
    }

    #[test]
    fn nonexistent_profile_dir_is_idle_for_default_settings() {
        let missing = std::env::temp_dir().join(format!(
            "kettu-bg-missing-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        assert_eq!(
            background_with_tz(&missing, &json!({}), NOW, &utc_tz()),
            Ok(None)
        );
    }

    #[test]
    fn settings_listeners_wake_immediately() {
        let p = TempProfile::new("listeners");
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({ "remote": { "enabled": true } }),
                NOW,
                &utc_tz()
            ),
            Ok(Some(NOW))
        );
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({ "mcp": { "kettu": { "external": { "enabled": true } } } }),
                NOW,
                &utc_tz()
            ),
            Ok(Some(NOW))
        );
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({ "cli": { "agents": { "enabled": true } } }),
                NOW,
                &utc_tz()
            ),
            Ok(Some(NOW))
        );
    }

    #[test]
    fn simple_local_sessions_and_completed_metadata_stay_idle() {
        let p = TempProfile::new("idle-data");
        p.write_json(
            "state/sessions.json",
            &json!({
                "version": 1,
                "sessions": [
                    { "id": "s1", "agentId": "claude-code", "origin": "user", "updatedAt": NOW - 5000 },
                    { "id": "s2", "agentId": "codex", "origin": "user", "archivedAt": NOW - 1000 }
                ]
            }),
        );
        p.write_json(
            "state/reminders.json",
            &json!({
                "version": 1,
                "reminders": [
                    { "id": "r1", "sessionId": "s1", "at": NOW + 60_000, "setAt": NOW - 1000, "status": "done" },
                    { "id": "r2", "sessionId": "s1", "at": NOW - 60_000, "setAt": NOW - 2000, "status": "due" },
                    { "id": "r3", "sessionId": "s2", "at": NOW + 60_000, "setAt": NOW - 1000, "status": "pending" },
                    { "id": "r4", "sessionId": "deleted", "at": NOW + 60_000, "setAt": NOW - 1000, "status": "pending" }
                ]
            }),
        );
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000001",
                        "enabled": false,
                        "checkedThrough": NOW - 600_000,
                        "trigger": { "kind": "schedule", "schedule": { "kind": "every", "minutes": 5, "from": NOW - 300_000 } }
                    },
                    {
                        "id": "r-000000000002",
                        "enabled": true,
                        "checkedThrough": NOW,
                        "trigger": { "kind": "schedule", "schedule": { "kind": "once", "at": "2026-06-15T11:00", "timeZone": "UTC" } }
                    }
                ]
            }),
        );
        p.write_json(
            "state/dispatches.json",
            &json!({
                "version": 1,
                "dispatches": [
                    { "id": "d1", "originSessionId": "s1", "targetHostId": "h1", "targetSessionId": "ts1", "settled": true }
                ]
            }),
        );
        p.write_json(
            "state/running-sessions.json",
            &json!({ "version": 1, "updatedAt": NOW, "gracefulShutdown": true, "sessions": [] }),
        );
        p.write_json(
            "state/bots-handoffs.json",
            &json!({ "handoffs": [], "history": [{ "id": "h1" }] }),
        );
        p.write_json(
            "state/bots-runtime.json",
            &json!({ "pendingReports": {}, "webhookDeliveries": { "b1": [{ "id": "w1" }] } }),
        );
        p.write_json(
            "remote/account.json",
            &json!({
                "version": 1,
                "profile": { "id": "acct-1", "email": "a@example.com", "name": null, "avatarUrl": null },
                "subscription": "free",
                "token": "sealed-placeholder",
                "encrypted": true,
                "plainText": false
            }),
        );
        p.write_json(
            "bots/bot-abcdef12/bot.json",
            &json!({ "id": "bot-abcdef12", "agentId": "claude-code", "paused": false }),
        );

        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(None)
        );
    }

    #[test]
    fn reminders_and_session_continues_return_earliest_due() {
        let p = TempProfile::new("scheduled-due");
        p.write_json(
            "state/sessions.json",
            &json!({
                "version": 1,
                "sessions": [
                    {
                        "id": "s1",
                        "agentId": "claude-code",
                        "origin": "user",
                        "lastTurn": { "reason": "limit", "continuesAt": NOW + 120_000 }
                    },
                    {
                        "id": "s2",
                        "agentId": "codex",
                        "origin": "user",
                        "lastTurn": { "reason": "limit", "continuesAt": NOW + 10_000 }
                    }
                ]
            }),
        );
        p.write_json(
            "state/reminders.json",
            &json!({
                "version": 1,
                "reminders": [
                    { "id": "r1", "sessionId": "s1", "at": NOW + 90_000, "setAt": NOW - 1000, "status": "pending" }
                ]
            }),
        );

        // codex is set to `stop`, so s2's continuesAt is ignored; reminder at +90_000 beats s1 (+150_000).
        let settings = json!({
            "version": 1,
            "atLimit": { "codex": { "mode": "stop", "to": [] } }
        });
        assert_eq!(
            background_with_tz(p.path(), &settings, NOW, &utc_tz()),
            Ok(Some(NOW + 90_000))
        );
    }

    #[test]
    fn routines_every_weekly_cron_and_overdue_catchup() {
        let p = TempProfile::new("routines");
        // NOW = 2026-06-15T12:00:00Z (Monday = weekday 1).
        // Daily cron at 12:30 UTC -> NOW + 30 min.
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000010",
                        "enabled": true,
                        "checkedThrough": NOW,
                        "trigger": { "kind": "schedule", "schedule": { "kind": "cron", "expression": "30 12 * * *", "timeZone": "UTC" } }
                    },
                    {
                        "id": "r-000000000011",
                        "enabled": true,
                        "checkedThrough": NOW,
                        "trigger": { "kind": "schedule", "schedule": { "kind": "weekly", "days": [2], "time": "09:00", "timeZone": "UTC" } }
                    },
                    {
                        "id": "r-000000000012",
                        "enabled": true,
                        "checkedThrough": NOW,
                        "trigger": { "kind": "schedule", "schedule": { "kind": "every", "minutes": 45, "from": NOW } }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(NOW + 30 * MINUTE_MS))
        );

        // Overdue catch-up when checkedThrough is in the past before a scheduled tick.
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000013",
                        "enabled": true,
                        "checkedThrough": NOW - 20 * MINUTE_MS,
                        "trigger": { "kind": "schedule", "schedule": { "kind": "every", "minutes": 10, "from": NOW - 20 * MINUTE_MS } }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(NOW))
        );
    }

    #[test]
    fn non_utc_iana_routine_timezone_delegates_to_host() {
        let p = TempProfile::new("iana-tz");
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000020",
                        "enabled": true,
                        "checkedThrough": NOW,
                        "trigger": { "kind": "schedule", "schedule": { "kind": "weekly", "days": [1], "time": "09:00", "timeZone": "America/New_York" } }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Err(NEEDS_HOST)
        );
    }

    #[test]
    fn dst_gap_and_overlap_resolution_matches_schedule_contract() {
        // Synthetic DST zone: offset switches +00:00 -> +01:00 at 2026-03-29T01:00:00Z (gap 01:00..02:00)
        // and switches +01:00 -> +00:00 at 2026-10-25T01:00:00Z (overlap 01:00..02:00).
        fn synthetic_tz(utc: OffsetDateTime) -> Result<UtcOffset, ()> {
            let spring = OffsetDateTime::from_unix_timestamp(1_774_746_000).unwrap(); // 2026-03-29T01:00:00Z
            let fall = OffsetDateTime::from_unix_timestamp(1_792_890_000).unwrap(); // 2026-10-25T01:00:00Z
            if utc >= spring && utc < fall {
                Ok(UtcOffset::from_hms(1, 0, 0).unwrap())
            } else {
                Ok(UtcOffset::UTC)
            }
        }
        let tz = TzResolver::Custom(synthetic_tz);

        // Gap: 2026-03-29T01:30 local does not exist -> runs at gap end (01:00:00Z = 02:00 local).
        let gap_at = resolve_civil_instant(
            parse_once_civil("2026-03-29T01:30").unwrap(),
            ScheduleTz::Local(&tz),
        )
        .unwrap();
        assert_eq!(gap_at, 1_774_746_000_000);

        // Overlap: 2026-10-25T01:30 occurs at 00:30:00Z (+01:00) and 01:30:00Z (+00:00) -> earliest.
        let overlap_at = resolve_civil_instant(
            parse_once_civil("2026-10-25T01:30").unwrap(),
            ScheduleTz::Local(&tz),
        )
        .unwrap();
        assert_eq!(overlap_at, 1_792_890_000_000 - 30 * MINUTE_MS);
    }

    #[test]
    fn threads_db_and_bots_db_detect_active_vs_idle_rows() {
        let p = TempProfile::new("sqlite");
        fs::create_dir_all(p.path().join("state")).unwrap();

        // threads.db: ended workflow + idle autofix + succeeded routine run -> idle.
        {
            let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
            conn.execute_batch(
                "PRAGMA user_version = 20;
                 CREATE TABLE routine_runs (routine_id TEXT, seq INT, run_id TEXT, session_id TEXT, status TEXT, json TEXT);
                 CREATE TABLE workflow_tasks (task_id TEXT PRIMARY KEY, project_path TEXT, status TEXT, updated_at INT, json TEXT);
                 CREATE TABLE autofix_watches (pr_url TEXT PRIMARY KEY, project_path TEXT, phase TEXT, updated_at INT);
                 INSERT INTO routine_runs VALUES ('r1', 1, 'run1', NULL, 'succeeded', '{}');
                 INSERT INTO workflow_tasks VALUES ('t1', '/p', 'ended', 100, '{\"status\":\"ended\"}');
                 INSERT INTO autofix_watches VALUES ('https://github.com/a/b/pull/1', '/p', 'idle', 100);",
            )
            .unwrap();
        }
        // bots.db: open=1 row that is only an unseen terminal failure -> idle.
        {
            let conn = Connection::open(p.path().join("state/bots.db")).unwrap();
            conn.execute_batch(
                "PRAGMA user_version = 1;
                 CREATE TABLE requests (id TEXT PRIMARY KEY, open INT, json TEXT);
                 INSERT INTO requests VALUES ('req1', 1, '{\"id\":\"req1\",\"status\":\"failed\",\"seen\":false}');",
            )
            .unwrap();
        }
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(None)
        );

        // Insert a pushed autofix watch -> immediate wake.
        {
            let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
            conn.execute(
                "INSERT INTO autofix_watches VALUES ('https://github.com/a/b/pull/2', '/p', 'pushed', 200)",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(NOW))
        );

        // Reset autofix to idle, add queued bot request -> immediate wake.
        {
            let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
            conn.execute("DELETE FROM autofix_watches", []).unwrap();
            let bconn = Connection::open(p.path().join("state/bots.db")).unwrap();
            bconn
                .execute(
                    "INSERT INTO requests VALUES ('req2', 1, '{\"id\":\"req2\",\"status\":\"queued\"}')",
                    [],
                )
                .unwrap();
        }
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(NOW))
        );
    }

    #[test]
    fn plugins_background_schedules_and_bot_channels() {
        let p = TempProfile::new("plugins");
        p.write_json(
            "state/kettu-plugins.json",
            &json!({
                "version": 1,
                "plugins": {
                    "plug-sched": {
                        "enabled": true,
                        "contents": {
                            "script": "index.js",
                            "permissions": ["background"],
                            "background": {
                                "start": false,
                                "schedules": [{ "name": "poll", "every": 600000 }]
                            }
                        }
                    },
                    "plug-off": {
                        "enabled": false,
                        "contents": {
                            "script": "index.js",
                            "permissions": ["background"],
                            "background": { "start": true, "schedules": [] }
                        }
                    }
                }
            }),
        );
        // No background.json yet -> declared schedule arms at now + every.
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(NOW + 600_000))
        );

        // Persisted background.json with earlier nextAt wins.
        p.write_json(
            "marketplace/kettu-plugins/plug-sched/background.json",
            &json!({
                "background": {
                    "lastWokeAt": NOW - 60_000,
                    "schedules": { "poll": { "every": 600000, "nextAt": NOW + 120_000, "own": false } },
                    "cancelled": []
                }
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(NOW + 120_000))
        );

        // Enabled bot channel plugin + enabled bot connection wakes immediately.
        p.write_json(
            "state/kettu-plugins.json",
            &json!({
                "version": 1,
                "plugins": {
                    "tg": {
                        "enabled": true,
                        "contents": {
                            "script": "index.js",
                            "permissions": ["bots.bridge"],
                            "botChannels": [{ "id": "telegram", "connection": { "fields": [] } }]
                        }
                    }
                }
            }),
        );
        p.write_json(
            "bots/bot-chan0001/bot.json",
            &json!({
                "id": "bot-chan0001",
                "agentId": "claude-code",
                "channels": { "plugin:tg:telegram": { "enabled": true } }
            }),
        );
        p.write_json(
            "state/bots-channels.json",
            &json!({
                "version": 3,
                "configs": {},
                "connections": {
                    "c1": { "id": "c1", "botId": "bot-chan0001", "channelKey": "plugin:tg:telegram" }
                }
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(NOW))
        );
    }

    #[test]
    fn bots_webhooks_and_external_accounts_respect_routes_and_receive_flags() {
        let p = TempProfile::new("bots-live");
        p.write_json(
            "bots/bot-ext00001/bot.json",
            &json!({
                "id": "bot-ext00001",
                "agentId": "external~muse-aabbcc",
                "paused": false,
                "external": { "receiveOff": true },
                "webhooks": [{ "id": "wh1", "enabled": true }]
            }),
        );
        p.write_json(
            "external/accounts.json",
            &json!({
                "version": 1,
                "accounts": [{ "agentId": "external~muse-aabbcc", "accountId": "u1" }]
            }),
        );
        // receiveOff=true and no signed-in account or own relay -> idle!
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(None)
        );

        // Enabling own relay gives webhook a route -> wake immediately.
        let with_own_relay = json!({
            "version": 1,
            "remote": {
                "enabled": false,
                "ownRelays": [{ "id": "r1", "url": "https://relay.example", "enabled": true }]
            }
        });
        assert_eq!(
            background_with_tz(p.path(), &with_own_relay, NOW, &utc_tz()),
            Ok(Some(NOW))
        );
    }

    #[test]
    fn fail_closed_on_corrupt_or_encrypted_sync_grant() {
        let p = TempProfile::new("fail-closed");
        assert_eq!(
            background_with_tz(p.path(), &json!([1, 2, 3]), NOW, &utc_tz()),
            Err(NEEDS_HOST)
        );
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({ "version": 1, "unread": true }),
                NOW,
                &utc_tz()
            ),
            Err(NEEDS_HOST)
        );

        // Signed-in account with sealed desktop-preferences.json -> Err("needs_host").
        p.write_json(
            "remote/account.json",
            &json!({
                "version": 1,
                "profile": { "id": "user-42", "email": "u@example.com", "name": null, "avatarUrl": null },
                "subscription": "pro",
                "token": "sealed-token",
                "encrypted": true,
                "plainText": false
            }),
        );
        let hash = sha256_hex_prefix(b"user-42", 32);
        p.write_json(
            &format!("sync/accounts/{hash}/desktop-preferences.json"),
            &json!({ "sealed": "ZmFrZQ==" }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({ "version": 1 }), NOW, &utc_tz()),
            Err(NEEDS_HOST)
        );

        // With cloud disabled (and no backend-*.json), official sync grant does not wake.
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({ "version": 1, "cloud": { "enabled": false } }),
                NOW,
                &utc_tz()
            ),
            Ok(None)
        );
    }
}
