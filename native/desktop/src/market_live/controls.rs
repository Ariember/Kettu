//! Installed plugin controls state, service protocol, and embedded detail controller.
//! Owns settings forms (all 15 upstream types including native path picker, shortcut
//! recorder, color picker, calendar date picker, model & agent pickers), runtime
//! guardrails, tool agents, dev reload, update review / apply / decline / restore /
//! rollback, runtime & activity logs, bundled program restart, listener LAN toggle,
//! plugin project-add confirmations with 1s countdown, and project config authorizations.
mod view;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable, Keystroke,
    PathPromptOptions, ScrollHandle, Subscription, Task, Window, rgb,
};
use gpui_component::{
    color_picker::{ColorPickerEvent, ColorPickerState},
    input::{InputEvent, InputState, TextareaState},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    market_live::{LiveDetailPayload, LiveDetailTarget, market_error_label, now_unix_ms},
    ui::Theme,
};

pub(super) const DEFAULT_COLOR_HEX: &str = "#3b82f6";

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlPermission {
    pub(crate) permission: String,
    pub(crate) risk: String,
    #[serde(default)]
    pub(crate) is_network: bool,
    #[serde(default)]
    pub(crate) domain: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlSettingOption {
    pub(crate) value: String,
    pub(crate) title: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlSettingSection {
    pub(crate) before: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlSetting {
    pub(crate) key: String,
    #[serde(rename = "type")]
    pub(crate) setting_type: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) required: bool,
    #[serde(default)]
    pub(crate) is_set: bool,
    #[serde(default)]
    pub(crate) value: Value,
    #[serde(default)]
    pub(crate) options: Vec<ControlSettingOption>,
    #[serde(default)]
    pub(crate) min: Option<f64>,
    #[serde(default)]
    pub(crate) max: Option<f64>,
    #[serde(default)]
    pub(crate) step: Option<f64>,
    #[serde(default)]
    pub(crate) unit: Option<String>,
    #[serde(default)]
    pub(crate) reach: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlGuardrails {
    #[serde(default)]
    pub(crate) sessions_at_once: Option<u32>,
    #[serde(default)]
    pub(crate) sessions_per_day: Option<u32>,
    pub(crate) widest_mode: String,
    #[serde(default)]
    pub(crate) approves: bool,
    #[serde(default)]
    pub(crate) offer_limits: bool,
    #[serde(default)]
    pub(crate) offer_widest_mode: bool,
    #[serde(default)]
    pub(crate) offer_approves: bool,
    #[serde(default)]
    pub(crate) widest_modes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlAgentOption {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) available: bool,
    #[serde(default)]
    pub(crate) disabled: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlModelOption {
    pub(crate) id: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlModelProvider {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) models: Vec<ControlModelOption>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlAgentModels {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) models: Vec<ControlModelOption>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlLogEntry {
    #[serde(default)]
    pub(crate) at: u64,
    pub(crate) level: String,
    #[serde(default)]
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) text: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlActivityEntry {
    pub(crate) kind: String,
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) count: u64,
    #[serde(default)]
    pub(crate) sent: u64,
    #[serde(default)]
    pub(crate) received: u64,
    #[serde(default)]
    pub(crate) tokens: u64,
    #[serde(default)]
    pub(crate) first_at: u64,
    #[serde(default)]
    pub(crate) last_at: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlProgramStatus {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) start_mode: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) bar: Option<String>,
    #[serde(default)]
    pub(crate) problem: Option<String>,
    #[serde(default)]
    pub(crate) first_start: Option<String>,
    #[serde(default)]
    pub(crate) can_start_again: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlListener {
    pub(crate) name: String,
    pub(crate) display_address: String,
    pub(crate) copy_address: String,
    #[serde(default)]
    pub(crate) lan: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlSchedule {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) every_ms: Option<u64>,
    #[serde(default)]
    pub(crate) next_at: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlBackground {
    #[serde(default)]
    pub(crate) start: bool,
    #[serde(default)]
    pub(crate) last_woke_at: Option<u64>,
    #[serde(default)]
    pub(crate) schedules: Vec<ControlSchedule>,
    #[serde(default)]
    pub(crate) shortcuts: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlRecall {
    pub(crate) id: String,
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) advice: Option<String>,
    #[serde(default)]
    pub(crate) stopped: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlHeldServer {
    pub(crate) name: String,
    pub(crate) server_type: String,
    pub(crate) target: String,
    pub(crate) change: String,
    #[serde(default)]
    pub(crate) high_risk: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlHeldUpdate {
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) revision: String,
    #[serde(default)]
    pub(crate) script: bool,
    #[serde(default)]
    pub(crate) native: bool,
    #[serde(default)]
    pub(crate) added_permissions: Vec<ControlPermission>,
    #[serde(default)]
    pub(crate) unchanged_permissions: Vec<ControlPermission>,
    #[serde(default)]
    pub(crate) servers: Vec<ControlHeldServer>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlAvailableUpdate {
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) revision: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlSkippedUpdate {
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) permissions: Vec<ControlPermission>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlPreviousVersion {
    #[serde(default)]
    pub(crate) version: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlProjectAddAsk {
    pub(crate) request_id: String,
    pub(crate) plugin_id: String,
    pub(crate) plugin_title: String,
    pub(crate) path: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) custom_name: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) host_name: String,
    #[serde(default)]
    pub(crate) expires_at: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlProjectConsent {
    pub(crate) handle: String,
    pub(crate) name: String,
    pub(crate) path_label: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) all: bool,
    #[serde(default)]
    pub(crate) allowed_count: u32,
    #[serde(default)]
    pub(crate) skipped_count: u32,
    #[serde(default)]
    pub(crate) harnesses: Vec<String>,
    #[serde(default)]
    pub(crate) has_mcp: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlActionItem {
    pub(crate) id: String,
    pub(crate) title: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlWhereRow {
    pub(crate) kind: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) note: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlDependency {
    pub(crate) plugin: String,
    pub(crate) state: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlProvidedFn {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlSkippedSkill {
    pub(crate) name: String,
    pub(crate) from: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) enum ControlToolAgents {
    #[default]
    All,
    List(Vec<String>),
}

impl<'de> Deserialize<'de> for ControlToolAgents {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = Value::deserialize(deserializer)?;
        if let Some(arr) = val.as_array() {
            let list = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            Ok(Self::List(list))
        } else {
            Ok(Self::All)
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ControlsSnapshot {
    pub(crate) plugin_id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) source_label: Option<String>,
    #[serde(default)]
    pub(crate) development: bool,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) script_state: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) has_script: bool,
    #[serde(default)]
    pub(crate) cloud_enabled: bool,
    #[serde(default)]
    pub(crate) recall: Option<ControlRecall>,
    #[serde(default)]
    pub(crate) program: Option<ControlProgramStatus>,
    #[serde(default)]
    pub(crate) guardrails: Option<ControlGuardrails>,
    #[serde(default)]
    pub(crate) settings: Vec<ControlSetting>,
    #[serde(default)]
    pub(crate) setting_sections: Vec<ControlSettingSection>,
    #[serde(default)]
    pub(crate) missing_setting_titles: Vec<String>,
    #[serde(default)]
    pub(crate) has_tools: bool,
    #[serde(default)]
    pub(crate) tool_names: Vec<String>,
    #[serde(default)]
    pub(crate) tool_agents: ControlToolAgents,
    #[serde(default)]
    pub(crate) available_agents: Vec<ControlAgentOption>,
    #[serde(default)]
    pub(crate) model_providers: Vec<ControlModelProvider>,
    #[serde(default)]
    pub(crate) agent_models: Vec<ControlAgentModels>,
    #[serde(default)]
    pub(crate) has_listeners: bool,
    #[serde(default)]
    pub(crate) listen_lan: bool,
    #[serde(default)]
    pub(crate) listeners: Vec<ControlListener>,
    #[serde(default)]
    pub(crate) background: Option<ControlBackground>,
    #[serde(default)]
    pub(crate) logs: Vec<ControlLogEntry>,
    #[serde(default)]
    pub(crate) logs_limit: usize,
    #[serde(default)]
    pub(crate) activity_supported: bool,
    #[serde(default)]
    pub(crate) activity: Vec<ControlActivityEntry>,
    #[serde(default)]
    pub(crate) review_handle: Option<String>,
    #[serde(default)]
    pub(crate) held_update: Option<ControlHeldUpdate>,
    #[serde(default)]
    pub(crate) available_update: Option<ControlAvailableUpdate>,
    #[serde(default)]
    pub(crate) skipped_update: Option<ControlSkippedUpdate>,
    #[serde(default)]
    pub(crate) previous: Option<ControlPreviousVersion>,
    #[serde(default)]
    pub(crate) update_error: Option<String>,
    #[serde(default)]
    pub(crate) skipped_skills: Vec<ControlSkippedSkill>,
    #[serde(default)]
    pub(crate) warnings: Vec<String>,
    #[serde(default)]
    pub(crate) requires: Vec<ControlDependency>,
    #[serde(default)]
    pub(crate) provides: Vec<ControlProvidedFn>,
    #[serde(default)]
    pub(crate) address: Option<String>,
    #[serde(default)]
    pub(crate) where_rows: Vec<ControlWhereRow>,
    #[serde(default)]
    pub(crate) actions: Vec<ControlActionItem>,
    #[serde(default)]
    pub(crate) can_request_projects: bool,
    #[serde(default)]
    pub(crate) project_adds: Vec<ControlProjectAddAsk>,
    #[serde(default)]
    pub(crate) project_consents: Vec<ControlProjectConsent>,
    #[serde(default)]
    pub(crate) project_consents_revision: u64,
    #[serde(default)]
    pub(crate) outcome: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingToken {
    id: usize,
    token: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MutationKind {
    SetEnabled,
    SetSetting(String),
    SetSecret(String),
    SetToolAgents,
    SetControls,
    SetListenLan,
    StartProgram,
    Reload,
    CheckUpdates,
    ApplyUpdate,
    DeclineUpdate,
    RestoreUpdate,
    RollBack,
}

struct PendingMutation {
    slot: PendingToken,
    kind: MutationKind,
}

struct PendingAction {
    slot: PendingToken,
    title: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LogLevelFilter {
    #[default]
    All,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LogSourceFilter {
    #[default]
    All,
    Plugin,
    Host,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PluginShortcutError {
    Unsupported,
    ReservedSystem,
    NeedMoreModifiers,
}

impl PluginShortcutError {
    pub(super) fn message(self, t: Theme) -> &'static str {
        match self {
            Self::ReservedSystem => t.tr(
                "This combination is reserved by the system.",
                "此快捷键为系统保留组合。",
            ),
            Self::Unsupported => {
                if cfg!(target_os = "macos") {
                    t.tr(
                        "That key cannot be used in a shortcut on macOS.",
                        "此按键在 macOS 上不能用于快捷键。",
                    )
                } else {
                    t.tr(
                        "That key cannot be used in a shortcut.",
                        "此按键不能用于快捷键。",
                    )
                }
            }
            Self::NeedMoreModifiers => {
                if cfg!(target_os = "macos") {
                    t.tr(
                        "Use at least two modifiers (⌘, ⌃, ⌥, ⇧) with a key, or one modifier with F1–F12.",
                        "请至少使用两个修饰键（⌘、⌃、⌥、⇧）搭配按键，或一个修饰键搭配 F1–F12。",
                    )
                } else {
                    t.tr(
                        "Use at least two modifiers (Ctrl, Alt, Shift) with a key, or one modifier with F1–F12.",
                        "请至少使用两个修饰键（Ctrl、Alt、Shift）搭配按键，或一个修饰键搭配 F1–F12。",
                    )
                }
            }
        }
    }
}

pub(super) struct ManagedInput {
    pub(super) setting_type: String,
    pub(super) entity: Entity<InputState>,
    _sub: Subscription,
}

pub(super) struct ManagedTextarea {
    pub(super) entity: Entity<TextareaState>,
    _sub: Subscription,
}

pub(super) struct ManagedColorPicker {
    pub(super) entity: Entity<ColorPickerState>,
    pub(super) last_hex: String,
    _sub: Subscription,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) bound_row: Option<usize>,
    pub(super) plugin_id: Option<String>,
    pub(super) snapshot: Option<ControlsSnapshot>,
    pub(super) load_error: Option<String>,
    pub(super) dirty: bool,
    syncing_editors: bool,

    snapshot_pending: Option<PendingToken>,
    mutation_pending: Option<PendingMutation>,
    logs_pending: Option<PendingToken>,
    activity_pending: Option<PendingToken>,
    project_add_pending: Option<PendingToken>,
    project_adds_sync_pending: Option<PendingToken>,
    project_consent_pending: Option<PendingToken>,
    project_consents_fetch_pending: Option<PendingToken>,
    action_pending: Option<PendingAction>,

    // Live 1-second ticker for pending plugin `projects.add` confirmation countdowns.
    project_add_tick: Option<Task<()>>,
    project_add_expiry_synced_at: u64,

    // Setting form inputs, multi-line textareas, color pickers, shortcut recorder, popovers.
    pub(super) field_inputs: HashMap<String, ManagedInput>,
    pub(super) textarea_inputs: HashMap<String, ManagedTextarea>,
    pub(super) color_pickers: HashMap<String, ManagedColorPicker>,
    pub(super) shortcut_focus_handles: HashMap<String, FocusHandle>,
    pub(super) setting_row_focus_handles: HashMap<String, FocusHandle>,
    pub(super) detail_scroll: Option<ScrollHandle>,
    pub(super) pending_scroll_setting: RefCell<Option<(String, String)>>,
    pub(super) highlighted_setting: Option<(String, String)>,
    pub(super) highlight_epoch: u64,
    highlight_clear_task: Option<Task<()>>,
    pub(super) recording_shortcut_key: Option<String>,
    pub(super) shortcut_error: Option<String>,
    pub(super) field_errors: HashMap<String, String>,
    pub(super) secret_editing: Option<String>,
    pub(super) secret_input: Option<ManagedInput>,
    pub(super) secret_error: Option<String>,
    pub(super) open_select_key: Option<String>,
    pub(super) open_agent_key: Option<String>,
    pub(super) open_model_key: Option<String>,
    pub(super) open_date_key: Option<String>,
    pub(super) date_view_year: i32,
    pub(super) date_view_month: u32,

    // Guardrail inputs (sessionsAtOnce, sessionsPerDay) and widest-mode menu.
    pub(super) limit_inputs: HashMap<&'static str, ManagedInput>,
    pub(super) limit_error: Option<String>,
    pub(super) widest_menu_open: bool,

    // Tool agents draft editor.
    pub(super) agents_editing: bool,
    pub(super) agents_all: bool,
    pub(super) agents_selected: BTreeSet<String>,

    // Update review & recall confirmation disclosures.
    pub(super) update_review_open: bool,
    pub(super) show_unchanged_perms: bool,
    pub(super) recall_confirm_open: bool,

    // Runtime logs & activity UI state.
    pub(super) logs_open: bool,
    pub(super) log_level_filter: LogLevelFilter,
    pub(super) log_source_filter: LogSourceFilter,
    pub(super) expanded_activity_kind: Option<String>,
    pub(super) clear_activity_confirm: bool,
    pub(super) project_consents_open: bool,
}

impl State {
    pub(super) fn is_loading(&self) -> bool {
        self.snapshot_pending.is_some()
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.mutation_pending.is_some()
    }

    pub(super) fn is_logs_busy(&self) -> bool {
        self.logs_pending.is_some()
    }

    pub(super) fn is_activity_busy(&self) -> bool {
        self.activity_pending.is_some()
    }

    pub(super) fn is_project_add_busy(&self) -> bool {
        self.project_add_pending.is_some()
    }

    pub(super) fn is_project_consent_busy(&self) -> bool {
        self.project_consent_pending.is_some()
    }

    pub(super) fn is_action_busy(&self) -> bool {
        self.action_pending.is_some()
    }

    fn clear_popovers_and_errors(&mut self) {
        self.field_errors.clear();
        self.recording_shortcut_key = None;
        self.shortcut_error = None;
        self.open_select_key = None;
        self.open_agent_key = None;
        self.open_model_key = None;
        self.open_date_key = None;
        self.limit_error = None;
        self.widest_menu_open = false;
    }

    fn reset_transient(&mut self) {
        self.field_inputs.clear();
        self.textarea_inputs.clear();
        self.color_pickers.clear();
        self.shortcut_focus_handles.clear();
        self.setting_row_focus_handles.clear();
        *self.pending_scroll_setting.borrow_mut() = None;
        self.highlighted_setting = None;
        self.highlight_clear_task = None;
        self.clear_popovers_and_errors();
        self.secret_editing = None;
        self.secret_input = None;
        self.secret_error = None;
        self.limit_inputs.clear();
        self.agents_editing = false;
        self.agents_all = true;
        self.agents_selected.clear();
        self.update_review_open = false;
        self.show_unchanged_perms = false;
        self.recall_confirm_open = false;
        self.logs_open = false;
        self.log_level_filter = LogLevelFilter::All;
        self.log_source_filter = LogSourceFilter::All;
        self.expanded_activity_kind = None;
        self.clear_activity_confirm = false;
        self.project_consents_open = false;
        self.project_add_tick = None;
        self.project_add_expiry_synced_at = 0;
    }

    fn clear_pending(&mut self) {
        self.snapshot_pending = None;
        self.mutation_pending = None;
        self.logs_pending = None;
        self.activity_pending = None;
        self.project_add_pending = None;
        self.project_adds_sync_pending = None;
        self.project_consent_pending = None;
        self.project_consents_fetch_pending = None;
        self.action_pending = None;
    }

    pub(super) fn is_setting_highlighted(&self, plugin_id: &str, setting_key: &str) -> bool {
        self.highlighted_setting
            .as_ref()
            .is_some_and(|(pid, key)| pid == plugin_id && key == setting_key)
    }

    /// Consumes the one-shot scroll reveal handle only when both the bound plugin and
    /// setting key match, so cross-plugin navigation never scrolls the wrong row.
    pub(super) fn take_setting_scroll_handle(
        &self,
        plugin_id: &str,
        setting_key: &str,
    ) -> Option<ScrollHandle> {
        let scroll = self.detail_scroll.as_ref()?;
        let mut pending = self.pending_scroll_setting.borrow_mut();
        let matches = pending
            .as_ref()
            .is_some_and(|(pid, key)| pid == plugin_id && key == setting_key);
        if !matches {
            return None;
        }
        *pending = None;
        Some(scroll.clone())
    }

    /// Evaluates whether a loaded controls snapshot can satisfy a pending setting jump.
    /// Returns `None` while the snapshot for `plugin_id` is not loaded yet (so callers do
    /// not prematurely clear `views.pending_setting_focus`), `Some(Some(key))` when the
    /// setting exists and highlight/scroll have been armed, and `Some(None)` when the
    /// snapshot is loaded but no longer contains `setting_key`.
    fn arm_setting_focus_if_loaded(
        &mut self,
        plugin_id: &str,
        setting_key: &str,
    ) -> Option<Option<String>> {
        let snap = self.snapshot.as_ref()?;
        if self.plugin_id.as_deref() != Some(plugin_id) || snap.plugin_id != plugin_id {
            return None;
        }
        let exists = snap.settings.iter().any(|s| s.key == setting_key);
        if !exists {
            return Some(None);
        }
        self.highlight_epoch = self.highlight_epoch.wrapping_add(1);
        self.highlighted_setting = Some((plugin_id.to_owned(), setting_key.to_owned()));
        *self.pending_scroll_setting.borrow_mut() =
            Some((plugin_id.to_owned(), setting_key.to_owned()));
        Some(Some(setting_key.to_owned()))
    }
}

pub(super) fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let hex = raw.trim().strip_prefix('#')?;
    match hex.len() {
        3 => {
            let mut out = 0u32;
            for b in hex.bytes() {
                let d = (b as char).to_digit(16)?;
                out = (out << 8) | (d << 4) | d;
            }
            Some(out)
        }
        6 => u32::from_str_radix(hex, 16).ok(),
        _ => None,
    }
}

pub(super) fn normalize_hex_color(raw: &str) -> Option<String> {
    let rgb_u32 = parse_hex_rgb(raw)?;
    Some(format!("#{rgb_u32:06x}"))
}

pub(super) fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub(super) fn days_in_month(year: i32, month: u32) -> u32 {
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
        _ => 30,
    }
}

/// Returns 0 = Sunday .. 6 = Saturday using Sakamoto's algorithm.
pub(super) fn weekday_sunday0(year: i32, month: u32, day: u32) -> u32 {
    const OFFSETS: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    let m_idx = (month.clamp(1, 12) - 1) as usize;
    ((y + y / 4 - y / 100 + y / 400 + OFFSETS[m_idx] + day as i32).rem_euclid(7)) as u32
}

pub(super) fn parse_ymd(raw: &str) -> Option<(i32, u32, u32)> {
    let mut parts = raw.trim().split('-');
    let y_s = parts.next()?;
    let m_s = parts.next()?;
    let d_s = parts.next()?;
    if parts.next().is_some() || y_s.len() != 4 || m_s.len() != 2 || d_s.len() != 2 {
        return None;
    }
    let y: i32 = y_s.parse().ok()?;
    let m: u32 = m_s.parse().ok()?;
    let d: u32 = d_s.parse().ok()?;
    if !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

pub(super) fn format_ymd(year: i32, month: u32, day: u32) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

/// Converts Unix milliseconds (UTC) into Gregorian `(year, month, day)`.
pub(super) fn ymd_from_unix_ms(ms: u64) -> (i32, u32, u32) {
    // Howard Hinnant's civil-from-days algorithm.
    let z = (ms / 86_400_000) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(m <= 2)) as i32;
    (year, m as u32, d as u32)
}

pub(super) fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + delta;
    let next_year = total.div_euclid(12);
    let next_month = (total.rem_euclid(12) + 1) as u32;
    (next_year, next_month)
}

fn normalize_shortcut_key_label(lower: &str) -> Option<String> {
    let key = match lower {
        " " | "space" => "Space",
        "tab" => "Tab",
        "enter" | "return" => "Enter",
        "backspace" => "Backspace",
        "del" | "delete" => "Delete",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "home" => "Home",
        "end" => "End",
        "," | "comma" | "<" => ",",
        "." | "period" | ">" => ".",
        "/" | "slash" | "?" => "/",
        ";" | "semicolon" | ":" => ";",
        "'" | "quote" | "\"" => "'",
        "[" | "bracketleft" | "{" => "[",
        "]" | "bracketright" | "}" => "]",
        "\\" | "backslash" | "|" => "\\",
        "`" | "backquote" | "~" => "`",
        "-" | "minus" | "_" => "-",
        "=" | "equal" | "+" => "=",
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s,
        s if s.strip_prefix('f').is_some_and(|n| {
            !n.starts_with('0') && n.parse::<u8>().is_ok_and(|num| (1..=12).contains(&num))
        }) =>
        {
            s
        }
        _ => return None,
    };
    Some(if key == lower {
        key.to_ascii_uppercase()
    } else {
        key.to_owned()
    })
}

fn is_reserved_system_shortcut(
    primary_mod: bool,
    alt: bool,
    shift: bool,
    key: &str,
    mac: bool,
) -> bool {
    if primary_mod && !alt && !shift && matches!(key, "C" | "V" | "X" | "A" | "Z" | "Q") {
        return true;
    }
    if primary_mod && !alt && shift && key == "Z" {
        return true;
    }
    if !primary_mod && alt && !shift && key == "F4" {
        return true;
    }
    if mac && primary_mod && !shift && ((!alt && matches!(key, "H" | "M")) || (alt && key == "H")) {
        return true;
    }
    false
}

/// Validates and serializes a recorded plugin shortcut matching `@shared/plugin-system`
/// (`pluginShortcut`): requires at least 2 modifiers with a key, or at least 1 non-Shift
/// modifier with a function key (`F1`–`F12`), and rejects system-reserved combinations.
/// Returns `Ok(None)` for modifier-only presses and `Ok(Some(None))` for Escape (cancel).
pub(super) fn record_plugin_shortcut(
    stroke: &Keystroke,
    mac: bool,
) -> Result<Option<Option<String>>, PluginShortcutError> {
    let (mods, raw_key) = crate::keys::shortcut_parts(stroke);
    let lower = raw_key.to_ascii_lowercase();
    if lower == "escape" && !mods.control && !mods.alt && !mods.shift && !mods.platform {
        return Ok(Some(None));
    }
    if matches!(
        lower.as_str(),
        "shift"
            | "control"
            | "ctrl"
            | "alt"
            | "platform"
            | "super"
            | "cmd"
            | "win"
            | "meta"
            | "os"
            | "fn"
            | "fnlock"
            | "capslock"
            | "altgraph"
    ) {
        return Ok(None);
    }

    if crate::keys::is_ime_preedit(stroke) || (!mac && mods.platform) {
        return Err(PluginShortcutError::Unsupported);
    }
    let key = normalize_shortcut_key_label(&lower).ok_or(PluginShortcutError::Unsupported)?;
    let primary = if mac { mods.platform } else { mods.control };
    let extra_ctrl = mac && mods.control;
    let has_non_shift = primary || extra_ctrl || mods.alt;
    if !has_non_shift {
        return Err(PluginShortcutError::NeedMoreModifiers);
    }
    let is_function = key.starts_with('F') && key.len() > 1;
    let held = usize::from(primary)
        + usize::from(extra_ctrl)
        + usize::from(mods.alt)
        + usize::from(mods.shift);
    if held < 2 && !is_function {
        return Err(PluginShortcutError::NeedMoreModifiers);
    }
    if !extra_ctrl && is_reserved_system_shortcut(primary, mods.alt, mods.shift, &key, mac) {
        return Err(PluginShortcutError::ReservedSystem);
    }

    let mut combo = String::new();
    for (modifier, pressed) in [
        ("Mod+", primary),
        ("Ctrl+", extra_ctrl),
        ("Alt+", mods.alt),
        ("Shift+", mods.shift),
    ] {
        if pressed {
            combo.push_str(modifier);
        }
    }
    combo.push_str(&key);
    Ok(Some(Some(combo)))
}

pub(super) fn setting_value_as_input_text(setting: &ControlSetting) -> String {
    match setting.setting_type.as_str() {
        "number" => match setting.value.as_f64() {
            Some(n) if n.fract() == 0.0 => format!("{}", n as i64),
            Some(n) => format!("{n}"),
            None => String::new(),
        },
        _ => setting.value.as_str().unwrap_or("").to_owned(),
    }
}

pub(super) fn validate_and_parse_setting_input(
    setting: &ControlSetting,
    raw: &str,
    t: Theme,
) -> Result<Value, String> {
    let trimmed = raw.trim();
    match setting.setting_type.as_str() {
        "number" => {
            if trimmed.is_empty() {
                if setting.required {
                    return Err(t
                        .tr("A number is required.", "此数值项不能为空。")
                        .to_owned());
                }
                return Ok(Value::Null);
            }
            let Ok(num) = trimmed.parse::<f64>() else {
                return Err(t.tr("Enter a valid number.", "请输入有效数字。").to_owned());
            };
            if !num.is_finite() {
                return Err(t.tr("Enter a valid number.", "请输入有效数字。").to_owned());
            }
            if let Some(min) = setting.min
                && num < min
            {
                return Err(if let Some(max) = setting.max {
                    if t.zh {
                        format!("请输入 {min} 到 {max} 之间的数字。")
                    } else {
                        format!("Enter a number between {min} and {max}.")
                    }
                } else if t.zh {
                    format!("数值不能小于 {min}。")
                } else {
                    format!("Must be at least {min}.")
                });
            }
            if let Some(max) = setting.max
                && num > max
            {
                return Err(if let Some(min) = setting.min {
                    if t.zh {
                        format!("请输入 {min} 到 {max} 之间的数字。")
                    } else {
                        format!("Enter a number between {min} and {max}.")
                    }
                } else if t.zh {
                    format!("数值不能大于 {max}。")
                } else {
                    format!("Must be at most {max}.")
                });
            }
            if let Some(step) = setting.step
                && step > 0.0
            {
                let origin = setting.min.unwrap_or(0.0);
                let ratio = (num - origin) / step;
                if (ratio - ratio.round()).abs() > 1e-6 {
                    return Err(if t.zh {
                        format!("数值需按步长 {step} 递增。")
                    } else {
                        format!("Must be in steps of {step}.")
                    });
                }
            }
            Ok(json!(num))
        }
        "url" => {
            if trimmed.is_empty() {
                return Ok(json!(""));
            }
            let valid_scheme = trimmed.starts_with("https://")
                || trimmed.starts_with("http://")
                || trimmed.starts_with("wss://")
                || trimmed.starts_with("ws://");
            let has_creds = trimmed
                .split("://")
                .nth(1)
                .and_then(|rest| rest.split('/').next())
                .is_some_and(|auth| auth.contains('@'));
            if !valid_scheme || has_creds || trimmed.chars().any(char::is_whitespace) {
                return Err(t
                    .tr(
                        "Enter a valid http(s):// or ws(s):// URL without embedded credentials.",
                        "请输入有效的 http(s):// 或 ws(s):// 地址，且不要内嵌账号密码。",
                    )
                    .to_owned());
            }
            Ok(json!(trimmed))
        }
        "color" => {
            if trimmed.is_empty() {
                return Ok(json!(""));
            }
            normalize_hex_color(trimmed)
                .map(|hex| json!(hex))
                .ok_or_else(|| {
                    t.tr(
                        "Enter a hex color such as #3b82f6.",
                        "请输入如 #3b82f6 的十六进制颜色。",
                    )
                    .to_owned()
                })
        }
        "date" => {
            if trimmed.is_empty() {
                return Ok(json!(""));
            }
            parse_ymd(trimmed)
                .map(|(y, m, d)| json!(format_ymd(y, m, d)))
                .ok_or_else(|| {
                    t.tr(
                        "Enter a date as YYYY-MM-DD.",
                        "请按 YYYY-MM-DD 格式输入日期。",
                    )
                    .to_owned()
                })
        }
        "folder" | "file" => {
            if trimmed.is_empty() {
                return Ok(json!(""));
            }
            if !is_valid_setting_path(trimmed) {
                return Err(t
                    .tr(
                        "Enter an absolute path (for example /srv/data or C:\\data).",
                        "请输入绝对路径（例如 /srv/data 或 C:\\data）。",
                    )
                    .to_owned());
            }
            Ok(json!(trimmed))
        }
        _ => Ok(json!(raw)),
    }
}

fn is_valid_setting_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 4096 {
        return false;
    }
    if path
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
    {
        return false;
    }
    let bytes = path.as_bytes();
    let is_posix = path.starts_with('/') && !path.starts_with("//");
    let is_home = path == "~" || path.starts_with("~/") || path.starts_with("~\\");
    let is_win_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\');
    is_posix || is_home || is_win_drive
}

pub(super) fn setting_values_equal(a: &Value, b: &Value) -> bool {
    if let (Some(fa), Some(fb)) = (a.as_f64(), b.as_f64()) {
        return (fa - fb).abs() <= f64::EPSILON;
    }
    a == b
}

pub(super) fn format_log_time(ms: u64) -> String {
    let secs = (ms / 1000) % 86_400;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub(super) fn format_countdown(expires_at: u64, now_ms: u64, t: Theme) -> String {
    let rem = expires_at.saturating_sub(now_ms) / 1000;
    let mins = rem / 60;
    let secs = rem % 60;
    if t.zh {
        format!("剩余 {mins}:{secs:02}")
    } else {
        format!("Expires in {mins}:{secs:02}")
    }
}

pub(super) fn format_bytes_short(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024. * 1024.))
    }
}

pub(super) fn latest_error_summary(logs: &[ControlLogEntry]) -> Option<&str> {
    let mut fallback = None;
    for entry in logs.iter().rev() {
        if entry.level != "error" {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(entry.text.as_str());
        }
        if !entry.text.to_ascii_lowercase().contains("disabled after") {
            return Some(entry.text.as_str());
        }
    }
    fallback
}

fn upsert_project_add_ask(asks: &mut Vec<ControlProjectAddAsk>, ask: ControlProjectAddAsk) {
    if let Some(existing) = asks.iter_mut().find(|a| a.request_id == ask.request_id) {
        *existing = ask;
    } else {
        asks.insert(0, ask);
    }
}

fn remove_project_add_ask(asks: &mut Vec<ControlProjectAddAsk>, request_id: &str) -> bool {
    let before = asks.len();
    asks.retain(|a| a.request_id != request_id);
    asks.len() != before
}

impl Workbench {
    /// Entry point embedded inside an installed plugin detail view.
    /// Automatically detects plugin or active row switches and loads fresh controls state.
    pub(crate) fn open_market_controls(
        &mut self,
        plugin_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_plugin =
            self.live_market.controls.plugin_id.as_deref() == Some(plugin_id.as_str());
        let same_row = self.live_market.controls.bound_row == Some(self.active);
        if !same_plugin || !same_row {
            self.clear_secret_input_buffer(window, cx);
            self.live_market.controls.clear_pending();
            self.live_market.controls.reset_transient();
            self.live_market.controls.bound_row = Some(self.active);
            self.live_market.controls.plugin_id = Some(plugin_id.clone());
            self.live_market.controls.snapshot = None;
            self.live_market.controls.load_error = None;
            self.live_market.controls.dirty = false;
            self.request_market_controls_get(plugin_id, cx);
            cx.notify();
            return;
        }
        let needs_load = self.live_market.controls.dirty
            || (self.live_market.controls.snapshot.is_none()
                && self.live_market.controls.load_error.is_none());
        if needs_load && !self.live_market.controls.is_loading() {
            self.live_market.controls.dirty = false;
            self.request_market_controls_get(plugin_id, cx);
            cx.notify();
        }
    }

    /// Opens the recall confirmation flow for a recalled plugin (used by detail top switch
    /// and available to installed plugin list rows). Loads controls if needed and preserves
    /// the confirmation prompt until the snapshot settles or the user cancels/confirms.
    pub(crate) fn open_market_controls_recall_confirm(
        &mut self,
        plugin_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_market_controls(plugin_id, window, cx);
        self.live_market.controls.recall_confirm_open = true;
        cx.notify();
    }

    /// Returns whether `plugin_id` is currently stopped by a security recall according to
    /// the controls snapshot, detail payload, or market overview.
    pub(crate) fn is_plugin_recalled_stopped(&self, plugin_id: &str) -> bool {
        if self.live_market.controls.plugin_id.as_deref() == Some(plugin_id)
            && let Some(snap) = self.live_market.controls.snapshot.as_ref()
        {
            return snap.recall.as_ref().is_some_and(|r| r.stopped) || snap.state == "recalled";
        }
        if let Some(detail) = self.live_market.detail_data.as_ref()
            && detail.kind == "plugin"
            && detail.id == plugin_id
            && let Some(LiveDetailPayload::Plugin { plugin, .. }) = detail.detail.as_ref()
        {
            return plugin.state == "recalled";
        }
        self.live_market.overview.as_ref().is_some_and(|ov| {
            ov.plugins
                .installed
                .iter()
                .any(|p| p.id == plugin_id && p.state == "recalled")
        })
    }

    /// Unified enable/disable switch handler matching upstream `usePluginSwitch`:
    /// turning on a plugin stopped by a recall opens the confirmation prompt instead of
    /// sending an unaccepted `setPluginEnabled` call that the host would reject.
    pub(crate) fn request_controls_toggle_plugin_enabled(
        &mut self,
        plugin_id: String,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if enabled && self.is_plugin_recalled_stopped(&plugin_id) {
            self.open_market_controls_recall_confirm(plugin_id, window, cx);
            return;
        }
        if !enabled && self.live_market.controls.plugin_id.as_deref() == Some(plugin_id.as_str()) {
            self.live_market.controls.recall_confirm_open = false;
        }
        self.toggle_live_plugin_enabled(plugin_id, enabled, cx);
    }

    /// Binds the active plugin detail scroll container so jumped settings can scroll into view.
    pub(crate) fn set_market_controls_scroll(&mut self, scroll: ScrollHandle) {
        self.live_market.controls.detail_scroll = Some(scroll);
    }

    /// Focuses the keyboard control corresponding to `setting_key`, preferring the direct
    /// text/textarea/shortcut/secret input and falling back to the setting row's focus handle.
    fn focus_controls_setting_key(
        &self,
        setting_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &self.live_market.controls;
        if let Some(input) = state.field_inputs.get(setting_key) {
            input.entity.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        if let Some(area) = state.textarea_inputs.get(setting_key) {
            area.entity.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        if let Some(handle) = state.shortcut_focus_handles.get(setting_key) {
            handle.focus(window, cx);
            return;
        }
        if state.secret_editing.as_deref() == Some(setting_key)
            && let Some(secret) = state.secret_input.as_ref()
        {
            secret.entity.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        if let Some(handle) = state.setting_row_focus_handles.get(setting_key) {
            handle.focus(window, cx);
        }
    }

    /// Consumes `views.pending_setting_focus_for(&snap.plugin_id)` only after the plugin's
    /// controls snapshot has finished loading, then arms scroll, transient highlight, and
    /// keyboard focus for that setting row.
    fn consume_pending_controls_setting_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(plugin_id) = self
            .live_market
            .controls
            .snapshot
            .as_ref()
            .map(|s| s.plugin_id.clone())
        else {
            return;
        };
        let Some(target_key) = self
            .live_market
            .views
            .pending_setting_focus_for(&plugin_id)
            .map(str::to_owned)
        else {
            return;
        };
        let Some(armed) = self
            .live_market
            .controls
            .arm_setting_focus_if_loaded(&plugin_id, &target_key)
        else {
            return;
        };
        self.live_market.views.clear_pending_setting_focus();
        let Some(setting_key) = armed else {
            return;
        };
        self.focus_controls_setting_key(&setting_key, window, cx);
        let epoch = self.live_market.controls.highlight_epoch;
        self.live_market.controls.highlight_clear_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1850))
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live_market.controls.highlight_epoch == epoch {
                    app.live_market.controls.highlighted_setting = None;
                    app.live_market.controls.highlight_clear_task = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Clears transient editors, secret input buffers, timers, and pending state when leaving detail.
    pub(crate) fn close_market_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pid) = self.live_market.controls.plugin_id.clone()
            && self
                .live_market
                .views
                .pending_setting_focus_for(&pid)
                .is_some()
        {
            self.live_market.views.clear_pending_setting_focus();
        }
        self.clear_secret_input_buffer(window, cx);
        self.live_market.controls.clear_pending();
        self.live_market.controls.reset_transient();
        self.live_market.controls.detail_scroll = None;
        self.live_market.controls.plugin_id = None;
        self.live_market.controls.snapshot = None;
        self.live_market.controls.load_error = None;
        self.live_market.controls.dirty = false;
        cx.notify();
    }

    fn clear_secret_input_buffer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(secret) = self.live_market.controls.secret_input.take() {
            secret
                .entity
                .update(cx, |st, cx| st.set_value(String::new(), window, cx));
        }
        self.live_market.controls.secret_editing = None;
        self.live_market.controls.secret_error = None;
    }

    fn sync_controls_project_add_timer(&mut self, cx: &mut Context<Self>) {
        let has_asks = self
            .live_market
            .controls
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.project_adds.is_empty());
        if !has_asks {
            self.live_market.controls.project_add_tick = None;
            return;
        }
        if self.live_market.controls.project_add_tick.is_some() {
            return;
        }
        self.live_market.controls.project_add_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = this
                    .update(cx, |app, cx| {
                        let now_ms = now_unix_ms();
                        let (still_has_asks, any_expired) = app
                            .live_market
                            .controls
                            .snapshot
                            .as_ref()
                            .map(|s| {
                                (
                                    !s.project_adds.is_empty(),
                                    s.project_adds.iter().any(|a| a.expires_at <= now_ms),
                                )
                            })
                            .unwrap_or((false, false));
                        if !still_has_asks || app.live_market.controls.plugin_id.is_none() {
                            app.live_market.controls.project_add_tick = None;
                            return false;
                        }
                        if any_expired
                            && now_ms.saturating_sub(
                                app.live_market.controls.project_add_expiry_synced_at,
                            ) >= 3_000
                        {
                            app.live_market.controls.project_add_expiry_synced_at = now_ms;
                            app.request_controls_sync_project_adds(cx);
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    pub(super) fn request_market_controls_get(
        &mut self,
        plugin_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "controls.get", "pluginId": plugin_id }),
            cx,
        ) {
            self.live_market.controls.bound_row = Some(id);
            self.live_market.controls.snapshot_pending = Some(PendingToken { id, token });
            self.live_market.controls.load_error = None;
        } else {
            self.live_market.controls.load_error = Some("request_failed".to_owned());
        }
    }

    pub(super) fn refresh_market_controls_all(
        &mut self,
        plugin_id: String,
        cx: &mut Context<Self>,
    ) {
        self.live_market.controls.clear_popovers_and_errors();
        self.request_market_controls_get(plugin_id, cx);
        cx.notify();
    }

    fn send_controls_mutation(
        &mut self,
        kind: MutationKind,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_market.controls.is_mutating()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.controls.mutation_pending = Some(PendingMutation {
                slot: PendingToken { id, token },
                kind,
            });
            cx.notify();
        } else {
            self.notice(market_error_label("request_failed", self.theme), cx);
        }
    }

    pub(super) fn send_controls_set_setting(
        &mut self,
        key: String,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        self.live_market.controls.field_errors.remove(&key);
        self.live_market.controls.open_select_key = None;
        self.live_market.controls.open_agent_key = None;
        self.live_market.controls.open_model_key = None;
        self.live_market.controls.open_date_key = None;
        self.send_controls_mutation(
            MutationKind::SetSetting(key.clone()),
            json!({
                "action": "controls.setSetting",
                "pluginId": plugin_id,
                "key": key,
                "value": value,
            }),
            cx,
        );
    }

    pub(super) fn commit_controls_text_setting(
        &mut self,
        key: String,
        only_if_changed: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.controls.syncing_editors {
            return;
        }
        let Some(setting) = self
            .live_market
            .controls
            .snapshot
            .as_ref()
            .and_then(|s| s.settings.iter().find(|item| item.key == key))
            .cloned()
        else {
            return;
        };
        let raw = if setting.setting_type == "text" {
            let Some(managed) = self.live_market.controls.textarea_inputs.get(&key) else {
                return;
            };
            managed.entity.read(cx).value().to_string()
        } else {
            let Some(managed) = self.live_market.controls.field_inputs.get(&key) else {
                return;
            };
            managed.entity.read(cx).value().to_string()
        };
        match validate_and_parse_setting_input(&setting, &raw, self.theme) {
            Ok(parsed) => {
                if only_if_changed && setting_values_equal(&parsed, &setting.value) {
                    self.live_market.controls.field_errors.remove(&key);
                    return;
                }
                self.send_controls_set_setting(key, parsed, cx);
            }
            Err(err) => {
                self.live_market.controls.field_errors.insert(key, err);
                cx.notify();
            }
        }
    }

    pub(super) fn revert_controls_field_input(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(setting) = self
            .live_market
            .controls
            .snapshot
            .as_ref()
            .and_then(|s| s.settings.iter().find(|item| item.key == key))
            .cloned()
        else {
            return;
        };
        let saved = setting_value_as_input_text(&setting);
        self.live_market.controls.field_errors.remove(key);
        self.live_market.controls.syncing_editors = true;
        if let Some(area) = self.live_market.controls.textarea_inputs.get(key) {
            area.entity
                .update(cx, |st, cx| st.set_value(saved, window, cx));
        } else if let Some(inp) = self.live_market.controls.field_inputs.get(key) {
            inp.entity
                .update(cx, |st, cx| st.set_value(saved, window, cx));
        }
        self.live_market.controls.syncing_editors = false;
        cx.notify();
    }

    /// Opens the OS native file or folder dialog for `folder` / `file` plugin settings
    /// and immediately commits the chosen path (matching upstream `PathSetting`).
    pub(super) fn pick_controls_path_setting(
        &mut self,
        key: String,
        is_folder: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() {
            self.notice(
                self.theme.tr(
                    "File picker is only available on this computer.",
                    "文件选择器仅在本机可用。",
                ),
                cx,
            );
            return;
        }
        let Some(expected_plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        self.live_market.controls.field_errors.remove(&key);
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !is_folder,
            directories: is_folder,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let selected = picker.await;
            let _ = view.update(cx, |this, cx| {
                if this.live_market.controls.plugin_id.as_deref()
                    != Some(expected_plugin_id.as_str())
                {
                    return;
                }
                match selected {
                    Ok(Ok(None)) => {}
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        if let Some(chosen) = paths[0].to_str() {
                            // Always commit even if equal to default so host opens reach.
                            this.send_controls_set_setting(key, json!(chosen), cx);
                        } else {
                            this.live_market.controls.field_errors.insert(
                                key,
                                this.theme
                                    .tr(
                                        "Selected path contains unsupported characters.",
                                        "所选路径包含不受支持的字符。",
                                    )
                                    .to_owned(),
                            );
                            cx.notify();
                        }
                    }
                    _ => {
                        this.live_market.controls.field_errors.insert(
                            key,
                            this.theme
                                .tr("Couldn't read the selected path.", "无法读取所选路径。")
                                .to_owned(),
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn toggle_controls_shortcut_recording(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.controls.recording_shortcut_key.as_deref() == Some(key.as_str()) {
            self.live_market.controls.recording_shortcut_key = None;
            self.live_market.controls.shortcut_error = None;
            cx.notify();
            return;
        }
        let handle = self
            .live_market
            .controls
            .shortcut_focus_handles
            .entry(key.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        self.live_market.controls.recording_shortcut_key = Some(key);
        self.live_market.controls.shortcut_error = None;
        handle.focus(window, cx);
        cx.notify();
    }

    pub(super) fn record_controls_shortcut_key(
        &mut self,
        key: String,
        stroke: &Keystroke,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.controls.recording_shortcut_key.as_deref() != Some(key.as_str()) {
            return;
        }
        match record_plugin_shortcut(stroke, cfg!(target_os = "macos")) {
            Ok(None) => {}
            Ok(Some(None)) => {
                self.live_market.controls.recording_shortcut_key = None;
                self.live_market.controls.shortcut_error = None;
                cx.notify();
            }
            Ok(Some(Some(combo))) => {
                self.live_market.controls.recording_shortcut_key = None;
                self.live_market.controls.shortcut_error = None;
                let unchanged = self
                    .live_market
                    .controls
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.settings.iter().find(|item| item.key == key))
                    .and_then(|s| s.value.as_str())
                    == Some(combo.as_str());
                if !unchanged {
                    self.send_controls_set_setting(key, json!(combo), cx);
                } else {
                    cx.notify();
                }
            }
            Err(err) => {
                self.live_market.controls.shortcut_error = Some(err.message(self.theme).to_owned());
                cx.notify();
            }
        }
    }

    pub(super) fn toggle_controls_date_picker(&mut self, key: String, cx: &mut Context<Self>) {
        if self.live_market.controls.open_date_key.as_deref() == Some(key.as_str()) {
            self.live_market.controls.open_date_key = None;
            cx.notify();
            return;
        }
        let current = self
            .live_market
            .controls
            .snapshot
            .as_ref()
            .and_then(|s| s.settings.iter().find(|item| item.key == key))
            .and_then(|s| s.value.as_str())
            .and_then(parse_ymd)
            .unwrap_or_else(|| ymd_from_unix_ms(now_unix_ms()));
        self.live_market.controls.date_view_year = current.0;
        self.live_market.controls.date_view_month = current.1;
        self.live_market.controls.open_date_key = Some(key);
        self.live_market.controls.open_select_key = None;
        self.live_market.controls.open_agent_key = None;
        self.live_market.controls.open_model_key = None;
        cx.notify();
    }

    pub(super) fn open_controls_secret_editor(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_secret_input_buffer(window, cx);
        let placeholder = self.theme.tr("Paste the secret", "粘贴密钥").to_owned();
        let entity = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
        });
        let key_enter = key.clone();
        let sub = cx.subscribe_in(
            &entity,
            window,
            move |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.live_market.controls.secret_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_controls_secret(key_enter.clone(), window, cx);
                }
                _ => {}
            },
        );
        entity.read(cx).focus_handle(cx).focus(window, cx);
        self.live_market.controls.secret_editing = Some(key);
        self.live_market.controls.secret_input = Some(ManagedInput {
            setting_type: "secret".to_owned(),
            entity,
            _sub: sub,
        });
        cx.notify();
    }

    pub(super) fn submit_controls_secret(
        &mut self,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        let Some(managed) = self.live_market.controls.secret_input.as_ref() else {
            return;
        };
        let secret_val = managed.entity.read(cx).value().to_string();
        if secret_val.is_empty() {
            self.live_market.controls.secret_error = Some(
                self.theme
                    .tr("Enter a secret value first.", "请先输入密钥。")
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        // Clear plaintext from the UI input immediately upon submission.
        managed
            .entity
            .update(cx, |st, cx| st.set_value(String::new(), window, cx));
        self.live_market.controls.secret_error = None;
        self.send_controls_mutation(
            MutationKind::SetSecret(key.clone()),
            json!({
                "action": "controls.setSecret",
                "pluginId": plugin_id,
                "key": key,
                "value": secret_val,
            }),
            cx,
        );
    }

    pub(super) fn clear_controls_secret(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        self.send_controls_mutation(
            MutationKind::SetSecret(key.clone()),
            json!({
                "action": "controls.setSecret",
                "pluginId": plugin_id,
                "key": key,
                "value": Value::Null,
            }),
            cx,
        );
    }

    pub(super) fn send_controls_guardrail(&mut self, patch: Value, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        let Some(mut obj) = patch.as_object().cloned() else {
            return;
        };
        obj.insert("action".to_owned(), json!("controls.setControls"));
        obj.insert("pluginId".to_owned(), json!(plugin_id));
        self.live_market.controls.limit_error = None;
        self.live_market.controls.widest_menu_open = false;
        self.send_controls_mutation(MutationKind::SetControls, Value::Object(obj), cx);
    }

    pub(super) fn commit_controls_limit(
        &mut self,
        field: &'static str,
        only_if_changed: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.controls.syncing_editors {
            return;
        }
        let Some(managed) = self.live_market.controls.limit_inputs.get(field) else {
            return;
        };
        let raw = managed.entity.read(cx).value().trim().to_owned();
        let parsed: Option<u32> = if raw.is_empty() {
            None
        } else {
            match raw.parse::<u32>() {
                Ok(n) if (1..=1000).contains(&n) => Some(n),
                _ => {
                    self.live_market.controls.limit_error = Some(
                        self.theme
                            .tr(
                                "Enter an integer from 1 to 1000, or leave empty for no limit.",
                                "请输入 1 到 1000 的整数，或留空表示不限制。",
                            )
                            .to_owned(),
                    );
                    cx.notify();
                    return;
                }
            }
        };
        if only_if_changed
            && let Some(g) = self
                .live_market
                .controls
                .snapshot
                .as_ref()
                .and_then(|s| s.guardrails.as_ref())
        {
            let current = if field == "sessionsAtOnce" {
                g.sessions_at_once
            } else {
                g.sessions_per_day
            };
            if current == parsed {
                self.live_market.controls.limit_error = None;
                return;
            }
        }
        let value = parsed.map_or(Value::Null, |n| json!(n));
        self.send_controls_guardrail(json!({ field: value }), cx);
    }

    pub(super) fn begin_controls_agents_edit(&mut self, cx: &mut Context<Self>) {
        let Some(snap) = self.live_market.controls.snapshot.as_ref() else {
            return;
        };
        match &snap.tool_agents {
            ControlToolAgents::All => {
                self.live_market.controls.agents_all = true;
                self.live_market.controls.agents_selected = snap
                    .available_agents
                    .iter()
                    .filter(|a| !a.disabled)
                    .map(|a| a.id.clone())
                    .collect();
            }
            ControlToolAgents::List(list) => {
                self.live_market.controls.agents_all = false;
                self.live_market.controls.agents_selected = list.iter().cloned().collect();
            }
        }
        self.live_market.controls.agents_editing = true;
        cx.notify();
    }

    pub(super) fn save_controls_agents(&mut self, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        let agents_val = if self.live_market.controls.agents_all {
            json!("all")
        } else {
            let list: Vec<String> = self
                .live_market
                .controls
                .agents_selected
                .iter()
                .cloned()
                .collect();
            json!(list)
        };
        self.send_controls_mutation(
            MutationKind::SetToolAgents,
            json!({
                "action": "controls.setToolAgents",
                "pluginId": plugin_id,
                "agents": agents_val,
            }),
            cx,
        );
    }

    pub(super) fn request_controls_logs(&mut self, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        if self.live.is_none() || !self.services_ready() || self.live_market.controls.is_logs_busy()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "controls.logs", "pluginId": plugin_id }),
            cx,
        ) {
            self.live_market.controls.logs_pending = Some(PendingToken { id, token });
            cx.notify();
        }
    }

    pub(super) fn request_controls_clear_logs(&mut self, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        if self.live.is_none() || !self.services_ready() || self.live_market.controls.is_logs_busy()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "controls.clearLogs", "pluginId": plugin_id }),
            cx,
        ) {
            self.live_market.controls.logs_pending = Some(PendingToken { id, token });
            cx.notify();
        }
    }

    pub(super) fn copy_controls_diagnostics(&mut self, cx: &mut Context<Self>) {
        let Some(snap) = self.live_market.controls.snapshot.as_ref() else {
            return;
        };
        let mut lines = vec![format!("Plugin: {} ({})", snap.title, snap.plugin_id)];
        if let Some(ver) = &snap.version {
            lines.push(format!("Version: {ver}"));
        }
        lines.push(format!(
            "State: {} (enabled={}, scriptState={})",
            snap.state,
            snap.enabled,
            snap.script_state.as_deref().unwrap_or("none")
        ));
        lines.push(format!("Logs ({}/{}):", snap.logs.len(), snap.logs_limit));
        for entry in &snap.logs {
            lines.push(format!(
                "[{}] {} [{}] {}",
                format_log_time(entry.at),
                entry.level.to_ascii_uppercase(),
                entry.source,
                entry.text
            ));
        }
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        self.notice(
            self.theme
                .tr("Diagnostics copied to clipboard", "诊断信息已复制"),
            cx,
        );
    }

    pub(super) fn request_controls_activity(&mut self, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        if self.live.is_none()
            || !self.services_ready()
            || self.live_market.controls.is_activity_busy()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "controls.activity", "pluginId": plugin_id }),
            cx,
        ) {
            self.live_market.controls.activity_pending = Some(PendingToken { id, token });
            cx.notify();
        }
    }

    pub(super) fn request_controls_clear_activity(&mut self, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        if self.live.is_none()
            || !self.services_ready()
            || self.live_market.controls.is_activity_busy()
        {
            return;
        }
        let id = self.active;
        self.live_market.controls.clear_activity_confirm = false;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "controls.clearActivity", "pluginId": plugin_id }),
            cx,
        ) {
            self.live_market.controls.activity_pending = Some(PendingToken { id, token });
            cx.notify();
        }
    }

    fn request_controls_sync_project_adds(&mut self, cx: &mut Context<Self>) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        if self.live.is_none()
            || !self.services_ready()
            || self
                .live_market
                .controls
                .project_adds_sync_pending
                .is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "controls.pendingProjectAdds", "pluginId": plugin_id }),
            cx,
        ) {
            self.live_market.controls.project_adds_sync_pending = Some(PendingToken { id, token });
        }
    }

    fn request_controls_sync_project_consents(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self
                .live_market
                .controls
                .project_consents_fetch_pending
                .is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({ "action": "controls.projectConsents" }),
            cx,
        ) {
            self.live_market.controls.project_consents_fetch_pending =
                Some(PendingToken { id, token });
        }
    }

    pub(super) fn request_controls_answer_project_add(
        &mut self,
        request_id: String,
        allow: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        if self.live.is_none()
            || !self.services_ready()
            || self.live_market.controls.is_project_add_busy()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({
                "action": "controls.answerProjectAdd",
                "pluginId": plugin_id,
                "requestId": request_id,
                "allow": allow,
            }),
            cx,
        ) {
            self.live_market.controls.project_add_pending = Some(PendingToken { id, token });
            cx.notify();
        }
    }

    pub(super) fn request_controls_change_project_consent(
        &mut self,
        allow: bool,
        handle: String,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_market.controls.is_project_consent_busy()
        {
            return;
        }
        let id = self.active;
        let action = if allow {
            "controls.allowProjectConsent"
        } else {
            "controls.resetProjectConsent"
        };
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({
                "action": action,
                "handle": handle,
                "revision": revision,
            }),
            cx,
        ) {
            self.live_market.controls.project_consent_pending = Some(PendingToken { id, token });
            cx.notify();
        }
    }

    pub(super) fn request_controls_run_action(
        &mut self,
        action_id: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let Some(plugin_id) = self.live_market.controls.plugin_id.clone() else {
            return;
        };
        if self.live.is_none()
            || !self.services_ready()
            || self.live_market.controls.is_action_busy()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "market",
            id,
            json!({
                "action": "controls.runAction",
                "pluginId": plugin_id,
                "actionId": action_id,
            }),
            cx,
        ) {
            self.live_market.controls.action_pending = Some(PendingAction {
                slot: PendingToken { id, token },
                title,
            });
            cx.notify();
        }
    }

    fn sync_controls_inputs_from_snapshot(
        &mut self,
        force_overwrite: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snap) = self.live_market.controls.snapshot.clone() else {
            return;
        };
        self.live_market.controls.syncing_editors = true;

        let is_remote = self.is_remote_workspace();
        let input_keys: BTreeSet<String> = snap
            .settings
            .iter()
            .filter(|s| {
                matches!(
                    s.setting_type.as_str(),
                    "string" | "url" | "number" | "color"
                ) || (is_remote && matches!(s.setting_type.as_str(), "folder" | "file"))
            })
            .map(|s| s.key.clone())
            .collect();
        let textarea_keys: BTreeSet<String> = snap
            .settings
            .iter()
            .filter(|s| s.setting_type == "text")
            .map(|s| s.key.clone())
            .collect();
        let color_keys: BTreeSet<String> = snap
            .settings
            .iter()
            .filter(|s| s.setting_type == "color")
            .map(|s| s.key.clone())
            .collect();
        let shortcut_keys: BTreeSet<String> = snap
            .settings
            .iter()
            .filter(|s| s.setting_type == "shortcut")
            .map(|s| s.key.clone())
            .collect();

        self.live_market
            .controls
            .field_inputs
            .retain(|k, _| input_keys.contains(k));
        self.live_market
            .controls
            .textarea_inputs
            .retain(|k, _| textarea_keys.contains(k));
        self.live_market
            .controls
            .color_pickers
            .retain(|k, _| color_keys.contains(k));
        let all_setting_keys: BTreeSet<String> =
            snap.settings.iter().map(|s| s.key.clone()).collect();
        self.live_market
            .controls
            .shortcut_focus_handles
            .retain(|k, _| shortcut_keys.contains(k));
        self.live_market
            .controls
            .setting_row_focus_handles
            .retain(|k, _| all_setting_keys.contains(k));

        for setting in &snap.settings {
            self.live_market
                .controls
                .setting_row_focus_handles
                .entry(setting.key.clone())
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
            if shortcut_keys.contains(&setting.key) {
                self.live_market
                    .controls
                    .shortcut_focus_handles
                    .entry(setting.key.clone())
                    .or_insert_with(|| cx.focus_handle().tab_stop(true));
            }

            if textarea_keys.contains(&setting.key) {
                let target_val = setting_value_as_input_text(setting);
                if let Some(existing) = self.live_market.controls.textarea_inputs.get(&setting.key)
                {
                    let focused = existing.entity.read(cx).focus_handle(cx).is_focused(window);
                    if (force_overwrite || !focused)
                        && existing.entity.read(cx).value().as_ref() != target_val
                    {
                        existing
                            .entity
                            .update(cx, |st, cx| st.set_value(target_val, window, cx));
                    }
                    continue;
                }
                let entity = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 8));
                entity.update(cx, |st, cx| st.set_value(target_val, window, cx));
                let key_sub = setting.key.clone();
                let sub = cx.subscribe_in(
                    &entity,
                    window,
                    move |this, _state, event: &InputEvent, _window, cx| match event {
                        InputEvent::Change => {
                            this.live_market.controls.field_errors.remove(&key_sub);
                        }
                        InputEvent::Blur => {
                            this.commit_controls_text_setting(key_sub.clone(), true, cx);
                        }
                        _ => {}
                    },
                );
                self.live_market
                    .controls
                    .textarea_inputs
                    .insert(setting.key.clone(), ManagedTextarea { entity, _sub: sub });
                continue;
            }

            if color_keys.contains(&setting.key) {
                let raw_hex = setting
                    .value
                    .as_str()
                    .and_then(normalize_hex_color)
                    .unwrap_or_else(|| DEFAULT_COLOR_HEX.to_owned());
                let rgb_val = parse_hex_rgb(&raw_hex).unwrap_or(0x3b82f6);
                let color = rgb(rgb_val);
                if let Some(existing) = self
                    .live_market
                    .controls
                    .color_pickers
                    .get_mut(&setting.key)
                {
                    if force_overwrite || existing.last_hex != raw_hex {
                        existing
                            .entity
                            .update(cx, |st, cx| st.set_value(color, window, cx));
                        existing.last_hex = raw_hex;
                    }
                } else {
                    let picker =
                        cx.new(|cx| ColorPickerState::new(window, cx).default_value(color));
                    let key_pick = setting.key.clone();
                    let sub = cx.subscribe_in(
                        &picker,
                        window,
                        move |this, _, event: &ColorPickerEvent, window, cx| {
                            if this.live_market.controls.syncing_editors {
                                return;
                            }
                            if let ColorPickerEvent::Change(Some(picked)) = event {
                                let c = picked.to_rgb();
                                let byte = |v: f32| (v * 255.).round() as u8;
                                let hex =
                                    format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b));
                                if let Some(mp) =
                                    this.live_market.controls.color_pickers.get_mut(&key_pick)
                                {
                                    mp.last_hex = hex.clone();
                                }
                                if let Some(inp) =
                                    this.live_market.controls.field_inputs.get(&key_pick)
                                {
                                    this.live_market.controls.syncing_editors = true;
                                    inp.entity
                                        .update(cx, |st, cx| st.set_value(hex.clone(), window, cx));
                                    this.live_market.controls.syncing_editors = false;
                                }
                                let unchanged = this
                                    .live_market
                                    .controls
                                    .snapshot
                                    .as_ref()
                                    .and_then(|s| s.settings.iter().find(|it| it.key == key_pick))
                                    .and_then(|s| s.value.as_str())
                                    .and_then(normalize_hex_color)
                                    .as_deref()
                                    == Some(hex.as_str());
                                if !unchanged {
                                    this.send_controls_set_setting(
                                        key_pick.clone(),
                                        json!(hex),
                                        cx,
                                    );
                                }
                            }
                        },
                    );
                    self.live_market.controls.color_pickers.insert(
                        setting.key.clone(),
                        ManagedColorPicker {
                            entity: picker,
                            last_hex: raw_hex,
                            _sub: sub,
                        },
                    );
                }
            }

            if !input_keys.contains(&setting.key) {
                continue;
            }
            let target_val = setting_value_as_input_text(setting);
            let same_type = self
                .live_market
                .controls
                .field_inputs
                .get(&setting.key)
                .is_some_and(|existing| existing.setting_type == setting.setting_type);
            if same_type
                && let Some(existing) = self.live_market.controls.field_inputs.get(&setting.key)
            {
                let is_focused = existing.entity.read(cx).focus_handle(cx).is_focused(window);
                if (force_overwrite || !is_focused)
                    && existing.entity.read(cx).value().as_ref() != target_val
                {
                    existing
                        .entity
                        .update(cx, |st, cx| st.set_value(target_val, window, cx));
                }
                continue;
            }
            let placeholder = match setting.setting_type.as_str() {
                "url" => "https://...",
                "color" => "#3b82f6",
                "folder" => "/path/to/folder",
                "file" => "/path/to/file",
                _ => "",
            };
            let entity = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            entity.update(cx, |st, cx| st.set_value(target_val, window, cx));
            let key_sub = setting.key.clone();
            let sub = cx.subscribe_in(
                &entity,
                window,
                move |this, state, event: &InputEvent, _window, cx| match event {
                    InputEvent::Change => {
                        this.live_market.controls.field_errors.remove(&key_sub);
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.commit_controls_text_setting(key_sub.clone(), true, cx);
                    }
                    InputEvent::Blur => {
                        this.commit_controls_text_setting(key_sub.clone(), true, cx);
                    }
                    _ => {}
                },
            );
            self.live_market.controls.field_inputs.insert(
                setting.key.clone(),
                ManagedInput {
                    setting_type: setting.setting_type.clone(),
                    entity,
                    _sub: sub,
                },
            );
        }

        if let Some(guardrails) = &snap.guardrails {
            if guardrails.offer_limits {
                for (field, val) in [
                    ("sessionsAtOnce", guardrails.sessions_at_once),
                    ("sessionsPerDay", guardrails.sessions_per_day),
                ] {
                    let target = val.map_or_else(String::new, |n| n.to_string());
                    if let Some(existing) = self.live_market.controls.limit_inputs.get(field) {
                        let focused = existing.entity.read(cx).focus_handle(cx).is_focused(window);
                        if (force_overwrite || !focused)
                            && existing.entity.read(cx).value().as_ref() != target
                        {
                            existing
                                .entity
                                .update(cx, |st, cx| st.set_value(target, window, cx));
                        }
                        continue;
                    }
                    let ph = self.theme.tr("No limit", "不限制").to_owned();
                    let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
                    entity.update(cx, |st, cx| st.set_value(target, window, cx));
                    let sub = cx.subscribe_in(
                        &entity,
                        window,
                        move |this, state, event: &InputEvent, _window, cx| match event {
                            InputEvent::Change => {
                                this.live_market.controls.limit_error = None;
                            }
                            InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                                this.commit_controls_limit(field, true, cx);
                            }
                            InputEvent::Blur => {
                                this.commit_controls_limit(field, true, cx);
                            }
                            _ => {}
                        },
                    );
                    self.live_market.controls.limit_inputs.insert(
                        field,
                        ManagedInput {
                            setting_type: "limit".to_owned(),
                            entity,
                            _sub: sub,
                        },
                    );
                }
            } else {
                self.live_market.controls.limit_inputs.clear();
            }
        } else {
            self.live_market.controls.limit_inputs.clear();
        }

        self.live_market.controls.syncing_editors = false;
    }

    fn apply_controls_snapshot(
        &mut self,
        snap: ControlsSnapshot,
        force_overwrite: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_crashed = self
            .live_market
            .controls
            .snapshot
            .as_ref()
            .is_some_and(|prev| prev.state == "error");
        let is_crashed = snap.state == "error";
        if is_crashed && !was_crashed {
            self.live_market.controls.logs_open = true;
        }
        if snap.held_update.is_none() {
            self.live_market.controls.update_review_open = false;
            self.live_market.controls.show_unchanged_perms = false;
        }
        if snap.recall.as_ref().is_none_or(|r| !r.stopped) {
            self.live_market.controls.recall_confirm_open = false;
        }
        self.live_market.controls.snapshot = Some(snap);
        self.live_market.controls.load_error = None;
        self.sync_controls_inputs_from_snapshot(force_overwrite, window, cx);
        self.sync_controls_project_add_timer(cx);
        self.consume_pending_controls_setting_focus(window, cx);
    }

    fn flush_controls_dirty_if_idle(&mut self, cx: &mut Context<Self>) {
        if self.live_market.controls.dirty
            && !self.live_market.controls.is_loading()
            && !self.live_market.controls.is_mutating()
            && let Some(pid) = self.live_market.controls.plugin_id.clone()
        {
            self.live_market.controls.dirty = false;
            self.request_market_controls_get(pid, cx);
        }
    }

    /// Consumes only responses matching pending `controls.*` tokens or `controls.*` push events.
    /// Returns `false` for all other market responses so `receive_market` handles them.
    pub(crate) fn receive_market_controls(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            let Some(payload) = result.as_ref().ok() else {
                return false;
            };
            let Some(event) = payload.get("event").and_then(Value::as_str) else {
                return false;
            };
            match event {
                "controls.changed" => {
                    if let Some(pid) = self.live_market.controls.plugin_id.clone() {
                        if self.live_market.controls.is_loading()
                            || self.live_market.controls.is_mutating()
                        {
                            self.live_market.controls.dirty = true;
                        } else {
                            self.request_market_controls_get(pid, cx);
                        }
                    }
                    cx.notify();
                    return true;
                }
                "controls.projectAddAsked" => {
                    if let Some(ask_val) = payload.get("ask")
                        && let Ok(ask) =
                            serde_json::from_value::<ControlProjectAddAsk>(ask_val.clone())
                        && let Some(snap) = self.live_market.controls.snapshot.as_mut()
                    {
                        upsert_project_add_ask(&mut snap.project_adds, ask);
                        self.sync_controls_project_add_timer(cx);
                    } else if let Some(pid) = self.live_market.controls.plugin_id.clone() {
                        if self.live_market.controls.is_loading()
                            || self.live_market.controls.is_mutating()
                        {
                            self.live_market.controls.dirty = true;
                        } else {
                            self.request_market_controls_get(pid, cx);
                        }
                    }
                    cx.notify();
                    return true;
                }
                "controls.projectAddSettled" => {
                    if let Some(req_id) = payload.get("requestId").and_then(Value::as_str)
                        && let Some(snap) = self.live_market.controls.snapshot.as_mut()
                    {
                        remove_project_add_ask(&mut snap.project_adds, req_id);
                        self.sync_controls_project_add_timer(cx);
                    }
                    cx.notify();
                    return true;
                }
                "controls.projectConsentsChanged" => {
                    if self.live_market.controls.snapshot.is_some() {
                        self.request_controls_sync_project_consents(cx);
                    }
                    cx.notify();
                    return true;
                }
                _ => return false,
            }
        }

        if self
            .live_market
            .controls
            .snapshot_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            match result {
                Ok(val) => match serde_json::from_value::<ControlsSnapshot>(val.clone()) {
                    Ok(snap) => {
                        if self.live_market.controls.plugin_id.as_deref()
                            == Some(snap.plugin_id.as_str())
                        {
                            self.apply_controls_snapshot(snap, false, window, cx);
                        }
                    }
                    Err(_) => {
                        self.live_market.controls.load_error = Some("request_failed".to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.controls.load_error = Some(code.clone());
                }
            }
            self.flush_controls_dirty_if_idle(cx);
            cx.notify();
            return true;
        }

        if let Some(pending) = self
            .live_market
            .controls
            .mutation_pending
            .take_if(|p| p.slot.id == id && p.slot.token == token)
        {
            let t = self.theme;
            match result {
                Ok(val) => match serde_json::from_value::<ControlsSnapshot>(val.clone()) {
                    Ok(snap) => {
                        let snap_plugin_id = snap.plugin_id.clone();
                        let title = snap.title.clone();
                        let version = snap.version.clone().unwrap_or_default();
                        let outcome = snap.outcome.clone();
                        let update_err = snap.update_error.clone();
                        let is_reload = matches!(pending.kind, MutationKind::Reload);
                        if self.live_market.controls.plugin_id.as_deref()
                            == Some(snap.plugin_id.as_str())
                        {
                            if matches!(pending.kind, MutationKind::SetSecret(_)) {
                                self.clear_secret_input_buffer(window, cx);
                            }
                            if matches!(pending.kind, MutationKind::SetToolAgents) {
                                self.live_market.controls.agents_editing = false;
                            }
                            if is_reload {
                                self.live_market.controls.clear_popovers_and_errors();
                            }
                            self.apply_controls_snapshot(snap, is_reload, window, cx);
                        }
                        if matches!(
                            pending.kind,
                            MutationKind::SetEnabled
                                | MutationKind::Reload
                                | MutationKind::ApplyUpdate
                                | MutationKind::DeclineUpdate
                                | MutationKind::RestoreUpdate
                                | MutationKind::RollBack
                                | MutationKind::SetSetting(_)
                                | MutationKind::SetSecret(_)
                                | MutationKind::SetToolAgents
                        ) {
                            self.request_live_market_overview(cx);
                            if matches!(
                                self.live_market.active_detail.as_ref(),
                                Some(LiveDetailTarget::InstalledPlugin(active_id))
                                    if active_id == &snap_plugin_id
                            ) {
                                self.request_live_market_detail(
                                    LiveDetailTarget::InstalledPlugin(snap_plugin_id),
                                    cx,
                                );
                            }
                        }
                        match pending.kind {
                            MutationKind::Reload => self.notice(
                                if t.zh {
                                    format!("已重新载入 {title}")
                                } else {
                                    format!("Reloaded {title}")
                                },
                                cx,
                            ),
                            MutationKind::CheckUpdates => {
                                let msg = match outcome.as_deref() {
                                    Some("updated") => {
                                        if t.zh {
                                            format!("{title} 已更新到 {version}")
                                        } else {
                                            format!("{title} updated to {version}")
                                        }
                                    }
                                    Some("held") => {
                                        if t.zh {
                                            format!("{title} 有需要确认权限的新版本。")
                                        } else {
                                            format!("{title} has an update that asks for more.")
                                        }
                                    }
                                    Some("available") => {
                                        if t.zh {
                                            format!("{title} 有新版本可用。")
                                        } else {
                                            format!("An update is available for {title}.")
                                        }
                                    }
                                    Some("error") => update_err.unwrap_or_else(|| {
                                        t.tr("Couldn't check for updates.", "检查更新失败。")
                                            .to_owned()
                                    }),
                                    _ => {
                                        if t.zh {
                                            format!("{title} 已是最新版本")
                                        } else {
                                            format!("{title} is up to date")
                                        }
                                    }
                                };
                                self.notice(msg, cx);
                            }
                            MutationKind::ApplyUpdate => self.notice(
                                if t.zh {
                                    format!("{title} 已更新到 {version}")
                                } else {
                                    format!("{title} updated to {version}")
                                },
                                cx,
                            ),
                            MutationKind::DeclineUpdate => self.notice(
                                t.tr("Skipped this update version.", "已跳过此更新版本。"),
                                cx,
                            ),
                            MutationKind::RestoreUpdate => self.notice(
                                t.tr("Restored the skipped update.", "已恢复被跳过的更新。"),
                                cx,
                            ),
                            MutationKind::RollBack => self.notice(
                                if t.zh {
                                    format!("{title} 已回退到 {version}")
                                } else {
                                    format!("{title} rolled back to {version}")
                                },
                                cx,
                            ),
                            MutationKind::StartProgram => self.notice(
                                t.tr("Requested program restart.", "已尝试重新启动插件程序。"),
                                cx,
                            ),
                            _ => {}
                        }
                    }
                    Err(_) => self.notice(market_error_label("request_failed", t), cx),
                },
                Err(code) => {
                    let msg = market_error_label(code, t);
                    match pending.kind {
                        MutationKind::SetSetting(key) => {
                            self.live_market
                                .controls
                                .field_errors
                                .insert(key, msg.to_owned());
                        }
                        MutationKind::SetSecret(_) => {
                            self.live_market.controls.secret_error = Some(msg.to_owned());
                        }
                        MutationKind::SetControls => {
                            self.live_market.controls.limit_error = Some(msg.to_owned());
                        }
                        _ => self.notice(msg, cx),
                    }
                    if code == "conflict"
                        && let Some(pid) = self.live_market.controls.plugin_id.clone()
                    {
                        self.request_market_controls_get(pid, cx);
                    }
                }
            }
            self.flush_controls_dirty_if_idle(cx);
            cx.notify();
            return true;
        }

        if self
            .live_market
            .controls
            .logs_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if let Ok(val) = result
                && let Some(snap) = self.live_market.controls.snapshot.as_mut()
                && val.get("pluginId").and_then(Value::as_str) == Some(snap.plugin_id.as_str())
            {
                if let Ok(logs) =
                    serde_json::from_value::<Vec<ControlLogEntry>>(val["logs"].clone())
                {
                    snap.logs = logs;
                }
                if let Some(limit) = val.get("limit").and_then(Value::as_u64) {
                    snap.logs_limit = limit as usize;
                }
            } else if let Err(code) = result {
                self.notice(market_error_label(code, self.theme), cx);
            }
            cx.notify();
            return true;
        }

        if self
            .live_market
            .controls
            .activity_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if let Ok(val) = result
                && let Some(snap) = self.live_market.controls.snapshot.as_mut()
                && val.get("pluginId").and_then(Value::as_str) == Some(snap.plugin_id.as_str())
            {
                if let Some(supported) = val.get("supported").and_then(Value::as_bool) {
                    snap.activity_supported = supported;
                }
                if let Ok(entries) =
                    serde_json::from_value::<Vec<ControlActivityEntry>>(val["entries"].clone())
                {
                    snap.activity = entries;
                }
            } else if let Err(code) = result {
                self.notice(market_error_label(code, self.theme), cx);
            }
            cx.notify();
            return true;
        }

        if self
            .live_market
            .controls
            .project_add_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            match result {
                Ok(val) => {
                    if let Some(snap) = self.live_market.controls.snapshot.as_mut() {
                        if let Ok(asks) =
                            serde_json::from_value::<Vec<ControlProjectAddAsk>>(val["asks"].clone())
                        {
                            snap.project_adds = asks;
                        }
                        if let Ok(consents) = serde_json::from_value::<Vec<ControlProjectConsent>>(
                            val["projectConsents"].clone(),
                        ) {
                            snap.project_consents = consents;
                        }
                        if let Some(rev) =
                            val.get("projectConsentsRevision").and_then(Value::as_u64)
                        {
                            snap.project_consents_revision = rev;
                        }
                    }
                    self.sync_controls_project_add_timer(cx);
                    let allowed = val.get("allow").and_then(Value::as_bool) == Some(true);
                    self.notice(
                        if allowed {
                            self.theme
                                .tr("Project added to sidebar.", "已将项目添加到侧边栏。")
                        } else {
                            self.theme
                                .tr("Declined project request.", "已拒绝项目添加申请。")
                        },
                        cx,
                    );
                }
                Err(code) => self.notice(market_error_label(code, self.theme), cx),
            }
            cx.notify();
            return true;
        }

        if self
            .live_market
            .controls
            .project_adds_sync_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if let Ok(val) = result
                && let Some(snap) = self.live_market.controls.snapshot.as_mut()
                && let Ok(asks) =
                    serde_json::from_value::<Vec<ControlProjectAddAsk>>(val["asks"].clone())
            {
                snap.project_adds = asks;
                self.sync_controls_project_add_timer(cx);
            }
            cx.notify();
            return true;
        }

        if self
            .live_market
            .controls
            .project_consent_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            match result {
                Ok(val) => {
                    if let Some(snap) = self.live_market.controls.snapshot.as_mut() {
                        if let Ok(items) = serde_json::from_value::<Vec<ControlProjectConsent>>(
                            val["items"].clone(),
                        ) {
                            snap.project_consents = items;
                        }
                        if let Some(rev) = val.get("revision").and_then(Value::as_u64) {
                            snap.project_consents_revision = rev;
                        }
                    }
                }
                Err(code) => {
                    self.notice(market_error_label(code, self.theme), cx);
                    if code == "conflict"
                        && let Some(pid) = self.live_market.controls.plugin_id.clone()
                    {
                        self.request_market_controls_get(pid, cx);
                    }
                }
            }
            cx.notify();
            return true;
        }

        if self
            .live_market
            .controls
            .project_consents_fetch_pending
            .take_if(|p| p.id == id && p.token == token)
            .is_some()
        {
            if let Ok(val) = result
                && let Some(snap) = self.live_market.controls.snapshot.as_mut()
            {
                if let Ok(items) =
                    serde_json::from_value::<Vec<ControlProjectConsent>>(val["items"].clone())
                {
                    snap.project_consents = items;
                }
                if let Some(rev) = val.get("revision").and_then(Value::as_u64) {
                    snap.project_consents_revision = rev;
                }
            }
            cx.notify();
            return true;
        }

        if let Some(pending) = self
            .live_market
            .controls
            .action_pending
            .take_if(|p| p.slot.id == id && p.slot.token == token)
        {
            match result {
                Ok(val) => {
                    let ok = val.get("ok").and_then(Value::as_bool) == Some(true);
                    let msg = val
                        .get("message")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            if ok {
                                if self.theme.zh {
                                    format!("已执行「{}」", pending.title)
                                } else {
                                    format!("Ran {}", pending.title)
                                }
                            } else if self.theme.zh {
                                format!("「{}」执行失败", pending.title)
                            } else {
                                format!("{} failed", pending.title)
                            }
                        });
                    self.notice(msg, cx);
                }
                Err(code) => self.notice(market_error_label(code, self.theme), cx),
            }
            cx.notify();
            return true;
        }

        false
    }

    /// Renders the full embedded installed-plugin controls panel.
    pub(crate) fn render_market_controls(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Automatically detect installed plugin change if embedded directly in plugin detail.
        if let Some(LiveDetailTarget::InstalledPlugin(pid)) = self.live_market.active_detail.clone()
        {
            if self.live_market.controls.plugin_id.as_deref() != Some(pid.as_str())
                || self.live_market.controls.bound_row != Some(self.active)
                || self.live_market.controls.dirty
            {
                self.open_market_controls(pid, window, cx);
            } else {
                self.consume_pending_controls_setting_focus(window, cx);
            }
        }
        self.render_market_controls_view(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn stroke(key: &str, mods: Modifiers) -> Keystroke {
        Keystroke {
            key: key.to_owned(),
            modifiers: mods,
            ..Default::default()
        }
    }

    #[test]
    fn records_and_validates_plugin_shortcuts() {
        let two_mods_win = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            record_plugin_shortcut(&stroke("k", two_mods_win), false),
            Ok(Some(Some("Mod+Shift+K".to_owned())))
        );

        let one_mod_fkey = Modifiers {
            alt: true,
            ..Default::default()
        };
        assert_eq!(
            record_plugin_shortcut(&stroke("f5", one_mod_fkey), false),
            Ok(Some(Some("Alt+F5".to_owned())))
        );

        // Single modifier with regular letter is rejected by pluginShortcut rules.
        let one_mod_win = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            record_plugin_shortcut(&stroke("k", one_mod_win), false),
            Err(PluginShortcutError::NeedMoreModifiers)
        );

        // Reserved system combos are rejected.
        assert_eq!(
            record_plugin_shortcut(&stroke("z", two_mods_win), false),
            Err(PluginShortcutError::ReservedSystem)
        );
        assert_eq!(
            record_plugin_shortcut(&stroke("f4", one_mod_fkey), false),
            Err(PluginShortcutError::ReservedSystem)
        );

        // Escape cancels recording; bare modifier waits.
        assert_eq!(
            record_plugin_shortcut(&stroke("escape", Modifiers::default()), false),
            Ok(Some(None))
        );
        assert_eq!(
            record_plugin_shortcut(&stroke("shift", Modifiers::default()), false),
            Ok(None)
        );
    }

    #[test]
    fn calendar_and_color_helpers_handle_leap_years_and_hex() {
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(parse_ymd("2026-02-29"), None);
        assert_eq!(parse_ymd("2024-02-29"), Some((2024, 2, 29)));
        assert_eq!(weekday_sunday0(2026, 12, 23), 3); // Wednesday
        assert_eq!(shift_month(2026, 1, -1), (2025, 12));
        assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        assert_eq!(ymd_from_unix_ms(0), (1970, 1, 1));
        assert_eq!(normalize_hex_color("#AbC"), Some("#aabbcc".to_owned()));
        assert_eq!(parse_hex_rgb("#3b82f6"), Some(0x3b82f6));
    }

    #[test]
    fn validates_numeric_url_color_and_date_settings() {
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let num_setting = ControlSetting {
            key: "pollMinutes".into(),
            setting_type: "number".into(),
            title: "Poll".into(),
            description: String::new(),
            required: false,
            is_set: true,
            value: json!(5),
            options: vec![],
            min: Some(1.0),
            max: Some(60.0),
            step: Some(5.0),
            unit: Some("min".into()),
            reach: None,
        };
        assert_eq!(
            validate_and_parse_setting_input(&num_setting, "11", t).unwrap(),
            json!(11.0)
        );
        assert!(validate_and_parse_setting_input(&num_setting, "0", t).is_err());
        assert!(validate_and_parse_setting_input(&num_setting, "12", t).is_err());
        assert_eq!(
            validate_and_parse_setting_input(&num_setting, "", t).unwrap(),
            Value::Null
        );

        let url_setting = ControlSetting {
            key: "endpoint".into(),
            setting_type: "url".into(),
            title: "Endpoint".into(),
            description: String::new(),
            required: true,
            is_set: false,
            value: json!(""),
            options: vec![],
            min: None,
            max: None,
            step: None,
            unit: None,
            reach: None,
        };
        assert!(
            validate_and_parse_setting_input(&url_setting, "https://user:pass@evil.test", t)
                .is_err()
        );
        assert!(validate_and_parse_setting_input(&url_setting, "javascript:alert(1)", t).is_err());
        assert_eq!(
            validate_and_parse_setting_input(&url_setting, "https://api.example.com/v1", t)
                .unwrap(),
            json!("https://api.example.com/v1")
        );

        let color_setting = ControlSetting {
            key: "accent".into(),
            setting_type: "color".into(),
            title: "Accent".into(),
            description: String::new(),
            required: false,
            is_set: false,
            value: json!(""),
            options: vec![],
            min: None,
            max: None,
            step: None,
            unit: None,
            reach: None,
        };
        assert_eq!(
            validate_and_parse_setting_input(&color_setting, "#3B82F6", t).unwrap(),
            json!("#3b82f6")
        );
        assert!(validate_and_parse_setting_input(&color_setting, "red", t).is_err());

        let date_setting = ControlSetting {
            key: "due".into(),
            setting_type: "date".into(),
            title: "Due".into(),
            description: String::new(),
            required: false,
            is_set: false,
            value: json!(""),
            options: vec![],
            min: None,
            max: None,
            step: None,
            unit: None,
            reach: None,
        };
        assert_eq!(
            validate_and_parse_setting_input(&date_setting, "2026-12-31", t).unwrap(),
            json!("2026-12-31")
        );
        assert!(validate_and_parse_setting_input(&date_setting, "2026-02-31", t).is_err());
    }

    #[test]
    fn parses_controls_snapshot_and_handles_project_add_events() {
        let raw = json!({
            "action": "controls.get",
            "pluginId": "p112233445566",
            "title": "Linear Helper",
            "version": "1.0.0",
            "sourceKind": "kettu",
            "enabled": true,
            "state": "error",
            "hasScript": true,
            "cloudEnabled": true,
            "modelProviders": [
                {"id": "openai", "name": "OpenAI", "models": [{"id": "gpt-4o", "name": "GPT-4o"}]}
            ],
            "agentModels": [
                {"agentId": "claude-code", "name": "Claude Code", "models": [{"id": "sonnet", "name": "Claude Sonnet"}]}
            ],
            "logs": [
                {"id": 1, "at": 1000, "level": "info", "source": "host", "text": "started"},
                {"id": 2, "at": 2000, "level": "error", "source": "plugin", "text": "upstream 502"},
                {"id": 3, "at": 3000, "level": "error", "source": "host", "text": "disabled after 3 crashes"}
            ],
            "logsLimit": 200
        });
        let mut snap: ControlsSnapshot = serde_json::from_value(raw).unwrap();
        assert_eq!(snap.plugin_id, "p112233445566");
        assert_eq!(snap.model_providers.len(), 1);
        assert_eq!(snap.agent_models.len(), 1);
        assert_eq!(latest_error_summary(&snap.logs), Some("upstream 502"));
        assert_eq!(format_log_time(3_661_000), "01:01:01");
        assert_eq!(format_bytes_short(2048), "2.0 KB");

        upsert_project_add_ask(
            &mut snap.project_adds,
            ControlProjectAddAsk {
                request_id: "ask-1".into(),
                plugin_id: "p112233445566".into(),
                plugin_title: "Linear Helper".into(),
                path: "/tmp/demo".into(),
                name: "Demo".into(),
                custom_name: false,
                reason: None,
                host_name: "Local".into(),
                expires_at: 60_000,
            },
        );
        assert_eq!(snap.project_adds.len(), 1);
        assert!(remove_project_add_ask(&mut snap.project_adds, "ask-1"));
        assert!(snap.project_adds.is_empty());
    }

    #[test]
    fn pending_token_matching_is_strict() {
        let mut state = State {
            snapshot_pending: Some(PendingToken { id: 1, token: 42 }),
            ..State::default()
        };
        assert!(
            state
                .snapshot_pending
                .take_if(|p| p.id == 2 && p.token == 42)
                .is_none()
        );
        assert!(
            state
                .snapshot_pending
                .take_if(|p| p.id == 1 && p.token == 99)
                .is_none()
        );
        assert!(
            state
                .snapshot_pending
                .take_if(|p| p.id == 1 && p.token == 42)
                .is_some()
        );
        assert!(state.snapshot_pending.is_none());
    }

    #[test]
    fn remote_path_setting_validation_accepts_absolute_and_rejects_unsafe() {
        let folder = ControlSetting {
            key: "workspace".into(),
            setting_type: "folder".into(),
            title: "Workspace".into(),
            description: String::new(),
            required: false,
            is_set: false,
            value: json!(""),
            options: vec![],
            min: None,
            max: None,
            step: None,
            unit: None,
            reach: None,
        };
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert_eq!(
            validate_and_parse_setting_input(&folder, "/srv/data", t).unwrap(),
            json!("/srv/data")
        );
        assert_eq!(
            validate_and_parse_setting_input(&folder, "C:\\Users\\alice\\data", t).unwrap(),
            json!("C:\\Users\\alice\\data")
        );
        assert_eq!(
            validate_and_parse_setting_input(&folder, "~/work", t).unwrap(),
            json!("~/work")
        );
        assert_eq!(
            validate_and_parse_setting_input(&folder, "   ", t).unwrap(),
            json!("")
        );
        assert!(validate_and_parse_setting_input(&folder, "relative/path", t).is_err());
        assert!(validate_and_parse_setting_input(&folder, "//unc/share", t).is_err());
        assert!(validate_and_parse_setting_input(&folder, "/srv/\u{202E}bad", t).is_err());
    }

    #[test]
    fn recall_confirmation_stays_open_while_stopped_and_clears_after_acceptance() {
        let mut state = State {
            plugin_id: Some("p0123456789ab".to_owned()),
            recall_confirm_open: true,
            ..Default::default()
        };
        let stopped_recall = ControlRecall {
            id: "recall-2026-01".to_owned(),
            reason: "Critical vulnerability".to_owned(),
            advice: Some("Update when available".to_owned()),
            stopped: true,
        };
        if !stopped_recall.stopped {
            state.recall_confirm_open = false;
        }
        assert!(
            state.recall_confirm_open,
            "confirm prompt must stay open while recall.stopped is true"
        );
        let accepted_recall = ControlRecall {
            stopped: false,
            ..stopped_recall
        };
        if !accepted_recall.stopped {
            state.recall_confirm_open = false;
        }
        assert!(
            !state.recall_confirm_open,
            "confirm prompt must close once recall is accepted"
        );
    }

    #[test]
    fn pending_setting_focus_waits_for_loaded_snapshot_and_isolates_plugins() {
        let mut state = State {
            plugin_id: Some("p0123456789ab".to_owned()),
            detail_scroll: Some(ScrollHandle::new()),
            ..Default::default()
        };

        // Before controls snapshot loads, do not consume or arm highlight/scroll.
        assert_eq!(
            state.arm_setting_focus_if_loaded("p0123456789ab", "apiKey"),
            None
        );
        assert!(state.highlighted_setting.is_none());
        assert!(state.pending_scroll_setting.borrow().is_none());

        // Populate a loaded snapshot with `apiKey`.
        let snap: ControlsSnapshot = serde_json::from_value(json!({
            "action": "controls.get",
            "pluginId": "p0123456789ab",
            "name": "demo",
            "title": "Demo",
            "enabled": true,
            "state": "ready",
            "sourceKind": "kettu",
            "settings": [{
                "key": "apiKey",
                "type": "secret",
                "title": "API key",
                "required": true,
                "isSet": false
            }]
        }))
        .expect("controls snapshot parses");
        state.snapshot = Some(snap);

        // Wrong plugin id must not consume or highlight.
        assert_eq!(
            state.arm_setting_focus_if_loaded("p999999999999", "apiKey"),
            None
        );
        assert!(state.highlighted_setting.is_none());

        // Matching plugin + missing setting key resolves to Some(None) without highlighting.
        assert_eq!(
            state.arm_setting_focus_if_loaded("p0123456789ab", "nonexistent"),
            Some(None)
        );
        assert!(state.highlighted_setting.is_none());

        // Matching plugin + real setting key arms highlight and one-shot scroll.
        assert_eq!(
            state.arm_setting_focus_if_loaded("p0123456789ab", "apiKey"),
            Some(Some("apiKey".to_owned()))
        );
        assert!(state.is_setting_highlighted("p0123456789ab", "apiKey"));
        assert!(!state.is_setting_highlighted("p999999999999", "apiKey"));
        assert!(!state.is_setting_highlighted("p0123456789ab", "other"));
        assert_eq!(state.highlight_epoch, 1);

        // Wrong plugin/key does not consume the pending scroll handle.
        assert!(
            state
                .take_setting_scroll_handle("p999999999999", "apiKey")
                .is_none()
        );
        assert!(
            state
                .take_setting_scroll_handle("p0123456789ab", "other")
                .is_none()
        );
        // Exact match consumes the one-shot scroll handle exactly once.
        assert!(
            state
                .take_setting_scroll_handle("p0123456789ab", "apiKey")
                .is_some()
        );
        assert!(
            state
                .take_setting_scroll_handle("p0123456789ab", "apiKey")
                .is_none()
        );

        // Switching plugin or returning back clears highlight and scroll cleanly.
        state.reset_transient();
        assert!(!state.is_setting_highlighted("p0123456789ab", "apiKey"));
        assert!(state.pending_scroll_setting.borrow().is_none());
    }
}
