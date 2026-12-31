//! Strict validation, host side-effect gating, merging, and atomic persistence
//! for `settings` service `action: "patch"`.
//!
//! Mirrors `checked()`, `applyPreferencePatch()`, `patchLocked()`, and
//! `validateSettingsPatch()` / `mergeSettings()` from
//! `native/desktop/preview/live-settings.ts`,
//! `native/desktop/preview/live-settings-fields.ts`, and
//! `src/host-services/settings-schema.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::developer::assert_safe_scratch_root_on_disk;
use super::persist::{prepare_raw_for_write, write_settings_json};
use super::service::read_state_json;
use super::{
    AGY_AUTO_COMPACT_DEFAULT_PERCENT, CUSTOMIZABLE_SHORTCUTS, EFFORT_STYLES,
    MAX_AT_LIMIT_EFFORT_CHARS, MAX_AT_LIMIT_MODEL_CHARS, MAX_AT_LIMIT_STEPS,
    MAX_SESSION_TITLE_CONSTRAINTS_CHARS, MODEL_LINE_PARTS, NEEDS_HOST, NOTIFICATION_SOUND_PRESETS,
    NOTIFICATION_SOUND_SCENARIOS, SIDEBAR_PAGES, TOOLBAR_ITEMS, TRAY_ICON_STYLES, USAGE_INDICATORS,
    check_always_open_in, check_bool, check_desktop_global_shortcut, check_int_one_of,
    check_int_or_null_one_of, check_int_or_null_range, check_light_model,
    check_stop_session_shortcut, check_str_one_of, check_theme_components, check_theme_mix,
    check_thinking_translation_model, check_user_fonts, check_workflow_custom_model_tiers,
    check_workflow_custom_models, check_workflow_default_step_agent, has_ascii_control,
    has_control_or_line_sep, is_agent_id, is_font_family_name, is_sidebar_page, is_theme_id,
    is_toolbar_hideable_item, is_toolbar_item, json_i64, normalize_app_icon, normalize_text_size,
    normalize_tray_icon_color, normalize_zoom, tray_widget_sizes, utf16_len,
    validate_custom_shortcut,
};

const INVALID_REQUEST: &str = "invalid_request";
const UNEXPECTED_FIELD: &str = "unexpected_field";

const GENERAL_FIELDS: &[&str] = &[
    "language",
    "defaultAgent",
    "defaultAgentUnset",
    "lastUsedAgent",
    "sendKey",
    "runningSend",
    "restoreLastSession",
    "openAtLogin",
    "background",
    "minimizeOnClose",
    "trayIcon",
    "newSessionList",
    "confirmQuitWhileRunning",
    "sessionTitles",
    "promptSuggestions",
    "replyCards",
    "lightModel",
    "localizeUpstreamTitles",
    "sessionTitleConstraints",
    "thinkingTranslationModel",
    "continueAfterLimit",
    "autoSwitchAccountOnLimit",
    "autoArchiveFinishedSessions",
    "autoArchiveFinishedBotWork",
    "archiveInactiveDays",
    "archiveInactiveConfirmedDays",
    "scratchSessionSubdirs",
    "autoResumeAfterUpdate",
    "strictPermissions",
    "toolLoopAbortCap",
];

const IDLE_SESSIONS_FIELDS: &[&str] = &[
    "release",
    "outOfView",
    "inView",
    "limit",
    "compact",
    "compactMinPercent",
    "compactLeadMinutes",
    "compactShortCache",
];

const STARTED_SESSIONS_FIELDS: &[&str] = &["working", "reports", "unarchived"];

const BROWSER_FIELDS: &[&str] = &[
    "defaultEngine",
    "isolateTabs",
    "autoCloseTabs",
    "idleDetach",
    "autoTakeOverOnInteract",
];

const BOTS_FIELDS: &[&str] = &["maxConcurrent", "allowAgentHandoff"];

const WORKFLOW_FIELDS: &[&str] = &[
    "enabled",
    "maxWorkingSteps",
    "defaultStepAgent",
    "customModels",
    "customModelTiers",
];

const APPEARANCE_FIELDS: &[&str] = &[
    "theme",
    "colorTheme",
    "themeMix",
    "themeComponents",
    "trustInKettuLook",
    "macSyncAppBundleIcon",
    "trayWidgets",
    "appIcon",
    "trayIconStyle",
    "trayIconColor",
    "alwaysOnTop",
    "uiSize",
    "textSize",
    "codeLigatures",
    "codeSize",
    "conversationWidth",
    "codeBlockWrap",
    "codeBlockExpand",
    "zoom",
    "sidebarHover",
    "sidebarAutoFollow",
    "closeSidePanelWithLastTab",
    "sidebarArrangement",
    "sidebarStyle",
    "sidebarActivityTime",
    "projectSort",
    "thisComputerName",
    "backgroundMotion",
    "sidebarOrder",
    "sidebarHidden",
    "toolbarLeft",
    "toolbarRight",
    "toolbarHidden",
    "fonts",
    "effortGlow",
    "effortStyle",
    "effortTranslated",
    "modelLine",
    "newSessionGlow",
    "powerSaving",
    "reduceMotion",
];

const THREAD_FIELDS: &[&str] = &[
    "restorePromptOnCancel",
    "restoreAttachmentsOnCancel",
    "guidedQuestions",
    "autoExpandTools",
    "autoExpandDepth",
    "autoCollapseAfterTurn",
    "outlineSummaries",
    "promptCacheExpiryNotice",
    "promptCacheDropNotice",
    "autoHideFloatingBoard",
    "confirmLinks",
    "openLinksIn",
    "alwaysOpenIn",
    "thoughtExpand",
    "autoTranslateThoughts",
    "webLinkPreviews",
];

const NOTIFICATIONS_FIELDS: &[&str] = &[
    "permission",
    "turnEnded",
    "error",
    "routines",
    "subSessions",
    "botWork",
    "island",
    "islandStyle",
    "updates",
    "planLimits",
    "sound",
    "soundTiming",
    "toastDuration",
    "sounds",
    "badge",
];

const SHORTCUTS_FIELDS: &[&str] = &[
    "overrides",
    "stopSession",
    "toggleWindow",
    "captureArea",
    "captureAreaGlobal",
];

const GIT_FIELDS: &[&str] = &[
    "backgroundFetch",
    "newSessionWorkspace",
    "autoFixMaxFailures",
];

const TERMINAL_FIELDS: &[&str] = &["fontSize", "ctrlCopyPaste", "fontFamily"];

const UPDATES_FIELDS: &[&str] = &[
    "checkAgents",
    "autoUpdateSafeExtensions",
    "automatic",
    "channel",
    "source",
];

const USAGE_FIELDS: &[&str] = &[
    "fromComputer",
    "sidebar",
    "limits",
    "tokenUnit",
    "turnDisplay",
    "indicators",
];

const CLOUD_FIELDS: &[&str] = &["enabled", "marketplaceCatalog"];
const CLI_FIELDS: &[&str] = &["agents"];
const REMOTE_DESKTOP_FIELDS: &[&str] = &[
    "defaultQuality",
    "autoLockOnDisconnect",
    "smartModifierMap",
    "shareClipboard",
];
const ONBOARDING_FIELDS: &[&str] = &["done", "step"];

fn allowed_section_fields(section: &str) -> Option<&'static [&'static str]> {
    match section {
        "general" => Some(GENERAL_FIELDS),
        "idleSessions" => Some(IDLE_SESSIONS_FIELDS),
        "startedSessions" => Some(STARTED_SESSIONS_FIELDS),
        "browser" => Some(BROWSER_FIELDS),
        "bots" => Some(BOTS_FIELDS),
        "workflow" => Some(WORKFLOW_FIELDS),
        "appearance" => Some(APPEARANCE_FIELDS),
        "thread" => Some(THREAD_FIELDS),
        "notifications" => Some(NOTIFICATIONS_FIELDS),
        "shortcuts" => Some(SHORTCUTS_FIELDS),
        "git" => Some(GIT_FIELDS),
        "terminal" => Some(TERMINAL_FIELDS),
        "updates" => Some(UPDATES_FIELDS),
        "usage" => Some(USAGE_FIELDS),
        "cloud" => Some(CLOUD_FIELDS),
        "cli" => Some(CLI_FIELDS),
        "remoteDesktop" => Some(REMOTE_DESKTOP_FIELDS),
        "onboarding" => Some(ONBOARDING_FIELDS),
        _ => None,
    }
}

struct ValidatedPatch {
    sections: Map<String, Value>,
    at_limit: Option<Map<String, Value>>,
    agy_auto_compact: Option<AgyAutoCompactPatch>,
}

enum AgyAutoCompactPatch {
    Clear,
    Disabled,
    Percent(i64),
}

/// Validates `{ action: "patch", patch: { ... } }` and applies it atomically
/// when no host-side effect requires the Node host.
pub(super) fn handle_patch(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 || !data.contains_key("patch") {
        return Err(INVALID_REQUEST);
    }
    let raw_patch = data.get("patch").ok_or(INVALID_REQUEST)?;
    let validated = validate_patch(raw_patch)?;

    // Check host side-effect delegation BEFORE preparing or writing disk.
    check_patch_side_effects(profile, raw, snapshot, &validated)?;

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    apply_validated_patch(&mut next_raw, &mut next_snap, &validated);

    let next_revision = next_snap
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_snap.insert("revision".into(), Value::from(next_revision));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;

    let response = build_patch_response(&next_snap);
    let next_snap_val = Value::Object(next_snap);
    Ok((response, Some((next_raw_val, next_snap_val))))
}

/// Check the selected settings before sending any conditional sync writes.
pub(crate) fn check_sync_patch(patch: &Value) -> Result<(), &'static str> {
    validate_patch(patch).map(|_| ())
}

/// Pass 1 (allowlist -> `unexpected_field`) + Pass 2 (strict schema -> `invalid_request`),
/// mirroring `checked()` in `live-settings.ts`.
fn validate_patch(raw_patch: &Value) -> Result<ValidatedPatch, &'static str> {
    let patch_obj = raw_patch.as_object().ok_or(INVALID_REQUEST)?;
    if patch_obj.is_empty() {
        return Err(INVALID_REQUEST);
    }

    // Pass 1: enforce desktop allowlist before value checks so unknown keys
    // always report `unexpected_field` just like `checked()`.
    for (section, value) in patch_obj {
        if section == "atLimit" && value.is_object() {
            continue;
        }
        if section == "agents"
            && let Some(agents_obj) = value.as_object()
            && agents_obj.len() == 1
            && let Some(agy_obj) = agents_obj.get("antigravity").and_then(Value::as_object)
            && agy_obj.len() == 1
            && agy_obj.contains_key("autoCompactThreshold")
        {
            continue;
        }
        let Some(allowed) = allowed_section_fields(section) else {
            return Err(UNEXPECTED_FIELD);
        };
        let Some(sec_obj) = value.as_object() else {
            return Err(UNEXPECTED_FIELD);
        };
        for key in sec_obj.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(UNEXPECTED_FIELD);
            }
        }
    }

    // Pass 2: strict value validation & normalization.
    let mut sections = Map::new();
    let mut at_limit = None;
    let mut agy_auto_compact = None;

    for (section, value) in patch_obj {
        match section.as_str() {
            "atLimit" => {
                let obj = value.as_object().ok_or(INVALID_REQUEST)?;
                at_limit = Some(validate_at_limit_patch(obj)?);
            }
            "agents" => {
                let threshold = value
                    .get("antigravity")
                    .and_then(|a| a.get("autoCompactThreshold"))
                    .ok_or(INVALID_REQUEST)?;
                agy_auto_compact = Some(validate_agy_auto_compact(threshold)?);
            }
            _ => {
                let sec_obj = value.as_object().ok_or(INVALID_REQUEST)?;
                let clean = validate_section(section, sec_obj)?;
                sections.insert(section.clone(), Value::Object(clean));
            }
        }
    }

    Ok(ValidatedPatch {
        sections,
        at_limit,
        agy_auto_compact,
    })
}

fn map_invalid<T>(res: Result<T, &'static str>) -> Result<T, &'static str> {
    res.map_err(|_| INVALID_REQUEST)
}

fn validate_agy_auto_compact(val: &Value) -> Result<AgyAutoCompactPatch, &'static str> {
    if val.is_null() {
        return Ok(AgyAutoCompactPatch::Clear);
    }
    if val == &Value::Bool(false) {
        return Ok(AgyAutoCompactPatch::Disabled);
    }
    let Some(n) = json_i64(val) else {
        return Err(INVALID_REQUEST);
    };
    if !(10..=100).contains(&n) {
        return Err(INVALID_REQUEST);
    }
    if n == AGY_AUTO_COMPACT_DEFAULT_PERCENT {
        Ok(AgyAutoCompactPatch::Clear)
    } else {
        Ok(AgyAutoCompactPatch::Percent(n))
    }
}

fn validate_at_limit_patch(obj: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::new();
    for (id, rule_val) in obj {
        if !is_agent_id(id) {
            return Err(INVALID_REQUEST);
        }
        if rule_val.is_null() {
            out.insert(id.clone(), Value::Null);
            continue;
        }
        let rule = rule_val.as_object().ok_or(INVALID_REQUEST)?;
        if rule.len() != 2 || !rule.contains_key("mode") || !rule.contains_key("to") {
            return Err(INVALID_REQUEST);
        }
        let mode = rule
            .get("mode")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        if !matches!(mode, "wait" | "swap" | "stop") {
            return Err(INVALID_REQUEST);
        }
        let to_arr = rule
            .get("to")
            .and_then(Value::as_array)
            .ok_or(INVALID_REQUEST)?;
        if to_arr.len() > MAX_AT_LIMIT_STEPS {
            return Err(INVALID_REQUEST);
        }
        let mut seen = HashSet::with_capacity(to_arr.len());
        let mut steps = Vec::with_capacity(to_arr.len());
        for step_val in to_arr {
            let step = step_val.as_object().ok_or(INVALID_REQUEST)?;
            if step
                .keys()
                .any(|k| !matches!(k.as_str(), "agent" | "model" | "effort"))
            {
                return Err(INVALID_REQUEST);
            }
            let agent = step
                .get("agent")
                .and_then(Value::as_str)
                .ok_or(INVALID_REQUEST)?;
            if !is_agent_id(agent) || agent == id || !seen.insert(agent) {
                return Err(INVALID_REQUEST);
            }
            let mut clean = Map::new();
            clean.insert("agent".into(), Value::String(agent.to_owned()));
            if let Some(model_val) = step.get("model") {
                let s = model_val.as_str().ok_or(INVALID_REQUEST)?;
                let trimmed = s.trim();
                if trimmed.is_empty()
                    || utf16_len(trimmed) > MAX_AT_LIMIT_MODEL_CHARS
                    || has_ascii_control(trimmed)
                {
                    return Err(INVALID_REQUEST);
                }
                clean.insert("model".into(), Value::String(trimmed.to_owned()));
            }
            if let Some(effort_val) = step.get("effort") {
                let s = effort_val.as_str().ok_or(INVALID_REQUEST)?;
                let trimmed = s.trim();
                if trimmed.is_empty()
                    || utf16_len(trimmed) > MAX_AT_LIMIT_EFFORT_CHARS
                    || has_ascii_control(trimmed)
                {
                    return Err(INVALID_REQUEST);
                }
                clean.insert("effort".into(), Value::String(trimmed.to_owned()));
            }
            steps.push(Value::Object(clean));
        }
        out.insert(id.clone(), json!({ "mode": mode, "to": steps }));
    }
    Ok(out)
}

fn validate_section(
    section: &str,
    raw: &Map<String, Value>,
) -> Result<Map<String, Value>, &'static str> {
    match section {
        "general" => validate_general(raw),
        "idleSessions" => validate_idle_sessions(raw),
        "startedSessions" => validate_started_sessions(raw),
        "browser" => validate_browser(raw),
        "bots" => validate_bots(raw),
        "workflow" => validate_workflow(raw),
        "appearance" => validate_appearance(raw),
        "thread" => validate_thread(raw),
        "notifications" => validate_notifications(raw),
        "shortcuts" => validate_shortcuts(raw),
        "git" => validate_git(raw),
        "terminal" => validate_terminal(raw),
        "updates" => validate_updates(raw),
        "usage" => validate_usage(raw),
        "cloud" => validate_cloud(raw),
        "cli" => validate_cli(raw),
        "remoteDesktop" => validate_remote_desktop(raw),
        "onboarding" => validate_onboarding(raw),
        _ => Err(UNEXPECTED_FIELD),
    }
}

fn validate_general(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "language" => map_invalid(check_str_one_of(val, &["system", "en", "zh-CN"]))?,
            "defaultAgent" | "lastUsedAgent" => {
                if val.is_null() {
                    Value::Null
                } else {
                    let s = val.as_str().ok_or(INVALID_REQUEST)?;
                    if !is_agent_id(s) {
                        return Err(INVALID_REQUEST);
                    }
                    Value::String(s.to_owned())
                }
            }
            "defaultAgentUnset" => map_invalid(check_str_one_of(val, &["last", "ask"]))?,
            "sendKey" => map_invalid(check_str_one_of(val, &["enter", "mod-enter"]))?,
            "runningSend" => map_invalid(check_str_one_of(val, &["queue", "steer", "quickReply"]))?,
            "newSessionList" => {
                map_invalid(check_str_one_of(val, &["sessions", "artifacts", "off"]))?
            }
            "replyCards" => map_invalid(check_str_one_of(val, &["auto", "ask", "off"]))?,
            "lightModel" => map_invalid(check_light_model(val))?,
            "thinkingTranslationModel" => map_invalid(check_thinking_translation_model(val))?,
            "sessionTitleConstraints" => {
                let s = val.as_str().ok_or(INVALID_REQUEST)?;
                if utf16_len(s) > MAX_SESSION_TITLE_CONSTRAINTS_CHARS
                    || s != s.trim()
                    || has_control_or_line_sep(s)
                {
                    return Err(INVALID_REQUEST);
                }
                Value::String(s.to_owned())
            }
            "archiveInactiveDays" | "archiveInactiveConfirmedDays" => {
                map_invalid(check_int_or_null_one_of(val, &[7, 14, 30, 90]))?
            }
            "toolLoopAbortCap" => map_invalid(check_int_or_null_one_of(val, &[6, 8, 12, 20]))?,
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
            | "strictPermissions" => map_invalid(check_bool(val))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_idle_sessions(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "release" => map_invalid(check_str_one_of(val, &["auto", "custom", "never"]))?,
            "outOfView" => map_invalid(check_int_one_of(val, &[1, 5, 15, 30, 60]))?,
            "inView" => map_invalid(check_int_one_of(val, &[5, 15, 30, 60]))?,
            "limit" => map_invalid(check_int_or_null_one_of(val, &[1, 2, 3, 5]))?,
            "compact" | "compactShortCache" => map_invalid(check_bool(val))?,
            "compactMinPercent" => {
                map_invalid(check_int_one_of(val, &[30, 40, 50, 60, 70, 80, 90]))?
            }
            "compactLeadMinutes" => map_invalid(check_int_one_of(val, &[2, 5, 10, 15]))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_started_sessions(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        if !matches!(key.as_str(), "working" | "reports" | "unarchived") {
            return Err(UNEXPECTED_FIELD);
        }
        out.insert(
            key.clone(),
            map_invalid(check_int_or_null_range(val, 1, 100))?,
        );
    }
    Ok(out)
}

fn validate_browser(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "defaultEngine" => map_invalid(check_str_one_of(
                val,
                &["builtin", "autoconnect", "extension"],
            ))?,
            "idleDetach" => {
                map_invalid(check_str_one_of(val, &["immediate", "60s", "5m", "manual"]))?
            }
            "isolateTabs" | "autoCloseTabs" | "autoTakeOverOnInteract" => {
                map_invalid(check_bool(val))?
            }
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_bots(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "maxConcurrent" => map_invalid(check_int_or_null_range(val, 1, 50))?,
            "allowAgentHandoff" => map_invalid(check_bool(val))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_workflow(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "enabled" => map_invalid(check_bool(val))?,
            "maxWorkingSteps" => {
                let n = json_i64(val).ok_or(INVALID_REQUEST)?;
                if !(1..=12).contains(&n) {
                    return Err(INVALID_REQUEST);
                }
                Value::from(n)
            }
            "defaultStepAgent" => map_invalid(check_workflow_default_step_agent(val))?,
            "customModels" => map_invalid(check_workflow_custom_models(val))?,
            "customModelTiers" => map_invalid(check_workflow_custom_model_tiers(val))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn normalize_code_size_strict(val: &Value) -> Result<Value, &'static str> {
    if let Some(n) = json_i64(val)
        && (10..=20).contains(&n)
    {
        return Ok(Value::from(n));
    }
    match val.as_str() {
        Some("small") => Ok(Value::from(11)),
        Some("default") => Ok(Value::from(12)),
        Some("large") => Ok(Value::from(13)),
        _ => Err(INVALID_REQUEST),
    }
}

fn validate_tray_widgets_strict(val: &Value) -> Result<Value, &'static str> {
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    let mut seen = HashSet::with_capacity(arr.len());
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let obj = entry.as_object().ok_or(INVALID_REQUEST)?;
        if obj.len() != 2 {
            return Err(INVALID_REQUEST);
        }
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let size = obj
            .get("size")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let (allowed_sizes, _) = tray_widget_sizes(kind).ok_or(INVALID_REQUEST)?;
        if !allowed_sizes.contains(&size) || !seen.insert(kind) {
            return Err(INVALID_REQUEST);
        }
        out.push(json!({ "kind": kind, "size": size }));
    }
    Ok(Value::Array(out))
}

fn validate_sidebar_pages_strict(val: &Value) -> Result<Vec<String>, &'static str> {
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    let mut seen = HashSet::with_capacity(arr.len());
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(INVALID_REQUEST)?;
        if !is_sidebar_page(s) || !seen.insert(s) {
            return Err(INVALID_REQUEST);
        }
        out.push(s.to_owned());
    }
    Ok(out)
}

fn validate_sidebar_order_strict(val: &Value) -> Result<Value, &'static str> {
    let pages = validate_sidebar_pages_strict(val)?;
    for &required in SIDEBAR_PAGES {
        if !pages.iter().any(|p| p == required) {
            return Err(INVALID_REQUEST);
        }
    }
    Ok(Value::Array(pages.into_iter().map(Value::String).collect()))
}

fn validate_toolbar_items_strict(val: &Value) -> Result<Vec<String>, &'static str> {
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    let mut seen = HashSet::with_capacity(arr.len());
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(INVALID_REQUEST)?;
        if !is_toolbar_item(s) || !seen.insert(s) {
            return Err(INVALID_REQUEST);
        }
        out.push(s.to_owned());
    }
    Ok(out)
}

fn validate_toolbar_hidden_strict(val: &Value) -> Result<Value, &'static str> {
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    let mut seen = HashSet::with_capacity(arr.len());
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(INVALID_REQUEST)?;
        if !is_toolbar_hideable_item(s) || !seen.insert(s) {
            return Err(INVALID_REQUEST);
        }
        out.push(Value::String(s.to_owned()));
    }
    Ok(Value::Array(out))
}

fn validate_model_line_strict(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(INVALID_REQUEST)?;
    if obj.len() != 3
        || !obj.contains_key("order")
        || !obj.contains_key("hidden")
        || !obj.contains_key("source")
    {
        return Err(INVALID_REQUEST);
    }
    let order_arr = obj
        .get("order")
        .and_then(Value::as_array)
        .ok_or(INVALID_REQUEST)?;
    if order_arr.len() != MODEL_LINE_PARTS.len() {
        return Err(INVALID_REQUEST);
    }
    let mut seen_order = HashSet::with_capacity(MODEL_LINE_PARTS.len());
    let mut order = Vec::with_capacity(MODEL_LINE_PARTS.len());
    for item in order_arr {
        let s = item.as_str().ok_or(INVALID_REQUEST)?;
        if !MODEL_LINE_PARTS.contains(&s) || !seen_order.insert(s) {
            return Err(INVALID_REQUEST);
        }
        order.push(Value::String(s.to_owned()));
    }

    let hidden_arr = obj
        .get("hidden")
        .and_then(Value::as_array)
        .ok_or(INVALID_REQUEST)?;
    let mut seen_hidden = HashSet::with_capacity(hidden_arr.len());
    let mut hidden = Vec::with_capacity(hidden_arr.len());
    for item in hidden_arr {
        let s = item.as_str().ok_or(INVALID_REQUEST)?;
        if !MODEL_LINE_PARTS.contains(&s) || s == "model" || !seen_hidden.insert(s) {
            return Err(INVALID_REQUEST);
        }
        hidden.push(Value::String(s.to_owned()));
    }

    let source = obj
        .get("source")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !matches!(source, "nearest" | "full") {
        return Err(INVALID_REQUEST);
    }

    Ok(json!({
        "order": order,
        "hidden": hidden,
        "source": source,
    }))
}

fn validate_appearance(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    let has_left = raw.contains_key("toolbarLeft");
    let has_right = raw.contains_key("toolbarRight");
    if has_left != has_right {
        return Err(INVALID_REQUEST);
    }

    for (key, val) in raw {
        let next = match key.as_str() {
            "theme" => map_invalid(check_str_one_of(val, &["system", "light", "dark"]))?,
            "colorTheme" => {
                let s = val.as_str().ok_or(INVALID_REQUEST)?;
                if !is_theme_id(s) {
                    return Err(INVALID_REQUEST);
                }
                Value::String(s.to_owned())
            }
            "themeMix" => map_invalid(check_theme_mix(val))?,
            "themeComponents" => map_invalid(check_theme_components(val))?,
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
            | "powerSaving" => map_invalid(check_bool(val))?,
            "trayWidgets" => validate_tray_widgets_strict(val)?,
            "appIcon" => map_invalid(normalize_app_icon(val))?,
            "trayIconStyle" => {
                if val.is_null() {
                    Value::Null
                } else {
                    map_invalid(check_str_one_of(val, TRAY_ICON_STYLES))?
                }
            }
            "trayIconColor" => map_invalid(normalize_tray_icon_color(val))?,
            "uiSize" => {
                let n = json_i64(val).ok_or(INVALID_REQUEST)?;
                if !(12..=16).contains(&n) {
                    return Err(INVALID_REQUEST);
                }
                Value::from(n)
            }
            "textSize" => map_invalid(normalize_text_size(val))?,
            "codeSize" => normalize_code_size_strict(val)?,
            "conversationWidth" => map_invalid(check_str_one_of(val, &["standard", "wide"]))?,
            "zoom" => map_invalid(normalize_zoom(val))?,
            "sidebarArrangement" => map_invalid(check_str_one_of(val, &["byHost", "flat"]))?,
            "sidebarStyle" => map_invalid(check_str_one_of(val, &["classic", "activity"]))?,
            "projectSort" => map_invalid(check_str_one_of(val, &["manual", "activity"]))?,
            "thisComputerName" => {
                map_invalid(check_str_one_of(val, &["thisComputer", "systemName"]))?
            }
            "sidebarOrder" => validate_sidebar_order_strict(val)?,
            "sidebarHidden" => Value::Array(
                validate_sidebar_pages_strict(val)?
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
            "toolbarLeft" | "toolbarRight" => continue,
            "toolbarHidden" => validate_toolbar_hidden_strict(val)?,
            "fonts" => map_invalid(check_user_fonts(val))?,
            "effortStyle" => map_invalid(check_str_one_of(val, EFFORT_STYLES))?,
            "modelLine" => validate_model_line_strict(val)?,
            "reduceMotion" => map_invalid(check_str_one_of(val, &["system", "always"]))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }

    if has_left && has_right {
        let left = validate_toolbar_items_strict(raw.get("toolbarLeft").ok_or(INVALID_REQUEST)?)?;
        let right = validate_toolbar_items_strict(raw.get("toolbarRight").ok_or(INVALID_REQUEST)?)?;
        let mut combined: HashSet<&str> = HashSet::with_capacity(left.len() + right.len());
        for item in left.iter().chain(right.iter()) {
            if !combined.insert(item.as_str()) {
                return Err(INVALID_REQUEST);
            }
        }
        for &required in TOOLBAR_ITEMS {
            if !combined.contains(required) {
                return Err(INVALID_REQUEST);
            }
        }
        out.insert(
            "toolbarLeft".into(),
            Value::Array(left.into_iter().map(Value::String).collect()),
        );
        out.insert(
            "toolbarRight".into(),
            Value::Array(right.into_iter().map(Value::String).collect()),
        );
    }

    Ok(out)
}

fn validate_thread(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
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
            | "webLinkPreviews" => map_invalid(check_bool(val))?,
            "autoExpandTools" => map_invalid(check_str_one_of(val, &["none", "failed", "all"]))?,
            "autoExpandDepth" => {
                map_invalid(check_str_one_of(val, &["groups", "details", "full"]))?
            }
            "openLinksIn" => map_invalid(check_str_one_of(val, &["browser", "session", "ask"]))?,
            "alwaysOpenIn" => map_invalid(check_always_open_in(val))?,
            "thoughtExpand" => map_invalid(check_str_one_of(val, &["collapsed", "expanded"]))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_notification_sounds_patch(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(INVALID_REQUEST)?;
    let mut out = Map::with_capacity(obj.len());
    for (scenario, preset_val) in obj {
        if !NOTIFICATION_SOUND_SCENARIOS
            .iter()
            .any(|(s, _)| *s == scenario.as_str())
        {
            return Err(INVALID_REQUEST);
        }
        let preset = map_invalid(check_str_one_of(preset_val, NOTIFICATION_SOUND_PRESETS))?;
        out.insert(scenario.clone(), preset);
    }
    Ok(Value::Object(out))
}

fn validate_notifications(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "permission" | "turnEnded" | "error" | "routines" | "subSessions" | "botWork"
            | "island" | "updates" | "planLimits" | "sound" | "badge" => {
                map_invalid(check_bool(val))?
            }
            "islandStyle" => map_invalid(check_str_one_of(val, &["auto", "notch", "pill"]))?,
            "soundTiming" => map_invalid(check_str_one_of(val, &["background", "always"]))?,
            "toastDuration" => map_invalid(check_str_one_of(val, &["6s", "15s", "30s", "manual"]))?,
            "sounds" => validate_notification_sounds_patch(val)?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_shortcut_overrides_strict(val: &Value) -> Result<Value, &'static str> {
    let obj = val.as_object().ok_or(INVALID_REQUEST)?;
    let mut out = Map::new();
    for (id, binding_val) in obj {
        let Some((_, default_keys)) = CUSTOMIZABLE_SHORTCUTS
            .iter()
            .find(|(known, _)| *known == id.as_str())
        else {
            return Err(INVALID_REQUEST);
        };
        let s = binding_val.as_str().ok_or(INVALID_REQUEST)?;
        let (normalized, _) = validate_custom_shortcut(s, false).ok_or(INVALID_REQUEST)?;
        if normalized != *default_keys {
            out.insert(id.clone(), Value::String(normalized));
        }
    }
    Ok(Value::Object(out))
}

fn validate_shortcuts(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "overrides" => validate_shortcut_overrides_strict(val)?,
            "stopSession" => map_invalid(check_stop_session_shortcut(val))?,
            "toggleWindow" | "captureArea" => map_invalid(check_desktop_global_shortcut(val))?,
            "captureAreaGlobal" => map_invalid(check_bool(val))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_git(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "backgroundFetch" => map_invalid(check_bool(val))?,
            "newSessionWorkspace" => {
                map_invalid(check_str_one_of(val, &["local", "worktree", "remember"]))?
            }
            "autoFixMaxFailures" => {
                let n = json_i64(val).ok_or(INVALID_REQUEST)?;
                if !(1..=20).contains(&n) {
                    return Err(INVALID_REQUEST);
                }
                Value::from(n)
            }
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_terminal(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "fontSize" => {
                let n = json_i64(val).ok_or(INVALID_REQUEST)?;
                if !(9..=24).contains(&n) {
                    return Err(INVALID_REQUEST);
                }
                Value::from(n)
            }
            "ctrlCopyPaste" => map_invalid(check_bool(val))?,
            "fontFamily" => {
                if val.is_null() {
                    Value::Null
                } else {
                    let s = val.as_str().ok_or(INVALID_REQUEST)?;
                    if !is_font_family_name(s) {
                        return Err(INVALID_REQUEST);
                    }
                    Value::String(s.to_owned())
                }
            }
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_updates(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "checkAgents" | "autoUpdateSafeExtensions" => map_invalid(check_bool(val))?,
            "automatic" => map_invalid(check_str_one_of(
                val,
                &["download", "restart", "notify", "off"],
            ))?,
            "channel" => map_invalid(check_str_one_of(val, &["stable", "beta"]))?,
            "source" => map_invalid(check_str_one_of(val, &["auto", "github"]))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_usage_indicators_strict(val: &Value) -> Result<Value, &'static str> {
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    let mut seen = HashSet::with_capacity(arr.len());
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(INVALID_REQUEST)?;
        if !USAGE_INDICATORS.contains(&s) || !seen.insert(s) {
            return Err(INVALID_REQUEST);
        }
        out.push(Value::String(s.to_owned()));
    }
    Ok(Value::Array(out))
}

fn validate_usage(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "fromComputer" => map_invalid(check_bool(val))?,
            "sidebar" => map_invalid(check_str_one_of(val, &["today", "cost", "limit", "off"]))?,
            "limits" => map_invalid(check_str_one_of(val, &["used", "left"]))?,
            "tokenUnit" => map_invalid(check_str_one_of(val, &["locale", "kmb"]))?,
            "turnDisplay" => map_invalid(check_str_one_of(val, &["cost", "tokens", "both"]))?,
            "indicators" => validate_usage_indicators_strict(val)?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_cloud(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        if !matches!(key.as_str(), "enabled" | "marketplaceCatalog") {
            return Err(UNEXPECTED_FIELD);
        }
        out.insert(key.clone(), map_invalid(check_bool(val))?);
    }
    Ok(out)
}

fn validate_cli(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    // Matches checkCli(): `cli` must include `agents`, which must include `enabled`
    // and no unknown keys.
    let agents_val = raw.get("agents").ok_or(INVALID_REQUEST)?;
    let agents_obj = agents_val.as_object().ok_or(INVALID_REQUEST)?;
    if agents_obj.len() != 1 || !agents_obj.contains_key("enabled") {
        return Err(INVALID_REQUEST);
    }
    let enabled = agents_obj
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or(INVALID_REQUEST)?;
    let mut out = Map::new();
    out.insert("agents".into(), json!({ "enabled": enabled }));
    Ok(out)
}

fn validate_remote_desktop(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "defaultQuality" => map_invalid(check_str_one_of(
                val,
                &["auto", "smooth", "crisp", "native"],
            ))?,
            "autoLockOnDisconnect" | "smartModifierMap" | "shareClipboard" => {
                map_invalid(check_bool(val))?
            }
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn validate_onboarding(raw: &Map<String, Value>) -> Result<Map<String, Value>, &'static str> {
    let mut out = Map::with_capacity(raw.len());
    for (key, val) in raw {
        let next = match key.as_str() {
            "done" => map_invalid(check_bool(val))?,
            "step" => map_invalid(check_str_one_of(
                val,
                &["welcome", "choose", "sign-in", "agents"],
            ))?,
            _ => return Err(UNEXPECTED_FIELD),
        };
        out.insert(key.clone(), next);
    }
    Ok(out)
}

fn onboarding_selected(obj: Option<&Map<String, Value>>) -> bool {
    let Some(obj) = obj else {
        return true;
    };
    if obj.get("done").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    matches!(
        obj.get("step").and_then(Value::as_str),
        Some("sign-in" | "agents")
    )
}

fn path_present_or_unknown(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// Checks whether `state/sessions.json` has any active (non-archived, non-subagent)
/// session waiting on a quota limit reset (`lastTurn.continuesAt`), returning
/// `Err(NEEDS_HOST)` on corrupt/unreadable session state.
fn has_active_limit_continuation_session(profile: &Path) -> Result<bool, &'static str> {
    let Some(doc) = read_state_json(profile, "sessions.json")? else {
        return Ok(false);
    };
    let obj = doc.as_object().ok_or(NEEDS_HOST)?;
    if super::json_i64_opt(obj.get("version")) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;

    let mut parent_of: HashMap<&str, Option<&str>> = HashMap::with_capacity(sessions.len());
    let mut directly_archived: HashSet<&str> = HashSet::new();
    for item in sessions {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        parent_of.insert(id, rec.get("parentId").and_then(Value::as_str));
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
        if rec.get("origin").and_then(Value::as_str) == Some("subagent") {
            continue;
        }
        if rec
            .get("lastTurn")
            .and_then(Value::as_object)
            .is_some_and(|lt| lt.get("continuesAt").is_some_and(|v| !v.is_null()))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Delegates patches that trigger real host-side listeners, disk purges,
/// or background wake schedule changes, while validating local disk invariants
/// directly when safe.
fn check_patch_side_effects(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    validated: &ValidatedPatch,
) -> Result<(), &'static str> {
    if let Some(general) = validated.sections.get("general").and_then(Value::as_object) {
        // Changing restoreLastSession triggers DraftsService.purgeForDisable()
        // in the Node host when a persisted drafts file exists; if no drafts
        // file exists on disk, we can commit and clear lastSession/lastSplit
        // directly in Rust.
        if let Some(next_restore) = general.get("restoreLastSession").and_then(Value::as_bool) {
            let prev_restore = snapshot
                .pointer("/general/restoreLastSession")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if next_restore != prev_restore
                && (path_present_or_unknown(&profile.join("composer-drafts.json"))
                    || path_present_or_unknown(&profile.join("composer-drafts.json.tmp")))
            {
                return Err(NEEDS_HOST);
            }
        }

        // Disabling scratchSessionSubdirs while a custom scratchRoot is configured
        // must verify the folder against registered projects on disk.
        if general.get("scratchSessionSubdirs") == Some(&Value::Bool(false))
            && let Some(scratch_root) = raw
                .pointer("/desktopPreferences/scratchRoot")
                .and_then(Value::as_str)
        {
            assert_safe_scratch_root_on_disk(profile, scratch_root, true)?;
        }

        // Changing continueAfterLimit when an active session is waiting at a
        // quota limit can change the background continuation wake schedule.
        if let Some(next_cont) = general.get("continueAfterLimit").and_then(Value::as_bool) {
            let prev_cont = snapshot
                .pointer("/general/continueAfterLimit")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if next_cont != prev_cont && has_active_limit_continuation_session(profile)? {
                return Err(NEEDS_HOST);
            }
        }
    }

    // Enabling or disabling CLI agents affects the host CLI listener.
    if let Some(next_cli) = validated
        .sections
        .get("cli")
        .and_then(|v| v.pointer("/agents/enabled"))
        .and_then(Value::as_bool)
    {
        let prev_cli = snapshot
            .pointer("/cli/agents/enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if next_cli || prev_cli {
            return Err(NEEDS_HOST);
        }
    }

    // Toggling Kettu Cloud notifies AccountService/Sync/Webhooks when an account
    // is signed in; without a signed-in account or active hosting, local write suffices.
    if let Some(next_cloud) = validated
        .sections
        .get("cloud")
        .and_then(|v| v.get("enabled"))
        .and_then(Value::as_bool)
    {
        let prev_cloud = snapshot
            .pointer("/cloud/enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if next_cloud != prev_cloud
            && path_present_or_unknown(&profile.join("remote").join("account.json"))
        {
            return Err(NEEDS_HOST);
        }
    }

    // Turning usage.fromComputer on starts external CLI log scanning in Node.
    // Turning it off while Node is stopped has no live scanner to stop.
    if let Some(next_from_computer) = validated
        .sections
        .get("usage")
        .and_then(|v| v.get("fromComputer"))
        .and_then(Value::as_bool)
    {
        let prev_from_computer = snapshot
            .pointer("/usage/fromComputer")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if next_from_computer && !prev_from_computer {
            return Err(NEEDS_HOST);
        }
    }

    // Changing atLimit rules when an active session is waiting at a quota limit
    // can affect background continuation wake.
    if let Some(at_limit_patch) = &validated.at_limit
        && !at_limit_patch.is_empty()
    {
        let prev_at_limit = snapshot.get("atLimit").and_then(Value::as_object);
        let changed = at_limit_patch.iter().any(|(id, rule)| {
            if rule.is_null() {
                prev_at_limit.is_some_and(|m| m.contains_key(id))
            } else {
                prev_at_limit.and_then(|m| m.get(id)) != Some(rule)
            }
        });
        if changed && has_active_limit_continuation_session(profile)? {
            return Err(NEEDS_HOST);
        }
    }

    // Completing onboarding / entering sign-in when an account already exists on
    // disk activates cloud_effective for sync/webhooks in background.rs.
    if let Some(ob_patch) = validated
        .sections
        .get("onboarding")
        .and_then(Value::as_object)
    {
        let prev_ob = snapshot.get("onboarding").and_then(Value::as_object);
        let mut merged_ob = prev_ob.cloned().unwrap_or_default();
        for (k, v) in ob_patch {
            merged_ob.insert(k.clone(), v.clone());
        }
        let cloud_enabled = validated
            .sections
            .get("cloud")
            .and_then(|v| v.get("enabled"))
            .and_then(Value::as_bool)
            .or_else(|| snapshot.pointer("/cloud/enabled").and_then(Value::as_bool))
            .unwrap_or(true);
        if !onboarding_selected(prev_ob)
            && onboarding_selected(Some(&merged_ob))
            && cloud_enabled
            && path_present_or_unknown(&profile.join("remote").join("account.json"))
        {
            return Err(NEEDS_HOST);
        }
    }

    Ok(())
}

fn ensure_object<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let entry = map
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry.as_object_mut().expect("object just inserted")
}

fn apply_validated_patch(
    next_raw: &mut Map<String, Value>,
    next_snap: &mut Map<String, Value>,
    validated: &ValidatedPatch,
) {
    for (section, fields_val) in &validated.sections {
        let Some(fields) = fields_val.as_object() else {
            continue;
        };

        if section == "general"
            && (fields.contains_key("defaultAgent") || fields.contains_key("defaultAgentUnset"))
        {
            next_raw.insert("defaultAgentCustomized".into(), Value::Bool(true));
        }

        if section == "general" && fields.get("restoreLastSession") == Some(&Value::Bool(false)) {
            next_raw.insert("lastSession".into(), Value::Null);
            next_raw.insert("lastSplit".into(), Value::Null);
            next_snap.insert("lastSession".into(), Value::Null);
            next_snap.insert("lastSplit".into(), Value::Null);
        }

        if section == "notifications" {
            let raw_sec = ensure_object(next_raw, "notifications");
            let snap_sec = ensure_object(next_snap, "notifications");
            for (key, val) in fields {
                if key == "sounds"
                    && let Some(sound_patch) = val.as_object()
                {
                    let snap_sounds = ensure_object(snap_sec, "sounds");
                    for (scenario, preset) in sound_patch {
                        snap_sounds.insert(scenario.clone(), preset.clone());
                    }
                    let merged_sounds = Value::Object(snap_sounds.clone());
                    raw_sec.insert("sounds".into(), merged_sounds);
                } else {
                    raw_sec.insert(key.clone(), val.clone());
                    snap_sec.insert(key.clone(), val.clone());
                }
            }
            continue;
        }

        if section == "terminal" {
            let raw_sec = ensure_object(next_raw, "terminal");
            let snap_sec = ensure_object(next_snap, "terminal");
            for (key, val) in fields {
                if key == "fontFamily" && val.is_null() {
                    raw_sec.remove("fontFamily");
                    snap_sec.remove("fontFamily");
                } else {
                    raw_sec.insert(key.clone(), val.clone());
                    snap_sec.insert(key.clone(), val.clone());
                }
            }
            continue;
        }

        let raw_sec = ensure_object(next_raw, section);
        let snap_sec = ensure_object(next_snap, section);
        for (key, val) in fields {
            raw_sec.insert(key.clone(), val.clone());
            snap_sec.insert(key.clone(), val.clone());
        }
    }

    if let Some(at_limit_patch) = &validated.at_limit {
        let snap_at_limit = ensure_object(next_snap, "atLimit");
        for (id, rule) in at_limit_patch {
            if rule.is_null() {
                snap_at_limit.remove(id);
            } else {
                snap_at_limit.insert(id.clone(), rule.clone());
            }
        }
        let merged = snap_at_limit.clone();
        if merged.is_empty() {
            next_raw.remove("atLimit");
        } else {
            next_raw.insert("atLimit".into(), Value::Object(merged));
        }
    }

    if let Some(agy_patch) = &validated.agy_auto_compact {
        match agy_patch {
            AgyAutoCompactPatch::Clear => {
                next_snap.remove("agents");
                if let Some(overrides) = next_raw
                    .get_mut("agentOverrides")
                    .and_then(Value::as_object_mut)
                {
                    if let Some(agy) = overrides
                        .get_mut("antigravity")
                        .and_then(Value::as_object_mut)
                    {
                        agy.remove("autoCompactThreshold");
                        if agy.is_empty() {
                            overrides.remove("antigravity");
                        }
                    }
                    if overrides.is_empty() {
                        next_raw.remove("agentOverrides");
                    }
                }
            }
            AgyAutoCompactPatch::Disabled => {
                let val = Value::Bool(false);
                next_snap.insert(
                    "agents".into(),
                    json!({ "antigravity": { "autoCompactThreshold": val } }),
                );
                let overrides = ensure_object(next_raw, "agentOverrides");
                let agy = ensure_object(overrides, "antigravity");
                agy.insert("autoCompactThreshold".into(), val);
            }
            AgyAutoCompactPatch::Percent(n) => {
                let val = Value::from(*n);
                next_snap.insert(
                    "agents".into(),
                    json!({ "antigravity": { "autoCompactThreshold": val } }),
                );
                let overrides = ensure_object(next_raw, "agentOverrides");
                let agy = ensure_object(overrides, "antigravity");
                agy.insert("autoCompactThreshold".into(), val);
            }
        }
    }
}

/// Builds the exact `patchLocked()` response shape from `next_snap` (leaving
/// `get`-only keys like `notificationBadge`, `hostFilter`, `computerStopShortcut`
/// intact inside `next_snap` for future `get` calls).
fn build_patch_response(next_snap: &Map<String, Value>) -> Value {
    let mut out = next_snap.clone();
    out.remove("notificationBadge");
    out.remove("hostFilter");
    out.remove("computerStopShortcut");
    Value::Object(out)
}
