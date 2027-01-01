//! GPUI desktop settings loader, projector, and local service handler.
//!
//! - [`load_settings`]: reads `<profile>/settings.json` on a non-UI thread
//!   without mutating disk, validates untrusted values against the shared
//!   settings schema, and projects only the explicit allowlisted `settings.get`
//!   payload expected by GPUI's `settings_live::Snapshot`.
//! - [`service`]: handles desktop settings read/write actions with strict
//!   schema validation, atomic persistence, untouched-field preservation, and
//!   explicit domain error codes on invalid or restricted operations.

pub(crate) mod agent_paths;
mod agent_prefs;
mod agent_profile;
mod agent_sources;
mod agent_update;
mod developer;
mod diagnostics;
mod git_tools;
mod patch;
pub mod permissions;
mod persist;
mod proxy;
mod service;
mod site_visits;
mod sites;
pub mod star;
mod system_name;
mod themes;
mod workspaces;

#[cfg(test)]
mod service_tests;

pub(crate) use patch::check_sync_patch;
pub use service::service;
pub use themes::installed_themes;
pub(crate) use themes::sync_theme_manifest;

use crate::desktop::agents::catalog::{
    HARNESS_ORDER as HARNESS_IDS, RETIRED_HARNESSES as RETIRED_HARNESS_IDS, harness_of,
    is_agent_id, is_harness_id, is_retired_harness,
};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;
use std::sync::OnceLock;

use serde_json::{Map, Value, json};

const HOST_START_FAILED: &str = "host_start_failed";
const SETTINGS_FILE_NAME: &str = "settings.json";
const GPUI_PROFILE_LOCK_FILE: &str = "gpui-lock.sqlite";
const GPUI_PROFILE_LOCK_JOURNAL: &str = "gpui-lock.sqlite-journal";
const MAX_SETTINGS_BYTES: u64 = 8 * 1024 * 1024;
const PUBLIC_DEFAULTS_JSON: &str = include_str!("settings_defaults.json");

const MAX_LAST_SESSION_CHARS: usize = 512;
const MAX_LAST_PROJECT_CHARS: usize = 32_768;
const MAX_SPLIT_PANES: usize = 9;
const MAX_SPLIT_DEPTH: usize = 9;
const SPLIT_SHARE_UNITS: u32 = 10_000;
const MIN_TERMINAL_DOCK_HEIGHT: f64 = 140.0;
const MAX_TERMINAL_DOCK_HEIGHT: f64 = 2400.0;
const MAX_LINK_SITES: usize = 500;
const MAX_FONT_FAMILY_CHARS: usize = 100;
const LIGHT_MODEL_CHARS: usize = 200;
const MAX_SESSION_TITLE_CONSTRAINTS_CHARS: usize = 500;
const MAX_AT_LIMIT_STEPS: usize = 32;
const MAX_AT_LIMIT_MODEL_CHARS: usize = 256;
const MAX_AT_LIMIT_EFFORT_CHARS: usize = 64;
const MAX_SHORTCUT_LENGTH: usize = 64;
const MAX_HOST_WORKSPACES: usize = 50;
const MAX_HOST_WORKSPACE_NAME_CHARS: usize = 40;
const MAX_HOST_WORKSPACE_ID_CHARS: usize = 64;
const MAX_HOST_WORKSPACE_HOSTS: usize = 200;
const MAX_HOST_WORKSPACE_HOST_ID_CHARS: usize = 128;
const MAX_MARKET_SERVERS: usize = 200;
const DEVICE_NAME_CHARS: usize = 64;
const AGY_AUTO_COMPACT_DEFAULT_PERCENT: i64 = 85;
const INBOX_MIN_FREE_BYTES_MAX: i64 = 1024 * 1024 * 1024 * 1024;
const ZOOM_EPSILON: f64 = 1e-6;
const DEFAULT_TRAY_ICON_COLOR: &str = "#FA5615";

const SIDEBAR_PAGES: &[&str] = &[
    "overview",
    "artifacts",
    "routines",
    "marketplace",
    "usage",
    "remoteDesktop",
];

const TOOLBAR_ITEMS: &[&str] = &[
    "pin",
    "search",
    "activity",
    "new-session",
    "overview",
    "all-history",
    "terminal",
    "settings",
];

const DEFAULT_TOOLBAR_LEFT: &[&str] = &["pin"];
const DEFAULT_TOOLBAR_RIGHT: &[&str] = &[
    "search",
    "activity",
    "new-session",
    "overview",
    "all-history",
    "terminal",
    "settings",
];
const DEFAULT_TOOLBAR_HIDDEN: &[&str] = &[
    "new-session",
    "overview",
    "all-history",
    "terminal",
    "settings",
];

const APP_ICONS: &[&str] = &[
    "kettu",
    "ink",
    "paper",
    "orange-flat",
    "ink-sheets",
    "paper-sheets",
    "origami-kettu",
    "origami-warm",
    "origami-orange",
    "origami-ink",
    "origami-paper",
    "origami-night",
    "origami-sage",
    "origami-indigo",
    "origami-rose",
    "curled-warm",
    "curled-night",
    "curled-snow",
    "curled-ink",
];

const TRAY_ICON_STYLES: &[&str] = &["auto", "brand", "app-icon", "white", "black", "color"];
const EFFORT_STYLES: &[&str] = &["morph", "vernier", "spectrum", "harmonic", "classic"];
const MODEL_LINE_PARTS: &[&str] = &["model", "effort", "source"];
const USAGE_INDICATORS: &[&str] = &["context", "quota", "reset", "cacheHit"];
const USER_FONT_KEYS: &[&str] = &["ui", "prose", "code", "uiCjk", "proseCjk", "codeCjk"];
const NOTIFICATION_SOUND_SCENARIOS: &[(&str, &str)] = &[
    ("approval", "glass"),
    ("turnEnded", "pop"),
    ("bot", "tink"),
    ("subtask", "none"),
    ("error", "basso"),
];
const NOTIFICATION_SOUND_PRESETS: &[&str] = &["none", "glass", "pop", "tink", "chime", "basso"];

const CUSTOMIZABLE_SHORTCUTS: &[(&str, &str)] = &[
    ("newSession", "Mod+N"),
    ("newSessionNoProject", "Mod+Shift+N"),
    ("searchSessions", "Mod+K"),
    ("openProject", "Mod+O"),
    ("settings", "Mod+,"),
    ("toggleSidebar", "Mod+B"),
    ("toggleSidePanel", "Mod+Shift+B"),
    ("toggleAlwaysOnTop", "Mod+Shift+P"),
    ("showShortcuts", "Mod+/"),
    ("previousSession", "Mod+Shift+["),
    ("nextSession", "Mod+Shift+]"),
    ("jumpToMessage", "Mod+Shift+J"),
    ("toggleSwarm", "Alt+S"),
    ("focusComposer", "Mod+L"),
    ("sideChat", "Mod+J"),
    ("toggleTerminal", "Ctrl+`"),
    ("gitCommit", "Mod+Enter"),
    ("gitCommitAndPush", "Mod+Shift+Enter"),
    ("gitNextChange", "F7"),
    ("gitPreviousChange", "Shift+F7"),
];

const UNIVERSAL_RESERVED_SHORTCUTS: &[&str] = &[
    "Mod+C",
    "Mod+V",
    "Mod+X",
    "Mod+A",
    "Mod+Z",
    "Mod+Shift+Z",
    "Mod+Q",
    "Alt+F4",
];

const MAC_RESERVED_SHORTCUTS: &[&str] = &["Mod+H", "Mod+M", "Mod+Alt+H"];

const DESKTOP_SECTIONS: &[&str] = &[
    "general",
    "idleSessions",
    "startedSessions",
    "browser",
    "bots",
    "workflow",
    "appearance",
    "thread",
    "notifications",
    "shortcuts",
    "git",
    "terminal",
    "updates",
    "usage",
    "cloud",
    "cli",
    "remoteDesktop",
    "onboarding",
];

/// Load and project GPUI desktop settings from `<profile>/settings.json`
/// without performing any filesystem writes.
///
/// Returns `(raw_disk_json, projected_settings_get_data)`. When `settings.json`
/// does not exist, `raw_disk_json` is `{}` and `projected_settings_get_data`
/// carries the public defaults (respecting fresh locked profiles for
/// `updates.autoUpdateSafeExtensions` and `onboarding`).
///
/// Returns `Err("host_start_failed")` on invalid settings, unsupported versions,
/// symlink/link safety violations, or I/O errors.
pub fn load_settings(
    profile: &Path,
    system_zh: bool,
    launch_zh: Option<bool>,
) -> Result<(Value, Value), &'static str> {
    // LiveSettings.handle({ action: 'get' }) always returns the stored
    // general.language preference ("system", "en", or "zh-CN"). The GPUI
    // client resolves system_zh and launch_zh locally on top of the snapshot.
    let _ = (system_zh, launch_zh);

    if profile.as_os_str().is_empty() {
        return Err(HOST_START_FAILED);
    }

    let profile_exists = match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(HOST_START_FAILED);
            }
            true
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(_) => return Err(HOST_START_FAILED),
    };

    let file_path = profile.join(SETTINGS_FILE_NAME);
    let raw_bytes = match read_checked_settings_file(&file_path)? {
        Some(bytes) => bytes,
        None => {
            let mut projected = public_defaults_object();
            if profile_exists && empty_locked_profile(profile)? {
                set_section_field(
                    &mut projected,
                    "updates",
                    "autoUpdateSafeExtensions",
                    Value::Bool(true),
                );
            }
            return Ok((Value::Object(Map::new()), Value::Object(projected)));
        }
    };

    let text = String::from_utf8(raw_bytes).map_err(|_| HOST_START_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let raw: Value = serde_json::from_str(trimmed).map_err(|_| HOST_START_FAILED)?;
    let raw_obj = raw.as_object().ok_or(HOST_START_FAILED)?;

    if json_i64_opt(raw_obj.get("version")) != Some(1) {
        return Err(HOST_START_FAILED);
    }

    // Unknown or legacy top-level keys (such as retired plugin or memory-backend
    // metadata and private host fields) are ignored during projection and kept
    // untouched in `raw` so user data is never dropped or leaked.
    let prompt_suggestions_default_on = match raw_obj.get("promptSuggestionsDefaultOn") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(HOST_START_FAILED),
    };
    let has_onboarding = raw_obj.contains_key("onboarding");

    let mut projected = public_defaults_object();

    // Validate host-only top-level keys that are never forwarded to GPUI.
    if let Some(dev_paths) = raw_obj.get("developerPaths") {
        validate_developer_paths(dev_paths)?;
    }
    for proxy_key in ["networkProxy", "browserProxy", "agentNetworks"] {
        if let Some(val) = raw_obj.get(proxy_key)
            && !val.is_object()
        {
            return Err(HOST_START_FAILED);
        }
    }

    // Extract computerStopShortcut from desktopPreferences.
    if let Some(desktop_prefs) = raw_obj.get("desktopPreferences") {
        if let Some(stop_shortcut) = parse_desktop_preferences(desktop_prefs)? {
            projected.insert("computerStopShortcut".into(), Value::String(stop_shortcut));
        }
    }

    // Extract customHostName (and macOS background hold flag) from hosting.
    let mut hosting_enabled = false;
    if let Some(hosting) = raw_obj.get("hosting") {
        let (custom_name, enabled) = parse_hosting(hosting)?;
        if let Some(name) = custom_name {
            projected.insert("customHostName".into(), name);
        }
        hosting_enabled = enabled;
    }

    if let Some(binaries) = raw_obj.get("agentBinaries") {
        validate_agent_binaries(binaries)?;
    }

    // Apply detected harness fallback for general.lastUsedAgent before stored
    // general preferences override it.
    if let Some(detected) = raw_obj.get("detected") {
        if let Some(first_agent) = first_detected_agent(detected)? {
            set_section_field(
                &mut projected,
                "general",
                "lastUsedAgent",
                Value::String(first_agent.to_owned()),
            );
        }
    }

    let last_session = match raw_obj.get("lastSession") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() && utf16_len(s) <= MAX_LAST_SESSION_CHARS => {
            Some(s.clone())
        }
        Some(_) => return Err(HOST_START_FAILED),
    };

    if let Some(val) = raw_obj.get("defaultAgentCustomized")
        && !val.is_boolean()
    {
        return Err(HOST_START_FAILED);
    }

    if let Some(val) = raw_obj.get("disabledAgents") {
        validate_agent_id_array(val)?;
    }
    if let Some(val) = raw_obj.get("agentOrder") {
        validate_agent_id_array(val)?;
    }
    if let Some(val) = raw_obj.get("hostWorkspaces") {
        validate_host_workspaces(val)?;
    }
    if let Some(val) = raw_obj.get("startModes") {
        validate_start_modes(val)?;
    }
    if let Some(val) = raw_obj.get("addedAgents") {
        validate_added_agents(val)?;
    }
    if let Some(val) = raw_obj.get("managedSkills") {
        validate_managed_skills(val)?;
    }
    if let Some(val) = raw_obj.get("manualMcp") {
        validate_manual_mcp(val)?;
    }
    if let Some(val) = raw_obj.get("marketServers") {
        validate_market_servers(val)?;
    }
    if let Some(val) = raw_obj.get("serverOrder") {
        validate_string_array(val)?;
    }

    let active_host_filter = match raw_obj.get("hostFilter") {
        None | Some(Value::Null) => None,
        Some(val) => Some(validate_host_filter(val)?),
    };

    let last_project = match raw_obj.get("lastProject") {
        None | Some(Value::Null) => None,
        Some(Value::String(s))
            if !s.is_empty() && utf16_len(s) <= MAX_LAST_PROJECT_CHARS && !has_control_char(s) =>
        {
            Some(s.clone())
        }
        Some(_) => return Err(HOST_START_FAILED),
    };

    // Invalid layout hints degrade to null rather than blocking startup.
    let parsed_last_split = raw_obj
        .get("lastSplit")
        .filter(|v| !v.is_null())
        .and_then(parse_saved_split);
    let parsed_board_view = raw_obj
        .get("boardView")
        .filter(|v| !v.is_null())
        .and_then(parse_saved_board_view);
    let parsed_terminal_dock = raw_obj
        .get("terminalDock")
        .filter(|v| !v.is_null())
        .and_then(parse_saved_terminal_dock);

    // Load and validate allowlisted desktop sections.
    let mut had_stored_prefs = false;
    for &section in DESKTOP_SECTIONS {
        let Some(raw_section) = raw_obj.get(section) else {
            continue;
        };
        let sec_obj = raw_section.as_object().ok_or(HOST_START_FAILED)?;
        if apply_desktop_section(&mut projected, section, sec_obj)? {
            had_stored_prefs = true;
        }
    }

    if !prompt_suggestions_default_on {
        set_section_field(
            &mut projected,
            "general",
            "promptSuggestions",
            Value::Bool(true),
        );
    }

    if !has_onboarding {
        // Existing profiles written before onboarding support skip onboarding.
        projected.insert(
            "onboarding".into(),
            json!({ "done": true, "step": "welcome" }),
        );
    }

    if let Some(raw_at_limit) = raw_obj.get("atLimit") {
        let validated = parse_at_limit(raw_at_limit)?;
        projected.insert("atLimit".into(), Value::Object(validated));
    }

    if let Some(raw_overrides) = raw_obj.get("agentOverrides") {
        let (pi_modes, agy_threshold) = parse_agent_overrides(raw_overrides)?;
        projected.insert("piPermissionModes".into(), Value::Bool(pi_modes));
        if let Some(threshold) = agy_threshold {
            projected.insert(
                "agents".into(),
                json!({ "antigravity": { "autoCompactThreshold": threshold } }),
            );
        }
    }

    #[cfg(target_os = "macos")]
    if hosting_enabled && had_stored_prefs {
        set_section_field(&mut projected, "general", "background", Value::Bool(true));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (hosting_enabled, had_stored_prefs);

    let restore_last_session = projected
        .get("general")
        .and_then(|g| g.get("restoreLastSession"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if restore_last_session {
        projected.insert(
            "lastSession".into(),
            last_session.map_or(Value::Null, Value::String),
        );
        projected.insert("lastSplit".into(), parsed_last_split.unwrap_or(Value::Null));
    } else {
        projected.insert("lastSession".into(), Value::Null);
        projected.insert("lastSplit".into(), Value::Null);
    }

    if let Some(filter) = active_host_filter {
        projected.insert("hostFilter".into(), Value::String(filter));
    }
    projected.insert(
        "lastProject".into(),
        last_project.map_or(Value::Null, Value::String),
    );
    projected.insert("boardView".into(), parsed_board_view.unwrap_or(Value::Null));
    projected.insert(
        "terminalDock".into(),
        parsed_terminal_dock.unwrap_or(Value::Null),
    );

    Ok((raw, Value::Object(projected)))
}

fn public_defaults_object() -> Map<String, Value> {
    static DEFAULTS: OnceLock<Map<String, Value>> = OnceLock::new();
    DEFAULTS
        .get_or_init(|| {
            serde_json::from_str::<Value>(PUBLIC_DEFAULTS_JSON)
                .expect("settings_defaults.json must be valid JSON")
                .as_object()
                .expect("settings_defaults.json root must be an object")
                .clone()
        })
        .clone()
}

fn set_section_field(root: &mut Map<String, Value>, section: &str, key: &str, value: Value) {
    if let Some(map) = root.get_mut(section).and_then(Value::as_object_mut) {
        map.insert(key.to_owned(), value);
    }
}

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn is_regular_single_link_file(meta: &Metadata) -> bool {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    true
}

fn read_checked_settings_file(path: &Path) -> Result<Option<Vec<u8>>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(HOST_START_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) || lmeta.len() > MAX_SETTINGS_BYTES {
        return Err(HOST_START_FAILED);
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(HOST_START_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| HOST_START_FAILED)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_SETTINGS_BYTES {
        return Err(HOST_START_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(MAX_SETTINGS_BYTES) as usize);
    file.take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| HOST_START_FAILED)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(HOST_START_FAILED);
    }
    Ok(Some(bytes))
}

fn empty_locked_profile(profile: &Path) -> Result<bool, &'static str> {
    let entries = match fs::read_dir(profile) {
        Ok(rd) => rd,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(HOST_START_FAILED),
    };
    let mut has_lock = false;
    for entry in entries {
        let entry = entry.map_err(|_| HOST_START_FAILED)?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            return Ok(false);
        };
        if name_str != GPUI_PROFILE_LOCK_FILE && name_str != GPUI_PROFILE_LOCK_JOURNAL {
            return Ok(false);
        }
        let meta = fs::symlink_metadata(entry.path()).map_err(|_| HOST_START_FAILED)?;
        if !is_regular_single_link_file(&meta) {
            return Err(HOST_START_FAILED);
        }
        if name_str == GPUI_PROFILE_LOCK_FILE {
            has_lock = true;
        }
    }
    Ok(has_lock)
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn has_control_char(s: &str) -> bool {
    s.chars().any(char::is_control)
}

fn has_control_or_line_sep(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

fn has_ascii_control(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn json_i64(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    if let Some(n) = value.as_u64() {
        return i64::try_from(n).ok();
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&f)
    {
        return Some(f as i64);
    }
    None
}

fn json_i64_opt(value: Option<&Value>) -> Option<i64> {
    value.and_then(json_i64)
}

fn can_run_workflow_steps(agent_id: &str) -> bool {
    let harness = harness_of(agent_id);
    harness != "external" && is_harness_id(harness)
}

fn is_theme_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
        && bytes[1..]
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

fn is_font_family_name(s: &str) -> bool {
    !s.is_empty()
        && utf16_len(s) <= MAX_FONT_FAMILY_CHARS
        && s == s.trim()
        && !s.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '"' | '\'' | '`' | '\\' | ';' | ',' | '{' | '}' | '(' | ')' | '<' | '>'
                )
        })
}

fn is_device_name(s: &str) -> bool {
    !s.is_empty()
        && s == s.trim()
        && s.chars().count() <= DEVICE_NAME_CHARS
        && !s.chars().any(|c| c < ' ')
}

fn is_link_site(site: &str) -> bool {
    if site.is_empty() || site.len() > 253 {
        return false;
    }
    if let Some(inner) = site.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return !inner.is_empty()
            && inner
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b':' | b'.'));
    }
    site.split('.').all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    })
}

fn is_host_workspace_host_id(s: &str) -> bool {
    !s.is_empty()
        && utf16_len(s) <= MAX_HOST_WORKSPACE_HOST_ID_CHARS
        && s == s.trim()
        && !has_control_or_line_sep(s)
}

fn is_host_workspace_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_HOST_WORKSPACE_ID_CHARS
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn validate_host_filter(value: &Value) -> Result<String, &'static str> {
    let s = value.as_str().ok_or(HOST_START_FAILED)?;
    if !is_host_workspace_host_id(s) {
        return Err(HOST_START_FAILED);
    }
    if let Some(id) = s.strip_prefix("ws:")
        && id.is_empty()
    {
        return Err(HOST_START_FAILED);
    }
    Ok(s.to_owned())
}

fn is_stop_shortcut(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.len() > MAX_SHORTCUT_LENGTH {
        return false;
    }
    let parts: Vec<&str> = s.split('+').collect();
    if parts.len() < 3 {
        return false;
    }
    let key = parts[parts.len() - 1];
    let mods = &parts[..parts.len() - 1];
    let mut seen = HashSet::with_capacity(mods.len());
    for &m in mods {
        if !matches!(m, "Control" | "Alt" | "Shift" | "Command" | "Super") || !seen.insert(m) {
            return false;
        }
    }
    is_computer_stop_key(key)
}

fn is_computer_stop_key(key: &str) -> bool {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        return b.is_ascii_uppercase()
            || b.is_ascii_digit()
            || matches!(
                b,
                b'.' | b',' | b';' | b'\'' | b'/' | b'\\' | b'[' | b']' | b'`' | b'=' | b'-'
            );
    }
    if let Some(rest) = key.strip_prefix('F')
        && let Ok(n) = rest.parse::<u8>()
        && (1..=24).contains(&n)
        && rest == n.to_string()
    {
        return true;
    }
    matches!(
        key,
        "Space"
            | "Tab"
            | "Up"
            | "Down"
            | "Left"
            | "Right"
            | "Home"
            | "End"
            | "PageUp"
            | "PageDown"
            | "Insert"
            | "Delete"
    )
}

fn has_parent_segment(path: &str) -> bool {
    path.split(['/', '\\']).any(|seg| seg == "..")
}

fn is_absolute_stored_path(path: &str) -> bool {
    if cfg!(windows) {
        let bytes = path.as_bytes();
        if bytes.starts_with(b"\\\\") || bytes.starts_with(b"//") {
            return true;
        }
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
    } else {
        path.starts_with('/')
    }
}

fn validate_developer_paths(raw: &Value) -> Result<(), &'static str> {
    let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
    if obj.len() != 2 || !obj.contains_key("shellPath") || !obj.contains_key("worktreeRoot") {
        return Err(HOST_START_FAILED);
    }
    for key in ["shellPath", "worktreeRoot"] {
        match obj.get(key) {
            Some(Value::Null) => {}
            Some(Value::String(s))
                if !s.is_empty()
                    && utf16_len(s) <= 4096
                    && !has_control_char(s)
                    && is_absolute_stored_path(s)
                    && !has_parent_segment(s) => {}
            _ => return Err(HOST_START_FAILED),
        }
    }
    Ok(())
}

fn parse_desktop_preferences(raw: &Value) -> Result<Option<String>, &'static str> {
    let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "agentPasswords" | "documentProjectFiles" | "scratchRoot" | "computerUse" | "builtin"
        ) {
            return Err(HOST_START_FAILED);
        }
    }
    if let Some(v) = obj.get("agentPasswords")
        && !v.is_boolean()
    {
        return Err(HOST_START_FAILED);
    }
    if let Some(v) = obj.get("documentProjectFiles")
        && !v.is_boolean()
    {
        return Err(HOST_START_FAILED);
    }
    if let Some(v) = obj.get("scratchRoot") {
        match v {
            Value::Null => {}
            Value::String(s)
                if !s.is_empty()
                    && utf16_len(s) <= 4096
                    && !has_control_char(s)
                    && is_absolute_stored_path(s)
                    && !has_parent_segment(s) => {}
            _ => return Err(HOST_START_FAILED),
        }
    }
    if let Some(builtin) = obj.get("builtin") {
        let bobj = builtin.as_object().ok_or(HOST_START_FAILED)?;
        for key in bobj.keys() {
            if !matches!(
                key.as_str(),
                "off" | "disabledGroups" | "disabledTools" | "external"
            ) {
                return Err(HOST_START_FAILED);
            }
        }
        if let Some(off) = bobj.get("off") {
            validate_agent_id_array(off)?;
        }
        if let Some(groups) = bobj.get("disabledGroups") {
            validate_string_array(groups)?;
        }
        if let Some(tools) = bobj.get("disabledTools") {
            validate_string_array(tools)?;
        }
        if let Some(ext) = bobj.get("external")
            && !ext.is_object()
        {
            return Err(HOST_START_FAILED);
        }
    }
    let mut stop_shortcut = None;
    if let Some(cu) = obj.get("computerUse") {
        let cobj = cu.as_object().ok_or(HOST_START_FAILED)?;
        for key in cobj.keys() {
            if !matches!(
                key.as_str(),
                "enabled"
                    | "allowRemoteAgentAutomation"
                    | "allowedApps"
                    | "blockedApps"
                    | "pauseOnUse"
                    | "stopShortcut"
            ) {
                return Err(HOST_START_FAILED);
            }
        }
        for key in ["enabled", "allowRemoteAgentAutomation", "pauseOnUse"] {
            if let Some(v) = cobj.get(key)
                && !v.is_boolean()
            {
                return Err(HOST_START_FAILED);
            }
        }
        for key in ["allowedApps", "blockedApps"] {
            if let Some(v) = cobj.get(key) {
                let arr = v.as_array().ok_or(HOST_START_FAILED)?;
                if arr.len() > 500 {
                    return Err(HOST_START_FAILED);
                }
                for item in arr {
                    let app = item.as_object().ok_or(HOST_START_FAILED)?;
                    if app.keys().any(|k| {
                        !matches!(
                            k.as_str(),
                            "id" | "name" | "installRoot" | "publisher" | "path"
                        )
                    }) {
                        return Err(HOST_START_FAILED);
                    }
                    let id = app
                        .get("id")
                        .and_then(Value::as_str)
                        .ok_or(HOST_START_FAILED)?;
                    let name = app
                        .get("name")
                        .and_then(Value::as_str)
                        .ok_or(HOST_START_FAILED)?;
                    if id.trim().is_empty() || utf16_len(id) > 512 || utf16_len(name) > 512 {
                        return Err(HOST_START_FAILED);
                    }
                }
            }
        }
        if let Some(v) = cobj.get("stopShortcut") {
            let s = v.as_str().ok_or(HOST_START_FAILED)?;
            if !is_stop_shortcut(s) {
                return Err(HOST_START_FAILED);
            }
            stop_shortcut = Some(s.to_owned());
        }
    }
    Ok(stop_shortcut)
}

fn parse_hosting(raw: &Value) -> Result<(Option<Value>, bool), &'static str> {
    let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
    for key in [
        "enabled",
        "autoUpdateSshDaemons",
        "communityRelay",
        "officialRelay",
        "discoverable",
        "webRemoteAdmin",
        "allowUserForwards",
        "allowLanForwards",
        "terminal",
        "ownRelayEnabled",
    ] {
        if let Some(v) = obj.get(key)
            && !v.is_boolean()
        {
            return Err(HOST_START_FAILED);
        }
    }
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let custom_name = match obj.get("name") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(Value::String(s)) if is_device_name(s) => Some(Value::String(s.clone())),
        Some(_) => return Err(HOST_START_FAILED),
    };
    if let Some(v) = obj.get("preventSleep") {
        if !matches!(v.as_str(), Some("off" | "ac" | "always")) {
            return Err(HOST_START_FAILED);
        }
    }
    if let Some(v) = obj.get("relayMode") {
        if !matches!(v.as_str(), Some("priority" | "auto")) {
            return Err(HOST_START_FAILED);
        }
    }
    if let Some(v) = obj.get("relay") {
        if !v.is_boolean() && !matches!(v.as_str(), Some("kettu" | "own" | "off")) {
            return Err(HOST_START_FAILED);
        }
    }
    if let Some(v) = obj.get("relayOrder") {
        validate_string_array(v)?;
    }
    if let Some(v) = obj.get("relayRegions") {
        if !v.is_null() {
            validate_string_array(v)?;
        }
    }
    if let Some(v) = obj.get("relayPreference")
        && !v.is_string()
    {
        return Err(HOST_START_FAILED);
    }
    if let Some(v) = obj.get("webhookRelayId")
        && !v.is_null()
        && !v.is_string()
    {
        return Err(HOST_START_FAILED);
    }
    if let Some(v) = obj.get("ownRelays") {
        let arr = v.as_array().ok_or(HOST_START_FAILED)?;
        if !arr.iter().all(Value::is_object) {
            return Err(HOST_START_FAILED);
        }
    }
    if let Some(v) = obj.get("ownRelay")
        && !v.is_null()
        && !v.is_object()
    {
        return Err(HOST_START_FAILED);
    }
    if let Some(v) = obj.get("direct") {
        let dobj = v.as_object().ok_or(HOST_START_FAILED)?;
        for key in ["enabled", "web"] {
            if let Some(b) = dobj.get(key)
                && !b.is_boolean()
            {
                return Err(HOST_START_FAILED);
            }
        }
        if let Some(port) = dobj.get("port")
            && !port.is_null()
        {
            let p = json_i64(port).ok_or(HOST_START_FAILED)?;
            if !(1024..=65535).contains(&p) {
                return Err(HOST_START_FAILED);
            }
        }
        if let Some(addrs) = dobj.get("addresses")
            && !addrs.is_array()
        {
            return Err(HOST_START_FAILED);
        }
    }
    if let Some(v) = obj.get("inbox") {
        let iobj = v.as_object().ok_or(HOST_START_FAILED)?;
        if let Some(dir) = iobj.get("dir") {
            match dir {
                Value::Null => {}
                Value::String(s)
                    if !s.is_empty()
                        && utf16_len(s) <= 4096
                        && !has_control_char(s)
                        && is_absolute_stored_path(s)
                        && !has_parent_segment(s) => {}
                _ => return Err(HOST_START_FAILED),
            }
        }
        if let Some(b) = iobj.get("requireConfirm")
            && !b.is_boolean()
        {
            return Err(HOST_START_FAILED);
        }
        if let Some(bytes) = iobj.get("minFreeBytes") {
            let n = json_i64(bytes).ok_or(HOST_START_FAILED)?;
            if !(0..=INBOX_MIN_FREE_BYTES_MAX).contains(&n) {
                return Err(HOST_START_FAILED);
            }
        }
    }
    Ok((custom_name, enabled))
}

fn validate_agent_binaries(raw: &Value) -> Result<(), &'static str> {
    let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
    for (key, value) in obj {
        if !is_harness_id(key) || is_retired_harness(key) || key == "fake-agent" {
            return Err(HOST_START_FAILED);
        }
        let s = value.as_str().ok_or(HOST_START_FAILED)?;
        if s.is_empty()
            || utf16_len(s) > 32_767
            || has_control_char(s)
            || !is_absolute_stored_path(s)
            || has_parent_segment(s)
        {
            return Err(HOST_START_FAILED);
        }
    }
    Ok(())
}

fn first_detected_agent(raw: &Value) -> Result<Option<&'static str>, &'static str> {
    let arr = raw.as_array().ok_or(HOST_START_FAILED)?;
    let mut found = HashSet::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(HOST_START_FAILED)?;
        found.insert(s);
    }
    for &id in HARNESS_IDS {
        if id != "fake-agent" && !RETIRED_HARNESS_IDS.contains(&id) && found.contains(id) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn validate_agent_id_array(raw: &Value) -> Result<(), &'static str> {
    let arr = raw.as_array().ok_or(HOST_START_FAILED)?;
    let mut seen = HashSet::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(HOST_START_FAILED)?;
        if !is_agent_id(s) || !seen.insert(s) {
            return Err(HOST_START_FAILED);
        }
    }
    Ok(())
}

fn validate_string_array(raw: &Value) -> Result<(), &'static str> {
    let arr = raw.as_array().ok_or(HOST_START_FAILED)?;
    if arr.iter().all(Value::is_string) {
        Ok(())
    } else {
        Err(HOST_START_FAILED)
    }
}

fn validate_host_workspaces(raw: &Value) -> Result<(), &'static str> {
    let arr = raw.as_array().ok_or(HOST_START_FAILED)?;
    if arr.len() > MAX_HOST_WORKSPACES {
        return Err(HOST_START_FAILED);
    }
    let mut seen_ids = HashSet::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or(HOST_START_FAILED)?;
        if obj.len() != 3
            || !obj.contains_key("id")
            || !obj.contains_key("name")
            || !obj.contains_key("hostIds")
        {
            return Err(HOST_START_FAILED);
        }
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or(HOST_START_FAILED)?;
        if !is_host_workspace_id(id) || !seen_ids.insert(id) {
            return Err(HOST_START_FAILED);
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or(HOST_START_FAILED)?;
        if name.is_empty()
            || utf16_len(name) > MAX_HOST_WORKSPACE_NAME_CHARS
            || name != name.trim()
            || has_control_or_line_sep(name)
        {
            return Err(HOST_START_FAILED);
        }
        let host_ids = obj
            .get("hostIds")
            .and_then(Value::as_array)
            .ok_or(HOST_START_FAILED)?;
        if host_ids.len() > MAX_HOST_WORKSPACE_HOSTS {
            return Err(HOST_START_FAILED);
        }
        let mut seen_hosts = HashSet::with_capacity(host_ids.len());
        for h in host_ids {
            let hs = h.as_str().ok_or(HOST_START_FAILED)?;
            if !is_host_workspace_host_id(hs) || !seen_hosts.insert(hs) {
                return Err(HOST_START_FAILED);
            }
        }
    }
    Ok(())
}

fn validate_start_modes(raw: &Value) -> Result<(), &'static str> {
    let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
    for (id, mode) in obj {
        if !is_agent_id(id) {
            return Err(HOST_START_FAILED);
        }
        match mode {
            Value::Null => {}
            Value::String(s) if !s.is_empty() && utf16_len(s) <= 64 && !s.contains('\0') => {}
            _ => return Err(HOST_START_FAILED),
        }
    }
    Ok(())
}

fn validate_added_agents(raw: &Value) -> Result<(), &'static str> {
    let arr = raw.as_array().ok_or(HOST_START_FAILED)?;
    let mut seen_ids = HashSet::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or(HOST_START_FAILED)?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or(HOST_START_FAILED)?;
        if !is_agent_id(id) || !id.contains('~') || !seen_ids.insert(id) {
            return Err(HOST_START_FAILED);
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or(HOST_START_FAILED)?;
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 40 || has_ascii_control(trimmed) {
            return Err(HOST_START_FAILED);
        }
        if !obj.get("configDir").is_some_and(Value::is_string) {
            return Err(HOST_START_FAILED);
        }
        if !obj.get("created").is_some_and(Value::is_boolean) {
            return Err(HOST_START_FAILED);
        }
    }
    Ok(())
}

fn validate_managed_skills(raw: &Value) -> Result<(), &'static str> {
    let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "skills" | "disabledBuiltinSkills" | "order"))
    {
        return Err(HOST_START_FAILED);
    }
    let skills = obj
        .get("skills")
        .and_then(Value::as_array)
        .ok_or(HOST_START_FAILED)?;
    if !skills.iter().all(|item| {
        item.as_object()
            .is_some_and(|o| o.get("source").and_then(Value::as_str) != Some("plugin"))
    }) {
        return Err(HOST_START_FAILED);
    }
    if !obj
        .get("disabledBuiltinSkills")
        .is_some_and(Value::is_array)
    {
        return Err(HOST_START_FAILED);
    }
    if let Some(order) = obj.get("order") {
        validate_string_array(order)?;
    }
    Ok(())
}

fn validate_manual_mcp(raw: &Value) -> Result<(), &'static str> {
    let arr = raw.as_array().ok_or(HOST_START_FAILED)?;
    if arr.len() > MAX_MARKET_SERVERS
        || !arr.iter().all(|item| {
            item.as_object()
                .is_some_and(|o| o.get("source").and_then(Value::as_str) != Some("plugin"))
        })
    {
        return Err(HOST_START_FAILED);
    }
    Ok(())
}

fn validate_market_servers(raw: &Value) -> Result<(), &'static str> {
    if let Some(obj) = raw.as_object() {
        if obj.len() == 1 && obj.get("sealed").is_some_and(Value::is_string) {
            return Ok(());
        }
        return Err(HOST_START_FAILED);
    }
    let arr = raw.as_array().ok_or(HOST_START_FAILED)?;
    if arr.len() > MAX_MARKET_SERVERS
        || !arr.iter().all(|item| {
            item.as_object()
                .is_some_and(|o| o.get("source").and_then(Value::as_str) != Some("plugin"))
        })
    {
        return Err(HOST_START_FAILED);
    }
    Ok(())
}

fn parse_agent_overrides(raw: &Value) -> Result<(bool, Option<Value>), &'static str> {
    let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
    let mut pi_permission_modes = false;
    let mut agy_threshold: Option<Value> = None;

    for (harness, entry_val) in obj {
        if !is_harness_id(harness) {
            return Err(HOST_START_FAILED);
        }
        let entry = entry_val.as_object().ok_or(HOST_START_FAILED)?;
        for (key, val) in entry {
            match key.as_str() {
                "binaryPath" | "configDir" => {
                    if !val.is_null() {
                        return Err(HOST_START_FAILED);
                    }
                }
                "hidden" | "enabled" | "uninstalled" | "autoUpdate" => {
                    if !val.is_boolean() {
                        return Err(HOST_START_FAILED);
                    }
                }
                "permissionModes" => {
                    if harness != "pi" {
                        return Err(HOST_START_FAILED);
                    }
                    let b = val.as_bool().ok_or(HOST_START_FAILED)?;
                    pi_permission_modes = b;
                }
                "autoCompactThreshold" => {
                    if harness != "antigravity" {
                        return Err(HOST_START_FAILED);
                    }
                    if val.is_null() {
                        agy_threshold = None;
                    } else if val == &Value::Bool(false) {
                        agy_threshold = Some(Value::Bool(false));
                    } else if let Some(n) = json_i64(val)
                        && (10..=100).contains(&n)
                    {
                        agy_threshold = if n == AGY_AUTO_COMPACT_DEFAULT_PERCENT {
                            None
                        } else {
                            Some(Value::from(n))
                        };
                    } else {
                        return Err(HOST_START_FAILED);
                    }
                }
                _ => return Err(HOST_START_FAILED),
            }
        }
    }
    Ok((pi_permission_modes, agy_threshold))
}

fn parse_at_limit(raw: &Value) -> Result<Map<String, Value>, &'static str> {
    let obj = raw.as_object().ok_or(HOST_START_FAILED)?;
    let mut out = Map::new();
    for (id, rule_val) in obj {
        if !is_agent_id(id) {
            return Err(HOST_START_FAILED);
        }
        if rule_val.is_null() {
            continue;
        }
        let rule = rule_val.as_object().ok_or(HOST_START_FAILED)?;
        if rule.len() != 2 || !rule.contains_key("mode") || !rule.contains_key("to") {
            return Err(HOST_START_FAILED);
        }
        let mode = rule
            .get("mode")
            .and_then(Value::as_str)
            .ok_or(HOST_START_FAILED)?;
        if !matches!(mode, "wait" | "swap" | "stop") {
            return Err(HOST_START_FAILED);
        }
        let to_arr = rule
            .get("to")
            .and_then(Value::as_array)
            .ok_or(HOST_START_FAILED)?;
        if to_arr.len() > MAX_AT_LIMIT_STEPS {
            return Err(HOST_START_FAILED);
        }
        let mut seen = HashSet::with_capacity(to_arr.len());
        let mut steps = Vec::with_capacity(to_arr.len());
        for step_val in to_arr {
            let step = step_val.as_object().ok_or(HOST_START_FAILED)?;
            if step
                .keys()
                .any(|k| !matches!(k.as_str(), "agent" | "model" | "effort"))
            {
                return Err(HOST_START_FAILED);
            }
            let agent = step
                .get("agent")
                .and_then(Value::as_str)
                .ok_or(HOST_START_FAILED)?;
            if !is_agent_id(agent) || agent == id || !seen.insert(agent) {
                return Err(HOST_START_FAILED);
            }
            let mut clean = Map::new();
            clean.insert("agent".into(), Value::String(agent.to_owned()));
            if let Some(model_val) = step.get("model") {
                let s = model_val.as_str().ok_or(HOST_START_FAILED)?;
                let trimmed = s.trim();
                if trimmed.is_empty()
                    || utf16_len(trimmed) > MAX_AT_LIMIT_MODEL_CHARS
                    || has_ascii_control(trimmed)
                {
                    return Err(HOST_START_FAILED);
                }
                clean.insert("model".into(), Value::String(trimmed.to_owned()));
            }
            if let Some(effort_val) = step.get("effort") {
                let s = effort_val.as_str().ok_or(HOST_START_FAILED)?;
                let trimmed = s.trim();
                if trimmed.is_empty()
                    || utf16_len(trimmed) > MAX_AT_LIMIT_EFFORT_CHARS
                    || has_ascii_control(trimmed)
                {
                    return Err(HOST_START_FAILED);
                }
                clean.insert("effort".into(), Value::String(trimmed.to_owned()));
            }
            steps.push(Value::Object(clean));
        }
        out.insert(id.clone(), json!({ "mode": mode, "to": steps }));
    }
    Ok(out)
}

fn apply_desktop_section(
    projected: &mut Map<String, Value>,
    section: &str,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    match section {
        "general" => apply_general(projected, raw),
        "idleSessions" => apply_idle_sessions(projected, raw),
        "startedSessions" => apply_started_sessions(projected, raw),
        "browser" => apply_browser(projected, raw),
        "bots" => apply_bots(projected, raw),
        "workflow" => apply_workflow(projected, raw),
        "appearance" => apply_appearance(projected, raw),
        "thread" => apply_thread(projected, raw),
        "notifications" => apply_notifications(projected, raw),
        "shortcuts" => apply_shortcuts(projected, raw),
        "git" => apply_git(projected, raw),
        "terminal" => apply_terminal(projected, raw),
        "updates" => apply_updates(projected, raw),
        "usage" => apply_usage(projected, raw),
        "cloud" => apply_cloud(projected, raw),
        "cli" => apply_cli(projected, raw),
        "remoteDesktop" => apply_remote_desktop(projected, raw),
        "onboarding" => apply_onboarding(projected, raw),
        _ => Err(HOST_START_FAILED),
    }
}

fn check_bool(val: &Value) -> Result<Value, &'static str> {
    val.as_bool().map(Value::Bool).ok_or(HOST_START_FAILED)
}

fn check_str_one_of(val: &Value, allowed: &[&str]) -> Result<Value, &'static str> {
    let s = val.as_str().ok_or(HOST_START_FAILED)?;
    if allowed.contains(&s) {
        Ok(Value::String(s.to_owned()))
    } else {
        Err(HOST_START_FAILED)
    }
}

fn check_int_one_of(val: &Value, allowed: &[i64]) -> Result<Value, &'static str> {
    let n = json_i64(val).ok_or(HOST_START_FAILED)?;
    if allowed.contains(&n) {
        Ok(Value::from(n))
    } else {
        Err(HOST_START_FAILED)
    }
}

fn check_int_or_null_one_of(val: &Value, allowed: &[i64]) -> Result<Value, &'static str> {
    if val.is_null() {
        return Ok(Value::Null);
    }
    check_int_one_of(val, allowed)
}

fn check_int_or_null_range(val: &Value, min: i64, max: i64) -> Result<Value, &'static str> {
    if val.is_null() {
        return Ok(Value::Null);
    }
    let n = json_i64(val).ok_or(HOST_START_FAILED)?;
    if (min..=max).contains(&n) {
        Ok(Value::from(n))
    } else {
        Err(HOST_START_FAILED)
    }
}

fn check_agent_choice(val: &Value) -> Result<Value, &'static str> {
    if val.is_null() {
        return Ok(Value::Null);
    }
    let s = val.as_str().ok_or(HOST_START_FAILED)?;
    if is_agent_id(s) {
        Ok(Value::String(s.to_owned()))
    } else {
        Err(HOST_START_FAILED)
    }
}

fn check_light_model(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .ok_or(HOST_START_FAILED)?;
    match mode {
        "small" | "session" if obj.len() == 1 => Ok(json!({ "mode": mode })),
        "pinned" if obj.len() == 3 => {
            let agent_id = obj
                .get("agentId")
                .and_then(Value::as_str)
                .ok_or(HOST_START_FAILED)?;
            let model = obj
                .get("model")
                .and_then(Value::as_str)
                .ok_or(HOST_START_FAILED)?;
            if !is_agent_id(agent_id)
                || model.trim().is_empty()
                || utf16_len(model) > LIGHT_MODEL_CHARS
                || model.contains('\0')
            {
                return Err(HOST_START_FAILED);
            }
            Ok(json!({ "mode": "pinned", "agentId": agent_id, "model": model }))
        }
        _ => Err(HOST_START_FAILED),
    }
}

fn check_thinking_translation_model(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .ok_or(HOST_START_FAILED)?;
    match mode {
        "follow" if obj.len() == 1 => Ok(json!({ "mode": "follow" })),
        "pinned" if obj.len() == 3 => {
            let agent_id = obj
                .get("agentId")
                .and_then(Value::as_str)
                .ok_or(HOST_START_FAILED)?;
            let model = obj
                .get("model")
                .and_then(Value::as_str)
                .ok_or(HOST_START_FAILED)?;
            if !is_agent_id(agent_id)
                || model.trim().is_empty()
                || utf16_len(model) > LIGHT_MODEL_CHARS
                || model.contains('\0')
            {
                return Err(HOST_START_FAILED);
            }
            Ok(json!({ "mode": "pinned", "agentId": agent_id, "model": model }))
        }
        _ => Err(HOST_START_FAILED),
    }
}

fn apply_general(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("general")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;

    for (key, val) in raw {
        let next = match key.as_str() {
            "language" => check_str_one_of(val, &["system", "en", "zh-CN"])?,
            "defaultAgent" | "lastUsedAgent" => check_agent_choice(val)?,
            "defaultAgentUnset" => check_str_one_of(val, &["last", "ask"])?,
            "sendKey" => check_str_one_of(val, &["enter", "mod-enter"])?,
            "runningSend" => check_str_one_of(val, &["queue", "steer", "quickReply"])?,
            "newSessionList" => check_str_one_of(val, &["sessions", "artifacts", "off"])?,
            "replyCards" => check_str_one_of(val, &["auto", "ask", "off"])?,
            "lightModel" => check_light_model(val)?,
            "thinkingTranslationModel" => check_thinking_translation_model(val)?,
            "sessionTitleConstraints" => {
                let s = val.as_str().ok_or(HOST_START_FAILED)?;
                if utf16_len(s) > MAX_SESSION_TITLE_CONSTRAINTS_CHARS
                    || s != s.trim()
                    || has_control_or_line_sep(s)
                {
                    return Err(HOST_START_FAILED);
                }
                Value::String(s.to_owned())
            }
            "archiveInactiveDays" | "archiveInactiveConfirmedDays" => {
                check_int_or_null_one_of(val, &[7, 14, 30, 90])?
            }
            "toolLoopAbortCap" => check_int_or_null_one_of(val, &[6, 8, 12, 20])?,
            "restoreLastSession"
            | "openAtLogin"
            | "background"
            | "minimizeOnClose"
            | "trayIcon"
            | "confirmQuitWhileRunning"
            | "sessionTitles"
            | "promptSuggestions"
            | "localizeUpstreamTitles"
            | "continueAfterLimit"
            | "autoSwitchAccountOnLimit"
            | "autoArchiveFinishedSessions"
            | "autoArchiveFinishedBotWork"
            | "scratchSessionSubdirs"
            | "autoResumeAfterUpdate"
            | "strictPermissions" => check_bool(val)?,
            // Ignore host-only or retired keys inside the section.
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn apply_idle_sessions(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("idleSessions")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "release" => check_str_one_of(val, &["auto", "custom", "never"])?,
            "outOfView" => check_int_one_of(val, &[1, 5, 15, 30, 60])?,
            "inView" => check_int_one_of(val, &[5, 15, 30, 60])?,
            "limit" => check_int_or_null_one_of(val, &[1, 2, 3, 5])?,
            "compact" | "compactShortCache" => check_bool(val)?,
            "compactMinPercent" => check_int_one_of(val, &[30, 40, 50, 60, 70, 80, 90])?,
            "compactLeadMinutes" => check_int_one_of(val, &[2, 5, 10, 15])?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn apply_started_sessions(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("startedSessions")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        if !matches!(key.as_str(), "working" | "reports" | "unarchived") {
            continue;
        }
        target.insert(key.clone(), check_int_or_null_range(val, 1, 100)?);
        changed = true;
    }
    Ok(changed)
}

fn apply_browser(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("browser")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "defaultEngine" => check_str_one_of(val, &["builtin", "autoconnect", "extension"])?,
            "idleDetach" => check_str_one_of(val, &["immediate", "60s", "5m", "manual"])?,
            "isolateTabs" | "autoCloseTabs" | "autoTakeOverOnInteract" => check_bool(val)?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn apply_bots(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("bots")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "maxConcurrent" => check_int_or_null_range(val, 1, 50)?,
            "allowAgentHandoff" => check_bool(val)?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn check_workflow_default_step_agent(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .ok_or(HOST_START_FAILED)?;
    match mode {
        "auto" | "session" if obj.len() == 1 => Ok(json!({ "mode": mode })),
        "pinned" if (3..=4).contains(&obj.len()) => {
            if obj
                .keys()
                .any(|k| !matches!(k.as_str(), "mode" | "agentId" | "model" | "effort"))
            {
                return Err(HOST_START_FAILED);
            }
            let agent_id = obj
                .get("agentId")
                .and_then(Value::as_str)
                .ok_or(HOST_START_FAILED)?;
            if !is_agent_id(agent_id) || !can_run_workflow_steps(agent_id) {
                return Err(HOST_START_FAILED);
            }
            let model = obj
                .get("model")
                .and_then(Value::as_str)
                .ok_or(HOST_START_FAILED)?;
            if model.trim().is_empty()
                || utf16_len(model) > LIGHT_MODEL_CHARS
                || model.contains('\0')
            {
                return Err(HOST_START_FAILED);
            }
            let mut out = Map::new();
            out.insert("mode".into(), Value::String("pinned".into()));
            out.insert("agentId".into(), Value::String(agent_id.to_owned()));
            out.insert("model".into(), Value::String(model.to_owned()));
            if let Some(effort_val) = obj.get("effort") {
                match effort_val {
                    Value::Null => {
                        out.insert("effort".into(), Value::Null);
                    }
                    Value::String(e)
                        if !e.trim().is_empty() && utf16_len(e) <= 64 && !e.contains('\0') =>
                    {
                        out.insert("effort".into(), Value::String(e.clone()));
                    }
                    _ => return Err(HOST_START_FAILED),
                }
            }
            Ok(Value::Object(out))
        }
        _ => Err(HOST_START_FAILED),
    }
}

fn check_workflow_custom_models(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mut out = Map::new();
    for (agent_id, list_val) in obj {
        if !is_agent_id(agent_id) {
            return Err(HOST_START_FAILED);
        }
        let arr = list_val.as_array().ok_or(HOST_START_FAILED)?;
        if arr.len() > 100 {
            return Err(HOST_START_FAILED);
        }
        let mut clean = Vec::with_capacity(arr.len());
        for item in arr {
            let s = item.as_str().ok_or(HOST_START_FAILED)?;
            if s.trim().is_empty() || utf16_len(s) > LIGHT_MODEL_CHARS || s.contains('\0') {
                return Err(HOST_START_FAILED);
            }
            clean.push(Value::String(s.to_owned()));
        }
        out.insert(agent_id.clone(), Value::Array(clean));
    }
    Ok(Value::Object(out))
}

fn check_workflow_custom_model_tiers(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mut out = Map::new();
    for (key, tier_val) in obj {
        if key.trim().is_empty() || utf16_len(key) > 260 || key.contains('\0') {
            return Err(HOST_START_FAILED);
        }
        let tier = check_str_one_of(tier_val, &["fast", "balanced", "strong"])?;
        out.insert(key.clone(), tier);
    }
    Ok(Value::Object(out))
}

fn apply_workflow(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("workflow")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "enabled" => check_bool(val)?,
            "maxWorkingSteps" => {
                let n = json_i64(val).ok_or(HOST_START_FAILED)?;
                if !(1..=12).contains(&n) {
                    return Err(HOST_START_FAILED);
                }
                Value::from(n)
            }
            "defaultStepAgent" => check_workflow_default_step_agent(val)?,
            "customModels" => check_workflow_custom_models(val)?,
            "customModelTiers" => check_workflow_custom_model_tiers(val)?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn normalize_app_icon(val: &Value) -> Result<Value, &'static str> {
    let s = val.as_str().ok_or(HOST_START_FAILED)?;
    if s == "default" {
        return Ok(Value::String("kettu".into()));
    }
    if APP_ICONS.contains(&s) {
        Ok(Value::String(s.to_owned()))
    } else {
        Err(HOST_START_FAILED)
    }
}

fn normalize_tray_icon_color(val: &Value) -> Result<Value, &'static str> {
    let s = val.as_str().ok_or(HOST_START_FAILED)?.trim();
    let hex = s.strip_prefix('#').ok_or(HOST_START_FAILED)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(HOST_START_FAILED);
    }
    if hex.len() == 3 {
        let b = hex.as_bytes();
        let expanded = format!(
            "#{}{}{}{}{}{}",
            (b[0] as char).to_ascii_uppercase(),
            (b[0] as char).to_ascii_uppercase(),
            (b[1] as char).to_ascii_uppercase(),
            (b[1] as char).to_ascii_uppercase(),
            (b[2] as char).to_ascii_uppercase(),
            (b[2] as char).to_ascii_uppercase(),
        );
        return Ok(Value::String(expanded));
    }
    if hex.len() == 6 {
        return Ok(Value::String(format!("#{}", hex.to_ascii_uppercase())));
    }
    Err(HOST_START_FAILED)
}

fn normalize_text_size(val: &Value) -> Result<Value, &'static str> {
    if let Some(n) = json_i64(val)
        && (12..=22).contains(&n)
    {
        return Ok(Value::from(n));
    }
    match val.as_str() {
        Some("small") => Ok(Value::from(14)),
        Some("default") => Ok(Value::from(15)),
        Some("large") => Ok(Value::from(16)),
        _ => Err(HOST_START_FAILED),
    }
}

fn migrate_code_size(val: &Value) -> Result<Value, &'static str> {
    if let Some(n) = json_i64(val) {
        if (10..=20).contains(&n) {
            return Ok(Value::from(n));
        }
        return match n {
            -1 => Ok(Value::from(11)),
            0 => Ok(Value::from(12)),
            1 => Ok(Value::from(13)),
            _ => Err(HOST_START_FAILED),
        };
    }
    match val.as_str() {
        Some("small") => Ok(Value::from(11)),
        Some("default") => Ok(Value::from(12)),
        Some("large") => Ok(Value::from(13)),
        _ => Err(HOST_START_FAILED),
    }
}

fn normalize_zoom(val: &Value) -> Result<Value, &'static str> {
    let f = val.as_f64().ok_or(HOST_START_FAILED)?;
    if !f.is_finite() {
        return Err(HOST_START_FAILED);
    }
    let scaled = f * 100.0;
    let percent = scaled.round();
    if !(50.0..=200.0).contains(&percent) || (scaled - percent).abs() > ZOOM_EPSILON {
        return Err(HOST_START_FAILED);
    }
    let pct_i = percent as i64;
    if pct_i % 100 == 0 {
        Ok(Value::from(pct_i / 100))
    } else {
        Ok(Value::from(percent / 100.0))
    }
}

fn is_sidebar_page(s: &str) -> bool {
    SIDEBAR_PAGES.contains(&s)
}

fn read_sidebar_pages(val: &Value) -> Result<Vec<String>, &'static str> {
    let arr = val.as_array().ok_or(HOST_START_FAILED)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str()
            && is_sidebar_page(s)
            && seen.insert(s)
        {
            out.push(s.to_owned());
        }
    }
    Ok(out)
}

fn read_sidebar_order(val: &Value) -> Result<Vec<String>, &'static str> {
    let mut order = read_sidebar_pages(val)?;
    for (idx, &page) in SIDEBAR_PAGES.iter().enumerate() {
        if order.iter().any(|existing| existing == page) {
            continue;
        }
        let insert_at = if idx == 0 {
            0
        } else {
            let prev = SIDEBAR_PAGES[idx - 1];
            order
                .iter()
                .position(|existing| existing == prev)
                .map_or(0, |pos| pos + 1)
        };
        order.insert(insert_at, page.to_owned());
    }
    Ok(order)
}

fn is_toolbar_item(s: &str) -> bool {
    TOOLBAR_ITEMS.contains(&s)
}

fn is_toolbar_hideable_item(s: &str) -> bool {
    s == "history" || is_toolbar_item(s)
}

fn read_unique_toolbar_items(arr: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str()
            && is_toolbar_item(s)
            && seen.insert(s)
        {
            out.push(s.to_owned());
        }
    }
    out
}

fn read_unique_toolbar_hideable(arr: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str()
            && is_toolbar_hideable_item(s)
            && seen.insert(s)
        {
            out.push(s.to_owned());
        }
    }
    out
}

fn normalize_toolbar_settings(
    raw_left: Option<&Value>,
    raw_right: Option<&Value>,
    raw_hidden: Option<&Value>,
) -> Result<(Vec<String>, Vec<String>, Vec<String>), &'static str> {
    let left_arr = match raw_left {
        None => None,
        Some(v) => Some(v.as_array().ok_or(HOST_START_FAILED)?),
    };
    let right_arr = match raw_right {
        None => None,
        Some(v) => Some(v.as_array().ok_or(HOST_START_FAILED)?),
    };
    let hidden_arr = match raw_hidden {
        None => None,
        Some(v) => Some(v.as_array().ok_or(HOST_START_FAILED)?),
    };

    let mut hidden = match hidden_arr {
        Some(arr) => read_unique_toolbar_hideable(arr),
        None => DEFAULT_TOOLBAR_HIDDEN
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
    };

    if left_arr.is_none() && right_arr.is_none() {
        return Ok((
            DEFAULT_TOOLBAR_LEFT
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            DEFAULT_TOOLBAR_RIGHT
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            hidden,
        ));
    }

    let left = match left_arr {
        Some(arr) => read_unique_toolbar_items(arr),
        None => Vec::new(),
    };
    let mut seen: HashSet<String> = left.iter().cloned().collect();
    let mut right = Vec::new();
    if let Some(arr) = right_arr {
        for item in arr {
            if let Some(s) = item.as_str()
                && is_toolbar_item(s)
                && seen.insert(s.to_owned())
            {
                right.push(s.to_owned());
            }
        }
    } else {
        for &s in DEFAULT_TOOLBAR_RIGHT {
            if seen.insert(s.to_owned()) {
                right.push(s.to_owned());
            }
        }
    }

    let mut hidden_set: HashSet<String> = hidden.iter().cloned().collect();
    for &item in TOOLBAR_ITEMS {
        if !seen.contains(item) {
            seen.insert(item.to_owned());
            right.push(item.to_owned());
            if hidden_set.insert(item.to_owned()) {
                hidden.push(item.to_owned());
            }
        }
    }

    Ok((left, right, hidden))
}

fn tray_widget_sizes(kind: &str) -> Option<(&'static [&'static str], &'static str)> {
    match kind {
        "new-session" => Some((&["4x1", "2x1", "1x1"], "4x1")),
        "open-kettu" => Some((&["2x1", "1x1"], "2x1")),
        "pages" => Some((&["4x1"], "4x1")),
        "remote" => Some((&["2x1", "1x1"], "2x1")),
        "island" => Some((&["1x1", "2x1"], "1x1")),
        "sound" => Some((&["1x1", "2x1"], "1x1")),
        "prevent-sleep" => Some((&["2x1", "1x1"], "2x1")),
        "theme" => Some((&["1x1", "2x1"], "1x1")),
        "usage" => Some((&["4x2", "2x2", "4x1"], "4x2")),
        "limits" => Some((&["4x2", "4x2-bars", "4x1"], "4x2")),
        "routines" => Some((&["4x1", "2x1"], "4x1")),
        _ => None,
    }
}

fn read_tray_widgets(val: &Value) -> Result<Value, &'static str> {
    let arr = val.as_array().ok_or(HOST_START_FAILED)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let Some((allowed_sizes, default_size)) = tray_widget_sizes(kind) else {
            continue;
        };
        if !seen.insert(kind) {
            continue;
        }
        let size = match obj.get("size").and_then(Value::as_str) {
            Some(s) if allowed_sizes.contains(&s) => s,
            _ => default_size,
        };
        out.push(json!({ "kind": kind, "size": size }));
    }
    Ok(Value::Array(out))
}

fn read_model_line(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mut order = Vec::new();
    if let Some(arr) = obj.get("order").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && MODEL_LINE_PARTS.contains(&s)
                && !order.iter().any(|existing: &String| existing == s)
            {
                order.push(s.to_owned());
            }
        }
    }
    for &part in MODEL_LINE_PARTS {
        if !order.iter().any(|existing| existing == part) {
            order.push(part.to_owned());
        }
    }
    let mut hidden = Vec::new();
    if let Some(arr) = obj.get("hidden").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && MODEL_LINE_PARTS.contains(&s)
                && s != "model"
                && !hidden.iter().any(|existing: &String| existing == s)
            {
                hidden.push(s.to_owned());
            }
        }
    }
    let source = match obj.get("source").and_then(Value::as_str) {
        Some("full") => "full",
        _ => "nearest",
    };
    Ok(json!({
        "order": order,
        "hidden": hidden,
        "source": source,
    }))
}

fn check_theme_mix(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mut out = Map::new();
    for (part, choice) in obj {
        if matches!(part.as_str(), "appIcon" | "trayIcon") {
            let b = choice.as_bool().ok_or(HOST_START_FAILED)?;
            out.insert(part.clone(), Value::Bool(b));
            continue;
        }
        if !matches!(
            part.as_str(),
            "backgrounds" | "fileIcons" | "sounds" | "code"
        ) {
            return Err(HOST_START_FAILED);
        }
        let s = choice.as_str().ok_or(HOST_START_FAILED)?;
        if s == "theme" || s == "builtin" || is_theme_id(s) {
            out.insert(part.clone(), Value::String(s.to_owned()));
        } else {
            return Err(HOST_START_FAILED);
        }
    }
    Ok(Value::Object(out))
}

fn check_theme_components(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mut out = Map::new();
    for (part, choice) in obj {
        let s = choice.as_str().ok_or(HOST_START_FAILED)?;
        if !is_theme_id(s) {
            return Err(HOST_START_FAILED);
        }
        out.insert(part.clone(), Value::String(s.to_owned()));
    }
    Ok(Value::Object(out))
}

fn check_user_fonts(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mut out = Map::new();
    for (role, family) in obj {
        if !USER_FONT_KEYS.contains(&role.as_str()) {
            return Err(HOST_START_FAILED);
        }
        let s = family.as_str().ok_or(HOST_START_FAILED)?;
        if !is_font_family_name(s) {
            return Err(HOST_START_FAILED);
        }
        out.insert(role.clone(), Value::String(s.to_owned()));
    }
    Ok(Value::Object(out))
}

fn apply_appearance(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("appearance")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;

    for (key, val) in raw {
        let next = match key.as_str() {
            "theme" => check_str_one_of(val, &["system", "light", "dark"])?,
            "colorTheme" => {
                let s = val.as_str().ok_or(HOST_START_FAILED)?;
                if !is_theme_id(s) {
                    return Err(HOST_START_FAILED);
                }
                Value::String(s.to_owned())
            }
            "themeMix" => check_theme_mix(val)?,
            "themeComponents" => check_theme_components(val)?,
            "trustInKettuLook"
            | "macSyncAppBundleIcon"
            | "alwaysOnTop"
            | "codeLigatures"
            | "codeBlockWrap"
            | "codeBlockExpand"
            | "sidebarHover"
            | "sidebarAutoFollow"
            | "closeSidePanelWithLastTab"
            | "sidebarActivityTime"
            | "backgroundMotion"
            | "effortGlow"
            | "effortTranslated"
            | "newSessionGlow"
            | "powerSaving" => check_bool(val)?,
            "trayWidgets" => read_tray_widgets(val)?,
            "appIcon" => normalize_app_icon(val)?,
            "trayIconStyle" => {
                if val.is_null() {
                    Value::Null
                } else {
                    check_str_one_of(val, TRAY_ICON_STYLES)?
                }
            }
            "trayIconColor" => normalize_tray_icon_color(val)?,
            "uiSize" => {
                let n = json_i64(val).ok_or(HOST_START_FAILED)?;
                if !(12..=16).contains(&n) {
                    return Err(HOST_START_FAILED);
                }
                Value::from(n)
            }
            "textSize" => normalize_text_size(val)?,
            "codeSize" => migrate_code_size(val)?,
            "conversationWidth" => check_str_one_of(val, &["standard", "wide"])?,
            "zoom" => normalize_zoom(val)?,
            "sidebarArrangement" => check_str_one_of(val, &["byHost", "flat"])?,
            "sidebarStyle" => {
                let s = val.as_str().ok_or(HOST_START_FAILED)?;
                Value::String(
                    if s == "activity" {
                        "activity"
                    } else {
                        "classic"
                    }
                    .into(),
                )
            }
            "projectSort" => check_str_one_of(val, &["manual", "activity"])?,
            "thisComputerName" => check_str_one_of(val, &["thisComputer", "systemName"])?,
            "sidebarOrder" => Value::Array(
                read_sidebar_order(val)?
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
            "sidebarHidden" => Value::Array(
                read_sidebar_pages(val)?
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
            "toolbarLeft" | "toolbarRight" | "toolbarHidden" => continue,
            "fonts" => check_user_fonts(val)?,
            "effortStyle" => check_str_one_of(val, EFFORT_STYLES)?,
            "modelLine" => read_model_line(val)?,
            "reduceMotion" => check_str_one_of(val, &["system", "always"])?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }

    if raw.contains_key("toolbarLeft")
        || raw.contains_key("toolbarRight")
        || raw.contains_key("toolbarHidden")
    {
        let (left, right, hidden) = normalize_toolbar_settings(
            raw.get("toolbarLeft"),
            raw.get("toolbarRight"),
            raw.get("toolbarHidden"),
        )?;
        target.insert(
            "toolbarLeft".into(),
            Value::Array(left.into_iter().map(Value::String).collect()),
        );
        target.insert(
            "toolbarRight".into(),
            Value::Array(right.into_iter().map(Value::String).collect()),
        );
        target.insert(
            "toolbarHidden".into(),
            Value::Array(hidden.into_iter().map(Value::String).collect()),
        );
        changed = true;
    }

    // Ensure normalized trayIconColor always stays valid uppercase hex.
    if let Some(color) = target.get("trayIconColor") {
        let normalized = normalize_tray_icon_color(color)
            .unwrap_or_else(|_| Value::String(DEFAULT_TRAY_ICON_COLOR.into()));
        target.insert("trayIconColor".into(), normalized);
    }

    Ok(changed)
}

fn check_always_open_in(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    if obj.len() > MAX_LINK_SITES {
        return Err(HOST_START_FAILED);
    }
    let mut out = Map::new();
    for (site, dest) in obj {
        if !is_link_site(site) {
            return Err(HOST_START_FAILED);
        }
        let d = check_str_one_of(dest, &["browser", "session"])?;
        out.insert(site.clone(), d);
    }
    Ok(Value::Object(out))
}

fn apply_thread(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("thread")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "restorePromptOnCancel"
            | "restoreAttachmentsOnCancel"
            | "guidedQuestions"
            | "autoCollapseAfterTurn"
            | "outlineSummaries"
            | "promptCacheExpiryNotice"
            | "promptCacheDropNotice"
            | "autoHideFloatingBoard"
            | "confirmLinks"
            | "autoTranslateThoughts"
            | "webLinkPreviews" => check_bool(val)?,
            "autoExpandTools" => check_str_one_of(val, &["none", "failed", "all"])?,
            "autoExpandDepth" => check_str_one_of(val, &["groups", "details", "full"])?,
            "openLinksIn" => check_str_one_of(val, &["browser", "session", "ask"])?,
            "alwaysOpenIn" => check_always_open_in(val)?,
            "thoughtExpand" => check_str_one_of(val, &["collapsed", "expanded"])?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn check_notification_sounds(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mut merged = Map::new();
    for &(scenario, default_preset) in NOTIFICATION_SOUND_SCENARIOS {
        merged.insert(scenario.into(), Value::String(default_preset.into()));
    }
    for (scenario, preset_val) in obj {
        if !NOTIFICATION_SOUND_SCENARIOS
            .iter()
            .any(|(s, _)| *s == scenario.as_str())
        {
            return Err(HOST_START_FAILED);
        }
        let preset = check_str_one_of(preset_val, NOTIFICATION_SOUND_PRESETS)?;
        merged.insert(scenario.clone(), preset);
    }
    Ok(Value::Object(merged))
}

fn apply_notifications(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("notifications")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "permission" | "turnEnded" | "error" | "routines" | "subSessions" | "botWork"
            | "island" | "updates" | "planLimits" | "sound" | "badge" => check_bool(val)?,
            "islandStyle" => check_str_one_of(val, &["auto", "notch", "pill"])?,
            "soundTiming" => check_str_one_of(val, &["background", "always"])?,
            "toastDuration" => check_str_one_of(val, &["6s", "15s", "30s", "manual"])?,
            "sounds" => check_notification_sounds(val)?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

#[derive(Clone, Debug)]
struct ParsedShortcut {
    mod_key: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    key: String,
}

fn is_function_key(s: &str) -> bool {
    matches!(
        s,
        "F1" | "F2" | "F3" | "F4" | "F5" | "F6" | "F7" | "F8" | "F9" | "F10" | "F11" | "F12"
    )
}

fn canonical_key_token(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    if raw.chars().count() == 1 {
        let ch = raw.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase().to_string());
        }
        if ch.is_ascii_digit() {
            return Some(ch.to_string());
        }
        if matches!(
            ch,
            ',' | '.' | '/' | ';' | '\'' | '[' | ']' | '\\' | '`' | '-' | '='
        ) {
            return Some(ch.to_string());
        }
        if ch == ' ' {
            return Some("Space".into());
        }
        return match ch {
            '\u{2191}' => Some("Up".into()),
            '\u{2193}' => Some("Down".into()),
            '\u{2190}' => Some("Left".into()),
            '\u{2192}' => Some("Right".into()),
            _ => None,
        };
    }
    let upper = raw.to_ascii_uppercase();
    if is_function_key(&upper) {
        return Some(upper);
    }
    match raw.to_ascii_lowercase().as_str() {
        "space" => Some("Space".into()),
        "tab" => Some("Tab".into()),
        "enter" | "return" => Some("Enter".into()),
        "backspace" => Some("Backspace".into()),
        "delete" | "del" => Some("Delete".into()),
        "up" | "arrowup" => Some("Up".into()),
        "down" | "arrowdown" => Some("Down".into()),
        "left" | "arrowleft" => Some("Left".into()),
        "right" | "arrowright" => Some("Right".into()),
        "home" => Some("Home".into()),
        "end" => Some("End".into()),
        "pageup" => Some("PageUp".into()),
        "pagedown" => Some("PageDown".into()),
        _ => None,
    }
}

fn serialize_shortcut(parsed: &ParsedShortcut) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if parsed.mod_key {
        parts.push("Mod");
    }
    if parsed.ctrl {
        parts.push("Ctrl");
    }
    if parsed.alt {
        parts.push("Alt");
    }
    if parsed.shift {
        parts.push("Shift");
    }
    parts.push(&parsed.key);
    parts.join("+")
}

fn parse_shortcut(raw: &str) -> Option<ParsedShortcut> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > MAX_SHORTCUT_LENGTH {
        return None;
    }
    // Split on '+' followed by at least one char (matches JS `/\+(?=.)/`).
    let mut parts = Vec::new();
    let mut start = 0usize;
    for (idx, ch) in trimmed.char_indices() {
        if ch == '+' && idx + 1 < trimmed.len() {
            parts.push(&trimmed[start..idx]);
            start = idx + 1;
        }
    }
    parts.push(&trimmed[start..]);
    let key_token = parts.pop()?;
    let key = canonical_key_token(key_token)?;

    let mut mod_key = false;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    for part in parts {
        match part.trim().to_ascii_lowercase().as_str() {
            "mod" | "cmd" | "command" | "cmdorctrl" => {
                if mod_key {
                    return None;
                }
                mod_key = true;
            }
            "ctrl" | "control" => {
                if ctrl {
                    return None;
                }
                ctrl = true;
            }
            "alt" | "option" | "opt" => {
                if alt {
                    return None;
                }
                alt = true;
            }
            "shift" => {
                if shift {
                    return None;
                }
                shift = true;
            }
            _ => return None,
        }
    }
    Some(ParsedShortcut {
        mod_key,
        ctrl,
        alt,
        shift,
        key,
    })
}

fn validate_custom_shortcut(raw: &str, is_macos: bool) -> Option<(String, ParsedShortcut)> {
    let parsed = parse_shortcut(raw)?;
    let has_non_shift = parsed.mod_key || parsed.ctrl || parsed.alt;
    if !has_non_shift && !is_function_key(&parsed.key) {
        return None;
    }
    let normalized = serialize_shortcut(&parsed);
    if UNIVERSAL_RESERVED_SHORTCUTS.contains(&normalized.as_str()) {
        return None;
    }
    if is_macos && MAC_RESERVED_SHORTCUTS.contains(&normalized.as_str()) {
        return None;
    }
    Some((normalized, parsed))
}

fn validate_global_shortcut(raw: &str, is_macos: bool) -> Option<(String, ParsedShortcut)> {
    let parsed = parse_shortcut(raw)?;
    if !(parsed.mod_key || parsed.ctrl || parsed.alt) {
        return None;
    }
    let normalized = serialize_shortcut(&parsed);
    if UNIVERSAL_RESERVED_SHORTCUTS.contains(&normalized.as_str()) {
        return None;
    }
    if is_macos && MAC_RESERVED_SHORTCUTS.contains(&normalized.as_str()) {
        return None;
    }
    Some((normalized, parsed))
}

fn check_desktop_global_shortcut(val: &Value) -> Result<Value, &'static str> {
    let s = val.as_str().ok_or(HOST_START_FAILED)?;
    if s.is_empty() {
        return Ok(Value::String(String::new()));
    }
    let is_macos = cfg!(target_os = "macos");
    let (normalized, parsed) = validate_global_shortcut(s, is_macos).ok_or(HOST_START_FAILED)?;
    if !is_macos && parsed.ctrl {
        if parsed.mod_key {
            return Err(HOST_START_FAILED);
        }
        let physical = normalized.replacen("Ctrl+", "Mod+", 1);
        validate_global_shortcut(&physical, false).ok_or(HOST_START_FAILED)?;
    }
    Ok(Value::String(normalized))
}

fn check_stop_session_shortcut(val: &Value) -> Result<Value, &'static str> {
    let s = val.as_str().ok_or(HOST_START_FAILED)?;
    if matches!(s, "esc" | "double-esc" | "off") {
        return Ok(Value::String(s.to_owned()));
    }
    let (normalized, _) = validate_custom_shortcut(s, false).ok_or(HOST_START_FAILED)?;
    Ok(Value::String(normalized))
}

fn check_shortcut_overrides(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(HOST_START_FAILED)?;
    let mut out = Map::new();
    for (id, binding_val) in obj {
        let Some((_, default_keys)) = CUSTOMIZABLE_SHORTCUTS
            .iter()
            .find(|(known, _)| *known == id.as_str())
        else {
            return Err(HOST_START_FAILED);
        };
        let s = binding_val.as_str().ok_or(HOST_START_FAILED)?;
        let (normalized, _) = validate_custom_shortcut(s, false).ok_or(HOST_START_FAILED)?;
        if normalized != *default_keys {
            out.insert(id.clone(), Value::String(normalized));
        }
    }
    Ok(Value::Object(out))
}

fn apply_shortcuts(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("shortcuts")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "overrides" => check_shortcut_overrides(val)?,
            "stopSession" => check_stop_session_shortcut(val)?,
            "toggleWindow" | "captureArea" => check_desktop_global_shortcut(val)?,
            "captureAreaGlobal" => check_bool(val)?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn apply_git(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("git")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "backgroundFetch" => check_bool(val)?,
            "newSessionWorkspace" => check_str_one_of(val, &["local", "worktree", "remember"])?,
            "autoFixMaxFailures" => {
                let n = json_i64(val).ok_or(HOST_START_FAILED)?;
                if !(1..=20).contains(&n) {
                    return Err(HOST_START_FAILED);
                }
                Value::from(n)
            }
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn apply_terminal(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("terminal")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        match key.as_str() {
            "fontSize" => {
                let n = json_i64(val).ok_or(HOST_START_FAILED)?;
                if !(9..=24).contains(&n) {
                    return Err(HOST_START_FAILED);
                }
                target.insert(key.clone(), Value::from(n));
                changed = true;
            }
            "ctrlCopyPaste" => {
                target.insert(key.clone(), check_bool(val)?);
                changed = true;
            }
            "fontFamily" => {
                if val.is_null() {
                    continue;
                }
                let s = val.as_str().ok_or(HOST_START_FAILED)?;
                if !is_font_family_name(s) {
                    return Err(HOST_START_FAILED);
                }
                target.insert(key.clone(), Value::String(s.to_owned()));
                changed = true;
            }
            _ => continue,
        }
    }
    Ok(changed)
}

fn apply_updates(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("updates")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "checkAgents" | "autoUpdateSafeExtensions" => check_bool(val)?,
            "automatic" => check_str_one_of(val, &["download", "restart", "notify", "off"])?,
            "channel" => check_str_one_of(val, &["stable", "beta"])?,
            "source" => check_str_one_of(val, &["auto", "github"])?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn read_usage_indicators(val: &Value) -> Result<Value, &'static str> {
    let arr = val.as_array().ok_or(HOST_START_FAILED)?;
    let mut kept = HashSet::new();
    for item in arr {
        if let Some(s) = item.as_str()
            && USAGE_INDICATORS.contains(&s)
        {
            kept.insert(s);
        }
    }
    let out = USAGE_INDICATORS
        .iter()
        .filter(|&&ind| kept.contains(ind))
        .map(|&ind| Value::String(ind.to_owned()))
        .collect();
    Ok(Value::Array(out))
}

fn apply_usage(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("usage")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "fromComputer" => check_bool(val)?,
            "sidebar" => check_str_one_of(val, &["today", "cost", "limit", "off"])?,
            "limits" => check_str_one_of(val, &["used", "left"])?,
            "tokenUnit" => check_str_one_of(val, &["locale", "kmb"])?,
            "turnDisplay" => check_str_one_of(val, &["cost", "tokens", "both"])?,
            "indicators" => read_usage_indicators(val)?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn apply_cloud(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("cloud")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        if !matches!(key.as_str(), "enabled" | "marketplaceCatalog") {
            continue;
        }
        target.insert(key.clone(), check_bool(val)?);
        changed = true;
    }
    Ok(changed)
}

fn apply_cli(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("cli")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let Some(agents_val) = raw.get("agents") else {
        return Ok(false);
    };
    let enabled = agents_val
        .as_object()
        .and_then(|a| a.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    target.insert("agents".into(), json!({ "enabled": enabled }));
    Ok(true)
}

fn apply_remote_desktop(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("remoteDesktop")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "defaultQuality" => check_str_one_of(val, &["auto", "smooth", "crisp", "native"])?,
            "autoLockOnDisconnect" | "smartModifierMap" | "shareClipboard" => check_bool(val)?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

fn apply_onboarding(
    projected: &mut Map<String, Value>,
    raw: &Map<String, Value>,
) -> Result<bool, &'static str> {
    let target = projected
        .get_mut("onboarding")
        .and_then(Value::as_object_mut)
        .ok_or(HOST_START_FAILED)?;
    let mut changed = false;
    for (key, val) in raw {
        let next = match key.as_str() {
            "done" => check_bool(val)?,
            "step" => check_str_one_of(val, &["welcome", "choose", "sign-in", "agents"])?,
            _ => continue,
        };
        target.insert(key.clone(), next);
        changed = true;
    }
    Ok(changed)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SplitDirection {
    Row,
    Column,
}

impl SplitDirection {
    fn as_str(self) -> &'static str {
        match self {
            Self::Row => "row",
            Self::Column => "column",
        }
    }
}

enum RawSplitNode {
    Pane {
        session: String,
        share: f64,
    },
    Split {
        direction: SplitDirection,
        share: f64,
        children: Vec<RawSplitNode>,
    },
}

enum NormalizedSplitNode {
    Pane {
        session: String,
        units: u16,
    },
    Split {
        direction: SplitDirection,
        units: u16,
        children: Vec<NormalizedSplitNode>,
    },
}

impl NormalizedSplitNode {
    fn with_units(self, units: u16) -> Self {
        match self {
            Self::Pane { session, .. } => Self::Pane { session, units },
            Self::Split {
                direction,
                children,
                ..
            } => Self::Split {
                direction,
                units,
                children,
            },
        }
    }

    fn share_value(units: u16) -> Value {
        if u32::from(units) == SPLIT_SHARE_UNITS {
            Value::from(1)
        } else {
            Value::from(f64::from(units) / f64::from(SPLIT_SHARE_UNITS))
        }
    }

    fn to_wire_value(&self) -> Value {
        match self {
            Self::Pane { session, units } => json!({
                "kind": "pane",
                "session": session,
                "share": Self::share_value(*units),
            }),
            Self::Split {
                direction,
                units,
                children,
            } => json!({
                "kind": "split",
                "direction": direction.as_str(),
                "share": Self::share_value(*units),
                "children": children.iter().map(Self::to_wire_value).collect::<Vec<_>>(),
            }),
        }
    }
}

fn exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> bool {
    obj.len() == expected.len() && expected.iter().all(|k| obj.contains_key(*k))
}

fn is_valid_session_key(key: &str) -> bool {
    if key.is_empty() || utf16_len(key) > MAX_LAST_SESSION_CHARS || has_control_char(key) {
        return false;
    }
    let bytes = key.as_bytes();
    if bytes.starts_with(b"/") || bytes.starts_with(b"\\\\") {
        return false;
    }
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return false;
    }
    true
}

fn parse_raw_split_node(
    raw: &Value,
    depth: usize,
    seen: &mut BTreeMap<String, ()>,
) -> Option<RawSplitNode> {
    if depth > MAX_SPLIT_DEPTH {
        return None;
    }
    let obj = raw.as_object()?;
    let share = obj.get("share")?.as_f64()?;
    if !share.is_finite() || share <= 0.0 || share > 1.0 {
        return None;
    }
    match obj.get("kind")?.as_str()? {
        "pane" => {
            if !exact_keys(obj, &["kind", "session", "share"]) {
                return None;
            }
            let session = obj.get("session")?.as_str()?;
            if !is_valid_session_key(session)
                || seen.len() >= MAX_SPLIT_PANES
                || seen.contains_key(session)
            {
                return None;
            }
            seen.insert(session.to_owned(), ());
            Some(RawSplitNode::Pane {
                session: session.to_owned(),
                share,
            })
        }
        "split" => {
            if !exact_keys(obj, &["kind", "direction", "share", "children"]) {
                return None;
            }
            let direction = match obj.get("direction")?.as_str()? {
                "row" => SplitDirection::Row,
                "column" => SplitDirection::Column,
                _ => return None,
            };
            let raw_children = obj.get("children")?.as_array()?;
            if raw_children.len() < 2 || raw_children.len() > MAX_SPLIT_PANES {
                return None;
            }
            let mut children = Vec::with_capacity(raw_children.len());
            for child in raw_children {
                children.push(parse_raw_split_node(child, depth + 1, seen)?);
            }
            Some(RawSplitNode::Split {
                direction,
                share,
                children,
            })
        }
        _ => None,
    }
}

fn quantize_split_children(
    items: Vec<(NormalizedSplitNode, f64)>,
) -> Option<Vec<NormalizedSplitNode>> {
    if items.len() < 2 || items.len() > MAX_SPLIT_PANES {
        return None;
    }
    let total: f64 = items.iter().map(|(_, s)| *s).sum();
    if !total.is_finite() || total <= 0.0 {
        return None;
    }
    let count = items.len();
    let mut used = 0u32;
    let mut out = Vec::with_capacity(count);
    for (idx, (node, share)) in items.into_iter().enumerate() {
        let units = if idx + 1 == count {
            SPLIT_SHARE_UNITS.checked_sub(used)?
        } else {
            let scaled = ((share / total) * f64::from(SPLIT_SHARE_UNITS)).round();
            if !scaled.is_finite() || scaled <= 0.0 || scaled >= f64::from(SPLIT_SHARE_UNITS) {
                return None;
            }
            scaled as u32
        };
        if units == 0 || units >= SPLIT_SHARE_UNITS {
            return None;
        }
        used = used.checked_add(units)?;
        out.push(node.with_units(u16::try_from(units).ok()?));
    }
    (used == SPLIT_SHARE_UNITS).then_some(out)
}

fn normalize_split_node(node: RawSplitNode) -> Option<(NormalizedSplitNode, f64)> {
    match node {
        RawSplitNode::Pane { session, share } => Some((
            NormalizedSplitNode::Pane {
                session,
                units: SPLIT_SHARE_UNITS as u16,
            },
            share,
        )),
        RawSplitNode::Split {
            direction,
            share,
            children,
        } => {
            let mut flat = Vec::new();
            for child in children {
                let (norm, child_share) = normalize_split_node(child)?;
                match norm {
                    NormalizedSplitNode::Split {
                        direction: child_dir,
                        children: grand,
                        ..
                    } if child_dir == direction => {
                        for g in grand {
                            let units = match &g {
                                NormalizedSplitNode::Pane { units, .. }
                                | NormalizedSplitNode::Split { units, .. } => *units,
                            };
                            let grand_share =
                                (f64::from(units) / f64::from(SPLIT_SHARE_UNITS)) * child_share;
                            flat.push((g, grand_share));
                        }
                    }
                    other => flat.push((other, child_share)),
                }
            }
            if flat.len() == 1 {
                let (only, _) = flat.pop()?;
                return Some((only, share));
            }
            let children = quantize_split_children(flat)?;
            Some((
                NormalizedSplitNode::Split {
                    direction,
                    units: SPLIT_SHARE_UNITS as u16,
                    children,
                },
                share,
            ))
        }
    }
}

fn parse_saved_split(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    if !exact_keys(obj, &["root", "focus"]) {
        return None;
    }
    let focus = obj.get("focus")?.as_str()?;
    if !is_valid_session_key(focus) {
        return None;
    }
    let mut seen = BTreeMap::new();
    let parsed_root = parse_raw_split_node(obj.get("root")?, 0, &mut seen)?;
    if seen.len() < 2 || seen.len() > MAX_SPLIT_PANES || !seen.contains_key(focus) {
        return None;
    }
    let (norm, _) = normalize_split_node(parsed_root)?;
    if !matches!(norm, NormalizedSplitNode::Split { .. }) {
        return None;
    }
    let root = norm.with_units(SPLIT_SHARE_UNITS as u16);
    Some(json!({
        "root": root.to_wire_value(),
        "focus": focus,
    }))
}

fn parse_saved_board_view(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let has_width = obj.contains_key("width");
    let valid_keys = if has_width {
        exact_keys(obj, &["placement", "newSession", "lastOpen", "width"])
    } else {
        exact_keys(obj, &["placement", "newSession", "lastOpen"])
    };
    if !valid_keys {
        return None;
    }
    let placement = obj.get("placement")?.as_str()?;
    if !matches!(placement, "floating" | "side") {
        return None;
    }
    let new_session = obj.get("newSession")?.as_str()?;
    if !matches!(new_session, "off" | "wide" | "last") {
        return None;
    }
    let last_open = obj.get("lastOpen")?.as_bool()?;
    let mut out = Map::new();
    out.insert("placement".into(), Value::String(placement.to_owned()));
    out.insert("newSession".into(), Value::String(new_session.to_owned()));
    out.insert("lastOpen".into(), Value::Bool(last_open));
    if let Some(width_val) = obj.get("width") {
        let width = json_i64(width_val)?;
        if !(260..=560).contains(&width) {
            return None;
        }
        out.insert("width".into(), Value::from(width));
    }
    Some(Value::Object(out))
}

fn parse_saved_terminal_dock(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    if !exact_keys(obj, &["placement", "height"]) {
        return None;
    }
    let placement = obj.get("placement")?.as_str()?;
    if !matches!(placement, "side" | "bottom") {
        return None;
    }
    let height = obj.get("height")?.as_f64()?;
    if !height.is_finite()
        || !(MIN_TERMINAL_DOCK_HEIGHT..=MAX_TERMINAL_DOCK_HEIGHT).contains(&height)
    {
        return None;
    }
    Some(json!({
        "placement": placement,
        "height": height.round() as u64,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempProfile(PathBuf);

    impl TempProfile {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "oinas-settings-test-{label}-{}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp profile dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, name: &str, content: &str) {
            fs::write(self.0.join(name), content).expect("write temp file");
        }
    }

    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fresh_locked_and_used_missing_profiles_never_write() {
        let dir = TempProfile::new("fresh");
        dir.write(GPUI_PROFILE_LOCK_FILE, "");
        dir.write(GPUI_PROFILE_LOCK_JOURNAL, "");

        let (raw, projected) = load_settings(dir.path(), false, None).expect("fresh locked");
        assert_eq!(raw, json!({}));
        assert!(!dir.path().join(SETTINGS_FILE_NAME).exists());
        assert_eq!(
            projected["onboarding"],
            json!({ "done": false, "step": "welcome" })
        );
        assert_eq!(
            projected["updates"]["autoUpdateSafeExtensions"],
            json!(true)
        );
        assert_eq!(projected["general"]["language"], json!("system"));
        assert_eq!(projected["general"]["sessionTitles"], json!(false));
        assert_eq!(projected["general"]["promptSuggestions"], json!(true));
        assert_eq!(projected["usage"]["fromComputer"], json!(false));
        assert_eq!(projected["revision"], json!(0));
        assert_eq!(projected["notificationBadge"], json!(0));
        assert_eq!(projected["piPermissionModes"], json!(false));
        assert!(projected.get("hostFilter").is_none());
        assert!(projected.get("agents").is_none());

        // Adding another folder marks the profile as used, so missing settings
        // must not opt extensions into automatic updates.
        fs::create_dir(dir.path().join("state")).expect("create state dir");
        let (raw2, projected2) = load_settings(dir.path(), true, Some(true)).expect("used missing");
        assert_eq!(raw2, json!({}));
        assert_eq!(
            projected2["updates"]["autoUpdateSafeExtensions"],
            json!(false)
        );
        assert_eq!(projected2["general"]["language"], json!("system"));
    }

    #[test]
    fn existing_profile_projects_allowlisted_fields_and_drops_secrets() {
        let dir = TempProfile::new("existing");
        let secret = "canary-secret-token-999";
        let disk = json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "hostFilter": "ws:team_1",
            "lastSession": "sess-1",
            "lastProject": "/work/demo",
            "lastSplit": {
                "root": {
                    "kind": "split",
                    "direction": "row",
                    "share": 1,
                    "children": [
                        { "kind": "pane", "session": "sess-1", "share": 0.2 },
                        { "kind": "pane", "session": "sess-2", "share": 0.6 }
                    ]
                },
                "focus": "sess-2"
            },
            "boardView": {
                "placement": "side",
                "newSession": "wide",
                "lastOpen": true,
                "width": 380
            },
            "terminalDock": {
                "placement": "bottom",
                "height": 260.4
            },
            "networkProxy": { "sealed": secret },
            "browserProxy": { "sealed": secret },
            "agentNetworks": { "codex": { "sealed": secret } },
            "marketServers": { "sealed": secret },
            "developerPaths": {
                "shellPath": null,
                "worktreeRoot": null
            },
            "desktopPreferences": {
                "agentPasswords": true,
                "computerUse": {
                    "enabled": true,
                    "stopShortcut": "Control+Alt+Shift+."
                }
            },
            "hosting": {
                "enabled": false,
                "name": "Dev Box"
            },
            "agentOverrides": {
                "pi": { "permissionModes": true },
                "antigravity": { "autoCompactThreshold": 70 }
            },
            "atLimit": {
                "codex": {
                    "mode": "swap",
                    "to": [{ "agent": "claude-code", "model": " sonnet ", "effort": " high " }]
                }
            },
            "general": {
                "language": "zh-CN",
                "promptSuggestions": false,
                "scratchRoot": "/secret/path",
                "retiredKey": "ignored"
            },
            "appearance": {
                "theme": "dark",
                "appIcon": "default",
                "trayIconColor": "#abc",
                "textSize": "large",
                "codeSize": -1,
                "zoom": 1.25,
                "sidebarPins": ["retired"]
            },
            "notifications": {
                "sounds": { "approval": "chime" }
            },
            "shortcuts": {
                "overrides": {
                    "searchSessions": "mod+shift+k",
                    "newSession": "Mod+N"
                },
                "stopSession": "double-esc"
            },
            "terminal": {
                "fontSize": 14,
                "fontFamily": null,
                "shellPath": "/bin/secret-sh"
            },
            "onboarding": {
                "done": false,
                "step": "agents"
            }
        });
        dir.write(SETTINGS_FILE_NAME, &format!("\u{feff}{disk}"));

        let (raw, projected) = load_settings(dir.path(), false, None).expect("load existing");
        assert_eq!(raw, disk);
        let serialized = projected.to_string();
        assert!(!serialized.contains(secret));
        assert!(!serialized.contains("scratchRoot"));
        assert!(!serialized.contains("shellPath"));
        assert!(!serialized.contains("sidebarPins"));
        assert!(!serialized.contains("retiredKey"));

        assert_eq!(projected["general"]["language"], json!("zh-CN"));
        assert_eq!(projected["general"]["promptSuggestions"], json!(false));
        assert_eq!(projected["appearance"]["theme"], json!("dark"));
        assert_eq!(projected["appearance"]["appIcon"], json!("kettu"));
        assert_eq!(projected["appearance"]["trayIconColor"], json!("#AABBCC"));
        assert_eq!(projected["appearance"]["textSize"], json!(16));
        assert_eq!(projected["appearance"]["codeSize"], json!(11));
        assert_eq!(projected["appearance"]["zoom"], json!(1.25));
        assert_eq!(
            projected["notifications"]["sounds"]["approval"],
            json!("chime")
        );
        assert_eq!(
            projected["notifications"]["sounds"]["error"],
            json!("basso")
        );
        assert_eq!(
            projected["shortcuts"]["overrides"],
            json!({ "searchSessions": "Mod+Shift+K" })
        );
        assert_eq!(projected["shortcuts"]["stopSession"], json!("double-esc"));
        assert!(projected["terminal"].get("fontFamily").is_none());
        assert_eq!(projected["terminal"]["fontSize"], json!(14));
        assert_eq!(projected["customHostName"], json!("Dev Box"));
        assert_eq!(projected["piPermissionModes"], json!(true));
        assert_eq!(
            projected["agents"],
            json!({ "antigravity": { "autoCompactThreshold": 70 } })
        );
        assert_eq!(
            projected["atLimit"],
            json!({
                "codex": {
                    "mode": "swap",
                    "to": [{ "agent": "claude-code", "model": "sonnet", "effort": "high" }]
                }
            })
        );
        assert_eq!(
            projected["computerStopShortcut"],
            json!("Control+Alt+Shift+.")
        );
        assert_eq!(projected["hostFilter"], json!("ws:team_1"));
        assert_eq!(projected["lastSession"], json!("sess-1"));
        assert_eq!(projected["lastProject"], json!("/work/demo"));
        assert_eq!(
            projected["lastSplit"]["root"]["children"][0]["share"],
            json!(0.25)
        );
        assert_eq!(
            projected["lastSplit"]["root"]["children"][1]["share"],
            json!(0.75)
        );
        assert_eq!(projected["boardView"]["width"], json!(380));
        assert_eq!(
            projected["terminalDock"],
            json!({ "placement": "bottom", "height": 260 })
        );
        assert_eq!(
            projected["onboarding"],
            json!({ "done": false, "step": "agents" })
        );
    }

    #[test]
    fn legacy_profile_without_onboarding_or_prompt_flag_migrates_safely() {
        let dir = TempProfile::new("legacy-flags");
        dir.write(
            SETTINGS_FILE_NAME,
            &json!({
                "version": 1,
                "detected": ["fake-agent", "codex", "claude-code"],
                "general": {
                    "promptSuggestions": false,
                    "restoreLastSession": false
                },
                "lastSession": "sess-1",
                "lastSplit": { "invalid": true },
                "boardView": { "placement": "invalid" },
                "terminalDock": { "placement": "left", "height": 240 }
            })
            .to_string(),
        );

        let (_, projected) = load_settings(dir.path(), false, None).expect("load legacy");
        assert_eq!(
            projected["onboarding"],
            json!({ "done": true, "step": "welcome" })
        );
        assert_eq!(projected["general"]["promptSuggestions"], json!(true));
        // HARNESS_IDS puts claude-code before codex.
        assert_eq!(projected["general"]["lastUsedAgent"], json!("claude-code"));
        assert_eq!(projected["lastSession"], Value::Null);
        assert_eq!(projected["lastSplit"], Value::Null);
        assert_eq!(projected["boardView"], Value::Null);
        assert_eq!(projected["terminalDock"], Value::Null);
    }

    #[test]
    fn toolbar_normalization_and_agy_auto_compact_threshold_match_live_settings() {
        let dir = TempProfile::new("toolbar-and-agy");
        dir.write(
            SETTINGS_FILE_NAME,
            &json!({
                "version": 1,
                "promptSuggestionsDefaultOn": true,
                "onboarding": { "done": true, "step": "welcome" },
                "agentOverrides": {
                    "antigravity": { "autoCompactThreshold": 85 }
                },
                "appearance": {
                    "toolbarLeft": ["pin", "search"],
                    "toolbarRight": ["search", "activity"]
                }
            })
            .to_string(),
        );
        let (_, projected) = load_settings(dir.path(), false, None).expect("toolbar & default agy");
        // Default threshold 85 is omitted from projected agents.
        assert!(projected.get("agents").is_none());
        assert_eq!(
            projected["appearance"]["toolbarLeft"],
            json!(["pin", "search"])
        );
        // Duplicate "search" is removed from right, and missing catalog items
        // are appended to right and hidden.
        assert_eq!(
            projected["appearance"]["toolbarRight"],
            json!([
                "activity",
                "new-session",
                "overview",
                "all-history",
                "terminal",
                "settings"
            ])
        );
        assert_eq!(
            projected["appearance"]["toolbarHidden"],
            json!([
                "new-session",
                "overview",
                "all-history",
                "terminal",
                "settings"
            ])
        );

        dir.write(
            SETTINGS_FILE_NAME,
            &json!({
                "version": 1,
                "onboarding": { "done": true, "step": "welcome" },
                "agentOverrides": {
                    "antigravity": { "autoCompactThreshold": false }
                }
            })
            .to_string(),
        );
        let (_, disabled) = load_settings(dir.path(), false, None).expect("disabled agy");
        assert_eq!(
            disabled["agents"],
            json!({ "antigravity": { "autoCompactThreshold": false } })
        );
    }

    #[test]
    fn invalid_settings_and_unsupported_versions_return_host_start_failed() {
        let cases = [
            "not json",
            "{}",
            r#"{"version":2}"#,
            r#"{"version":1,"promptSuggestionsDefaultOn":false}"#,
            r#"{"version":1,"general":{"language":"fr"}}"#,
            r#"{"version":1,"general":{"defaultAgent":"plugin"}}"#,
            r#"{"version":1,"general":{"defaultAgent":"plugin~p0123456789ab-bot"}}"#,
            r#"{"version":1,"atLimit":{"codex":{"mode":"swap","to":[{"agent":"codex"}]}}}"#,
            r#"{"version":1,"atLimit":{"plugin~p0123456789ab-bot":{"mode":"wait","to":[]}}}"#,
            r#"{"version":1,"managedSkills":{"skills":[{"id":"plugin:p0123456789ab:s","source":"plugin"}],"disabledBuiltinSkills":[]}}"#,
            r#"{"version":1,"manualMcp":[{"id":"plugin:p0123456789ab:m","source":"plugin"}]}"#,
            r#"{"version":1,"marketServers":[{"id":"plugin:p0123456789ab:m","source":"plugin"}]}"#,
            r#"{"version":1,"shortcuts":{"toggleWindow":"Mod+C"}}"#,
            r#"{"version":1,"hostFilter":"ws:"}"#,
            r#"{"version":1,"lastSession":""}"#,
        ];
        for (idx, body) in cases.iter().enumerate() {
            let dir = TempProfile::new(&format!("bad-{idx}"));
            dir.write(SETTINGS_FILE_NAME, body);
            assert_eq!(
                load_settings(dir.path(), false, None),
                Err(HOST_START_FAILED),
                "expected host_start_failed for case {idx}: {body}"
            );
        }
    }

    #[test]
    fn defaults_and_legacy_plugin_or_private_fields_strip_traces_without_losing_data() {
        let defaults = Value::Object(public_defaults_object());
        assert!(defaults["appearance"].get("pluginSlots").is_none());
        assert!(defaults["notifications"].get("plugins").is_none());
        assert!(defaults["notifications"].get("pluginKinds").is_none());
        assert!(defaults.get("pluginMarketplace").is_none());
        assert!(defaults.get("plugins").is_none());
        assert!(defaults.get("memory").is_none());
        assert_eq!(defaults["workflow"]["enabled"], json!(true));
        assert_eq!(defaults["cli"]["agents"]["enabled"], json!(false));
        assert_eq!(defaults["appearance"]["themeComponents"], json!({}));
        assert_eq!(defaults["cloud"]["marketplaceCatalog"], json!(false));
        assert_eq!(defaults["remoteDesktop"]["defaultQuality"], json!("auto"));

        let dir = TempProfile::new("legacy-plugin-and-private");
        let private_secret = "private-unknown-canary-777";
        let plugin_slot = "p0123456789ab/custom-slot";
        let disk = json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "onboarding": { "done": true, "step": "agents" },
            "pluginMarketplace": {
                "skills": [{ "id": "plugin:p0123456789ab:old", "name": "old", "source": "plugin" }],
                "mcp": [{ "id": "plugin:p0123456789ab:srv", "name": "srv", "source": "plugin" }]
            },
            "plugins": { "installed": ["p0123456789ab"], "secret": private_secret },
            "pluginData": { "p0123456789ab": { "token": private_secret } },
            "memory": {
                "providers": {
                    "defaultBackend": "plugin:p0123456789ab:mem",
                    "layerOverrides": { "global": "plugin:p0123456789ab:mem" }
                }
            },
            "memoryProviders": { "defaultBackend": "plugin:p0123456789ab:mem" },
            "memoryRouting": { "global": "plugin:p0123456789ab:mem" },
            "unknownPrivateHostBlob": { "secret": private_secret, "nested": [1, 2, 3] },
            "managedSkills": {
                "skills": [{ "id": "kettu:demo-skill", "name": "demo-skill", "source": "kettu" }],
                "disabledBuiltinSkills": ["kettu-browser"]
            },
            "manualMcp": [
                { "id": "manual:11111111-2222-4333-8444-555555555555", "name": "local-mcp", "source": "manual" }
            ],
            "marketServers": [
                { "id": "kettu:demo-mcp", "name": "demo-mcp", "source": "kettu" }
            ],
            "serverOrder": ["plugin:p0123456789ab:srv", "kettu:demo-mcp"],
            "desktopPreferences": {
                "builtin": {
                    "off": ["codex"],
                    "disabledGroups": ["browser"],
                    "disabledTools": ["open_url"],
                    "external": { "enabled": false }
                }
            },
            "appearance": {
                "theme": "dark",
                "themeComponents": { "sidebar.row": "kettu" },
                "pluginSlots": { "p0123456789ab/custom-slot": true },
                "sidebarOrder": ["overview", plugin_slot, "artifacts"],
                "sidebarHidden": [plugin_slot, "usage"],
                "toolbarLeft": ["pin", plugin_slot],
                "toolbarRight": ["search", "activity"],
                "toolbarHidden": [plugin_slot, "settings"],
                "trayWidgets": [
                    { "kind": plugin_slot, "size": "2x1" },
                    { "kind": "remote", "size": "2x1" }
                ]
            },
            "notifications": {
                "permission": false,
                "plugins": false,
                "pluginKinds": {
                    "p0123456789ab/deploy": { "sound": "chime", "when": "background" }
                }
            },
            "workflow": {
                "enabled": false,
                "maxWorkingSteps": 4,
                "defaultStepAgent": { "mode": "pinned", "agentId": "codex", "model": "gpt-5" },
                "customModels": { "codex": ["my-proxy-model"] },
                "customModelTiers": { "codex:my-proxy-model": "strong" }
            },
            "cli": {
                "agents": { "enabled": true }
            }
        });
        dir.write(SETTINGS_FILE_NAME, &disk.to_string());

        let (raw, projected) = load_settings(dir.path(), false, None).expect("load legacy file");
        // Raw keeps every existing user/legacy/private field untouched.
        assert_eq!(raw, disk);

        // Projected result contains zero traces of custom script plugins, memory backends, or private fields.
        let wire = projected.to_string();
        assert!(!wire.contains("pluginSlots"));
        assert!(!wire.contains("pluginKinds"));
        assert!(!wire.contains("pluginMarketplace"));
        assert!(!wire.contains("pluginData"));
        assert!(!wire.contains("p0123456789ab"));
        assert!(!wire.contains("memoryProviders"));
        assert!(!wire.contains("memoryRouting"));
        assert!(!wire.contains("unknownPrivateHostBlob"));
        assert!(!wire.contains(private_secret));
        assert!(projected["notifications"].get("plugins").is_none());
        assert!(projected.get("plugins").is_none());
        assert!(projected.get("memory").is_none());

        // Legacy plugin slot keys are stripped from projected sidebar/toolbar/tray lists.
        assert_eq!(
            projected["appearance"]["sidebarOrder"],
            json!([
                "overview",
                "artifacts",
                "routines",
                "marketplace",
                "usage",
                "remoteDesktop"
            ])
        );
        assert_eq!(projected["appearance"]["sidebarHidden"], json!(["usage"]));
        assert_eq!(projected["appearance"]["toolbarLeft"], json!(["pin"]));
        assert_eq!(
            projected["appearance"]["trayWidgets"],
            json!([{ "kind": "remote", "size": "2x1" }])
        );

        // Non-plugin settings remain intact.
        assert_eq!(
            projected["appearance"]["themeComponents"],
            json!({ "sidebar.row": "kettu" })
        );
        assert_eq!(projected["notifications"]["permission"], json!(false));
        assert_eq!(projected["workflow"]["enabled"], json!(false));
        assert_eq!(projected["workflow"]["maxWorkingSteps"], json!(4));
        assert_eq!(projected["cli"]["agents"]["enabled"], json!(true));
    }
}
