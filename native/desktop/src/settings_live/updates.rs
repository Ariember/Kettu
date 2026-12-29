//! Three-way merge and revision guards for synchronizing host-confirmed
//! external settings changes into GPUI without clobbering unconfirmed UI edits
//! or writing stale snapshots back to the host.
use crate::settings::Settings;
use serde_json::{Map, Value};

use super::{Snapshot, State, capture, delta};

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentRules {
    at_limit: Option<super::AtLimitSettings>,
    #[serde(default)]
    agents: HarnessRules,
}

#[derive(serde::Deserialize, Default)]
struct HarnessRules {
    #[serde(default)]
    antigravity: AntigravityRules,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AntigravityRules {
    auto_compact_threshold: Option<CompactThreshold>,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum CompactThreshold {
    Percent(u8),
    Enabled(bool),
}

impl AgentRules {
    pub(super) fn install(
        &self,
        s: &mut Settings,
        cap: Option<u8>,
        idle: super::IdleCompactPolicy,
    ) {
        s.at_limit.clone_from(&self.at_limit);
        s.tool_loop_abort_cap = cap;
        s.idle_compact_policy = idle;
        s.antigravity_auto_compact = match self.agents.antigravity.auto_compact_threshold {
            Some(CompactThreshold::Enabled(false)) => None,
            Some(CompactThreshold::Percent(value @ 10..=100)) => Some(value),
            _ => Some(85),
        };
    }
}

pub(super) fn capture_agent_settings(s: &Settings, root: &mut Map<String, Value>) {
    if let Some(general) = root.get_mut("general") {
        general["toolLoopAbortCap"] = serde_json::json!(s.tool_loop_abort_cap);
    }
    if let (Some(idle), Value::Object(policy)) = (
        root.get_mut("idleSessions").and_then(Value::as_object_mut),
        serde_json::json!(s.idle_compact_policy),
    ) {
        idle.extend(policy);
    }
    if let Some(rules) = &s.at_limit {
        root.insert("atLimit".into(), serde_json::json!(rules));
    }
    let threshold = s
        .antigravity_auto_compact
        .map_or(Value::Bool(false), Value::from);
    let agents = root
        .entry("agents")
        .or_insert_with(|| serde_json::json!({}));
    agents["antigravity"]["autoCompactThreshold"] = threshold;
}

fn is_stale_external(confirmed: Option<u64>, incoming: Option<u64>) -> bool {
    matches!((confirmed, incoming), (Some(current), Some(rev)) if rev <= current)
}

fn is_stale_ack(confirmed: Option<u64>, incoming: Option<u64>) -> bool {
    matches!((confirmed, incoming), (Some(current), Some(rev)) if rev < current)
}

pub(super) fn canonical_snapshot(saved: &Snapshot) -> Value {
    let mut tmp = Settings::default();
    saved.install(&mut tmp);
    capture(&tmp)
}

// A missing agent in an authoritative rules map drops that rule. Carry removals
// through the field-level merge so pending edits for other agents stay intact.
fn server_delta(previous: &Value, current: &Value) -> Option<Value> {
    let mut changes = delta(previous, current);
    if let (Some(before), Some(after)) = (
        previous["atLimit"].as_object(),
        current["atLimit"].as_object(),
    ) {
        for key in before.keys().filter(|key| !after.contains_key(*key)) {
            changes.get_or_insert_with(|| serde_json::json!({}))["atLimit"][key] = Value::Null;
        }
    }
    changes
}

fn overlay_patch(base: &Value, patch: &Value) -> Value {
    let mut merged = base.clone();
    let (Some(target), Some(sections)) = (merged.as_object_mut(), patch.as_object()) else {
        return merged;
    };
    for (section, fields) in sections {
        let Some(field_map) = fields.as_object() else {
            continue;
        };
        let entry = target
            .entry(section.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(section_map) = entry.as_object_mut() else {
            continue;
        };
        for (key, value) in field_map {
            if section == "atLimit" && value.is_null() {
                section_map.remove(key);
                continue;
            }
            if section == "notifications"
                && key == "sounds"
                && let (Some(sounds), Some(changes)) = (
                    section_map.get_mut(key).and_then(Value::as_object_mut),
                    value.as_object(),
                )
            {
                sounds.extend(changes.clone());
                continue;
            }
            section_map.insert(key.clone(), value.clone());
        }
    }
    merged
}

fn patch_contains(patch: Option<&Value>, section: &str, key: &str) -> bool {
    patch
        .and_then(Value::as_object)
        .and_then(|sections| sections.get(section))
        .and_then(Value::as_object)
        .is_some_and(|fields| fields.contains_key(key))
}

fn desktop_update_prefs_changed(patch: Option<&Value>) -> bool {
    patch_contains(patch, "updates", "channel")
        || patch_contains(patch, "updates", "automatic")
        || patch_contains(patch, "updates", "source")
        || patch_contains(patch, "cloud", "enabled")
}

fn filter_patch_excluding(patch: &Value, excluded: Option<&Value>) -> Option<Value> {
    let mut kept = Map::new();
    for (section, fields) in patch.as_object()? {
        let mut section_kept = Map::new();
        for (key, value) in fields.as_object()? {
            if section == "notifications"
                && key == "sounds"
                && let Some(conflicts) = excluded.and_then(|patch| patch[section][key].as_object())
            {
                let mut sounds = value.as_object()?.clone();
                sounds.retain(|name, _| !conflicts.contains_key(name));
                if !sounds.is_empty() {
                    section_kept.insert(key.clone(), Value::Object(sounds));
                }
                continue;
            }
            if !patch_contains(excluded, section, key) {
                section_kept.insert(key.clone(), value.clone());
            }
        }
        if !section_kept.is_empty() {
            kept.insert(section.clone(), Value::Object(section_kept));
        }
    }
    (!kept.is_empty()).then_some(Value::Object(kept))
}

fn install_captured(settings: &mut Settings, captured: &Value) -> bool {
    let Ok(snapshot) = serde_json::from_value::<Snapshot>(captured.clone()) else {
        return false;
    };
    snapshot.install(settings);
    true
}

/// Applies a host-confirmed external `updated` event onto GPUI state without
/// clobbering unconfirmed local edits or regressing past a newer revision.
/// Returns `true` when `settings` changed and UI bindings should refresh.
pub(super) fn apply_external_update(
    state: &mut State,
    settings: &mut Settings,
    event_data: &Value,
) -> bool {
    let Some(old_baseline) = state.baseline.clone() else {
        return false;
    };
    let Some(raw_settings) = event_data.get("settings") else {
        return false;
    };
    let Ok(saved) = serde_json::from_value::<Snapshot>(raw_settings.clone()) else {
        return false;
    };
    let incoming_rev = event_data
        .get("revision")
        .and_then(Value::as_u64)
        .or(saved.revision);
    if is_stale_external(state.confirmed_revision, incoming_rev) {
        return false;
    }

    let incoming_server = canonical_snapshot(&saved);
    let current = capture(settings);
    let local_edits = delta(&old_baseline, &current);
    let mut remote_diff = state.server_baseline.as_ref().map_or_else(
        || server_delta(&old_baseline, &incoming_server),
        |prev| server_delta(prev, &incoming_server),
    );

    // Choosing "system" via SettingsTools can end a CLI override without
    // changing the stored preference. Ignore this hint on stale revisions.
    if state.startup_language.is_some()
        && event_data.get("languageSelected").and_then(Value::as_bool) == Some(true)
    {
        let diff = remote_diff.get_or_insert_with(|| Value::Object(Map::new()));
        diff["general"]["language"] = incoming_server["general"]["language"].clone();
    }
    if patch_contains(remote_diff.as_ref(), "general", "language") {
        state.startup_language = None;
    }

    let mut ui_changed = false;
    if let Some(diff) = &remote_diff {
        state.baseline = Some(overlay_patch(&old_baseline, diff));
        if let Some(non_conflicting) = filter_patch_excluding(diff, local_edits.as_ref()) {
            let merged = overlay_patch(&current, &non_conflicting);
            if merged != current && install_captured(settings, &merged) {
                ui_changed = true;
            }
        }
        if let Some(pending) = state.pending.as_mut()
            && let Some(sent) = pending.sent.as_ref()
            && let Some(sent_update) = filter_patch_excluding(diff, pending.patch.as_ref())
        {
            pending.sent = Some(overlay_patch(sent, &sent_update));
        }
    }
    state.server_baseline = Some(incoming_server);
    if let Some(rev) = incoming_rev {
        state.confirmed_revision = Some(rev);
    }
    if !saved.general.restore_last_session {
        state.last_session = None;
        state.split.clear_remembered();
    }
    if desktop_update_prefs_changed(remote_diff.as_ref()) {
        state.system.desktop_update.mark_preferences_changed();
    }
    // Marketplace and built-in tool settings are deliberately omitted from the
    // public snapshot. A committed sync can change only these private fields.
    ui_changed || event_data["marketplaceChanged"] == true
}

/// Applies the host-confirmed snapshot returned by a GPUI `patch` request.
/// Preserves post-send local edits and temporary CLI overrides, adopts any
/// concurrent host changes on untouched fields, and ignores stale revisions.
/// Returns `true` when `settings` changed and UI bindings should refresh.
pub(super) fn apply_patch_ack(
    state: &mut State,
    settings: &mut Settings,
    sent: &Value,
    sent_patch: Option<&Value>,
    saved: &Snapshot,
) -> bool {
    let incoming_rev = saved.revision;
    if is_stale_ack(state.confirmed_revision, incoming_rev) {
        return false;
    }

    let incoming_server = canonical_snapshot(saved);
    let current = capture(settings);
    let post_send_edits = delta(sent, &current);
    let old_baseline = state.baseline.clone().unwrap_or_else(|| sent.clone());
    let remote_diff = state.server_baseline.as_ref().map_or_else(
        || server_delta(&old_baseline, &incoming_server),
        |prev| server_delta(prev, &incoming_server),
    );

    if patch_contains(remote_diff.as_ref(), "general", "language")
        || patch_contains(sent_patch, "general", "language")
    {
        state.startup_language = None;
    }
    let baseline_after_send = match sent_patch {
        Some(patch) => overlay_patch(&old_baseline, patch),
        None => sent.clone(),
    };
    let next_baseline = match &remote_diff {
        Some(diff) => overlay_patch(&baseline_after_send, diff),
        None => baseline_after_send,
    };

    let mut ui_changed = false;
    if let Some(diff) = &remote_diff
        && let Some(non_conflicting) = filter_patch_excluding(diff, post_send_edits.as_ref())
    {
        let merged = overlay_patch(&current, &non_conflicting);
        if merged != current && install_captured(settings, &merged) {
            ui_changed = true;
        }
    }

    state.baseline = Some(next_baseline);
    state.server_baseline = Some(incoming_server);
    if let Some(rev) = incoming_rev {
        state.confirmed_revision = Some(rev);
    }
    if !saved.general.restore_last_session {
        state.last_session = None;
        state.split.clear_remembered();
    }
    if desktop_update_prefs_changed(sent_patch)
        || desktop_update_prefs_changed(remote_diff.as_ref())
    {
        state.system.desktop_update.mark_preferences_changed();
    }
    ui_changed
}

#[cfg(test)]
mod tests {
    use super::super::Pending;
    use super::*;
    use crate::settings::{ColorMode, LanguagePref};
    use serde_json::json;

    fn settings_with(configure: impl FnOnce(&mut Settings)) -> Settings {
        let mut settings = Settings::default();
        configure(&mut settings);
        settings
    }

    #[test]
    fn agent_policies_round_trip_without_replacing_other_harness_settings() {
        let mut settings = Settings::default();
        let raw = json!({
            "atLimit": { "codex": { "mode": "stop", "to": [
                {"agent": "claude-code", "model": "sonnet", "effort": "high"}
            ] } },
            "agents": {"antigravity": {"autoCompactThreshold": false}},
            "idleSessions": {"compactMinPercent": 70, "compactLeadMinutes": 2, "compactShortCache": true},
        });
        let policy = serde_json::from_value::<AgentRules>(raw.clone()).unwrap();
        policy.install(
            &mut settings,
            Some(12),
            serde_json::from_value(raw["idleSessions"].clone()).unwrap(),
        );
        assert_eq!(settings.antigravity_auto_compact, None);
        let mut captured = json!({
            "general": {"unrelated": true}, "agents": {"antigravity": {"kept": true}},
            "idleSessions": {"compact": true},
        });
        capture_agent_settings(&settings, captured.as_object_mut().unwrap());
        assert_eq!(captured["atLimit"], raw["atLimit"]);
        assert_eq!(
            captured["agents"]["antigravity"],
            json!({"autoCompactThreshold": false, "kept": true})
        );
        assert_eq!(
            captured["general"],
            json!({"unrelated": true, "toolLoopAbortCap": 12})
        );
        assert_eq!(
            captured["idleSessions"],
            json!({
                "compact": true, "compactMinPercent": 70, "compactLeadMinutes": 2, "compactShortCache": true
            })
        );
        AgentRules::default().install(&mut settings, None, Default::default());
        let mut legacy = json!({"general":{}, "idleSessions":{}});
        capture_agent_settings(&settings, legacy.as_object_mut().unwrap());
        assert!(legacy.get("atLimit").is_none());
        assert_eq!(legacy["idleSessions"], json!({}));
        assert_eq!(legacy["agents"]["antigravity"]["autoCompactThreshold"], 85);
        assert!(legacy["general"]["toolLoopAbortCap"].is_null());
    }

    #[test]
    fn remote_rule_removal_does_not_erase_pending_edits_for_another_agent() {
        let baseline =
            json!({"atLimit": {"a": {"mode":"stop","to":[]}, "b": {"mode":"wait","to":[]}}});
        let incoming = json!({"atLimit": {"b": {"mode":"wait","to":[]}}});
        let edited =
            json!({"atLimit": {"a": {"mode":"stop","to":[]}, "b": {"mode":"stop","to":[]}}});
        let patch = server_delta(&baseline, &incoming).unwrap();
        assert_eq!(
            overlay_patch(&edited, &patch),
            json!({"atLimit":{"b":{"mode":"stop","to":[]}}})
        );
    }

    fn snapshot_from(settings: &Settings, revision: Option<u64>) -> Snapshot {
        let mut payload = capture(settings);
        if let Some(rev) = revision {
            payload["revision"] = json!(rev);
        }
        serde_json::from_value(payload).unwrap()
    }

    fn loaded_state(settings: &Settings, revision: u64) -> State {
        let snap = capture(settings);
        State {
            baseline: Some(snap.clone()),
            server_baseline: Some(snap),
            confirmed_revision: Some(revision),
            ..State::default()
        }
    }

    #[test]
    fn legacy_snapshots_and_running_send_modes_round_trip() {
        let mut settings = Settings::default();
        let mut saved = capture(&settings);
        for (section, key) in [
            ("appearance", "modelLine"),
            ("appearance", "newSessionGlow"),
            ("appearance", "powerSaving"),
            ("notifications", "toastDuration"),
            ("shortcuts", "stopSession"),
        ] {
            saved[section].as_object_mut().unwrap().remove(key);
        }
        for (mode, queue, quick) in [
            ("quickReply", false, true),
            ("steer", false, false),
            ("queue", true, false),
        ] {
            saved["general"]["runningSend"] = json!(mode);
            serde_json::from_value::<Snapshot>(saved.clone())
                .unwrap()
                .install(&mut settings);
            assert_eq!(settings.queue_while_running, queue);
            assert_eq!(settings.quick_reply_while_running, quick);
            assert_eq!(capture(&settings)["general"]["runningSend"], mode);
        }
        assert_eq!(capture(&settings), capture(&Settings::default()));
    }

    #[test]
    fn pending_quick_reply_and_model_line_preserve_concurrent_preferences() {
        let mut settings = Settings::default();
        let mut state = loaded_state(&settings, 1);
        let original = capture(&settings);
        let patch = json!({
            "general":{"runningSend":"quickReply"},
            "appearance":{"modelLine":{
                "order":["source","model","effort"],"hidden":["effort"],"source":"full"
            }}
        });
        let sent = overlay_patch(&original, &patch);
        assert!(install_captured(&mut settings, &sent));
        assert_eq!(delta(&original, &capture(&settings)), Some(patch.clone()));
        state.pending = Some(Pending {
            token: 7,
            patch: Some(patch.clone()),
            sent: Some(sent),
        });
        let remote = overlay_patch(
            &original,
            &json!({
                "general":{"runningSend":"steer"},
                "appearance":{"powerSaving":true, "newSessionGlow":false},
                "notifications":{"toastDuration":"manual"},
                "shortcuts":{"stopSession":"double-esc"}
            }),
        );
        let event = json!({"event":"updated","revision":2,"settings":remote});
        assert!(apply_external_update(&mut state, &mut settings, &event));
        assert!(settings.quick_reply_while_running && !settings.queue_while_running);
        assert!(settings.power_saving && !settings.new_session_glow);
        assert_eq!(settings.toast_duration.timeout(), None);
        assert_eq!(settings.shortcuts.stop_session(), "double-esc");
        let mut saved = overlay_patch(&remote, &patch);
        assert_eq!(capture(&settings), saved);
        saved["revision"] = json!(3);
        let pending = state.pending.take().unwrap();
        apply_patch_ack(
            &mut state,
            &mut settings,
            pending.sent.as_ref().unwrap(),
            pending.patch.as_ref(),
            &serde_json::from_value(saved).unwrap(),
        );
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            None
        );
    }

    #[test]
    fn last_used_agent_survives_a_pending_default_agent_change() {
        let mut settings = settings_with(|s| {
            s.default_agent_id = Some("codex".into());
            s.last_used_agent = Some("codex".into());
        });
        let mut state = loaded_state(&settings, 1);
        let mut host = capture(&settings);
        settings.default_agent_id = None;
        settings.use_last_agent = true;
        let sent = capture(&settings);
        let patch = delta(state.baseline.as_ref().unwrap(), &sent).unwrap();
        state.pending = Some(Pending {
            token: 7,
            patch: Some(patch.clone()),
            sent: Some(sent),
        });
        host["general"]["lastUsedAgent"] = json!("claude-code");
        let event = json!({"event":"updated","revision":2,"settings":host});
        apply_external_update(&mut state, &mut settings, &event);
        assert_eq!(settings.last_used_agent.as_deref(), Some("claude-code"));
        assert!(settings.default_agent_id.is_none() && settings.use_last_agent);
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            Some(patch.clone())
        );

        let mut ack = overlay_patch(&host, &patch);
        ack["revision"] = json!(3);
        let pending = state.pending.take().unwrap();
        apply_patch_ack(
            &mut state,
            &mut settings,
            pending.sent.as_ref().unwrap(),
            pending.patch.as_ref(),
            &serde_json::from_value(ack).unwrap(),
        );
        assert_eq!(settings.last_used_agent.as_deref(), Some("claude-code"));
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            None
        );
    }

    #[test]
    fn only_a_fresh_marketplace_commit_refreshes_private_views() {
        let mut settings = Settings::default();
        let mut state = loaded_state(&settings, 7);
        let event = json!({
            "event":"updated", "revision":8, "marketplaceChanged":true,
            "settings":capture(&settings)
        });
        assert!(apply_external_update(&mut state, &mut settings, &event));
        assert!(!apply_external_update(&mut state, &mut settings, &event));
        assert_eq!(state.confirmed_revision, Some(8));
    }

    #[test]
    fn sound_edits_merge_by_scenario_during_external_updates_and_acks() {
        use crate::settings::sounds::{Preset, Scenario};
        let mut settings = Settings::default();
        let mut state = loaded_state(&settings, 1);
        settings.notify_sounds[Scenario::Bot] = Preset::Chime;
        let sent = capture(&settings);
        state.pending = Some(Pending {
            token: 7,
            patch: delta(state.baseline.as_ref().unwrap(), &sent),
            sent: Some(sent),
        });
        settings.notify_sounds[Scenario::Subtask] = Preset::Glass;
        let mut remote = Settings::default();
        remote.notify_sounds[Scenario::Error] = Preset::None;
        remote.notify_sounds[Scenario::Subtask] = Preset::Basso;
        let event = json!({"event": "updated", "revision": 2, "settings": capture(&remote)});
        assert!(apply_external_update(&mut state, &mut settings, &event));
        assert_eq!(settings.notify_sounds[Scenario::Error], Preset::None);
        assert_eq!(settings.notify_sounds[Scenario::Bot], Preset::Chime);
        assert_eq!(settings.notify_sounds[Scenario::Subtask], Preset::Glass);

        remote.notify_sounds[Scenario::Bot] = Preset::Chime;
        remote.notify_sounds[Scenario::TurnEnded] = Preset::Basso;
        let pending = state.pending.take().unwrap();
        let saved = snapshot_from(&remote, Some(3));
        assert!(apply_patch_ack(
            &mut state,
            &mut settings,
            pending.sent.as_ref().unwrap(),
            pending.patch.as_ref(),
            &saved,
        ));
        assert_eq!(settings.notify_sounds[Scenario::TurnEnded], Preset::Basso);
        assert_eq!(settings.notify_sounds[Scenario::Error], Preset::None);
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            Some(json!({"notifications":{"sounds":{"subtask":"glass"}}})),
        );
    }

    #[test]
    fn external_update_applies_to_idle_ui_without_writeback() {
        let mut settings = Settings::default();
        let mut state = loaded_state(&settings, 1);

        let host_settings = settings_with(|s| {
            s.color_mode = ColorMode::Dark;
            s.terminal_font_size = 14;
        });
        let event = json!({
            "event": "updated",
            "revision": 2,
            "settings": capture(&host_settings),
        });

        assert!(apply_external_update(&mut state, &mut settings, &event));
        assert_eq!(settings.color_mode, ColorMode::Dark);
        assert_eq!(settings.terminal_font_size, 14);
        assert_eq!(state.confirmed_revision, Some(2));
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            None
        );
    }

    #[test]
    fn external_update_preserves_unconfirmed_local_edits_and_avoids_overwriting_host() {
        let mut settings = Settings::default();
        let mut state = loaded_state(&settings, 1);

        // User edits terminal font size and color mode locally (not yet confirmed).
        settings.terminal_font_size = 14;
        settings.color_mode = ColorMode::Light;

        // Host confirms an external change on language and on the same color_mode field.
        let host_settings = settings_with(|s| {
            s.language = LanguagePref::Chinese;
            s.color_mode = ColorMode::Dark;
        });
        let event = json!({
            "event": "updated",
            "revision": 2,
            "settings": capture(&host_settings),
        });

        assert!(apply_external_update(&mut state, &mut settings, &event));
        // Untouched field adopts host value; unconfirmed local edits stay intact.
        assert_eq!(settings.language, LanguagePref::Chinese);
        assert_eq!(settings.terminal_font_size, 14);
        assert_eq!(settings.color_mode, ColorMode::Light);
        // Next patch sends only the user's unconfirmed edits, never reverting language.
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            Some(json!({
                "appearance": {"theme": "light"},
                "terminal": {"fontSize": 14}
            }))
        );
    }

    #[test]
    fn stale_external_snapshot_and_stale_patch_ack_never_regress_or_write_back() {
        let mut settings = settings_with(|s| {
            s.color_mode = ColorMode::Dark;
            s.terminal_font_size = 14;
        });
        let mut state = loaded_state(&settings, 5);

        // Stale external event (rev 4 <= 5) carries older values.
        let stale_host = Settings::default();
        let stale_event = json!({
            "event": "updated",
            "revision": 4,
            "settings": capture(&stale_host),
        });
        assert!(!apply_external_update(
            &mut state,
            &mut settings,
            &stale_event
        ));
        assert_eq!(settings.color_mode, ColorMode::Dark);
        assert_eq!(settings.terminal_font_size, 14);
        assert_eq!(state.confirmed_revision, Some(5));
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            None
        );

        // Stale patch ack (rev 4 < 5) must not roll baseline back either.
        let stale_saved = snapshot_from(&stale_host, Some(4));
        let sent = capture(&settings);
        assert!(!apply_patch_ack(
            &mut state,
            &mut settings,
            &sent,
            None,
            &stale_saved
        ));
        assert_eq!(state.confirmed_revision, Some(5));
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            None
        );
    }

    #[test]
    fn interleaved_external_update_and_inflight_patch_converge_cleanly() {
        let mut settings = Settings::default();
        let mut state = loaded_state(&settings, 1);

        // 1. User changes terminal_font_size -> 14 and sends patch.
        settings.terminal_font_size = 14;
        let sent = capture(&settings);
        let patch = delta(state.baseline.as_ref().unwrap(), &sent).unwrap();
        state.pending = Some(Pending {
            token: 7,
            sent: Some(sent),
            patch: Some(patch),
        });

        // 2. While patch is in flight, user also edits git_background_fetch locally.
        settings.git_background_fetch = true;

        // 3. External host update (rev 2) changes color_mode -> Dark before token 7 ran.
        let host_rev2 = settings_with(|s| {
            s.color_mode = ColorMode::Dark;
        });
        let event = json!({
            "event": "updated",
            "revision": 2,
            "settings": capture(&host_rev2),
        });
        assert!(apply_external_update(&mut state, &mut settings, &event));
        assert_eq!(settings.color_mode, ColorMode::Dark);
        assert_eq!(settings.terminal_font_size, 14);
        assert!(settings.git_background_fetch);

        // 4. Token 7 acks at rev 3 with both host's Dark and user's fontSize 14.
        let mut host_rev3 = host_rev2;
        host_rev3.terminal_font_size = 14;
        let pending = state.pending.take().unwrap();
        let saved_rev3 = snapshot_from(&host_rev3, Some(3));
        assert!(!apply_patch_ack(
            &mut state,
            &mut settings,
            pending.sent.as_ref().unwrap(),
            pending.patch.as_ref(),
            &saved_rev3
        ));
        assert_eq!(state.confirmed_revision, Some(3));
        assert_eq!(settings.color_mode, ColorMode::Dark);
        assert_eq!(settings.terminal_font_size, 14);
        assert!(settings.git_background_fetch);
        // Only the post-send edit remains as the next patch; confirmed Dark is never overwritten.
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            Some(json!({"git": {"backgroundFetch": true}}))
        );
    }

    #[test]
    fn launch_language_changes_only_on_fresh_explicit_external_edits() {
        let host = Settings::default();
        let mut settings = Settings::default();
        let mut state = loaded_state(&host, 1);
        state.startup_language = Some(true);
        state.apply_startup(&mut settings);
        assert_eq!(settings.language, LanguagePref::Chinese);
        let mut event = json!({"revision":2, "settings":capture(&host)});
        assert!(!apply_external_update(&mut state, &mut settings, &event));
        assert_eq!(state.launch_language(), Some(true));
        event["languageSelected"] = json!(true);
        assert!(!apply_external_update(&mut state, &mut settings, &event));
        assert_eq!(state.launch_language(), Some(true));
        event["revision"] = json!(3);
        assert!(apply_external_update(&mut state, &mut settings, &event));
        assert_eq!(settings.language, LanguagePref::System);
        assert_eq!(state.launch_language(), None);
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            None
        );
    }

    #[test]
    fn temporary_cli_override_survives_patch_ack_until_host_changes_that_field() {
        let mut settings = Settings::default();
        let initial_host = Settings::default();
        let mut state = State {
            startup_dark: Some(true),
            server_baseline: Some(capture(&initial_host)),
            confirmed_revision: Some(1),
            ..State::default()
        };
        state.apply_startup(&mut settings);
        assert_eq!(settings.color_mode, ColorMode::Dark);

        // User edits terminal_font_size; host still has color_mode = System.
        settings.terminal_font_size = 14;
        let sent = capture(&settings);
        let patch = delta(state.baseline.as_ref().unwrap(), &sent).unwrap();
        let mut host_after = initial_host;
        host_after.terminal_font_size = 14;
        let saved = snapshot_from(&host_after, Some(2));

        assert!(!apply_patch_ack(
            &mut state,
            &mut settings,
            &sent,
            Some(&patch),
            &saved
        ));
        // Temporary CLI Dark flag stays active and is not written back to host.
        assert_eq!(settings.color_mode, ColorMode::Dark);
        assert_eq!(
            delta(state.baseline.as_ref().unwrap(), &capture(&settings)),
            None
        );
    }

    #[test]
    fn disabling_restore_last_session_clears_remembered_split() {
        let mut settings = Settings::default();
        let mut state = loaded_state(&settings, 1);
        state.split.last_split = super::super::split::parse_saved_split(&json!({
            "root": {
                "kind": "split",
                "direction": "row",
                "share": 1.0,
                "children": [
                    { "kind": "pane", "session": "s1", "share": 0.5 },
                    { "kind": "pane", "session": "s2", "share": 0.5 }
                ]
            },
            "focus": "s1"
        }));
        assert!(state.split.last_split.is_some());

        let disabled = settings_with(|s| s.restore_last_session = false);
        let event = json!({
            "event": "updated",
            "revision": 2,
            "settings": capture(&disabled),
        });
        assert!(apply_external_update(&mut state, &mut settings, &event));
        assert!(!settings.restore_last_session);
        assert!(state.split.last_split.is_none());
    }

    #[test]
    fn preference_updates_do_not_clobber_local_board_view_fields() {
        let mut settings = settings_with(|s| {
            s.board_placement_floating = false;
            s.new_session_board = 2;
        });
        let mut state = loaded_state(&settings, 1);

        let host_settings = settings_with(|s| {
            s.color_mode = ColorMode::Dark;
        });
        let event = json!({
            "event": "updated",
            "revision": 2,
            "settings": capture(&host_settings),
        });
        assert!(apply_external_update(&mut state, &mut settings, &event));
        assert_eq!(settings.color_mode, ColorMode::Dark);
        assert!(!settings.board_placement_floating);
        assert_eq!(settings.new_session_board, 2);

        settings.terminal_font_size = 14;
        let sent = capture(&settings);
        let patch = delta(state.baseline.as_ref().unwrap(), &sent).unwrap();
        let saved = snapshot_from(&settings, Some(3));
        assert!(!apply_patch_ack(
            &mut state,
            &mut settings,
            &sent,
            Some(&patch),
            &saved
        ));
        assert!(!settings.board_placement_floating);
        assert_eq!(settings.new_session_board, 2);
    }

    #[test]
    fn desktop_update_preference_changes_mark_updater_for_sync() {
        use crate::settings::update_preferences::{Automatic, Source};

        let mut settings = Settings::default();
        let mut state = loaded_state(&settings, 1);

        // Unrelated setting changes should not trigger desktop update preference sync.
        let unrelated = settings_with(|s| s.terminal_font_size = 15);
        let unrelated_event = json!({
            "event": "updated",
            "revision": 2,
            "settings": capture(&unrelated),
        });
        assert!(apply_external_update(
            &mut state,
            &mut settings,
            &unrelated_event
        ));
        assert!(!state.system.desktop_update.needs_preference_sync());

        // External change to updates.source or cloud.enabled marks desktop_update for sync.
        let remote = settings_with(|s| {
            s.terminal_font_size = 15;
            s.release.source = Source::Github;
        });
        let remote_event = json!({
            "event": "updated",
            "revision": 3,
            "settings": capture(&remote),
        });
        assert!(apply_external_update(
            &mut state,
            &mut settings,
            &remote_event
        ));
        assert_eq!(settings.release.source, Source::Github);
        assert!(state.system.desktop_update.needs_preference_sync());

        // Patch ack for updates.automatic also marks desktop_update for sync.
        let mut state = loaded_state(&settings, 3);
        settings.release.automatic = Automatic::Restart;
        let sent = capture(&settings);
        let patch = delta(state.baseline.as_ref().unwrap(), &sent).unwrap();
        let saved = snapshot_from(&settings, Some(4));
        assert!(!apply_patch_ack(
            &mut state,
            &mut settings,
            &sent,
            Some(&patch),
            &saved
        ));
        assert!(state.system.desktop_update.needs_preference_sync());
    }
}
