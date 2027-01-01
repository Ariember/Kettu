//! Read-only background work inspection. Native scheduling owns routine,
//! reminder and quota-reset deadlines independently of compatibility listeners.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::bots::inbound::state::work::Work as WebhookWork;
use super::schedules::time_calc::{
    MINUTE_MS, TzResolver, evaluate_routine_schedule, parse_once_civil, parse_stored_schedule,
    resolve_local_wall_time,
};

const MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SMALL_JSON_BYTES: u64 = 4 * 1024 * 1024;
const MAX_REMINDERS_ID_CHARS: usize = 200;
const MAX_SESSIONS_VERSION: i64 = 1;
const MAX_ROUTINES_VERSION: i64 = 1;
const MAX_REMINDERS_VERSION: i64 = 1;
const MAX_EXTERNAL_ACCOUNTS_VERSION: i64 = 1;
const MAX_RUNNING_SESSIONS_VERSION: i64 = 1;
const MAX_AGENT_PROCESSES_VERSION: i64 = 1;
const MAX_ACCOUNT_VERSION: i64 = 1;
const MAX_THREADS_DB_VERSION: i64 = 20;
const MAX_BOTS_DB_VERSION: i64 = 1;

const CONTINUE_AFTER_RESET_MS: i64 = 30_000;
const UPDATE_RESUME_MAX_AGE_MS: i64 = 30 * MINUTE_MS;
const UPDATE_RESUME_FUTURE_SKEW_MS: i64 = MINUTE_MS;
const FILE_ACCESS_REOPEN_MAX_AGE_MS: i64 = 30 * MINUTE_MS;
const FILE_ACCESS_REOPEN_FUTURE_SKEW_MS: i64 = MINUTE_MS;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 200;

/// Standalone callers own their timers. Other callers may also request a
/// wake-up for a listener or a startup recovery operation.
#[derive(Default)]
pub struct Deadlines {
    host: Option<i64>,
    continuations: HashMap<String, i64>,
    reminders: Option<i64>,
    routines: Option<i64>,
    pub recover_routines: bool,
    pub recover_workflows: bool,
    pub native_hooks: bool,
    local_zone: Option<jiff::tz::TimeZone>,
}

impl Deadlines {
    pub fn host_now(now: i64) -> Self {
        Self {
            host: Some(now),
            ..Self::default()
        }
    }

    pub fn host_due(&self, now: i64) -> bool {
        self.host.is_some_and(|at| at <= now)
    }

    pub fn next(&self) -> Option<i64> {
        self.host
            .into_iter()
            .chain(self.continuations.values().copied().min())
            .chain(self.reminders)
            .chain(self.routines)
            .min()
    }

    /// A launch failure must not re-arm the same reset on each clock tick.
    /// A changed reset, or removing and adding the request, permits a new attempt.
    pub fn exclude_attempted(&mut self, attempted: &mut HashMap<String, i64>) {
        attempted.retain(|id, at| self.continuations.get(id) == Some(at));
        self.continuations
            .retain(|id, _| !attempted.contains_key(id));
    }

    // An in-flight side question has not consumed the reset. Bound retries to
    // the broker's wall clock refresh interval while preserving other timers.
    pub fn defer_busy(&mut self, now: i64, busy: impl Fn(&str) -> bool) {
        for (id, deadline) in &mut self.continuations {
            if *deadline <= now && busy(id) {
                *deadline = now.saturating_add(30_000);
            }
        }
    }

    pub fn due_continuations(&self, now: i64) -> impl Iterator<Item = (&str, i64)> {
        self.continuations
            .iter()
            .filter(move |(_, when)| **when <= now)
            .map(|(id, at)| (id.as_str(), *at))
    }

    pub fn routines_due(&self, now: i64) -> bool {
        self.routines.is_some_and(|at| at <= now)
    }

    pub fn time_zone_changed(&self) -> bool {
        let Some(previous) = &self.local_zone else {
            return false;
        };
        jiff::tz::reset_system_time_zone_cache();
        jiff::tz::TimeZone::try_system().as_ref().ok() != Some(previous)
    }
}

pub fn deadlines(profile: &Path, raw: &Value, now: i64) -> Result<Deadlines, &'static str> {
    deadlines_with_tz(profile, raw, now, &TzResolver::local())
}

/// Only the desktop broker can keep the loopback endpoints available across
/// worker shutdown. Other callers still need a running host for those ports.
pub fn broker_deadlines(profile: &Path, raw: &Value, now: i64) -> Result<Deadlines, &'static str> {
    broker_deadlines_active(profile, raw, now, false, false, None)
}

pub fn broker_deadlines_active(
    profile: &Path,
    raw: &Value,
    now: i64,
    active_routines: bool,
    active_workflows: bool,
    active_webhook: Option<&WebhookWork>,
) -> Result<Deadlines, &'static str> {
    inspect(
        profile,
        raw,
        now,
        &TzResolver::local(),
        Some(Active {
            standalone: false,
            routines: active_routines,
            workflows: active_workflows,
            webhook: active_webhook,
        }),
    )
}

/// Keep independent reminders and schedules running when a legacy background
/// integration is unavailable in a native installation.
pub fn standalone_deadlines(
    profile: &Path,
    raw: &Value,
    now: i64,
    routines: bool,
    workflows: bool,
    webhook: Option<&WebhookWork>,
) -> Result<Deadlines, &'static str> {
    inspect(
        profile,
        raw,
        now,
        &TzResolver::local(),
        Some(Active {
            standalone: true,
            routines,
            workflows,
            webhook,
        }),
    )
}

#[derive(Default)]
struct Active<'a> {
    standalone: bool,
    routines: bool,
    workflows: bool,
    webhook: Option<&'a WebhookWork>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Loopback {
    pub cli: bool,
    pub external: bool,
    pub http: Option<u16>,
}

impl Loopback {
    pub fn from_profile(raw: &Value) -> Result<Self, &'static str> {
        let cli = opt_bool(raw.pointer("/cli/agents/enabled"), false)?;
        let Some(endpoint) = raw
            .pointer("/mcp/kettu/external")
            .or_else(|| raw.pointer("/desktopPreferences/builtin/external"))
        else {
            return Ok(Self {
                cli,
                ..Self::default()
            });
        };
        let endpoint = endpoint.as_object().ok_or("invalid_settings")?;
        let external = opt_bool(endpoint.get("enabled"), false)?;
        let http = opt_bool(endpoint.get("httpEnabled"), true)?;
        let port = match endpoint.get("port") {
            None => 0,
            Some(value) => value
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .filter(|port| *port == 0 || *port >= 1024)
                .ok_or("invalid_settings")?,
        };
        Ok(Self {
            cli,
            external,
            http: (external && http).then_some(port),
        })
    }
}

/// Returns the next deadline for callers that only need the earliest wake time.
///
/// - `Ok(None)`: no current or scheduled work.
/// - `Ok(Some(now_ms))`: active background service or a task due now.
/// - `Ok(Some(epoch_ms))`: next scheduled due event (`epoch_ms > now_ms`).
/// - An error if the profile cannot be inspected safely.
pub fn background(profile: &Path, raw: &Value, now_ms: i64) -> Result<Option<i64>, &'static str> {
    background_with_tz(profile, raw, now_ms, &TzResolver::local())
}

fn background_with_tz(
    profile: &Path,
    raw: &Value,
    now_ms: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    Ok(deadlines_with_tz(profile, raw, now_ms, tz)?.next())
}

fn deadlines_with_tz(
    profile: &Path,
    raw: &Value,
    now_ms: i64,
    tz: &TzResolver,
) -> Result<Deadlines, &'static str> {
    inspect(profile, raw, now_ms, tz, None)
}

fn inspect(
    profile: &Path,
    raw: &Value,
    now_ms: i64,
    tz: &TzResolver,
    owner: Option<Active<'_>>,
) -> Result<Deadlines, &'static str> {
    let broker = owner.is_some();
    let Active {
        standalone,
        routines: active_routines,
        workflows: active_workflows,
        webhook: active_webhook,
    } = owner.unwrap_or_default();
    let settings = parse_settings(raw)?;
    let local = Loopback::from_profile(raw)?;

    // Validate profile root before any short-circuit so a symlinked or
    // unreadable profile always fails closed.
    let profile_exists = validate_profile_dir(profile)?;

    // Settings-driven background listeners that require the live Node host now.
    if (settings.external_mcp_enabled && !standalone)
        || (!broker && (settings.remote_enabled || local.external || local.cli))
    {
        return Ok(Deadlines::host_now(now_ms));
    }

    if !profile_exists {
        return Ok(Deadlines::default());
    }

    // The broker reconciles process and update markers under the profile
    // lock before loading a catalog. Re-reading them at each deadline would
    // also mistake an in-flight native session for a crashed one.
    if !standalone
        && (check_project_move(profile)?
            || check_update_resume(profile, now_ms)?
            || check_file_access_reopen(profile, now_ms)?
            || check_browser_connector(profile)?
            || check_running_sessions(profile)?
            || check_agent_processes(profile)?)
    {
        return Ok(Deadlines::host_now(now_ms));
    }

    // Account sign-in metadata (read-only; sign-in alone does not wake).
    let signed_in_account_id = read_signed_in_account_id(profile)?;

    if !standalone && (!broker || !super::account::handles_sync(profile, raw)) {
        check_sync_state(
            profile,
            settings.cloud_effective,
            signed_in_account_id.as_deref(),
        )?;
    }

    let mut earliest: Option<i64> = None;

    // Sessions index: needed for at-limit continuations and reminder filtering.
    let sessions_info = load_sessions_and_check_continues(profile, &settings, now_ms)?;
    if !standalone && let Some(due) = sessions_info.next_continue_at {
        if due <= now_ms {
            return Ok(Deadlines::host_now(now_ms));
        }
        update_earliest(&mut earliest, due);
    }

    let reminders = check_reminders(profile, &sessions_info, now_ms, tz)?;

    // Routines (enabled schedules and one-time waits).
    // A plan-limit pause can outlive every active run. Keep the lightweight
    // inspection path for idle profiles with no runtime deadlines.
    let mut routines =
        if active_routines || (broker && !super::schedules::active_pauses(profile).is_empty()) {
            super::schedules::dispatch::next_routine_deadline_with_tz(profile, now_ms, tz)?
        } else {
            check_routines(profile, now_ms, tz)?
        };
    if !broker && let Some(due) = routines.take() {
        if due <= now_ms {
            return Ok(Deadlines::host_now(now_ms));
        }
        update_earliest(&mut earliest, due);
    }

    // Threads SQLite database (active routine runs, running/pending workflow
    // tasks, active autofix PR watches).
    let mut recover_routines = false;
    let mut recover_workflows = false;
    let pending = check_threads_db(
        profile,
        &mut recover_routines,
        active_workflows,
        &mut recover_workflows,
    )?;
    if (pending && !standalone) || (!broker && recover_workflows) || (!broker && recover_routines) {
        return Ok(Deadlines::host_now(now_ms));
    }
    recover_routines &= !active_routines;
    if recover_routines {
        routines = Some(now_ms);
    }

    // Cross-host session dispatches waiting for remote completion/idle reports.
    if !standalone && check_dispatches(profile)? {
        return Ok(Deadlines::host_now(now_ms));
    }

    // Bots: external accounts, webhooks, pending requests,
    // in-flight handoffs, and pending runtime work.
    let has_webhook_route =
        (settings.cloud_effective && signed_in_account_id.is_some()) || settings.own_relays_enabled;
    let native_hooks =
        broker && has_webhook_route && super::bots::inbound::native_supported(profile, raw);
    let native_hooks = match check_bots(profile, has_webhook_route, native_hooks, active_webhook) {
        Ok(false) => native_hooks,
        Ok(true) if standalone => {
            eprintln!("Bot integrations paused pending recovery of account or delivery state.");
            false
        }
        Err(error) if standalone => {
            eprintln!("Bot background state is unavailable ({error}).");
            false
        }
        Ok(true) => return Ok(Deadlines::host_now(now_ms)),
        Err(reason) => return Err(reason),
    };

    Ok(Deadlines {
        host: earliest,
        continuations: if standalone {
            sessions_info.continuations
        } else {
            HashMap::new()
        },
        native_hooks,
        reminders,
        routines,
        recover_routines,
        recover_workflows,
        local_zone: tz.resolved_zone(),
    })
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
                continue_after_limit: true,
                at_limit_modes: HashMap::new(),
            });
        }
        _ => return Err("invalid_settings"),
    };

    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err("invalid_settings");
    }
    if let Some(version) = map.get("version")
        && version.as_i64() != Some(1)
    {
        return Err("invalid_settings");
    }

    // onboarding + cloud -> effectiveDesktopCloudEnabled
    let onboarding_selected = match map.get("onboarding") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => {
            let done = match obj.get("done") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                _ => return Err("invalid_settings"),
            };
            let step = match obj.get("step") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                _ => return Err("invalid_settings"),
            };
            done || step == "sign-in" || step == "agents"
        }
        _ => return Err("invalid_settings"),
    };
    let cloud_enabled = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => opt_bool(obj.get("enabled"), true)?,
        _ => return Err("invalid_settings"),
    };
    let cloud_effective = onboarding_selected && cloud_enabled;

    // remote
    let (remote_enabled, own_relays_enabled) =
        match map.get("hosting").or_else(|| map.get("remote")) {
            None | Some(Value::Null) => (false, false),
            Some(Value::Object(obj)) => {
                let enabled = opt_bool(obj.get("enabled"), false)?;
                let own_relays = has_enabled_own_relay(obj)?;
                (enabled, own_relays)
            }
            _ => return Err("invalid_settings"),
        };

    // mcp.kettu.external.enabled
    let external_mcp_enabled = match map.get("mcp") {
        None | Some(Value::Null) => false,
        Some(Value::Object(mcp)) => match mcp.get("kettu") {
            None | Some(Value::Null) => false,
            Some(Value::Object(kettu)) => match kettu.get("external") {
                None | Some(Value::Null) => false,
                Some(Value::Object(ext)) => opt_bool(ext.get("enabled"), false)?,
                _ => return Err("invalid_settings"),
            },
            _ => return Err("invalid_settings"),
        },
        _ => return Err("invalid_settings"),
    };

    if let Some(cli) = map.get("cli").filter(|v| !v.is_null()) {
        let cli = cli.as_object().ok_or("invalid_settings")?;
        if cli
            .get("agents")
            .is_some_and(|v| !v.is_null() && !v.is_object())
        {
            return Err("invalid_settings");
        }
    }

    // general.continueAfterLimit (defaults to true)
    let continue_after_limit = match map.get("general") {
        None | Some(Value::Null) => true,
        Some(Value::Object(general)) => opt_bool(general.get("continueAfterLimit"), true)?,
        _ => return Err("invalid_settings"),
    };

    // atLimit per-agent rules
    let mut at_limit_modes = HashMap::new();
    match map.get("atLimit") {
        None | Some(Value::Null) => {}
        Some(Value::Object(obj)) => {
            for (agent_id, rule_val) in obj {
                let Some(rule) = rule_val.as_object() else {
                    return Err("invalid_settings");
                };
                if let Some(mode_str) = rule.get("mode").and_then(Value::as_str) {
                    let mode = match mode_str {
                        "wait" => AtLimitMode::Wait,
                        "swap" => AtLimitMode::Swap,
                        "stop" => AtLimitMode::Stop,
                        _ => return Err("invalid_settings"),
                    };
                    at_limit_modes.insert(agent_id.clone(), mode);
                }
            }
        }
        _ => return Err("invalid_settings"),
    }

    Ok(ParsedSettings {
        cloud_effective,
        remote_enabled,
        own_relays_enabled,
        external_mcp_enabled,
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
                            return Err("invalid_settings");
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
            _ => return Err("invalid_settings"),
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
        _ => Err("invalid_settings"),
    }
}

// ---------------------------------------------------------------------------
// Safe filesystem & read-only SQLite helpers
// ---------------------------------------------------------------------------

fn validate_profile_dir(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("operation_restricted");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("storage_unavailable"),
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
        return Err("operation_restricted");
    }
    let mut cur = profile.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        if !is_safe_segment(part) {
            return Err("operation_restricted");
        }
        cur.push(part);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err("operation_restricted");
                }
                if is_last {
                    if expect_dir && !meta.is_dir() {
                        return Err("operation_restricted");
                    }
                    if !expect_dir && !meta.is_file() {
                        return Err("operation_restricted");
                    }
                } else if !meta.is_dir() {
                    return Err("operation_restricted");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("storage_unavailable"),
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
    let meta = fs::symlink_metadata(&path).map_err(|_| "storage_unavailable")?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > max_bytes {
        return Err("operation_restricted");
    }
    let file = fs::File::open(&path).map_err(|_| "storage_unavailable")?;
    let mut buf = Vec::with_capacity(meta.len().min(65_536) as usize);
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "storage_unavailable")?;
    if buf.len() as u64 > max_bytes {
        return Err("payload_too_large");
    }
    let parsed: Value = serde_json::from_slice(&buf).map_err(|_| "invalid_stored_data")?;
    Ok(Some(parsed))
}

fn read_safe_dir_names(
    profile: &Path,
    parts: &[&str],
) -> Result<Option<Vec<String>>, &'static str> {
    let Some(dir) = resolve_safe_path(profile, parts, true)? else {
        return Ok(None);
    };
    let entries = fs::read_dir(&dir).map_err(|_| "storage_unavailable")?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| "storage_unavailable")?;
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
        .map_err(|_| "storage_unavailable")?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| "storage_unavailable")?;
    if version < 0 || version > max_user_version {
        return Err("unsupported_version");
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
        .map_err(|_| "storage_unavailable")?;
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
        return Err("invalid_recovery_state");
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or("invalid_recovery_state")?;
    if version < 1 || version > MAX_RUNNING_SESSIONS_VERSION {
        return Err("invalid_recovery_state");
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("invalid_recovery_state")?;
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
        return Err("invalid_recovery_state");
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or("invalid_recovery_state")?;
    if version < 1 || version > MAX_AGENT_PROCESSES_VERSION {
        return Err("invalid_recovery_state");
    }
    let processes = obj
        .get("processes")
        .and_then(Value::as_array)
        .ok_or("invalid_recovery_state")?;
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
/// the platform credential cipher (DPAPI/Keychain), the read-only probe refuses to decrypt
/// grants. Only the account service may use a matching account's grant.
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
            return Err("sync_grant_unavailable");
        }
    }

    // Alternative destination (own-relay vault) can run even when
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
                return Err("sync_grant_unavailable");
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
    continuations: HashMap<String, i64>,
}

fn load_sessions_and_check_continues(
    profile: &Path,
    settings: &ParsedSettings,
    now_ms: i64,
) -> Result<SessionsInfo, &'static str> {
    if resolve_safe_path(profile, &["state", "sessions-unreadable.json"], false)?.is_some() {
        return Err("recovery_required");
    }
    let Some(val) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)? else {
        return Ok(SessionsInfo {
            active_ids: HashSet::new(),
            next_continue_at: None,
            continuations: HashMap::new(),
        });
    };
    let Some(obj) = val.as_object() else {
        return Err("invalid_session_data");
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or("invalid_session_data")?;
    if version < 1 || version > MAX_SESSIONS_VERSION {
        return Err("invalid_session_data");
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("invalid_session_data")?;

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
                return true;
            }
            cur = parent_of.get(sid).copied().flatten();
        }
        false
    };

    let mut active_ids = HashSet::with_capacity(sessions.len());
    let mut next_continue_at: Option<i64> = None;
    let mut continuations = HashMap::new();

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
        if origin == "user" && !id.is_empty() && continues_at > 0 {
            continuations.insert(id.to_owned(), due);
        }
        let clamped = if due <= now_ms { now_ms } else { due };
        update_earliest(&mut next_continue_at, clamped);
    }

    Ok(SessionsInfo {
        active_ids,
        next_continue_at,
        continuations,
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
        return Err("invalid_reminder");
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or("invalid_reminder")?;
    if version < 1 || version > MAX_REMINDERS_VERSION {
        return Err("invalid_reminder");
    }
    let reminders = obj
        .get("reminders")
        .and_then(Value::as_array)
        .ok_or("invalid_reminder")?;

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
        return Err("invalid_schedule");
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or("invalid_schedule")?;
    if version < 1 || version > MAX_ROUTINES_VERSION {
        return Err("invalid_schedule");
    }
    let routines = obj
        .get("routines")
        .and_then(Value::as_array)
        .ok_or("invalid_schedule")?;

    let mut earliest: Option<i64> = None;
    for item in routines {
        let Some(rec) = item.as_object() else {
            return Err("invalid_schedule");
        };
        let enabled = rec
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or("invalid_schedule")?;
        if !enabled {
            continue;
        }

        let checked_through =
            json_finite_i64(rec.get("checkedThrough")).ok_or("invalid_schedule")?;
        if checked_through < 0 {
            return Err("invalid_schedule");
        }

        let trigger = rec
            .get("trigger")
            .and_then(Value::as_object)
            .ok_or("invalid_schedule")?;
        if trigger.get("kind").and_then(Value::as_str) != Some("schedule") {
            return Err("invalid_schedule");
        }
        let schedule_val = trigger.get("schedule").ok_or("invalid_schedule")?;
        let parsed = parse_stored_schedule(schedule_val).map_err(|_| "invalid_schedule")?;

        // A pending one-time claim is due only if its SQLite row did not commit.
        if rec.contains_key("pendingRun") {
            return super::schedules::dispatch::next_routine_deadline_with_tz(profile, now_ms, tz);
        }

        // One-time routine with a persisted waiting run must be reviewed on boot.
        if matches!(
            parsed,
            super::schedules::time_calc::ParsedSchedule::Once { .. }
        ) && let Some(waiting) = rec.get("waiting").and_then(Value::as_object)
            && waiting.get("for").and_then(Value::as_str).is_some_and(|r| {
                matches!(
                    r,
                    "plan_limit" | "overlap" | "bot_slots" | "bot_daily" | "storage"
                )
            })
            && json_finite_i64(waiting.get("at")).is_some_and(|t| t >= 0)
        {
            return Ok(Some(now_ms));
        }

        if let Some(due) = evaluate_routine_schedule(&parsed, checked_through, now_ms, tz)? {
            if due <= now_ms {
                return Ok(Some(now_ms));
            }
            update_earliest(&mut earliest, due);
        }
    }

    Ok(earliest)
}

// ---------------------------------------------------------------------------
// Threads SQLite (state/threads.db)
// ---------------------------------------------------------------------------

fn check_threads_db(
    profile: &Path,
    recover_routines: &mut bool,
    active_workflows: bool,
    recover_workflows: &mut bool,
) -> Result<bool, &'static str> {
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
            .map_err(|_| "storage_unavailable")?;
        *recover_routines = stmt.exists([]).map_err(|_| "storage_unavailable")?;
    }

    // 2. Running workflow tasks, or ended/cancelled tasks with pending remote stops.
    if sqlite_table_exists(&conn, "workflow_tasks")? {
        let mut running_stmt = conn
            .prepare("SELECT 1 FROM workflow_tasks WHERE status = 'running' LIMIT 1")
            .map_err(|_| "storage_unavailable")?;
        *recover_workflows =
            !active_workflows && running_stmt.exists([]).map_err(|_| "storage_unavailable")?;

        let mut stops_stmt = conn
            .prepare(
                "SELECT json FROM workflow_tasks \
                 WHERE status != 'running' AND json LIKE '%pendingRemoteStops%'",
            )
            .map_err(|_| "storage_unavailable")?;
        let rows = stops_stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| "storage_unavailable")?;
        for row in rows {
            let json_text = row.map_err(|_| "storage_unavailable")?;
            let parsed: Value =
                serde_json::from_str(&json_text).map_err(|_| "invalid_task_data")?;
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
            .map_err(|_| "invalid_dispatch")?;
        if stmt.exists([]).map_err(|_| "invalid_dispatch")? {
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
        return Err("invalid_dispatch");
    };
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err("invalid_dispatch");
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
// Bots, External Accounts, Webhooks, and Pending Bot Work
// ---------------------------------------------------------------------------

struct LoadedBot {
    agent_id: String,
    paused: bool,
    external_receive_off: bool,
    has_enabled_webhook: bool,
}

fn check_bots(
    profile: &Path,
    has_webhook_route: bool,
    native_hooks: bool,
    active_webhook: Option<&WebhookWork>,
) -> Result<bool, &'static str> {
    let bots = load_bots(profile)?;

    // 1. Bot webhooks require live WebhookConnector when a route is available.
    if has_webhook_route && !native_hooks && bots.iter().any(|b| b.has_enabled_webhook) {
        return Ok(true);
    }

    // 2. External Bot accounts (`external/accounts.json`) that actively receive.
    if check_external_bot_accounts(profile, &bots)? {
        return Ok(true);
    }

    // 3. Open/pending Bot requests in `state/bots.db` and fallback `state/bots-requests.json`.
    if check_bots_db(profile, active_webhook)? || check_bots_requests_file(profile)? {
        return Ok(true);
    }

    // 4. In-flight local/remote Bot handoffs and pending runtime state.
    if check_bots_handoffs(profile)?
        || check_bots_remote_handoffs(profile)?
        || check_bots_runtime(profile, native_hooks)?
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
        let external_receive_off = obj
            .get("external")
            .and_then(Value::as_object)
            .and_then(|e| e.get("receiveOff"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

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
            agent_id: agent_id.to_owned(),
            paused,
            external_receive_off,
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
        return Err("invalid_bot_state");
    };
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > MAX_EXTERNAL_ACCOUNTS_VERSION
    {
        return Err("invalid_bot_state");
    }
    let accounts = obj
        .get("accounts")
        .and_then(Value::as_array)
        .ok_or("invalid_bot_state")?;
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

fn is_bot_request_active(req: &Value) -> Result<bool, &'static str> {
    let Some(obj) = req.as_object() else {
        return Err("invalid_bot_state");
    };
    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .ok_or("invalid_bot_state")?;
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

fn check_bots_db(
    profile: &Path,
    active_webhook: Option<&WebhookWork>,
) -> Result<bool, &'static str> {
    let Some(conn) = open_readonly_sqlite(profile, &["state", "bots.db"], MAX_BOTS_DB_VERSION)?
    else {
        return Ok(false);
    };
    if !sqlite_table_exists(&conn, "requests")? {
        return Ok(false);
    }
    let mut stmt = conn
        .prepare("SELECT json FROM requests WHERE open = 1")
        .map_err(|_| "storage_unavailable")?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| "storage_unavailable")?;
    for row in rows {
        let json_text = row.map_err(|_| "invalid_bot_state")?;
        // The broker already owns this exact turn. A restart or a changed
        // row still needs the manager's normal recovery path.
        if active_webhook.is_some_and(|work| work.owns(&json_text)) {
            continue;
        }
        let parsed: Value = serde_json::from_str(&json_text).map_err(|_| "invalid_bot_state")?;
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
        return Err("invalid_bot_state");
    };
    let requests = obj
        .get("requests")
        .and_then(Value::as_array)
        .ok_or("invalid_bot_state")?;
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
        return Err("invalid_bot_state");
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
        return Err("invalid_bot_state");
    };
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err("invalid_bot_state");
    }
    let has_outbound = obj
        .get("outbound")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    Ok(has_outbound)
}

fn check_bots_runtime(profile: &Path, native_hooks: bool) -> Result<bool, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "bots-runtime.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let Some(obj) = val.as_object() else {
        return Err("invalid_bot_state");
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

    // Legacy queues still need migration. Only the broker can drain the
    // current per-key queues without waking the live manager.
    if let Some(ws) = obj.get("webhookSessions").and_then(Value::as_object) {
        for entry in ws.values() {
            if !native_hooks
                && let Some(sessions) = entry.get("sessions").and_then(Value::as_array)
                && sessions.iter().any(|s| {
                    s.get("waiting")
                        .and_then(Value::as_array)
                        .is_some_and(|items| !items.is_empty())
                })
            {
                return Ok(true);
            }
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
        TzResolver::utc()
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
    fn native_quota_reset_coexists_with_reminders_and_never_replays_an_attempt() {
        let p = TempProfile::new("native-limit");
        let set_sessions = |reset| {
            p.write_json("state/sessions.json", &json!({
            "version":1, "sessions":[
                {"id":"active","agentId":"codex","origin":"user","manualContinue":true,
                 "lastTurn":{"reason":"failed","failureReason":"usage_limit","continuesAt":reset}},
                {"id":"stopped","agentId":"codex","lastTurn":{"reason":"limit","continuesAt":1}},
                {"id":"archived","archivedAt":1},
                {"id":"child","parentId":"archived","lastTurn":{"reason":"limit","continuesAt":1}},
                {"id":"background","origin":"routine","lastTurn":{"reason":"limit","continuesAt":1}}
            ]
        }))
        };
        set_sessions(NOW);
        p.write_json("state/reminders.json", &json!({"version":1,"reminders":[
            {"id":"r-1","sessionId":"active","status":"pending","at":NOW+60_000,"setAt":NOW-1000}
        ]}));
        let raw = json!({"atLimit":{"codex":{"mode":"stop","to":[]}}});
        let inspect = |now| standalone_deadlines(p.path(), &raw, now, false, false, None).unwrap();
        let mut wake = inspect(NOW);
        assert!(!wake.host_due(NOW + 30_000));
        assert_eq!(wake.next(), Some(NOW + 30_000));
        assert_eq!(wake.due_continuations(NOW + 29_999).count(), 0);
        let mut busy = inspect(NOW + 30_000);
        busy.defer_busy(NOW + 30_000, |id| id == "active");
        assert_eq!(busy.next(), Some(NOW + 60_000));
        assert_eq!(busy.due_continuations(NOW + 59_999).count(), 0);
        let mut attempted = HashMap::new();
        for (id, at) in wake.due_continuations(NOW + 30_000) {
            assert_eq!(id, "active");
            attempted.insert(id.to_owned(), at);
        }
        wake.exclude_attempted(&mut attempted);
        assert_eq!(wake.next(), Some(NOW + 60_000));
        wake = inspect(NOW + 32_000);
        wake.exclude_attempted(&mut attempted);
        assert_eq!(wake.next(), Some(NOW + 60_000));
        set_sessions(NOW + 15_000);
        wake = inspect(NOW + 32_000);
        wake.exclude_attempted(&mut attempted);
        assert_eq!(wake.next(), Some(NOW + 45_000));
    }

    #[test]
    fn local_clock_changes_rearm_wall_reminders_and_never_mask_host_work() {
        let p = TempProfile::new("wall-zone");
        p.write_json(
            "state/sessions.json",
            &json!({"version":1,"sessions":[{
                "id":"s1","origin":"user","agentId":"codex"
            }]}),
        );
        p.write_json(
            "state/reminders.json",
            &json!({"version":1, "reminders":[{
                "id":"r1","sessionId":"s1","status":"pending","setAt":NOW-1000,
                "at":NOW + 60 * MINUTE_MS,"wall":"2026-06-15T13:00"
            }]}),
        );
        let before = deadlines_with_tz(p.path(), &json!({}), NOW, &utc_tz()).unwrap();
        let east = TzResolver::from_iana("Asia/Shanghai");
        let moved = deadlines_with_tz(p.path(), &json!({}), NOW, &east).unwrap();
        assert_ne!(before.local_zone, moved.local_zone);
        assert_eq!(before.next(), Some(NOW + 60 * MINUTE_MS));
        assert_eq!(moved.next(), Some(NOW));
        assert!(!moved.host_due(NOW));
        let listening =
            deadlines_with_tz(p.path(), &json!({"remote":{"enabled":true}}), NOW, &east).unwrap();
        assert!(listening.host_due(NOW));
        let tick =
            deadlines_with_tz(p.path(), &json!({}), NOW + 60 * MINUTE_MS, &utc_tz()).unwrap();
        assert!(!tick.host_due(NOW + 60 * MINUTE_MS));
        p.write_json("state/routines.json", &json!({"version":1,"routines":[{
            "id":"r2","enabled":true,"checkedThrough":NOW - 120 * MINUTE_MS,
            "trigger":{"kind":"schedule","schedule":{"kind":"once","at":"2026-06-15T11:59","timeZone":"UTC"}}
        }]}));
        let simultaneous = deadlines_with_tz(p.path(), &json!({}), NOW, &east).unwrap();
        assert!(simultaneous.host_due(NOW));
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
    fn ordinary_iana_routine_timezones_run_locally_without_waking_node() {
        let p = TempProfile::new("iana-tz-local");

        // 2026-12-15T08:59:00Z = 16:59 Asia/Shanghai (Tuesday = weekday 2) = 03:59 America/New_York (EST).
        let now = jiff::Timestamp::from_second(1_797_325_140)
            .unwrap()
            .as_millisecond();

        // 1. Asia/Shanghai weekly Tuesday 17:00 = 2026-12-15T09:00:00Z (1 minute ahead).
        let expected_shanghai = now + MINUTE_MS;
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000020",
                        "enabled": true,
                        "checkedThrough": now,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "weekly",
                                "days": [2],
                                "time": "17:00",
                                "timeZone": "Asia/Shanghai"
                            }
                        }
                    },
                    {
                        "id": "r-000000000021",
                        "enabled": true,
                        "checkedThrough": now,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "cron",
                                "expression": "0 9 * * *",
                                "timeZone": "America/New_York"
                            }
                        }
                    }
                ]
            }),
        );
        // Host timezone is UTC, yet both Asia/Shanghai and America/New_York evaluate locally!
        assert_eq!(
            background_with_tz(p.path(), &json!({}), now, &utc_tz()),
            Ok(Some(expected_shanghai))
        );
        // Host timezone is America/New_York, result is identical!
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({}),
                now,
                &TzResolver::from_iana("America/New_York")
            ),
            Ok(Some(expected_shanghai))
        );

        // 2. America/New_York daily 09:00 EST (2026-12-15T14:00:00Z) vs EDT (2026-06-15T13:00:00Z).
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000022",
                        "enabled": true,
                        "checkedThrough": now,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "weekly",
                                "days": [2],
                                "time": "09:00",
                                "timeZone": "America/New_York"
                            }
                        }
                    }
                ]
            }),
        );
        // 2026-12-15T14:00:00Z (EST = UTC-5)
        assert_eq!(
            background_with_tz(p.path(), &json!({}), now, &utc_tz()),
            Ok(Some(1_797_343_200_000))
        );
        // NOW = 2026-06-15T12:00:00Z (Monday = weekday 1, EDT = UTC-4): 09:00 EDT = 13:00:00Z.
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000023",
                        "enabled": true,
                        "checkedThrough": NOW,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "weekly",
                                "days": [1],
                                "time": "09:00",
                                "timeZone": "America/New_York"
                            }
                        }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(NOW + 60 * MINUTE_MS))
        );

        // 3. Omitted timeZone uses the host local timezone (Asia/Shanghai: 17:00 = 09:00Z).
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000024",
                        "enabled": true,
                        "checkedThrough": now,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "once",
                                "at": "2026-12-15T17:00"
                            }
                        }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({}),
                now,
                &TzResolver::from_iana("Asia/Shanghai")
            ),
            Ok(Some(expected_shanghai))
        );
    }

    #[test]
    fn dst_spring_forward_fall_back_and_expired_routines_never_false_trigger() {
        let p = TempProfile::new("dst-no-false-wake");

        // America/New_York spring-forward: 2027-03-14 01:59 EST (06:59Z) -> 03:00 EDT (07:00Z).
        let before_gap = 1_805_007_540_000i64; // 2027-03-14T06:59:00Z
        let gap_end = 1_805_007_600_000i64; // 2027-03-14T07:00:00Z
        let next_day_2am_edt = 1_805_090_400_000i64; // 2027-03-15T06:00:00Z (02:00 EDT)

        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000030",
                        "enabled": true,
                        "checkedThrough": before_gap - 60 * MINUTE_MS,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "cron",
                                "expression": "0,30 2 * * *",
                                "timeZone": "America/New_York"
                            }
                        }
                    }
                ]
            }),
        );
        // Before gap: wakes at exact gap end (07:00:00Z).
        assert_eq!(
            background_with_tz(p.path(), &json!({}), before_gap, &utc_tz()),
            Ok(Some(gap_end))
        );
        // At gap end (unaccounted): wakes now.
        assert_eq!(
            background_with_tz(p.path(), &json!({}), gap_end, &utc_tz()),
            Ok(Some(gap_end))
        );
        // After gap run is accounted (`checkedThrough = gap_end`), 07:30Z must NOT re-trigger
        // (both 02:00 and 02:30 merged at gap_end); next wake is tomorrow 02:00 EDT.
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000030",
                        "enabled": true,
                        "checkedThrough": gap_end,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "cron",
                                "expression": "0,30 2 * * *",
                                "timeZone": "America/New_York"
                            }
                        }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), gap_end + 30 * MINUTE_MS, &utc_tz()),
            Ok(Some(next_day_2am_edt))
        );

        // America/New_York fall-back: 2027-11-07 01:00 EDT (05:00Z) repeated at 01:00 EST (06:00Z).
        let before_fold = 1_825_563_540_000i64; // 2027-11-07T04:59:00Z
        let first_one_am = 1_825_563_600_000i64; // 2027-11-07T05:00:00Z (01:00 EDT)
        let second_one_am = 1_825_567_200_000i64; // 2027-11-07T06:00:00Z (01:00 EST)
        let two_am_est = 1_825_570_800_000i64; // 2027-11-07T07:00:00Z (02:00 EST)

        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000031",
                        "enabled": true,
                        "checkedThrough": before_fold,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "cron",
                                "expression": "0 * * * *",
                                "timeZone": "America/New_York"
                            }
                        }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), before_fold, &utc_tz()),
            Ok(Some(first_one_am))
        );
        // After first 01:00 EDT is accounted, the repeated 01:00 EST at 06:00Z MUST NOT trigger!
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000031",
                        "enabled": true,
                        "checkedThrough": first_one_am,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "cron",
                                "expression": "0 * * * *",
                                "timeZone": "America/New_York"
                            }
                        }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), second_one_am, &utc_tz()),
            Ok(Some(two_am_est))
        );
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({}),
                second_one_am + 30 * MINUTE_MS,
                &utc_tz()
            ),
            Ok(Some(two_am_est))
        );

        // Expired one-time routine (already accounted via checkedThrough) and backward clock jump
        // (`checkedThrough > now`) must stay idle and never false-trigger!
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    {
                        "id": "r-000000000032",
                        "enabled": true,
                        "checkedThrough": first_one_am,
                        "trigger": {
                            "kind": "schedule",
                            "schedule": {
                                "kind": "once",
                                "at": "2027-11-07T01:00",
                                "timeZone": "America/New_York"
                            }
                        }
                    }
                ]
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), second_one_am, &utc_tz()),
            Ok(None)
        );
        // Clock jumped backward before checkedThrough: still idle!
        assert_eq!(
            background_with_tz(p.path(), &json!({}), before_fold, &utc_tz()),
            Ok(None)
        );
    }

    #[test]
    fn fixed_offsets_are_native_and_invalid_timezones_are_rejected() {
        let p = TempProfile::new("tz-delegate");

        let schedule = |zone: &str| {
            json!({
                "version":1, "routines":[{
                    "id":"r-000000000040", "enabled":true, "checkedThrough":NOW,
                    "trigger":{"kind":"schedule","schedule":{
                        "kind":"weekly", "days":[1], "time":"09:00", "timeZone":zone
                    }}
                }]
            })
        };
        p.write_json("state/routines.json", &schedule("Asia/Shanghai"));
        let expected = background_with_tz(p.path(), &json!({}), NOW, &utc_tz())
            .unwrap()
            .unwrap();
        p.write_json("state/routines.json", &schedule("+08:00"));
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(Some(expected))
        );

        for bad_schedule in [
            json!({ "kind": "weekly", "days": [1], "time": "09:00", "timeZone": "local" }),
            json!({ "kind": "weekly", "days": [1], "time": "09:00", "timeZone": "Mars/Olympus" }),
            json!({ "kind": "weekly", "days": [1], "time": "09:00", "timeZone": "Etc/Unknown" }),
            json!({ "kind": "weekly", "days": [1], "time": "09:00", "timeZone": "Factory" }),
            json!({ "kind": "weekly", "days": [1], "time": "09:00", "timeZone": null }),
            // `every` with `timeZone` is invalid in JS `isSchedule`.
            json!({ "kind": "every", "minutes": 15, "from": NOW, "timeZone": "UTC" }),
        ] {
            p.write_json(
                "state/routines.json",
                &json!({
                    "version": 1,
                    "routines": [
                        {
                            "id": "r-000000000040",
                            "enabled": true,
                            "checkedThrough": NOW,
                            "trigger": { "kind": "schedule", "schedule": bad_schedule }
                        }
                    ]
                }),
            );
            assert_eq!(
                background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
                Err("invalid_schedule"),
                "invalid stored schedule: {bad_schedule}"
            );
        }

        // Do not schedule continuations while the session index is quarantined.
        p.write_json(
            "state/routines.json",
            &json!({ "version": 1, "routines": [] }),
        );
        p.write("state/sessions-unreadable.json", "{}");
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Err("recovery_required")
        );
    }

    #[test]
    fn dst_gap_and_overlap_resolution_matches_schedule_contract() {
        use super::super::schedules::time_calc::{ScheduleTz, resolve_civil_instant};

        // Synthetic DST zone: offset switches +00:00 -> +01:00 at 2026-03-29T01:00:00Z (gap 01:00..02:00)
        // and switches +01:00 -> +00:00 at 2026-10-25T01:00:00Z (overlap 01:00..02:00).
        fn synthetic_tz(utc_ms: i64) -> Result<i32, ()> {
            let spring = 1_774_746_000_000i64; // 2026-03-29T01:00:00Z
            let fall = 1_792_890_000_000i64; // 2026-10-25T01:00:00Z
            if utc_ms >= spring && utc_ms < fall {
                Ok(3600)
            } else {
                Ok(0)
            }
        }
        let tz = TzResolver::custom(synthetic_tz);

        // Gap: 2026-03-29T01:30 local does not exist -> runs at gap end (01:00:00Z = 02:00 local).
        let gap_at = resolve_civil_instant(
            parse_once_civil("2026-03-29T01:30").unwrap(),
            &ScheduleTz::Local(&tz),
        )
        .unwrap();
        assert_eq!(gap_at, 1_774_746_000_000);

        // Overlap: 2026-10-25T01:30 occurs at 00:30:00Z (+01:00) and 01:30:00Z (+00:00) -> earliest.
        let overlap_at = resolve_civil_instant(
            parse_once_civil("2026-10-25T01:30").unwrap(),
            &ScheduleTz::Local(&tz),
        )
        .unwrap();
        assert_eq!(overlap_at, 1_792_890_000_000 - 30 * MINUTE_MS);

        // Real America/New_York IANA zone via jiff:
        let ny = ScheduleTz::Zone(jiff::tz::TimeZone::get("America/New_York").unwrap());
        assert_eq!(
            resolve_civil_instant(parse_once_civil("2027-03-14T02:30").unwrap(), &ny).unwrap(),
            1_805_007_600_000 // 2027-03-14T07:00:00Z (gap end = 03:00 EDT)
        );
        assert_eq!(
            resolve_civil_instant(parse_once_civil("2027-11-07T01:30").unwrap(), &ny).unwrap(),
            1_825_565_400_000 // 2027-11-07T05:30:00Z (earliest = 01:30 EDT)
        );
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
    fn leftover_script_plugins_and_plugin_channels_stay_idle() {
        let p = TempProfile::new("plugins-ignored");
        p.write_json(
            "state/kettu-plugins.json",
            &json!({
                "version": 1,
                "plugins": {
                    "plug-sched": {
                        "enabled": true,
                        "contents": {
                            "script": "index.js",
                            "permissions": ["background", "bots.bridge"],
                            "background": {
                                "start": true,
                                "schedules": [{ "name": "poll", "every": 600000 }]
                            },
                            "programs": { "start": "auto" },
                            "botChannels": [{ "id": "telegram", "connection": { "fields": [] } }]
                        }
                    }
                }
            }),
        );
        p.write_json(
            "marketplace/kettu-plugins/plug-sched/background.json",
            &json!({
                "background": {
                    "lastWokeAt": NOW - 60_000,
                    "schedules": { "poll": { "every": 600000, "nextAt": NOW - 10_000, "own": true } },
                    "cancelled": []
                }
            }),
        );
        p.write_json(
            "bots/bot-chan0001/bot.json",
            &json!({
                "id": "bot-chan0001",
                "agentId": "claude-code",
                "channels": { "plugin:plug-sched:telegram": { "enabled": true } }
            }),
        );
        p.write_json(
            "state/bots-channels.json",
            &json!({
                "version": 3,
                "configs": {},
                "connections": {
                    "c1": { "id": "c1", "botId": "bot-chan0001", "channelKey": "plugin:plug-sched:telegram" }
                }
            }),
        );
        assert_eq!(
            background_with_tz(p.path(), &json!({}), NOW, &utc_tz()),
            Ok(None)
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
            Err("invalid_settings")
        );
        assert_eq!(
            background_with_tz(
                p.path(),
                &json!({ "version": 1, "unread": true }),
                NOW,
                &utc_tz()
            ),
            Err("invalid_settings")
        );

        // Only the account service can open a sealed sync grant.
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
            Err("sync_grant_unavailable")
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
