//! Live Marketplace sub-module for Tier 3 client native plugins (Remote Desktop,
//! Protocol converter, Dynamic Island) and read-only agent-owned plugins (`market.ownPlugins`).
//!
//! Mirrors upstream `native-plugin-home.tsx`, `native-install-dialog.tsx`, and
//! `NativePluginSessionGuardDialog` while preserving strict token ownership and local-only
//! execution boundaries.

mod dialogs;
mod view;

use std::collections::HashMap;

use gpui::{AnyElement, AppContext as _, Context, Entity, ScrollHandle, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

use super::{ExtensionPanel, LiveDetailTarget, market_error_label};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum OwnHarnessFilter {
    #[default]
    All,
    ClaudeCode,
    Codex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BusyAction {
    Install,
    Toggle,
    Restart,
    CheckUpdates,
    Update,
    DeferUpdate,
    Rollback,
    Uninstall,
    UpdateSettings,
    RequestPermission,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingRequest {
    Overview,
    Detail { plugin_id: String },
    RefreshOwn,
    Install { plugin_id: String },
    SetEnabled { plugin_id: String },
    Restart { plugin_id: String },
    CheckUpdates { plugin_id: Option<String> },
    Update { plugin_id: String },
    DeferUpdate { plugin_id: String },
    Rollback { plugin_id: String },
    Uninstall { plugin_id: String },
    UpdateSettings { plugin_id: String },
    ProbePermissions,
    RequestPermission { plugin_id: String },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNativePluginPermissionItem {
    pub(crate) permission: String,
    #[serde(default)]
    pub(crate) risk: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNativePluginPermissions {
    #[serde(default)]
    pub(crate) tcc_permissions: Vec<String>,
    #[serde(default)]
    pub(crate) notarized: bool,
    #[serde(default)]
    pub(crate) sha256_verified: bool,
    #[serde(default)]
    pub(crate) signing_identity: Option<String>,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) declared: Vec<WireNativePluginPermissionItem>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNativePluginWhereItem {
    #[serde(default)]
    pub(crate) icon: String,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) badge: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNativePluginProgress {
    pub(crate) stage: String,
    #[serde(default)]
    pub(crate) percent: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNativePluginRecall {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) advice: Option<String>,
    #[serde(default)]
    pub(crate) stopped: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNativePlugin {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) publisher: String,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) platform_label: String,
    #[serde(default)]
    pub(crate) compatible: bool,
    #[serde(default)]
    pub(crate) on_demand: bool,
    #[serde(default)]
    pub(crate) shares_screen: bool,
    #[serde(default)]
    pub(crate) is_dynamic_island: bool,
    #[serde(default)]
    pub(crate) install_state: String,
    #[serde(default)]
    pub(crate) install_progress: Option<WireNativePluginProgress>,
    #[serde(default)]
    pub(crate) install_error: Option<String>,
    #[serde(default)]
    pub(crate) installed_version: Option<String>,
    #[serde(default)]
    pub(crate) previous_version: Option<String>,
    #[serde(default)]
    pub(crate) latest_version: Option<String>,
    #[serde(default)]
    pub(crate) update_available: bool,
    #[serde(default)]
    pub(crate) update_notes: Option<String>,
    #[serde(default)]
    pub(crate) checking_update: bool,
    #[serde(default)]
    pub(crate) update_deferred: bool,
    #[serde(default)]
    pub(crate) update_error: Option<String>,
    #[serde(default)]
    pub(crate) rolled_back: bool,
    #[serde(default)]
    pub(crate) active_session_count: usize,
    #[serde(default)]
    pub(crate) active_session_label: Option<String>,
    #[serde(default)]
    pub(crate) size_label: String,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) run_state: String,
    #[serde(default)]
    pub(crate) failure_reason: Option<String>,
    #[serde(default)]
    pub(crate) permissions: WireNativePluginPermissions,
    #[serde(default)]
    pub(crate) where_items: Vec<WireNativePluginWhereItem>,
    #[serde(default)]
    pub(crate) recall: Option<WireNativePluginRecall>,
}

// `where` is a Rust keyword, so deserialize via helper wrapper for incoming JSON.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawWireNativePlugin {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    publisher: String,
    #[serde(default)]
    official: bool,
    #[serde(default)]
    version: String,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    platform_label: String,
    #[serde(default)]
    compatible: bool,
    #[serde(default)]
    on_demand: bool,
    #[serde(default)]
    shares_screen: bool,
    #[serde(default)]
    is_dynamic_island: bool,
    #[serde(default)]
    install_state: String,
    #[serde(default)]
    install_progress: Option<WireNativePluginProgress>,
    #[serde(default)]
    install_error: Option<String>,
    #[serde(default)]
    installed_version: Option<String>,
    #[serde(default)]
    previous_version: Option<String>,
    #[serde(default)]
    latest_version: Option<String>,
    #[serde(default)]
    update_available: bool,
    #[serde(default)]
    update_notes: Option<String>,
    #[serde(default)]
    checking_update: bool,
    #[serde(default)]
    update_deferred: bool,
    #[serde(default)]
    update_error: Option<String>,
    #[serde(default)]
    rolled_back: bool,
    #[serde(default)]
    active_session_count: usize,
    #[serde(default)]
    active_session_label: Option<String>,
    #[serde(default)]
    size_label: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    run_state: String,
    #[serde(default)]
    failure_reason: Option<String>,
    #[serde(default)]
    permissions: WireNativePluginPermissions,
    #[serde(default, rename = "where")]
    where_items: Vec<WireNativePluginWhereItem>,
    #[serde(default)]
    recall: Option<WireNativePluginRecall>,
}

impl From<RawWireNativePlugin> for WireNativePlugin {
    fn from(raw: RawWireNativePlugin) -> Self {
        Self {
            id: raw.id,
            title: raw.title,
            summary: raw.summary,
            publisher: raw.publisher,
            official: raw.official,
            version: raw.version,
            license: raw.license,
            platform_label: raw.platform_label,
            compatible: raw.compatible,
            on_demand: raw.on_demand,
            shares_screen: raw.shares_screen,
            is_dynamic_island: raw.is_dynamic_island,
            install_state: raw.install_state,
            install_progress: raw.install_progress,
            install_error: raw.install_error,
            installed_version: raw.installed_version,
            previous_version: raw.previous_version,
            latest_version: raw.latest_version,
            update_available: raw.update_available,
            update_notes: raw.update_notes,
            checking_update: raw.checking_update,
            update_deferred: raw.update_deferred,
            update_error: raw.update_error,
            rolled_back: raw.rolled_back,
            active_session_count: raw.active_session_count,
            active_session_label: raw.active_session_label,
            size_label: raw.size_label,
            enabled: raw.enabled,
            run_state: raw.run_state,
            failure_reason: raw.failure_reason,
            permissions: raw.permissions,
            where_items: raw.where_items,
            recall: raw.recall,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAgentOwnPluginDetail {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) marketplace: Option<String>,
    pub(crate) harness: String,
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) agent_name: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) scope: String,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) project_label: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAgentOwnPluginError {
    #[serde(default)]
    pub(crate) agent_name: String,
    #[serde(default)]
    pub(crate) message: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireRemoteDesktopPermissions {
    #[serde(default)]
    pub(crate) screen_recording: bool,
    #[serde(default)]
    pub(crate) accessibility: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNativeExtSettingsWritable {
    #[serde(default)]
    pub(crate) updates_alerts: bool,
    #[serde(default)]
    pub(crate) plan_limits_alerts: bool,
    #[serde(default)]
    pub(crate) island_style: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireNativeExtSettings {
    #[serde(default)]
    pub(crate) island_style: String,
    #[serde(default)]
    pub(crate) updates_alerts: bool,
    #[serde(default)]
    pub(crate) plan_limits_alerts: bool,
    #[serde(default)]
    pub(crate) remote_desktop_quality: String,
    #[serde(default)]
    pub(crate) remote_desktop_auto_lock: bool,
    #[serde(default)]
    pub(crate) remote_desktop_smart_modifiers: bool,
    #[serde(default)]
    pub(crate) remote_desktop_stop_shortcut: String,
    #[serde(default)]
    pub(crate) writable: WireNativeExtSettingsWritable,
}

#[derive(Clone, Debug)]
pub(crate) struct NativeExtOverview {
    pub(crate) local_available: bool,
    pub(crate) host_name: String,
    pub(crate) platform: String,
    pub(crate) native_plugins: Vec<WireNativePlugin>,
    pub(crate) native_plugins_error: Option<String>,
    pub(crate) own_plugins: Vec<WireAgentOwnPluginDetail>,
    pub(crate) own_plugin_errors: Vec<WireAgentOwnPluginError>,
    pub(crate) own_plugins_error: Option<String>,
    pub(crate) settings: Option<WireNativeExtSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverviewPayload {
    action: String,
    #[serde(default)]
    local_available: bool,
    #[serde(default)]
    host_name: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    native_plugins: Vec<RawWireNativePlugin>,
    #[serde(default)]
    native_plugins_error: Option<String>,
    #[serde(default)]
    own_plugins: Vec<WireAgentOwnPluginDetail>,
    #[serde(default)]
    own_plugin_errors: Vec<WireAgentOwnPluginError>,
    #[serde(default)]
    own_plugins_error: Option<String>,
    #[serde(default)]
    settings: Option<WireNativeExtSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetailPayload {
    action: String,
    plugin_id: String,
    #[serde(default)]
    missing: bool,
    #[serde(default)]
    plugin: Option<RawWireNativePlugin>,
    #[serde(default)]
    remote_desktop_permissions: Option<WireRemoteDesktopPermissions>,
    #[serde(default)]
    settings: Option<WireNativeExtSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RefreshOwnPayload {
    action: String,
    #[serde(default)]
    own_plugins: Vec<WireAgentOwnPluginDetail>,
    #[serde(default)]
    own_plugin_errors: Vec<WireAgentOwnPluginError>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MutationPayload {
    action: String,
    #[serde(default)]
    plugin: Option<RawWireNativePlugin>,
    #[serde(default)]
    native_plugins: Vec<RawWireNativePlugin>,
    #[serde(default)]
    needs_session_guard: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateSettingsPayload {
    action: String,
    #[serde(default)]
    settings: Option<WireNativeExtSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PermissionsPayload {
    action: String,
    #[serde(default)]
    remote_desktop_permissions: Option<WireRemoteDesktopPermissions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangedEventPayload {
    event: String,
    #[serde(default)]
    native_plugins: Vec<RawWireNativePlugin>,
}

#[derive(Default)]
pub(crate) struct State {
    bound_row: Option<usize>,
    pub(super) overview: Option<NativeExtOverview>,
    pub(super) overview_error: Option<String>,
    pub(super) selected_plugin_id: Option<String>,
    pub(super) from_overview: bool,
    pub(super) detail_plugin: Option<WireNativePlugin>,
    pub(super) detail_missing: bool,
    pub(super) detail_error: Option<String>,
    pub(super) remote_desktop_permissions: Option<WireRemoteDesktopPermissions>,
    pub(super) harness_filter: OwnHarnessFilter,
    pub(super) filter_input: Option<Entity<InputState>>,
    _filter_sub: Option<Subscription>,
    pub(super) scroll: ScrollHandle,
    pub(super) detail_scroll: ScrollHandle,
    pub(super) install_dialog_plugin_id: Option<String>,
    pub(super) uninstall_dialog_plugin_id: Option<String>,
    pub(super) session_guard_plugin_id: Option<String>,
    pub(super) turn_on_recalled_plugin_id: Option<String>,
    pub(super) action_error: Option<String>,
    pub(super) busy_plugin: Option<(String, BusyAction)>,
    pub(super) overview_loading: bool,
    pub(super) detail_loading: bool,
    pub(super) own_refreshing: bool,
    pub(super) checking_all_updates: bool,
    pub(super) perm_probing: bool,
    pending: HashMap<(usize, u32), PendingRequest>,
}

#[derive(Debug, PartialEq, Eq)]
enum ApplyEffect {
    NotConsumed,
    Updated,
    Notify(String),
}

impl State {
    fn rebind_row(&mut self, row: usize) {
        if self.bound_row == Some(row) {
            return;
        }
        self.reset();
        self.bound_row = Some(row);
    }

    fn reset(&mut self) {
        self.bound_row = None;
        self.overview = None;
        self.overview_error = None;
        self.selected_plugin_id = None;
        self.from_overview = false;
        self.detail_plugin = None;
        self.detail_missing = false;
        self.detail_error = None;
        self.remote_desktop_permissions = None;
        self.harness_filter = OwnHarnessFilter::All;
        self.clear_dialogs();
        self.action_error = None;
        self.busy_plugin = None;
        self.overview_loading = false;
        self.detail_loading = false;
        self.own_refreshing = false;
        self.checking_all_updates = false;
        self.perm_probing = false;
        self.pending.clear();
    }

    fn clear_dialogs(&mut self) {
        self.install_dialog_plugin_id = None;
        self.uninstall_dialog_plugin_id = None;
        self.session_guard_plugin_id = None;
        self.turn_on_recalled_plugin_id = None;
    }

    pub(super) fn find_plugin(&self, id: &str) -> Option<&WireNativePlugin> {
        if self.detail_missing && self.selected_plugin_id.as_deref() == Some(id) {
            return None;
        }
        if let Some(detail) = self.detail_plugin.as_ref()
            && detail.id == id
        {
            return Some(detail);
        }
        self.overview
            .as_ref()
            .and_then(|ov| ov.native_plugins.iter().find(|p| p.id == id))
    }

    pub(super) fn host_name(&self) -> &str {
        self.overview
            .as_ref()
            .map(|ov| ov.host_name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("This computer")
    }

    pub(super) fn platform(&self) -> &str {
        self.overview
            .as_ref()
            .map(|ov| ov.platform.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(if cfg!(target_os = "macos") {
                "darwin"
            } else if cfg!(target_os = "windows") {
                "win32"
            } else {
                "linux"
            })
    }

    pub(super) fn local_available(&self) -> bool {
        self.overview.as_ref().is_some_and(|ov| ov.local_available)
    }

    pub(super) fn busy_action_for(&self, id: &str) -> Option<BusyAction> {
        self.busy_plugin
            .as_ref()
            .and_then(|(pid, act)| (pid == id).then_some(*act))
    }

    pub(super) fn is_plugin_busy(&self, id: &str) -> bool {
        self.busy_action_for(id).is_some()
    }

    pub(crate) fn installed_count(&self) -> usize {
        self.overview.as_ref().map_or(0, |ov| {
            ov.native_plugins
                .iter()
                .filter(|p| p.install_state == "installed")
                .count()
        })
    }

    pub(crate) fn pending_update_count(&self) -> usize {
        self.overview.as_ref().map_or(0, |ov| {
            ov.native_plugins
                .iter()
                .filter(|p| p.install_state == "installed" && p.update_available)
                .count()
        })
    }

    fn sync_native_plugins_list(&mut self, list: Vec<WireNativePlugin>) {
        if let Some(selected_id) = self.selected_plugin_id.as_deref()
            && let Some(updated) = list.iter().find(|p| p.id == selected_id)
        {
            self.detail_plugin = Some(updated.clone());
            self.detail_missing = false;
        }
        if let Some(ov) = self.overview.as_mut() {
            ov.native_plugins = list;
            ov.native_plugins_error = None;
        }
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: &Result<Value, String>,
        zh: bool,
    ) -> ApplyEffect {
        // Consume pushed `nativeext.changed` events without touching other market events.
        if token == 0 {
            if id != 0 || self.bound_row != Some(active_row) {
                return ApplyEffect::NotConsumed;
            }
            let Ok(value) = result else {
                return ApplyEffect::NotConsumed;
            };
            if value.get("event").and_then(Value::as_str) != Some("nativeext.changed") {
                return ApplyEffect::NotConsumed;
            }
            if let Ok(payload) = serde_json::from_value::<ChangedEventPayload>(value.clone())
                && payload.event == "nativeext.changed"
            {
                let plugins: Vec<WireNativePlugin> =
                    payload.native_plugins.into_iter().map(Into::into).collect();
                self.sync_native_plugins_list(plugins);
                return ApplyEffect::Updated;
            }
            return ApplyEffect::Updated;
        }

        let Some(request) = self.pending.remove(&(id, token)) else {
            return ApplyEffect::NotConsumed;
        };

        let active_matches = self.bound_row == Some(id) && active_row == id;
        if !active_matches {
            return ApplyEffect::Updated;
        }

        match request {
            PendingRequest::Overview => {
                self.overview_loading = false;
                match result {
                    Ok(val) => match serde_json::from_value::<OverviewPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.overview" => {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            if let Some(selected_id) = self.selected_plugin_id.as_deref()
                                && let Some(found) = plugins.iter().find(|p| p.id == selected_id)
                            {
                                self.detail_plugin = Some(found.clone());
                                self.detail_missing = false;
                            }
                            self.overview = Some(NativeExtOverview {
                                local_available: payload.local_available,
                                host_name: payload.host_name,
                                platform: payload.platform,
                                native_plugins: plugins,
                                native_plugins_error: payload.native_plugins_error,
                                own_plugins: payload.own_plugins,
                                own_plugin_errors: payload.own_plugin_errors,
                                own_plugins_error: payload.own_plugins_error,
                                settings: payload.settings,
                            });
                            self.overview_error = None;
                        }
                        _ => self.overview_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.overview_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::Detail { plugin_id } => {
                if self.selected_plugin_id.as_deref() != Some(plugin_id.as_str()) {
                    return ApplyEffect::Updated;
                }
                self.detail_loading = false;
                match result {
                    Ok(val) => match serde_json::from_value::<DetailPayload>(val.clone()) {
                        Ok(payload)
                            if payload.action == "nativeext.detail"
                                && payload.plugin_id == plugin_id
                                && payload.plugin.as_ref().map_or(payload.missing, |p| {
                                    !payload.missing && p.id == plugin_id
                                }) =>
                        {
                            self.detail_missing = payload.missing;
                            self.detail_plugin = payload.plugin.map(Into::into);
                            self.remote_desktop_permissions = payload.remote_desktop_permissions;
                            if let Some(settings) = payload.settings
                                && let Some(ov) = self.overview.as_mut()
                            {
                                ov.settings = Some(settings);
                            }
                            self.detail_error = None;
                        }
                        _ => self.detail_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.detail_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::RefreshOwn => {
                self.own_refreshing = false;
                match result {
                    Ok(val) => match serde_json::from_value::<RefreshOwnPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.refreshOwn" => {
                            if let Some(ov) = self.overview.as_mut() {
                                ov.own_plugins = payload.own_plugins;
                                ov.own_plugin_errors = payload.own_plugin_errors;
                                ov.own_plugins_error = None;
                            }
                        }
                        _ => {
                            if let Some(ov) = self.overview.as_mut() {
                                ov.own_plugins_error = Some("request_failed".to_owned());
                            }
                        }
                    },
                    Err(code) => {
                        if let Some(ov) = self.overview.as_mut() {
                            ov.own_plugins_error = Some(code.clone());
                        }
                    }
                }
                ApplyEffect::Updated
            }
            PendingRequest::Install { plugin_id } => {
                self.clear_busy(&plugin_id);
                self.install_dialog_plugin_id = None;
                match result {
                    Ok(val) => match serde_json::from_value::<MutationPayload>(val.clone()) {
                        Ok(payload)
                            if payload.action == "nativeext.install"
                                && payload.plugin.as_ref().is_some_and(|plugin| {
                                    plugin.id == plugin_id && plugin.install_state == "installed"
                                }) =>
                        {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            let title = payload
                                .plugin
                                .as_ref()
                                .map(|p| p.title.clone())
                                .unwrap_or_else(|| plugin_id.clone());
                            self.sync_native_plugins_list(plugins);
                            self.action_error = None;
                            return ApplyEffect::Notify(if zh {
                                format!("已安装：{title}")
                            } else {
                                format!("Installed {title}")
                            });
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::SetEnabled { plugin_id } => {
                self.clear_busy(&plugin_id);
                self.turn_on_recalled_plugin_id = None;
                match result {
                    Ok(val) => match serde_json::from_value::<MutationPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.setEnabled" => {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            self.sync_native_plugins_list(plugins);
                            self.action_error = None;
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::Restart { plugin_id } => {
                self.clear_busy(&plugin_id);
                match result {
                    Ok(val) => match serde_json::from_value::<MutationPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.restart" => {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            let title = payload
                                .plugin
                                .as_ref()
                                .map(|p| p.title.clone())
                                .unwrap_or_else(|| plugin_id.clone());
                            self.sync_native_plugins_list(plugins);
                            self.action_error = None;
                            return ApplyEffect::Notify(if zh {
                                format!("已重启：{title}")
                            } else {
                                format!("Restarted {title}")
                            });
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::CheckUpdates { plugin_id } => {
                if let Some(pid) = plugin_id.as_deref() {
                    self.clear_busy(pid);
                } else {
                    self.checking_all_updates = false;
                }
                match result {
                    Ok(val) => match serde_json::from_value::<MutationPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.checkUpdates" => {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            let single = payload.plugin.map(WireNativePlugin::from);
                            self.sync_native_plugins_list(plugins);
                            self.action_error = None;
                            if let Some(p) = single {
                                if p.update_available
                                    && let Some(ver) = p.latest_version.as_deref()
                                {
                                    return ApplyEffect::Notify(if zh {
                                        format!("{} 有可用更新 v{ver}", p.title)
                                    } else {
                                        format!("Update v{ver} available for {}", p.title)
                                    });
                                }
                                return ApplyEffect::Notify(if zh {
                                    format!("{} 已是最新版本", p.title)
                                } else {
                                    format!("{} is up to date", p.title)
                                });
                            }
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::Update { plugin_id } => {
                self.clear_busy(&plugin_id);
                self.session_guard_plugin_id = None;
                match result {
                    Ok(val) => match serde_json::from_value::<MutationPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.update" => {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            let updated = payload.plugin.map(WireNativePlugin::from);
                            self.sync_native_plugins_list(plugins);
                            self.action_error = None;
                            if payload.needs_session_guard {
                                self.session_guard_plugin_id = Some(plugin_id);
                                return ApplyEffect::Updated;
                            }
                            if let Some(p) = updated {
                                let ver =
                                    p.installed_version.as_deref().unwrap_or(p.version.as_str());
                                return ApplyEffect::Notify(if zh {
                                    format!("{} 已更新至 v{ver}", p.title)
                                } else {
                                    format!("Updated {} to v{ver}", p.title)
                                });
                            }
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::DeferUpdate { plugin_id } => {
                self.clear_busy(&plugin_id);
                self.session_guard_plugin_id = None;
                match result {
                    Ok(val) => match serde_json::from_value::<MutationPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.deferUpdate" => {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            let deferred =
                                payload.plugin.as_ref().is_some_and(|p| p.update_deferred);
                            let title = payload
                                .plugin
                                .as_ref()
                                .map(|p| p.title.clone())
                                .unwrap_or_else(|| plugin_id.clone());
                            self.sync_native_plugins_list(plugins);
                            self.action_error = None;
                            if deferred {
                                return ApplyEffect::Notify(if zh {
                                    format!("已排队：断开连接后自动更新 {title}")
                                } else {
                                    format!("{title} will update after disconnect")
                                });
                            }
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::Rollback { plugin_id } => {
                self.clear_busy(&plugin_id);
                match result {
                    Ok(val) => match serde_json::from_value::<MutationPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.rollback" => {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            let rolled = payload.plugin.map(WireNativePlugin::from);
                            self.sync_native_plugins_list(plugins);
                            self.action_error = None;
                            if let Some(p) = rolled {
                                let ver =
                                    p.installed_version.as_deref().unwrap_or(p.version.as_str());
                                return ApplyEffect::Notify(if zh {
                                    format!("{} 已回滚至 v{ver}", p.title)
                                } else {
                                    format!("Rolled back {} to v{ver}", p.title)
                                });
                            }
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::Uninstall { plugin_id } => {
                self.clear_busy(&plugin_id);
                self.uninstall_dialog_plugin_id = None;
                match result {
                    Ok(val) => match serde_json::from_value::<MutationPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.uninstall" => {
                            let plugins: Vec<WireNativePlugin> =
                                payload.native_plugins.into_iter().map(Into::into).collect();
                            let title = payload
                                .plugin
                                .as_ref()
                                .map(|p| p.title.clone())
                                .unwrap_or_else(|| plugin_id.clone());
                            self.sync_native_plugins_list(plugins);
                            self.remote_desktop_permissions = None;
                            self.action_error = None;
                            return ApplyEffect::Notify(if zh {
                                format!("已卸载：{title}")
                            } else {
                                format!("Uninstalled {title}")
                            });
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::UpdateSettings { plugin_id } => {
                self.clear_busy(&plugin_id);
                match result {
                    Ok(val) => match serde_json::from_value::<UpdateSettingsPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.updateSettings" => {
                            if let Some(settings) = payload.settings
                                && let Some(ov) = self.overview.as_mut()
                            {
                                ov.settings = Some(settings);
                            }
                            self.action_error = None;
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::ProbePermissions => {
                self.perm_probing = false;
                if let Ok(val) = result
                    && let Ok(payload) = serde_json::from_value::<PermissionsPayload>(val.clone())
                    && payload.action == "nativeext.probePermissions"
                {
                    self.remote_desktop_permissions = payload.remote_desktop_permissions;
                }
                ApplyEffect::Updated
            }
            PendingRequest::RequestPermission { plugin_id } => {
                self.clear_busy(&plugin_id);
                match result {
                    Ok(val) => match serde_json::from_value::<PermissionsPayload>(val.clone()) {
                        Ok(payload) if payload.action == "nativeext.requestPermission" => {
                            self.remote_desktop_permissions = payload.remote_desktop_permissions;
                            self.action_error = None;
                        }
                        _ => self.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
        }
    }

    fn clear_busy(&mut self, plugin_id: &str) {
        if self
            .busy_plugin
            .as_ref()
            .is_some_and(|(pid, _)| pid == plugin_id)
        {
            self.busy_plugin = None;
        }
    }
}

pub(super) fn nativeext_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "session_busy" => t.tr(
            "Another native extension task is currently running. Wait for it to finish and try again.",
            "另一项原生扩展操作正在进行中，请稍候完成后再试。",
        ),
        "operation_restricted" => t.tr(
            "This action is only available on this computer for supported native plugins.",
            "此操作仅支持在本机受支持的原生插件上执行。",
        ),
        _ => market_error_label(code, t),
    }
}

impl Workbench {
    pub(super) fn ensure_nativeext_filter_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.nativeext.filter_input.clone() {
            return existing;
        }
        let ph = self.theme.tr(
            "Filter native & agent plugins…",
            "筛选原生扩展与智能体插件…",
        );
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &input,
            window,
            |_this, _input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        self.live_market.nativeext.filter_input = Some(input.clone());
        self.live_market.nativeext._filter_sub = Some(sub);
        input
    }

    /// Opens the standalone Native & Agent Plugins overview page and loads current state.
    pub(crate) fn open_market_nativeext(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.live_market.nativeext.rebind_row(self.active);
        self.live_market.nativeext.clear_dialogs();
        self.live_market.nativeext.selected_plugin_id = None;
        self.live_market.nativeext.from_overview = false;
        self.live_market.nativeext.detail_loading = false;
        self.live_market.nativeext.detail_plugin = None;
        self.live_market.nativeext.detail_missing = false;
        self.live_market.nativeext.detail_error = None;
        self.live_market.nativeext.action_error = None;
        let _ = self.ensure_nativeext_filter_input(window, cx);
        if self.live_market.nativeext.overview.is_none()
            && !self.live_market.nativeext.overview_loading
        {
            self.request_nativeext_overview(false, cx);
        }
        cx.notify();
    }

    /// Opens directly into a Tier 3 native plugin home page (e.g., `sh.kettu.remote-desktop`).
    pub(crate) fn open_market_nativeext_plugin(
        &mut self,
        plugin_id: impl Into<String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plugin_id = plugin_id.into();
        self.live_market.nativeext.rebind_row(self.active);
        self.live_market.nativeext.clear_dialogs();
        self.live_market.nativeext.from_overview = self.live_market.extension_panel
            == Some(ExtensionPanel::Native)
            && self.live_market.nativeext.selected_plugin_id.is_none();
        // Remote Desktop already embeds this page under its own breadcrumb.
        if plugin_id != "sh.kettu.remote-desktop"
            || self.live_market.active_detail != Some(LiveDetailTarget::RemoteDesktop)
        {
            self.live_market.extension_panel = Some(ExtensionPanel::Native);
        }
        self.live_market.nativeext.detail_scroll = ScrollHandle::new();
        self.live_market.nativeext.selected_plugin_id = Some(plugin_id.clone());
        self.live_market.nativeext.detail_missing = false;
        self.live_market.nativeext.detail_error = None;
        self.live_market.nativeext.action_error = None;
        self.live_market.nativeext.detail_plugin = self
            .live_market
            .nativeext
            .overview
            .as_ref()
            .and_then(|ov| ov.native_plugins.iter().find(|p| p.id == plugin_id))
            .cloned();
        if self.live_market.nativeext.overview.is_none()
            && !self.live_market.nativeext.overview_loading
        {
            self.request_nativeext_overview(false, cx);
        }
        if !self.is_remote_workspace() {
            self.request_nativeext_detail(plugin_id, cx);
        }
        cx.notify();
    }

    /// Refreshes Tier 3 native plugins and optionally forces a fresh `market.ownPlugins` read.
    pub(crate) fn refresh_market_nativeext(&mut self, refresh_own: bool, cx: &mut Context<Self>) {
        self.live_market.nativeext.rebind_row(self.active);
        self.request_nativeext_overview(refresh_own, cx);
        if let Some(pid) = self.live_market.nativeext.selected_plugin_id.clone()
            && !self.is_remote_workspace()
        {
            self.request_nativeext_detail(pid, cx);
        }
        cx.notify();
    }

    /// Count of installed Tier 3 native plugins on this computer.
    pub(crate) fn market_nativeext_installed_count(&self) -> usize {
        self.live_market.nativeext.installed_count()
    }

    /// Count of installed Tier 3 native plugins with an available update.
    pub(crate) fn market_nativeext_pending_update_count(&self) -> usize {
        self.live_market.nativeext.pending_update_count()
    }

    /// Receives responses and push events for the `nativeext.*` market namespace.
    /// Consumes ONLY pending tokens owned by `nativeext` and `nativeext.changed` push events;
    /// returns `false` for everything else.
    pub(crate) fn receive_market_nativeext(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.live_market.nativeext.apply_response(
            id,
            token,
            self.active,
            result,
            self.theme.zh,
        ) {
            ApplyEffect::NotConsumed => false,
            ApplyEffect::Updated => {
                cx.notify();
                true
            }
            ApplyEffect::Notify(message) => {
                self.notice(message, cx);
                cx.notify();
                true
            }
        }
    }

    /// Renders the standalone Native & Agent Plugins view or selected Tier 3 Plugin Home.
    pub(crate) fn render_market_nativeext(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.live_market.nativeext.rebind_row(self.active);
        if self.live_market.nativeext.overview.is_none()
            && self.live_market.nativeext.overview_error.is_none()
            && !self.live_market.nativeext.overview_loading
        {
            self.request_nativeext_overview(false, cx);
        }
        self.render_nativeext_root(window, cx)
    }

    pub(super) fn request_nativeext_overview(&mut self, refresh_own: bool, cx: &mut Context<Self>) {
        let id = self.active;
        // Discovery also starts this request before the native panel has been opened.
        self.live_market.nativeext.rebind_row(id);
        let payload = if refresh_own {
            json!({ "action": "nativeext.overview", "refreshOwn": true })
        } else {
            json!({ "action": "nativeext.overview" })
        };
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.overview_loading = true;
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::Overview);
        } else {
            self.live_market.nativeext.overview_error = Some("request_failed".into());
        }
    }

    pub(super) fn request_nativeext_detail(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        let id = self.active;
        self.live_market
            .nativeext
            .pending
            .retain(|_, request| !matches!(request, PendingRequest::Detail { .. }));
        let payload = json!({ "action": "nativeext.detail", "pluginId": plugin_id });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.detail_loading = true;
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::Detail { plugin_id });
        } else {
            self.live_market.nativeext.detail_loading = false;
            self.live_market.nativeext.detail_error = Some("request_failed".into());
        }
    }

    pub(super) fn request_nativeext_refresh_own(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        let payload = json!({ "action": "nativeext.refreshOwn" });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.own_refreshing = true;
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::RefreshOwn);
        }
    }

    pub(super) fn request_nativeext_install(
        &mut self,
        plugin_id: String,
        accept_recall: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let state = &self.live_market.nativeext;
        if state.install_dialog_plugin_id.as_deref() != Some(plugin_id.as_str())
            || state.busy_plugin.is_some()
        {
            return;
        }
        if self.is_remote_workspace()
            || !state.local_available()
            || !state.find_plugin(&plugin_id).is_some_and(|plugin| {
                // The failure banner offers a signed reinstall for damaged installations.
                plugin.compatible
                    && (matches!(plugin.install_state.as_str(), "not-installed" | "error")
                        || (plugin.install_state == "installed"
                            && (plugin.run_state == "failed" || plugin.update_error.is_some())))
            })
        {
            self.live_market.nativeext.install_dialog_plugin_id = None;
            self.live_market.nativeext.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        let id = self.active;
        let payload = if let Some(recall_id) = accept_recall {
            json!({
                "action": "nativeext.install",
                "pluginId": plugin_id,
                "confirmed": true,
                "acceptRecall": recall_id,
            })
        } else {
            json!({
                "action": "nativeext.install",
                "pluginId": plugin_id,
                "confirmed": true,
            })
        };
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.install_dialog_plugin_id = None;
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin = Some((plugin_id.clone(), BusyAction::Install));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::Install { plugin_id });
        } else {
            self.live_market.nativeext.install_dialog_plugin_id = None;
            self.live_market.nativeext.action_error = Some("request_failed".into());
        }
    }

    pub(super) fn request_nativeext_set_enabled(
        &mut self,
        plugin_id: String,
        enabled: bool,
        accept_recall: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if enabled
            && accept_recall.is_none()
            && self
                .live_market
                .nativeext
                .find_plugin(&plugin_id)
                .and_then(|p| p.recall.as_ref())
                .is_some_and(|r| r.stopped)
        {
            self.live_market.nativeext.turn_on_recalled_plugin_id = Some(plugin_id);
            cx.notify();
            return;
        }
        let id = self.active;
        let payload = if let Some(recall_id) = accept_recall {
            json!({
                "action": "nativeext.setEnabled",
                "pluginId": plugin_id,
                "enabled": enabled,
                "acceptRecall": recall_id,
            })
        } else {
            json!({
                "action": "nativeext.setEnabled",
                "pluginId": plugin_id,
                "enabled": enabled,
            })
        };
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.turn_on_recalled_plugin_id = None;
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin = Some((plugin_id.clone(), BusyAction::Toggle));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::SetEnabled { plugin_id });
        }
    }

    pub(super) fn request_nativeext_restart(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        let id = self.active;
        let payload = json!({
            "action": "nativeext.restart",
            "pluginId": plugin_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin = Some((plugin_id.clone(), BusyAction::Restart));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::Restart { plugin_id });
        }
    }

    pub(super) fn request_nativeext_check_updates(
        &mut self,
        plugin_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let payload = match plugin_id.as_deref() {
            Some(pid) => json!({ "action": "nativeext.checkUpdates", "pluginId": pid }),
            None => json!({ "action": "nativeext.checkUpdates" }),
        };
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.action_error = None;
            if let Some(pid) = plugin_id.as_ref() {
                self.live_market.nativeext.busy_plugin =
                    Some((pid.clone(), BusyAction::CheckUpdates));
            } else {
                self.live_market.nativeext.checking_all_updates = true;
            }
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::CheckUpdates { plugin_id });
        }
    }

    pub(super) fn request_nativeext_update(
        &mut self,
        plugin_id: String,
        force_disconnect: bool,
        cx: &mut Context<Self>,
    ) {
        if !force_disconnect
            && self
                .live_market
                .nativeext
                .find_plugin(&plugin_id)
                .is_some_and(|p| p.active_session_count > 0)
        {
            self.live_market.nativeext.session_guard_plugin_id = Some(plugin_id);
            cx.notify();
            return;
        }
        let id = self.active;
        let payload = if force_disconnect {
            json!({
                "action": "nativeext.update",
                "pluginId": plugin_id,
                "forceDisconnect": true,
            })
        } else {
            json!({
                "action": "nativeext.update",
                "pluginId": plugin_id,
            })
        };
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.session_guard_plugin_id = None;
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin = Some((plugin_id.clone(), BusyAction::Update));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::Update { plugin_id });
        }
    }

    pub(super) fn request_nativeext_defer_update(
        &mut self,
        plugin_id: String,
        defer: bool,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let payload = json!({
            "action": "nativeext.deferUpdate",
            "pluginId": plugin_id,
            "defer": defer,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.session_guard_plugin_id = None;
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin =
                Some((plugin_id.clone(), BusyAction::DeferUpdate));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::DeferUpdate { plugin_id });
        }
    }

    pub(super) fn request_nativeext_rollback(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        let id = self.active;
        let payload = json!({
            "action": "nativeext.rollback",
            "pluginId": plugin_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin =
                Some((plugin_id.clone(), BusyAction::Rollback));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::Rollback { plugin_id });
        }
    }

    pub(super) fn request_nativeext_uninstall(
        &mut self,
        plugin_id: String,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let payload = json!({
            "action": "nativeext.uninstall",
            "pluginId": plugin_id,
            "confirmed": true,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.uninstall_dialog_plugin_id = None;
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin =
                Some((plugin_id.clone(), BusyAction::Uninstall));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::Uninstall { plugin_id });
        }
    }

    pub(super) fn request_nativeext_update_settings(
        &mut self,
        plugin_id: String,
        updates: Option<bool>,
        plan_limits: Option<bool>,
        island_style: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let mut obj = serde_json::Map::new();
        obj.insert(
            "action".to_owned(),
            Value::String("nativeext.updateSettings".to_owned()),
        );
        obj.insert("pluginId".to_owned(), Value::String(plugin_id.clone()));
        if let Some(v) = updates {
            obj.insert("updates".to_owned(), Value::Bool(v));
        }
        if let Some(v) = plan_limits {
            obj.insert("planLimits".to_owned(), Value::Bool(v));
        }
        if let Some(v) = island_style {
            obj.insert("islandStyle".to_owned(), Value::String(v.to_owned()));
        }
        if let Some(token) = self.send_service("market", id, Value::Object(obj), cx) {
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin =
                Some((plugin_id.clone(), BusyAction::UpdateSettings));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::UpdateSettings { plugin_id });
        }
    }

    pub(super) fn request_nativeext_probe_permissions(
        &mut self,
        plugin_id: String,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let payload = json!({
            "action": "nativeext.probePermissions",
            "pluginId": plugin_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.perm_probing = true;
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::ProbePermissions);
        }
    }

    pub(super) fn request_nativeext_request_permission(
        &mut self,
        plugin_id: String,
        permission: &'static str,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let payload = json!({
            "action": "nativeext.requestPermission",
            "pluginId": plugin_id,
            "permission": permission,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.nativeext.action_error = None;
            self.live_market.nativeext.busy_plugin =
                Some((plugin_id.clone(), BusyAction::RequestPermission));
            self.live_market
                .nativeext
                .pending
                .insert((id, token), PendingRequest::RequestPermission { plugin_id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_ack_requires_the_requested_plugin_to_be_installed() {
        let mut state = State::default();
        state.rebind_row(0);
        for (id, status) in [("expected", "error"), ("other", "installed")] {
            state.busy_plugin = Some(("expected".into(), BusyAction::Install));
            state.pending.insert(
                (0, 1),
                PendingRequest::Install {
                    plugin_id: "expected".into(),
                },
            );
            let reply = json!({
                "action":"nativeext.install",
                "plugin":sample_plugin_json(id, "Plugin", status, false, false, 0),
                "nativePlugins":[]
            });
            assert_eq!(
                state.apply_response(0, 1, 0, &Ok(reply), false),
                ApplyEffect::Updated
            );
            assert_eq!(state.action_error.as_deref(), Some("request_failed"));
            assert!(state.busy_plugin.is_none());
            assert_eq!(state.installed_count(), 0);
        }
    }

    fn sample_plugin_json(
        id: &str,
        title: &str,
        install_state: &str,
        enabled: bool,
        update_available: bool,
        active_session_count: usize,
    ) -> Value {
        let mut sample = json!({
            "id": id,
            "name": title,
            "title": title,
            "summary": "Official Tier 3 helper",
            "description": "Signed native desktop helper",
            "publisher": "Kettu",
            "official": true,
            "category": "desktop",
            "version": "1.0.0",
            "license": "AGPL-3.0",
            "platformLabel": "macOS / Windows",
            "compatible": true,
            "headless": false,
            "onDemand": id == "sh.kettu.protocol-bridge",
            "sharesScreen": id == "sh.kettu.remote-desktop",
            "isDynamicIsland": id == "sh.kettu.dynamic-island",
        });
        let mut details = json!({
            "installState": install_state,
            "installProgress": null,
            "installError": null,
            "installedVersion": if install_state == "installed" { Value::String("1.0.0".to_owned()) } else { Value::Null },
            "previousVersion": null,
            "latestVersion": if update_available { Value::String("1.1.0".to_owned()) } else { Value::Null },
            "updateAvailable": update_available,
            "updateNotes": if update_available { Value::String("Performance update".to_owned()) } else { Value::Null },
            "checkingUpdate": false,
            "updateDeferred": false,
            "updateError": null,
            "updatedAt": null,
            "rolledBack": false,
            "lastCheckedAt": null,
            "activeSessionCount": active_session_count,
            "activeSessionLabel": if active_session_count > 0 { Value::String("iPhone".to_owned()) } else { Value::Null },
            "diskBytes": 1_500_000,
            "sizeBytes": 1_500_000,
            "sizeLabel": "1.4 MB",
            "enabled": enabled,
            "runState": if enabled { "running" } else { "off" },
            "failureReason": null,
            "runDetail": null,
            "permissions": {
                "transport": "stdio-json",
                "tccPermissions": ["Screen Recording", "Accessibility"],
                "notarized": true,
                "sha256Verified": install_state == "installed",
                "signingIdentity": "KettuAI · Team 5PY8L3B2PV",
                "title": "Screen capture & input control",
                "description": "Local opt-in required",
                "declared": [
                    { "permission": "remote.stream", "risk": "high", "isNetwork": false }
                ]
            },
            "where": [
                {
                    "id": "host-menu",
                    "icon": "laptop",
                    "title": "Host menu",
                    "description": "Shows Remote Desktop entry",
                    "badge": if enabled { "active" } else { "off" }
                }
            ]
        });
        sample
            .as_object_mut()
            .unwrap()
            .append(details.as_object_mut().unwrap());
        sample
    }

    #[test]
    fn unrelated_tokens_and_push_events_are_not_consumed() {
        let mut state = State::default();
        state.rebind_row(2);
        state.pending.insert((2, 10), PendingRequest::Overview);

        // Unrelated token returns NotConsumed and leaves pending intact.
        assert_eq!(
            state.apply_response(2, 99, 2, &Ok(json!({ "action": "overview" })), false),
            ApplyEffect::NotConsumed
        );
        assert!(state.pending.contains_key(&(2, 10)));

        // Unrelated push event (e.g., market `discover`) returns NotConsumed.
        assert_eq!(
            state.apply_response(
                0,
                0,
                2,
                &Ok(json!({ "event": "discover", "source": "catalog" })),
                false,
            ),
            ApplyEffect::NotConsumed
        );
    }

    #[test]
    fn overview_and_live_push_update_counts_and_detail() {
        let mut state = State::default();
        state.rebind_row(1);
        state.selected_plugin_id = Some("sh.kettu.remote-desktop".to_owned());
        state.pending.insert((1, 7), PendingRequest::Overview);

        let payload = json!({
            "action": "nativeext.overview",
            "localAvailable": true,
            "hostName": "Studio Mac",
            "platform": "darwin",
            "arch": "arm64",
            "nativePlugins": [
                sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", true, true, 0),
                sample_plugin_json("sh.kettu.protocol-bridge", "Protocol converter", "not-installed", false, false, 0)
            ],
            "nativePluginsError": null,
            "ownPlugins": [
                {
                    "id": "linear@anthropic",
                    "name": "linear",
                    "marketplace": "anthropic",
                    "harness": "claude-code",
                    "agentId": "claude-code",
                    "agentName": "Claude Code",
                    "version": "1.2.0",
                    "scope": "project",
                    "enabled": true,
                    "projectLabel": "my-app"
                }
            ],
            "ownPluginErrors": [],
            "ownPluginsError": null,
            "settings": null
        });

        assert_eq!(
            state.apply_response(1, 7, 1, &Ok(payload), false),
            ApplyEffect::Updated
        );
        assert_eq!(state.installed_count(), 1);
        assert_eq!(state.pending_update_count(), 1);
        assert_eq!(
            state.detail_plugin.as_ref().map(|p| p.id.as_str()),
            Some("sh.kettu.remote-desktop")
        );
        assert_eq!(
            state.detail_plugin.as_ref().map(|p| p.where_items.len()),
            Some(1)
        );

        // Push event updates both overview list and selected detail.
        let push = json!({
            "event": "nativeext.changed",
            "nativePlugins": [
                sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", false, false, 0)
            ]
        });
        assert_eq!(
            state.apply_response(0, 0, 1, &Ok(push), false),
            ApplyEffect::Updated
        );
        assert_eq!(state.pending_update_count(), 0);
        assert_eq!(state.detail_plugin.as_ref().map(|p| p.enabled), Some(false));
    }

    #[test]
    fn update_session_guard_and_uninstall_transitions() {
        let mut state = State::default();
        state.rebind_row(0);
        state.overview = Some(NativeExtOverview {
            local_available: true,
            host_name: "Dev Box".to_owned(),
            platform: "win32".to_owned(),
            native_plugins: vec![],
            native_plugins_error: None,
            own_plugins: vec![],
            own_plugin_errors: vec![],
            own_plugins_error: None,
            settings: None,
        });

        state.pending.insert(
            (0, 15),
            PendingRequest::Update {
                plugin_id: "sh.kettu.remote-desktop".to_owned(),
            },
        );
        let guard_res = json!({
            "action": "nativeext.update",
            "needsSessionGuard": true,
            "plugin": sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", true, true, 1),
            "nativePlugins": [
                sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", true, true, 1)
            ]
        });
        assert_eq!(
            state.apply_response(0, 15, 0, &Ok(guard_res), false),
            ApplyEffect::Updated
        );
        assert_eq!(
            state.session_guard_plugin_id.as_deref(),
            Some("sh.kettu.remote-desktop")
        );

        // Uninstall clears dialog & updates state.
        state.uninstall_dialog_plugin_id = Some("sh.kettu.remote-desktop".to_owned());
        state.pending.insert(
            (0, 16),
            PendingRequest::Uninstall {
                plugin_id: "sh.kettu.remote-desktop".to_owned(),
            },
        );
        let uninstall_res = json!({
            "action": "nativeext.uninstall",
            "plugin": sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "not-installed", false, false, 0),
            "nativePlugins": [
                sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "not-installed", false, false, 0)
            ]
        });
        assert_eq!(
            state.apply_response(0, 16, 0, &Ok(uninstall_res), true),
            ApplyEffect::Notify("已卸载：Remote Desktop".to_owned())
        );
        assert!(state.uninstall_dialog_plugin_id.is_none());
        assert_eq!(state.installed_count(), 0);
    }

    #[test]
    fn rebinding_row_clears_stale_pending_and_dialogs() {
        let mut state = State::default();
        state.rebind_row(0);
        state.pending.insert((0, 1), PendingRequest::Overview);
        state.install_dialog_plugin_id = Some("sh.kettu.remote-desktop".to_owned());

        state.rebind_row(1);
        assert!(state.pending.is_empty());
        assert!(state.install_dialog_plugin_id.is_none());
        assert_eq!(
            state.apply_response(
                0,
                1,
                1,
                &Ok(json!({ "action": "nativeext.overview" })),
                false
            ),
            ApplyEffect::NotConsumed
        );
    }

    #[test]
    fn recall_metadata_deserializes_from_overview() {
        let mut state = State::default();
        state.rebind_row(0);
        state.pending.insert((0, 3), PendingRequest::Overview);

        let mut plugin = sample_plugin_json(
            "sh.kettu.dynamic-island",
            "Dynamic Island",
            "installed",
            false,
            false,
            0,
        );
        plugin["recall"] = json!({
            "id": "recall-001",
            "reason": "Security advisory",
            "advice": "Uninstall immediately",
            "recalledAt": 1_760_000_000_000u64,
            "stopped": true
        });
        let payload = json!({
            "action": "nativeext.overview",
            "localAvailable": true,
            "hostName": "Studio Mac",
            "platform": "darwin",
            "nativePlugins": [plugin],
            "nativePluginsError": null,
            "ownPlugins": [],
            "ownPluginErrors": [],
            "ownPluginsError": null,
            "settings": null
        });
        assert_eq!(
            state.apply_response(0, 3, 0, &Ok(payload), false),
            ApplyEffect::Updated
        );
        let rec = state
            .find_plugin("sh.kettu.dynamic-island")
            .and_then(|p| p.recall.as_ref())
            .expect("recall should deserialize");
        assert_eq!(rec.id, "recall-001");
        assert!(rec.stopped);
        assert_eq!(rec.advice.as_deref(), Some("Uninstall immediately"));
    }

    #[test]
    fn install_toggle_restart_defer_and_rollback_transitions_sync_state() {
        let mut state = State::default();
        state.rebind_row(0);
        state.overview = Some(NativeExtOverview {
            local_available: true,
            host_name: "Dev Box".to_owned(),
            platform: "win32".to_owned(),
            native_plugins: vec![],
            native_plugins_error: None,
            own_plugins: vec![],
            own_plugin_errors: vec![],
            own_plugins_error: None,
            settings: None,
        });

        // Install
        state.busy_plugin = Some(("sh.kettu.remote-desktop".to_owned(), BusyAction::Install));
        state.pending.insert(
            (0, 21),
            PendingRequest::Install {
                plugin_id: "sh.kettu.remote-desktop".to_owned(),
            },
        );
        let install_res = json!({
            "action": "nativeext.install",
            "plugin": sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", false, false, 0),
            "nativePlugins": [
                sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", false, false, 0)
            ]
        });
        assert_eq!(
            state.apply_response(0, 21, 0, &Ok(install_res), false),
            ApplyEffect::Notify("Installed Remote Desktop".to_owned())
        );
        assert!(state.busy_plugin.is_none());
        assert_eq!(state.installed_count(), 1);

        // SetEnabled -> running
        state.pending.insert(
            (0, 22),
            PendingRequest::SetEnabled {
                plugin_id: "sh.kettu.remote-desktop".to_owned(),
            },
        );
        let enable_res = json!({
            "action": "nativeext.setEnabled",
            "plugin": sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", true, true, 0),
            "nativePlugins": [
                sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", true, true, 0)
            ]
        });
        assert_eq!(
            state.apply_response(0, 22, 0, &Ok(enable_res), false),
            ApplyEffect::Updated
        );
        assert_eq!(state.pending_update_count(), 1);
        assert_eq!(
            state
                .find_plugin("sh.kettu.remote-desktop")
                .map(|p| (p.enabled, p.run_state.as_str())),
            Some((true, "running"))
        );

        // Restart
        state.pending.insert(
            (0, 23),
            PendingRequest::Restart {
                plugin_id: "sh.kettu.remote-desktop".to_owned(),
            },
        );
        let restart_res = json!({
            "action": "nativeext.restart",
            "plugin": sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", true, true, 0),
            "nativePlugins": [
                sample_plugin_json("sh.kettu.remote-desktop", "Remote Desktop", "installed", true, true, 0)
            ]
        });
        assert_eq!(
            state.apply_response(0, 23, 0, &Ok(restart_res), false),
            ApplyEffect::Notify("Restarted Remote Desktop".to_owned())
        );

        // DeferUpdate
        let mut deferred_plugin = sample_plugin_json(
            "sh.kettu.remote-desktop",
            "Remote Desktop",
            "installed",
            true,
            true,
            1,
        );
        deferred_plugin["updateDeferred"] = Value::Bool(true);
        state.pending.insert(
            (0, 24),
            PendingRequest::DeferUpdate {
                plugin_id: "sh.kettu.remote-desktop".to_owned(),
            },
        );
        let defer_res = json!({
            "action": "nativeext.deferUpdate",
            "plugin": deferred_plugin.clone(),
            "nativePlugins": [deferred_plugin]
        });
        assert_eq!(
            state.apply_response(0, 24, 0, &Ok(defer_res), false),
            ApplyEffect::Notify("Remote Desktop will update after disconnect".to_owned())
        );

        // Rollback
        let mut rolled_plugin = sample_plugin_json(
            "sh.kettu.remote-desktop",
            "Remote Desktop",
            "installed",
            true,
            false,
            0,
        );
        rolled_plugin["installedVersion"] = Value::String("0.9.0".to_owned());
        rolled_plugin["rolledBack"] = Value::Bool(true);
        state.pending.insert(
            (0, 25),
            PendingRequest::Rollback {
                plugin_id: "sh.kettu.remote-desktop".to_owned(),
            },
        );
        let rollback_res = json!({
            "action": "nativeext.rollback",
            "plugin": rolled_plugin.clone(),
            "nativePlugins": [rolled_plugin]
        });
        assert_eq!(
            state.apply_response(0, 25, 0, &Ok(rollback_res), false),
            ApplyEffect::Notify("Rolled back Remote Desktop to v0.9.0".to_owned())
        );
        assert_eq!(state.pending_update_count(), 0);
    }

    #[test]
    fn permission_label_maps_known_and_fallback_capabilities() {
        let t_en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let (known_title, _) = view::permission_label("remote.stream", t_en);
        assert_eq!(known_title, "Screen streaming");
        let (fallback_title, fallback_desc) = view::permission_label("custom.cap", t_en);
        assert_eq!(fallback_title, "custom.cap");
        assert!(!fallback_desc.is_empty());

        let t_zh = Theme { zh: true, ..t_en };
        let (known_zh, _) = view::permission_label("desktop.control", t_zh);
        assert_eq!(known_zh, "键鼠控制");
    }

    #[test]
    fn dynamic_island_settings_payload_round_trips_island_style() {
        let mut state = State {
            bound_row: Some(0),
            overview: Some(NativeExtOverview {
                local_available: true,
                host_name: "Studio Mac".to_owned(),
                platform: "darwin".to_owned(),
                native_plugins: Vec::new(),
                native_plugins_error: None,
                own_plugins: Vec::new(),
                own_plugin_errors: Vec::new(),
                own_plugins_error: None,
                settings: None,
            }),
            ..State::default()
        };
        state.pending.insert(
            (0, 31),
            PendingRequest::UpdateSettings {
                plugin_id: "sh.kettu.dynamic-island".to_owned(),
            },
        );
        let payload = json!({
            "action": "nativeext.updateSettings",
            "pluginId": "sh.kettu.dynamic-island",
            "settings": {
                "islandStyle": "pill",
                "updatesAlerts": false,
                "planLimitsAlerts": true,
                "writable": {
                    "updatesAlerts": true,
                    "planLimitsAlerts": true,
                    "islandStyle": true
                }
            }
        });
        assert_eq!(
            state.apply_response(0, 31, 0, &Ok(payload), false),
            ApplyEffect::Updated
        );
        let settings = state
            .overview
            .as_ref()
            .and_then(|ov| ov.settings.as_ref())
            .expect("overview settings updated");
        assert_eq!(settings.island_style, "pill");
        assert!(settings.writable.island_style);
        assert!(!settings.updates_alerts);
        assert!(settings.plan_limits_alerts);
    }
}
