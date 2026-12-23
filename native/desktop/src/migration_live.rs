//! Import and Migration use the selected host for detection, preview and apply.
//!
//! Aligns with upstream:
//! - External Tool Migration (#3451): Orca, T3 Code, Paseo detection, on-demand SHA-256 verified
//!   migrator cache, 3-stage Migration Wizard (`scanning` -> `review` -> `done`), offline packages.
//! - Unified Import Bot (#6809): detected Orca Bots, Kettu `.zip` exports, and `ROLE.md` /
//!   `SOUL.md` folders with collision-safe naming and zero silent project grants.
//! - Session Import 2.0: `sessions.discoverImportable`, ephemeral `sessions.previewImportable`,
//!   single `Import & open` / `Fork copy` / Tier C `Continue with another Agent`, isolated CLI
//!   `sessions.registerImportConfigDir`, and bounded `sessions.importBatch` with `overrideCwd`.

mod bots;
mod sessions;
mod view;
mod wizard;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gpui::{
    AnyElement, AppContext as _, Context, Entity, PathPromptOptions, ScrollHandle, Subscription,
    Window,
};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireDetectedSource {
    pub(super) source: String,
    #[serde(default)]
    pub(super) detected: bool,
    #[serde(default)]
    pub(super) summary_hint: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireMigrationCacheStatus {
    #[serde(default)]
    pub(super) cached: bool,
    #[serde(default)]
    pub(super) version: Option<String>,
    #[serde(default)]
    pub(super) size_bytes: u64,
    #[serde(default)]
    pub(super) verified: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireMigrationProgress {
    pub(super) scan_id: String,
    pub(super) stage: String,
    #[serde(default)]
    pub(super) percent: u32,
    #[serde(default)]
    pub(super) version: Option<String>,
    #[serde(default)]
    pub(super) size_bytes: Option<u64>,
    #[serde(default)]
    pub(super) sha256_prefix: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireMigratorBadge {
    pub(super) version: String,
    #[serde(default)]
    pub(super) size_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireSkippedItem {
    #[serde(default)]
    pub(super) category: String,
    #[serde(default)]
    pub(super) label: String,
    #[serde(default)]
    pub(super) reason: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireMigrationWarning {
    #[serde(default)]
    pub(super) label: Option<String>,
    #[serde(default)]
    pub(super) message: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireMigrationSummary {
    #[serde(default)]
    pub(super) projects_total: usize,
    #[serde(default)]
    pub(super) projects_already_added: usize,
    #[serde(default)]
    pub(super) projects_repeated: usize,
    #[serde(default)]
    pub(super) project_names: Vec<String>,
    #[serde(default)]
    pub(super) external_worktrees_count: usize,
    #[serde(default)]
    pub(super) sessions_total: usize,
    #[serde(default)]
    pub(super) sessions_already_imported: usize,
    #[serde(default)]
    pub(super) sessions_native_count: usize,
    #[serde(default)]
    pub(super) sessions_replica_count: usize,
    #[serde(default)]
    pub(super) bots_total: usize,
    #[serde(default)]
    pub(super) bot_names: Vec<String>,
    #[serde(default)]
    pub(super) bot_memories_count: usize,
    #[serde(default)]
    pub(super) bot_skill_refs_count: usize,
    #[serde(default)]
    pub(super) bot_paused_routines_count: usize,
    #[serde(default)]
    pub(super) repo_init_scripts_count: usize,
    #[serde(default)]
    pub(super) repo_init_script_filenames: Vec<String>,
    #[serde(default)]
    pub(super) repo_init_script_previews: Vec<String>,
    #[serde(default)]
    pub(super) skipped_count: usize,
    #[serde(default)]
    pub(super) skipped_items: Vec<WireSkippedItem>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireMigratedBotCandidate {
    pub(super) id: String,
    #[serde(default)]
    pub(super) origin: String,
    #[serde(default)]
    pub(super) proposed_name: String,
    #[serde(default)]
    pub(super) proposed_handle: String,
    #[serde(default)]
    pub(super) collided: bool,
    #[serde(default)]
    pub(super) existing_name: Option<String>,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) role_source: String,
    #[serde(default)]
    pub(super) role_chars: usize,
    #[serde(default)]
    pub(super) memories_count: usize,
    #[serde(default)]
    pub(super) skill_refs_count: usize,
    #[serde(default)]
    pub(super) routines_count: usize,
    #[serde(default)]
    pub(super) workspace_file_count: usize,
    #[serde(default)]
    pub(super) archive_size_bytes: Option<u64>,
    #[serde(default)]
    pub(super) zip_checked: bool,
    #[serde(default)]
    pub(super) zip_traversal_rejected_count: usize,
    #[serde(default)]
    pub(super) skipped_credential_count: usize,
    #[serde(default)]
    pub(super) secret_memory_labels: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireGrantableProject {
    pub(super) path: String,
    pub(super) name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireMigrationPreview {
    pub(super) preview_id: String,
    #[serde(default)]
    pub(super) source_label: String,
    #[serde(default)]
    pub(super) is_bot_only: bool,
    #[serde(default)]
    pub(super) target_name: Option<String>,
    #[serde(default)]
    pub(super) migrator: Option<WireMigratorBadge>,
    #[serde(default)]
    pub(super) summary: WireMigrationSummary,
    #[serde(default)]
    pub(super) bots: Vec<WireMigratedBotCandidate>,
    #[serde(default)]
    pub(super) projects: Vec<WireGrantableProject>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireMigrationReceipt {
    #[serde(default)]
    pub(super) projects_added: usize,
    #[serde(default)]
    pub(super) projects_skipped: usize,
    #[serde(default)]
    pub(super) projects_repeated: usize,
    #[serde(default)]
    pub(super) projects_failed: usize,
    #[serde(default)]
    pub(super) sessions_imported: usize,
    #[serde(default)]
    pub(super) sessions_native_imported: usize,
    #[serde(default)]
    pub(super) sessions_replica_imported: usize,
    #[serde(default)]
    pub(super) sessions_skipped: usize,
    #[serde(default)]
    pub(super) sessions_failed: usize,
    #[serde(default)]
    pub(super) bots_created: usize,
    #[serde(default)]
    pub(super) bot_routines_created_paused: usize,
    #[serde(default)]
    pub(super) repo_init_scripts_saved: usize,
    #[serde(default)]
    pub(super) skipped_items: Vec<WireSkippedItem>,
    #[serde(default)]
    pub(super) warnings: Vec<WireMigrationWarning>,
    #[serde(default)]
    pub(super) cache_cleared: bool,
    #[serde(default)]
    pub(super) errors: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireContinueAgent {
    pub(super) id: String,
    pub(super) name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireDiscoveredSession {
    pub(super) dedupe_key: String,
    pub(super) harness_id: String,
    #[serde(default)]
    pub(super) agent_id: Option<String>,
    pub(super) acp_session_id: String,
    #[serde(default)]
    pub(super) remote_session_id: Option<String>,
    #[serde(default)]
    pub(super) title: Option<String>,
    #[serde(default)]
    pub(super) first_prompt: Option<String>,
    #[serde(default)]
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) message_count: Option<usize>,
    #[serde(default)]
    pub(super) cwd: Option<String>,
    #[serde(default)]
    pub(super) cwd_exists: bool,
    #[serde(default)]
    pub(super) attributed_project_path: Option<String>,
    #[serde(default)]
    pub(super) worktree_branch: Option<String>,
    #[serde(default)]
    pub(super) external_worktree: bool,
    #[serde(default)]
    pub(super) config_dir: Option<String>,
    #[serde(default)]
    pub(super) unregistered_config_dir: bool,
    #[serde(default)]
    pub(super) can_register_config_dir: bool,
    #[serde(default)]
    pub(super) suggested_agent_name: Option<String>,
    #[serde(default)]
    pub(super) tier: String,
    #[serde(default)]
    pub(super) history_in_original_tool: bool,
    #[serde(default)]
    pub(super) held: Option<bool>,
    #[serde(default)]
    pub(super) imported: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireDiscoveredProject {
    pub(super) path: String,
    #[serde(default)]
    pub(super) registered: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireUnregisteredConfigDir {
    pub(super) harness_id: String,
    pub(super) config_dir: String,
    #[serde(default)]
    pub(super) suggested_name: String,
    #[serde(default)]
    pub(super) can_register: bool,
    #[serde(default)]
    pub(super) session_count: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePreviewTurn {
    pub(super) role: String,
    #[serde(default)]
    pub(super) text: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireSessionPreview {
    pub(super) dedupe_key: String,
    pub(super) harness_id: String,
    #[serde(default)]
    pub(super) title: Option<String>,
    #[serde(default)]
    pub(super) first_prompt: Option<String>,
    #[serde(default)]
    pub(super) recent_turns: Vec<WirePreviewTurn>,
    #[serde(default)]
    pub(super) message_count: Option<usize>,
    #[serde(default)]
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) cwd: Option<String>,
    #[serde(default)]
    pub(super) cwd_exists: bool,
    #[serde(default)]
    pub(super) worktree_branch: Option<String>,
    #[serde(default)]
    pub(super) external_worktree: bool,
    #[serde(default)]
    pub(super) config_dir: Option<String>,
    #[serde(default)]
    pub(super) unregistered_config_dir: bool,
    #[serde(default)]
    pub(super) can_register_config_dir: bool,
    #[serde(default)]
    pub(super) suggested_agent_name: Option<String>,
    #[serde(default)]
    pub(super) tier: String,
    #[serde(default)]
    pub(super) history_in_original_tool: bool,
    #[serde(default)]
    pub(super) held: bool,
    #[serde(default)]
    pub(super) imported: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireBatchItemError {
    #[serde(default)]
    pub(super) message: String,
    #[serde(default)]
    pub(super) needs_override_cwd: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct WireBatchItemResult {
    #[serde(default)]
    client_key: Option<String>,
    acp_session_id: String,
    ok: bool,
    #[serde(default)]
    error: Option<WireBatchItemError>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectPayload {
    action: String,
    #[serde(default)]
    sources: Vec<WireDetectedSource>,
    #[serde(default)]
    cache: WireMigrationCacheStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachePayload {
    action: String,
    #[serde(default)]
    cleared: Option<bool>,
    #[serde(default)]
    cache: WireMigrationCacheStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEventPayload {
    event: String,
    progress: WireMigrationProgress,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApplyPayload {
    action: String,
    receipt: WireMigrationReceipt,
    #[serde(default)]
    cache: Option<WireMigrationCacheStatus>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverSessionsPayload {
    action: String,
    #[serde(default)]
    sessions: Vec<WireDiscoveredSession>,
    #[serde(default)]
    projects: Vec<WireDiscoveredProject>,
    #[serde(default)]
    unregistered_config_dirs: Vec<WireUnregisteredConfigDir>,
    #[serde(default)]
    next_cursor: Option<String>,
    #[serde(default)]
    continue_agents: Vec<WireContinueAgent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewSessionPayload {
    action: String,
    preview: WireSessionPreview,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireImportedSessionRef {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportSessionPayload {
    action: String,
    ok: bool,
    #[serde(default)]
    dedupe_key: Option<String>,
    #[serde(default)]
    session: Option<WireImportedSessionRef>,
    #[serde(default)]
    needs_override_cwd: bool,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportBatchPayload {
    action: String,
    #[serde(default)]
    imported_count: usize,
    #[serde(default)]
    failed_count: usize,
    #[serde(default)]
    results: Vec<WireBatchItemResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegisterConfigDirPayload {
    action: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WizardOrigin {
    Source {
        source: String,
        source_dir: Option<String>,
    },
    Offline {
        target_path: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WizardStage {
    Scanning,
    Review,
    Done,
}

#[derive(Clone, Debug)]
pub(super) struct WizardState {
    pub(super) origin: WizardOrigin,
    pub(super) scan_id: String,
    pub(super) stage: WizardStage,
    pub(super) progress: Option<WireMigrationProgress>,
    pub(super) scan_error: Option<String>,
    pub(super) preview: Option<WireMigrationPreview>,
    pub(super) import_projects: bool,
    pub(super) import_sessions: bool,
    pub(super) import_bots: bool,
    /// Strictly opt-in (`false` by default), matching upstream #3451 invariant.
    pub(super) import_repo_init_scripts: bool,
    pub(super) applying: bool,
    pub(super) apply_error: Option<String>,
    pub(super) receipt: Option<WireMigrationReceipt>,
    pub(super) show_skipped_details: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BotAccessChoice {
    None,
    Read,
    Write,
}

#[derive(Clone, Debug)]
pub(super) struct BotImportSourceSlot {
    pub(super) preview_id: String,
    pub(super) label: String,
    pub(super) bot: WireMigratedBotCandidate,
}

#[derive(Default)]
pub(super) struct BotImportModalState {
    pub(super) open: bool,
    pub(super) active_scan_id: Option<String>,
    pub(super) scanning: bool,
    pub(super) scan_error: Option<String>,
    pub(super) detected_slots: Vec<BotImportSourceSlot>,
    pub(super) zip_slot: Option<BotImportSourceSlot>,
    pub(super) folder_slot: Option<BotImportSourceSlot>,
    pub(super) selected_key: Option<String>,
    pub(super) projects: Vec<WireGrantableProject>,
    /// Explicitly defaults to empty (`No access` for every project — zero silent grants).
    pub(super) access_by_path: BTreeMap<String, BotAccessChoice>,
    pub(super) importing: bool,
    pub(super) import_error: Option<String>,
    pub(super) rail_scroll: ScrollHandle,
    pub(super) detail_scroll: ScrollHandle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BatchRowStatus {
    Running,
    Imported,
    Failed,
}

#[derive(Clone, Debug)]
pub(super) struct BatchRowState {
    pub(super) key: String,
    pub(super) session: WireDiscoveredSession,
    pub(super) status: BatchRowStatus,
    pub(super) error: Option<WireBatchItemError>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SessionScope {
    #[default]
    All,
    Project,
}

#[derive(Default)]
pub(super) struct CliSessionsModalState {
    pub(super) open: bool,
    pub(super) scope: SessionScope,
    pub(super) scoped_project_path: Option<String>,
    pub(super) no_project: bool,
    pub(super) search_input: Option<Entity<InputState>>,
    pub(super) _search_sub: Option<Subscription>,
    pub(super) selected_harnesses: BTreeSet<String>,
    pub(super) sessions: Vec<WireDiscoveredSession>,
    pub(super) projects: Vec<WireDiscoveredProject>,
    pub(super) unregistered_config_dirs: Vec<WireUnregisteredConfigDir>,
    pub(super) continue_agents: Vec<WireContinueAgent>,
    pub(super) next_cursor: Option<String>,
    pub(super) loading: bool,
    pub(super) loading_more: bool,
    pub(super) error: Option<String>,
    pub(super) focused_key: Option<String>,
    pub(super) selected_keys: BTreeSet<String>,
    pub(super) preview: Option<WireSessionPreview>,
    pub(super) preview_loading: bool,
    pub(super) preview_error: Option<String>,
    pub(super) busy_row_key: Option<String>,
    pub(super) registering_dir: Option<String>,
    pub(super) action_error: Option<String>,
    pub(super) pending_override_session: Option<WireDiscoveredSession>,
    pub(super) batch_active: bool,
    pub(super) batch_running: bool,
    pub(super) batch_rows: Vec<BatchRowState>,
    pub(super) list_scroll: ScrollHandle,
    pub(super) preview_scroll: ScrollHandle,
    pub(super) batch_scroll: ScrollHandle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingRequest {
    Detect,
    CacheStatus,
    ClearCache,
    WizardScan {
        scan_id: String,
    },
    WizardInspectOffline {
        scan_id: String,
    },
    WizardApply,
    BotScan {
        scan_id: String,
    },
    BotInspectOffline {
        kind: BotOfflineKind,
    },
    BotApply {
        bot_name: String,
    },
    DiscoverSessions {
        append: bool,
    },
    PreviewSession {
        dedupe_key: String,
    },
    ImportSession {
        dedupe_key: String,
        session: Box<WireDiscoveredSession>,
        open_after_import: bool,
    },
    ImportBatch {
        keys: Vec<String>,
    },
    RegisterConfigDir {
        config_dir: String,
    },
    CancelScan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BotOfflineKind {
    Zip,
    Folder,
}

#[derive(Default)]
pub(crate) struct State {
    bound_row: Option<usize>,
    pub(super) picker_epoch: u64,
    pub(super) picking: bool,
    pub(super) loaded: bool,
    pub(super) detecting: bool,
    pub(super) checking_cache: bool,
    pub(super) clearing_cache: bool,
    pub(crate) onboarding_strip_dismissed: bool,
    pub(super) focused_source: Option<String>,
    pub(super) detect_error: Option<String>,
    pub(super) sources: Vec<WireDetectedSource>,
    pub(super) cache: WireMigrationCacheStatus,
    pub(super) wizard: Option<WizardState>,
    pub(super) wizard_scroll: ScrollHandle,
    pub(super) bot_modal: BotImportModalState,
    pub(super) sessions_modal: CliSessionsModalState,
    scan_seq: u64,
    pending: HashMap<(usize, u32), PendingRequest>,
}

#[derive(Debug, PartialEq, Eq)]
enum ApplyEffect {
    NotConsumed,
    Updated,
    UpdatedRefresh {
        projects: bool,
        bots: bool,
    },
    Notify {
        message: String,
        refresh_projects: bool,
        refresh_bots: bool,
    },
    SessionImported {
        message: String,
        open_session_id: Option<String>,
    },
    TriggerRediscover(String),
    TriggerOrcaBotScan,
}

impl State {
    fn next_scan_id(&mut self, prefix: &str) -> String {
        self.scan_seq = self.scan_seq.wrapping_add(1);
        format!("{prefix}-{}", self.scan_seq)
    }

    fn rebind_row(&mut self, row: usize) {
        if self.bound_row == Some(row) {
            return;
        }
        self.reset();
        self.bound_row = Some(row);
    }

    pub(crate) fn reset(&mut self) {
        self.bound_row = None;
        self.picker_epoch = self.picker_epoch.wrapping_add(1);
        self.picking = false;
        self.loaded = false;
        self.detecting = false;
        self.checking_cache = false;
        self.clearing_cache = false;
        self.focused_source = None;
        self.detect_error = None;
        self.sources.clear();
        self.cache = WireMigrationCacheStatus::default();
        self.wizard = None;
        self.bot_modal = BotImportModalState::default();
        self.sessions_modal.open = false;
        self.sessions_modal.sessions.clear();
        self.sessions_modal.projects.clear();
        self.sessions_modal.unregistered_config_dirs.clear();
        self.sessions_modal.continue_agents.clear();
        self.sessions_modal.selected_harnesses.clear();
        self.sessions_modal.selected_keys.clear();
        self.sessions_modal.focused_key = None;
        self.sessions_modal.preview = None;
        self.sessions_modal.preview_loading = false;
        self.sessions_modal.preview_error = None;
        self.sessions_modal.busy_row_key = None;
        self.sessions_modal.registering_dir = None;
        self.sessions_modal.action_error = None;
        self.sessions_modal.pending_override_session = None;
        self.sessions_modal.batch_active = false;
        self.sessions_modal.batch_running = false;
        self.sessions_modal.batch_rows.clear();
        self.pending.clear();
    }

    pub(super) fn detected_source(&self, source: &str) -> Option<&WireDetectedSource> {
        self.sources.iter().find(|item| item.source == source)
    }

    pub(super) fn primary_detected_source(&self) -> Option<&'static str> {
        ["orca", "t3", "paseo"]
            .into_iter()
            .find(|&id| self.detected_source(id).is_some_and(|s| s.detected))
    }

    pub(crate) fn detected_workbenches(&self) -> Vec<&str> {
        self.sources
            .iter()
            .filter(|item| item.detected)
            .map(|item| item.source.as_str())
            .collect()
    }

    pub(crate) fn needs_onboarding_detect(&self) -> bool {
        !self.onboarding_strip_dismissed
            && !self.loaded
            && !self.detecting
            && self.detect_error.is_none()
    }

    pub(crate) fn dismiss_onboarding_strip(&mut self) {
        self.onboarding_strip_dismissed = true;
    }

    pub(crate) fn focus_source(&mut self, source: impl Into<String>) {
        self.focused_source = Some(source.into());
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: &Result<Value, String>,
        zh: bool,
    ) -> ApplyEffect {
        // Consume pushed `migration.progress` events only; leave all other settings pushes intact.
        if token == 0 {
            if id != 0 || self.bound_row != Some(active_row) {
                return ApplyEffect::NotConsumed;
            }
            let Ok(value) = result else {
                return ApplyEffect::NotConsumed;
            };
            if value.get("event").and_then(Value::as_str) != Some("migration.progress") {
                return ApplyEffect::NotConsumed;
            }
            if let Ok(payload) = serde_json::from_value::<ProgressEventPayload>(value.clone())
                && payload.event == "migration.progress"
                && payload.progress.stage != "error"
                && let Some(wiz) = self.wizard.as_mut()
                && wiz.scan_id == payload.progress.scan_id
            {
                // Upstream parity: ignore `error` progress events so the failing stage stays marked.
                wiz.progress = Some(payload.progress);
                return ApplyEffect::Updated;
            }
            return ApplyEffect::Updated;
        }

        let Some(request) = self.pending.remove(&(id, token)) else {
            return ApplyEffect::NotConsumed;
        };

        if self.bound_row != Some(id) || active_row != id {
            return ApplyEffect::Updated;
        }

        match request {
            PendingRequest::Detect => {
                self.detecting = false;
                self.loaded = true;
                match result {
                    Ok(val) => match serde_json::from_value::<DetectPayload>(val.clone()) {
                        Ok(payload) if payload.action == "migration.detect" => {
                            self.sources = payload.sources;
                            self.cache = payload.cache;
                            self.detect_error = None;
                            if self.bot_modal.open
                                && self.bot_modal.detected_slots.is_empty()
                                && !self.bot_modal.scanning
                                && self.detected_source("orca").is_some_and(|s| s.detected)
                            {
                                return ApplyEffect::TriggerOrcaBotScan;
                            }
                        }
                        _ => self.detect_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.detect_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::CacheStatus => {
                self.checking_cache = false;
                match result {
                    Ok(val) => match serde_json::from_value::<CachePayload>(val.clone()) {
                        Ok(payload) if payload.action == "migration.cacheStatus" => {
                            self.cache = payload.cache;
                            self.detect_error = None;
                        }
                        _ => self.detect_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.detect_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::ClearCache => {
                self.clearing_cache = false;
                match result {
                    Ok(val) => match serde_json::from_value::<CachePayload>(val.clone()) {
                        Ok(payload) if payload.action == "migration.clearCache" => {
                            self.cache = payload.cache;
                            if payload.cleared == Some(true) {
                                return ApplyEffect::Notify {
                                    message: if zh {
                                        "已清理迁移器缓存".to_owned()
                                    } else {
                                        "Migrator cache cleared".to_owned()
                                    },
                                    refresh_projects: false,
                                    refresh_bots: false,
                                };
                            }
                        }
                        _ => self.detect_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.detect_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::WizardScan { scan_id }
            | PendingRequest::WizardInspectOffline { scan_id } => {
                let Some(wiz) = self.wizard.as_mut() else {
                    return ApplyEffect::Updated;
                };
                if wiz.scan_id != scan_id {
                    return ApplyEffect::Updated;
                }
                match result {
                    Ok(val) => match serde_json::from_value::<WireMigrationPreview>(val.clone()) {
                        Ok(preview) => {
                            // Bot-only offline archives/folders can route cleanly into Import Bot
                            // when opened from the offline chooser, preserving #6809 parity.
                            if preview.is_bot_only
                                && matches!(wiz.origin, WizardOrigin::Offline { .. })
                                && let Some(bot) = preview.bots.first().cloned()
                            {
                                let is_zip = preview
                                    .target_name
                                    .as_deref()
                                    .is_some_and(|n| n.to_lowercase().ends_with(".zip"));
                                let slot = BotImportSourceSlot {
                                    preview_id: preview.preview_id,
                                    label: preview
                                        .target_name
                                        .unwrap_or_else(|| bot.proposed_name.clone()),
                                    bot,
                                };
                                self.bot_modal.open = true;
                                self.bot_modal.projects = preview.projects;
                                self.bot_modal.access_by_path.clear();
                                self.bot_modal.import_error = None;
                                if is_zip {
                                    self.bot_modal.zip_slot = Some(slot);
                                    self.bot_modal.selected_key = Some("offline:zip".to_owned());
                                } else {
                                    self.bot_modal.folder_slot = Some(slot);
                                    self.bot_modal.selected_key = Some("offline:folder".to_owned());
                                }
                                self.wizard = None;
                                return ApplyEffect::Updated;
                            }
                            wiz.import_projects = preview.summary.projects_total > 0;
                            wiz.import_sessions = preview.summary.sessions_total > 0;
                            wiz.import_bots = preview.summary.bots_total > 0;
                            // Safety invariant: repo init scripts ALWAYS default OFF.
                            wiz.import_repo_init_scripts = false;
                            wiz.preview = Some(preview);
                            wiz.scan_error = None;
                            wiz.stage = WizardStage::Review;
                        }
                        Err(_) => wiz.scan_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => wiz.scan_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::WizardApply => {
                let Some(wiz) = self.wizard.as_mut() else {
                    return ApplyEffect::Updated;
                };
                wiz.applying = false;
                match result {
                    Ok(val) => match serde_json::from_value::<ApplyPayload>(val.clone()) {
                        Ok(payload) if payload.action == "migration.apply" => {
                            if let Some(cache) = payload.cache {
                                self.cache = cache;
                            }
                            let refresh_projects = payload.receipt.projects_added > 0;
                            let refresh_bots = payload.receipt.bots_created > 0;
                            wiz.receipt = Some(payload.receipt);
                            wiz.apply_error = None;
                            wiz.stage = WizardStage::Done;
                            if refresh_projects || refresh_bots {
                                return ApplyEffect::UpdatedRefresh {
                                    projects: refresh_projects,
                                    bots: refresh_bots,
                                };
                            }
                        }
                        _ => wiz.apply_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => wiz.apply_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::BotScan { scan_id } => {
                if self.bot_modal.active_scan_id.as_deref() != Some(scan_id.as_str()) {
                    return ApplyEffect::Updated;
                }
                self.bot_modal.active_scan_id = None;
                self.bot_modal.scanning = false;
                match result {
                    Ok(val) => match serde_json::from_value::<WireMigrationPreview>(val.clone()) {
                        Ok(preview) => {
                            self.bot_modal.projects = preview.projects;
                            self.bot_modal.detected_slots = preview
                                .bots
                                .into_iter()
                                .map(|bot| BotImportSourceSlot {
                                    preview_id: preview.preview_id.clone(),
                                    label: bot.proposed_name.clone(),
                                    bot,
                                })
                                .collect();
                            if self.bot_modal.selected_key.is_none()
                                && let Some(first) = self.bot_modal.detected_slots.first()
                            {
                                self.bot_modal.selected_key =
                                    Some(format!("detected:{}", first.bot.id));
                            }
                            self.bot_modal.scan_error = None;
                        }
                        Err(_) => self.bot_modal.scan_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.bot_modal.scan_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::BotInspectOffline { kind } => {
                self.bot_modal.scanning = false;
                match result {
                    Ok(val) => match serde_json::from_value::<WireMigrationPreview>(val.clone()) {
                        Ok(preview) => {
                            if let Some(bot) = preview.bots.into_iter().next() {
                                self.bot_modal.projects = preview.projects;
                                let slot = BotImportSourceSlot {
                                    preview_id: preview.preview_id,
                                    label: preview
                                        .target_name
                                        .unwrap_or_else(|| bot.proposed_name.clone()),
                                    bot,
                                };
                                self.bot_modal.access_by_path.clear();
                                self.bot_modal.scan_error = None;
                                self.bot_modal.import_error = None;
                                match kind {
                                    BotOfflineKind::Zip => {
                                        self.bot_modal.zip_slot = Some(slot);
                                        self.bot_modal.selected_key =
                                            Some("offline:zip".to_owned());
                                    }
                                    BotOfflineKind::Folder => {
                                        self.bot_modal.folder_slot = Some(slot);
                                        self.bot_modal.selected_key =
                                            Some("offline:folder".to_owned());
                                    }
                                }
                            } else {
                                self.bot_modal.scan_error = Some(if zh {
                                    "所选离线包或目录中未找到有效的 Bot 配置。".to_owned()
                                } else {
                                    "No Bot definition was found in the selected package or folder."
                                        .to_owned()
                                });
                            }
                        }
                        Err(_) => self.bot_modal.scan_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.bot_modal.scan_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::BotApply { bot_name } => {
                self.bot_modal.importing = false;
                match result {
                    Ok(val) => match serde_json::from_value::<ApplyPayload>(val.clone()) {
                        Ok(payload) if payload.action == "migration.apply" => {
                            if let Some(cache) = payload.cache {
                                self.cache = cache;
                            }
                            if payload.receipt.bots_created == 0 {
                                self.bot_modal.import_error = Some(
                                    payload
                                        .receipt
                                        .errors
                                        .into_iter()
                                        .next()
                                        .unwrap_or_else(|| "request_failed".to_owned()),
                                );
                                return ApplyEffect::Updated;
                            }
                            self.bot_modal.open = false;
                            self.bot_modal.import_error = None;
                            return ApplyEffect::Notify {
                                message: if zh {
                                    format!("已导入独立 Bot：{bot_name}")
                                } else {
                                    format!("Imported Bot: {bot_name}")
                                },
                                refresh_projects: false,
                                refresh_bots: true,
                            };
                        }
                        _ => self.bot_modal.import_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.bot_modal.import_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::DiscoverSessions { append } => {
                if append {
                    self.sessions_modal.loading_more = false;
                } else {
                    self.sessions_modal.loading = false;
                }
                match result {
                    Ok(val) => {
                        match serde_json::from_value::<DiscoverSessionsPayload>(val.clone()) {
                            Ok(payload) if payload.action == "migration.discoverSessions" => {
                                if append {
                                    let existing: BTreeSet<String> = self
                                        .sessions_modal
                                        .sessions
                                        .iter()
                                        .map(|s| s.dedupe_key.clone())
                                        .collect();
                                    for item in payload.sessions {
                                        if !existing.contains(&item.dedupe_key) {
                                            self.sessions_modal.sessions.push(item);
                                        }
                                    }
                                } else {
                                    self.sessions_modal.sessions = payload.sessions;
                                    self.sessions_modal.projects = payload.projects;
                                    self.sessions_modal.unregistered_config_dirs =
                                        payload.unregistered_config_dirs;
                                    self.sessions_modal.continue_agents = payload.continue_agents;
                                }
                                self.sessions_modal.next_cursor = payload.next_cursor;
                                self.sessions_modal.error = None;
                                if self.sessions_modal.focused_key.is_none()
                                    && let Some(first) = self.sessions_modal.sessions.first()
                                {
                                    self.sessions_modal.focused_key =
                                        Some(first.dedupe_key.clone());
                                }
                            }
                            _ => self.sessions_modal.error = Some("request_failed".to_owned()),
                        }
                    }
                    Err(code) => self.sessions_modal.error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::PreviewSession { dedupe_key } => {
                if self.sessions_modal.focused_key.as_deref() != Some(dedupe_key.as_str()) {
                    return ApplyEffect::Updated;
                }
                self.sessions_modal.preview_loading = false;
                match result {
                    Ok(val) => match serde_json::from_value::<PreviewSessionPayload>(val.clone()) {
                        Ok(payload) if payload.action == "migration.previewSession" => {
                            self.sessions_modal.preview = Some(payload.preview);
                            self.sessions_modal.preview_error = None;
                        }
                        _ => self.sessions_modal.preview_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.sessions_modal.preview_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::ImportSession {
                dedupe_key,
                session,
                open_after_import,
            } => {
                if self.sessions_modal.busy_row_key.as_deref() == Some(dedupe_key.as_str()) {
                    self.sessions_modal.busy_row_key = None;
                }
                match result {
                    Ok(val) => match serde_json::from_value::<ImportSessionPayload>(val.clone()) {
                        Ok(payload) if payload.action == "migration.importSession" => {
                            if payload.ok {
                                let target_key =
                                    payload.dedupe_key.as_deref().unwrap_or(dedupe_key.as_str());
                                for item in &mut self.sessions_modal.sessions {
                                    if item.dedupe_key == target_key {
                                        item.imported = true;
                                    }
                                }
                                self.sessions_modal.selected_keys.remove(target_key);
                                self.sessions_modal.pending_override_session = None;
                                self.sessions_modal.action_error = None;
                                let open_session_id = if open_after_import {
                                    self.sessions_modal.open = false;
                                    payload.session.map(|s| s.id)
                                } else {
                                    None
                                };
                                return ApplyEffect::SessionImported {
                                    message: if zh {
                                        "已导入会话".to_owned()
                                    } else {
                                        "Session imported".to_owned()
                                    },
                                    open_session_id,
                                };
                            }
                            if payload.needs_override_cwd {
                                self.sessions_modal.pending_override_session = Some(*session);
                                self.sessions_modal.action_error = Some(if zh {
                                    "原工作目录不存在，请指定替代目录后重试。".to_owned()
                                } else {
                                    "Original working folder is missing. Choose a replacement folder to retry.".to_owned()
                                });
                            } else {
                                self.sessions_modal.action_error = Some(
                                    payload
                                        .message
                                        .unwrap_or_else(|| "request_failed".to_owned()),
                                );
                            }
                        }
                        _ => self.sessions_modal.action_error = Some("request_failed".to_owned()),
                    },
                    Err(code) => self.sessions_modal.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::ImportBatch { keys } => {
                self.sessions_modal.batch_running = false;
                match result {
                    Ok(val) => match serde_json::from_value::<ImportBatchPayload>(val.clone()) {
                        Ok(payload) if payload.action == "migration.importBatch" => {
                            let mut by_key: HashMap<String, &WireBatchItemResult> = HashMap::new();
                            for item in &payload.results {
                                if let Some(ck) = item.client_key.as_ref() {
                                    by_key.insert(ck.clone(), item);
                                } else {
                                    by_key.insert(item.acp_session_id.clone(), item);
                                }
                            }
                            for row in &mut self.sessions_modal.batch_rows {
                                if !keys.contains(&row.key) {
                                    continue;
                                }
                                if let Some(res) = by_key
                                    .get(&row.key)
                                    .or_else(|| by_key.get(&row.session.acp_session_id))
                                {
                                    if res.ok {
                                        row.status = BatchRowStatus::Imported;
                                        row.error = None;
                                        for s in &mut self.sessions_modal.sessions {
                                            if s.dedupe_key == row.key {
                                                s.imported = true;
                                            }
                                        }
                                        self.sessions_modal.selected_keys.remove(&row.key);
                                    } else {
                                        row.status = BatchRowStatus::Failed;
                                        row.error = res.error.clone();
                                    }
                                }
                            }
                            if payload.imported_count > 0 && payload.failed_count == 0 {
                                return ApplyEffect::Notify {
                                    message: if zh {
                                        format!("已批量导入 {} 条会话", payload.imported_count)
                                    } else {
                                        format!("Imported {} sessions", payload.imported_count)
                                    },
                                    refresh_projects: true,
                                    refresh_bots: false,
                                };
                            }
                            if payload.imported_count > 0 {
                                return ApplyEffect::UpdatedRefresh {
                                    projects: true,
                                    bots: false,
                                };
                            }
                        }
                        _ => {
                            for row in &mut self.sessions_modal.batch_rows {
                                if keys.contains(&row.key) && row.status == BatchRowStatus::Running
                                {
                                    row.status = BatchRowStatus::Failed;
                                }
                            }
                        }
                    },
                    Err(code) => {
                        for row in &mut self.sessions_modal.batch_rows {
                            if keys.contains(&row.key) && row.status == BatchRowStatus::Running {
                                row.status = BatchRowStatus::Failed;
                                row.error = Some(WireBatchItemError {
                                    message: code.clone(),
                                    needs_override_cwd: false,
                                });
                            }
                        }
                    }
                }
                ApplyEffect::Updated
            }
            PendingRequest::RegisterConfigDir { config_dir } => {
                if self.sessions_modal.registering_dir.as_deref() == Some(config_dir.as_str()) {
                    self.sessions_modal.registering_dir = None;
                }
                match result {
                    Ok(val) => {
                        match serde_json::from_value::<RegisterConfigDirPayload>(val.clone()) {
                            Ok(payload) if payload.action == "migration.registerConfigDir" => {
                                self.sessions_modal.action_error = None;
                                return ApplyEffect::TriggerRediscover(payload.name);
                            }
                            _ => {
                                self.sessions_modal.action_error =
                                    Some("request_failed".to_owned());
                            }
                        }
                    }
                    Err(code) => self.sessions_modal.action_error = Some(code.clone()),
                }
                ApplyEffect::Updated
            }
            PendingRequest::CancelScan => ApplyEffect::Updated,
        }
    }
}

pub(super) fn format_bytes(bytes: u64) -> String {
    if bytes < 1_024 {
        format!("{bytes} B")
    } else if bytes < 1_024 * 1_024 {
        format!("{:.1} KB", bytes as f64 / 1_024.)
    } else {
        format!("{:.1} MB", bytes as f64 / (1_024. * 1_024.))
    }
}

pub(super) fn source_label(source: &str, t: Theme) -> &'static str {
    match source {
        "orca" => "Orca",
        "t3" => "T3 Code",
        "paseo" => "Paseo",
        _ => t.tr("Offline package", "离线包"),
    }
}

pub(super) fn migration_error_label(code: &str, t: Theme) -> String {
    match code {
        "host_unavailable" | "disconnected" => t
            .tr(
                "Host connection is unavailable. Reconnect and try again.",
                "宿主连接不可用，请重新连接后重试。",
            )
            .to_owned(),
        "operation_restricted" => t
            .tr(
                "This migration action is not permitted in the current context.",
                "当前上下文不允许执行该迁移操作。",
            )
            .to_owned(),
        "not_found" => t
            .tr(
                "The scanned migration preview expired or was not found. Please scan again.",
                "迁移预览已过期或不存在，请重新扫描。",
            )
            .to_owned(),
        "invalid_request" | "unexpected_field" | "unsupported_op" => t
            .tr(
                "Invalid migration request parameters.",
                "迁移请求参数无效。",
            )
            .to_owned(),
        "request_failed" => t
            .tr(
                "Migration request failed. Check the target directory and try again.",
                "迁移请求失败，请检查目标目录后重试。",
            )
            .to_owned(),
        other => other.to_owned(),
    }
}

impl Workbench {
    pub(super) fn ensure_migration_session_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_migration.sessions_modal.search_input.clone() {
            return existing;
        }
        let ph = self.theme.tr(
            "Search sessions, folders, branches, or paste a resume command…",
            "搜索会话、目录、分支，或粘贴 CLI resume 命令…",
        );
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(&input, window, |this, _input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            } else if matches!(event, InputEvent::PressEnter { .. })
                && this.live_migration.sessions_modal.open
                && !this.live_migration.sessions_modal.batch_active
            {
                let query = this
                    .live_migration
                    .sessions_modal
                    .search_input
                    .as_ref()
                    .map(|ent| ent.read(cx).value().to_string())
                    .unwrap_or_default();
                this.request_migration_discover_sessions(Some(query), None, cx);
            }
        });
        self.live_migration.sessions_modal.search_input = Some(input.clone());
        self.live_migration.sessions_modal._search_sub = Some(sub);
        input
    }

    /// Opens Settings › Import & Migration and triggers millisecond-level workbench detection.
    pub(crate) fn open_migration(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.live_migration.rebind_row(self.active);
        if !self.live_migration.loaded && !self.live_migration.detecting {
            self.request_migration_detect(cx);
        }
        cx.notify();
    }

    /// Runs the passive millisecond-level directory existence check for the onboarding strip.
    /// Never downloads the migrator or opens external databases.
    pub(crate) fn ensure_onboarding_migration_detect(&mut self, cx: &mut Context<Self>) {
        if self.live_migration.onboarding_strip_dismissed
            || self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
        {
            return;
        }
        self.live_migration.rebind_row(self.active);
        if !self.live_migration.loaded
            && !self.live_migration.detecting
            && self.live_migration.detect_error.is_none()
        {
            self.request_migration_detect(cx);
            cx.notify();
        }
    }

    pub(crate) fn open_migration_bot_import_entry(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            return;
        }
        self.open_migration_import_bot(None, cx);
    }

    /// Launches the 3-stage Migration Wizard for a detected workbench (`orca` / `t3` / `paseo`)
    /// or a user-selected directory override.
    pub(crate) fn open_migration_wizard_source(
        &mut self,
        source: &str,
        source_dir: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.live_migration.rebind_row(self.active);
        self.live_migration.focused_source = None;
        let scan_id = self.live_migration.next_scan_id("mig");
        self.live_migration.wizard = Some(WizardState {
            origin: WizardOrigin::Source {
                source: source.to_owned(),
                source_dir: source_dir.clone(),
            },
            scan_id: scan_id.clone(),
            stage: WizardStage::Scanning,
            progress: None,
            scan_error: None,
            preview: None,
            import_projects: true,
            import_sessions: true,
            import_bots: true,
            import_repo_init_scripts: false,
            applying: false,
            apply_error: None,
            receipt: None,
            show_skipped_details: false,
        });
        self.request_migration_scan(scan_id, source.to_owned(), source_dir, false, cx);
        cx.notify();
    }

    /// Inspects an offline migration folder (`kettu-migration.json`), Bot `.zip`, or
    /// `ROLE.md` / `SOUL.md` folder. Bot-only packages automatically hand off to Import Bot.
    pub(crate) fn open_migration_wizard_offline(
        &mut self,
        target_path: String,
        cx: &mut Context<Self>,
    ) {
        self.live_migration.rebind_row(self.active);
        let scan_id = self.live_migration.next_scan_id("offline");
        self.live_migration.wizard = Some(WizardState {
            origin: WizardOrigin::Offline {
                target_path: target_path.clone(),
            },
            scan_id: scan_id.clone(),
            stage: WizardStage::Scanning,
            progress: None,
            scan_error: None,
            preview: None,
            import_projects: true,
            import_sessions: true,
            import_bots: true,
            import_repo_init_scripts: false,
            applying: false,
            apply_error: None,
            receipt: None,
            show_skipped_details: false,
        });
        self.request_migration_inspect_offline(scan_id, target_path, None, cx);
        cx.notify();
    }

    /// Opens the Session Import 2.0 modal (`sessions.discoverImportable` + preview + batch).
    pub(crate) fn open_migration_cli_sessions(
        &mut self,
        project_path: Option<String>,
        no_project: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_migration.rebind_row(self.active);
        let _ = self.ensure_migration_session_search(window, cx);
        let modal = &mut self.live_migration.sessions_modal;
        modal.open = true;
        modal.no_project = no_project;
        modal.scoped_project_path = project_path.clone();
        modal.scope = if project_path.is_some() && !no_project {
            SessionScope::Project
        } else {
            SessionScope::All
        };
        modal.selected_harnesses.clear();
        modal.selected_keys.clear();
        modal.focused_key = None;
        modal.preview = None;
        modal.preview_error = None;
        modal.action_error = None;
        modal.pending_override_session = None;
        modal.batch_active = false;
        modal.batch_running = false;
        modal.batch_rows.clear();
        self.request_migration_discover_sessions(None, None, cx);
        cx.notify();
    }

    /// Opens the Unified Import Bot modal (#6809) with detected Orca bots and offline `.zip`/folder pickers.
    pub(crate) fn open_migration_import_bot(
        &mut self,
        offline_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.live_migration.rebind_row(self.active);
        let orca_detected = self
            .live_migration
            .detected_source("orca")
            .is_some_and(|s| s.detected);
        self.live_migration.bot_modal.open = true;
        self.live_migration.bot_modal.scan_error = None;
        self.live_migration.bot_modal.import_error = None;
        self.live_migration.bot_modal.access_by_path.clear();
        if let Some(path) = offline_path {
            let kind = if path.to_lowercase().ends_with(".zip") {
                BotOfflineKind::Zip
            } else {
                BotOfflineKind::Folder
            };
            let scan_id = self.live_migration.next_scan_id("botimp");
            self.live_migration.bot_modal.scanning = true;
            self.request_migration_inspect_offline(scan_id, path, Some(kind), cx);
        } else if orca_detected
            && self.live_migration.bot_modal.detected_slots.is_empty()
            && !self.live_migration.bot_modal.scanning
        {
            let scan_id = self.live_migration.next_scan_id("orca-bots");
            self.live_migration.bot_modal.scanning = true;
            self.live_migration.bot_modal.active_scan_id = Some(scan_id.clone());
            self.request_migration_scan(scan_id, "orca".to_owned(), None, true, cx);
        } else if !self.live_migration.loaded && !self.live_migration.detecting {
            self.request_migration_detect(cx);
        }
        cx.notify();
    }

    pub(crate) fn refresh_migration(&mut self, cx: &mut Context<Self>) {
        self.live_migration.rebind_row(self.active);
        self.live_migration.focused_source = None;
        self.request_migration_detect(cx);
        cx.notify();
    }

    pub(crate) fn reset_migration(&mut self) {
        self.live_migration.reset();
    }

    /// Handles Escape key while any migration modal is open. Returns `true` if consumed.
    pub(crate) fn handle_migration_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(wiz) = self.live_migration.wizard.as_ref() {
            if wiz.applying {
                return true;
            }
            if wiz.stage == WizardStage::Scanning {
                let scan_id = wiz.scan_id.clone();
                self.request_migration_cancel_scan(scan_id, cx);
            }
            self.live_migration.wizard = None;
            cx.notify();
            return true;
        }
        if self.live_migration.bot_modal.open {
            if self.live_migration.bot_modal.importing {
                return true;
            }
            if let Some(scan_id) = self.live_migration.bot_modal.active_scan_id.take() {
                self.request_migration_cancel_scan(scan_id, cx);
            }
            self.live_migration.bot_modal.open = false;
            cx.notify();
            return true;
        }
        if self.live_migration.sessions_modal.open {
            if self.live_migration.sessions_modal.batch_running {
                return true;
            }
            self.live_migration.sessions_modal.open = false;
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn migration_dialog_open(&self) -> bool {
        self.live_migration.bot_modal.open || self.live_migration.wizard.is_some()
    }

    /// Receives responses and push events for `migration.*`.
    /// Consumes ONLY pending tokens owned by `live_migration` and `migration.progress` pushes.
    pub(crate) fn receive_migration(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self
            .live_migration
            .apply_response(id, token, self.active, result, self.theme.zh)
        {
            ApplyEffect::NotConsumed => false,
            ApplyEffect::Updated => {
                cx.notify();
                true
            }
            ApplyEffect::UpdatedRefresh { projects, bots } => {
                if projects {
                    self.load_live_projects_meta(cx);
                }
                if bots {
                    self.refresh_live_bots(cx);
                }
                cx.notify();
                true
            }
            ApplyEffect::Notify {
                message,
                refresh_projects,
                refresh_bots,
            } => {
                if refresh_projects {
                    self.load_live_projects_meta(cx);
                }
                if refresh_bots {
                    self.refresh_live_bots(cx);
                }
                self.notice(message, cx);
                cx.notify();
                true
            }
            ApplyEffect::SessionImported {
                message,
                open_session_id,
            } => {
                self.load_live_projects_meta(cx);
                if let Some(sid) = open_session_id {
                    if self.overlay == Some(crate::actions::Overlay::Settings) {
                        self.close_settings(window, cx);
                    }
                    if let Some(idx) = self.sessions.iter().position(|s| {
                        s.session_available() && s.live.session_key() == Some(sid.as_str())
                    }) {
                        self.open_session(idx, window, cx);
                    }
                }
                self.notice(message, cx);
                cx.notify();
                true
            }
            ApplyEffect::TriggerRediscover(agent_name) => {
                let msg = if self.theme.zh {
                    format!("已注册独立智能体：{agent_name}")
                } else {
                    format!("Registered Agent: {agent_name}")
                };
                self.notice(msg, cx);
                self.request_migration_discover_sessions(None, None, cx);
                cx.notify();
                true
            }
            ApplyEffect::TriggerOrcaBotScan => {
                if self.live_migration.bot_modal.open
                    && self.live_migration.bot_modal.detected_slots.is_empty()
                    && !self.live_migration.bot_modal.scanning
                {
                    let scan_id = self.live_migration.next_scan_id("orca-bots");
                    self.live_migration.bot_modal.scanning = true;
                    self.live_migration.bot_modal.active_scan_id = Some(scan_id.clone());
                    self.request_migration_scan(scan_id, "orca".to_owned(), None, true, cx);
                }
                cx.notify();
                true
            }
        }
    }

    /// Renders Settings › Import & Migration page body for embedding inside `settings.rs`'s
    /// scrolling container (without nested scrollbars).
    pub(crate) fn render_migration_settings_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.live_migration.rebind_row(self.active);
        if !self.live_migration.loaded
            && !self.live_migration.detecting
            && self.live_migration.detect_error.is_none()
        {
            self.request_migration_detect(cx);
        }
        self.render_migration_page_body(window, cx)
    }

    /// Renders active Migration Wizard, Import Bot, or CLI Session Import 2.0 modal overlay
    /// full-bleed inside the Settings window.
    pub(crate) fn migration_dialog_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.render_migration_wizard(window, cx)
            .or_else(|| self.render_migration_bot_modal(window, cx))
            .or_else(|| self.render_migration_sessions_modal(window, cx))
    }

    pub(super) fn request_migration_detect(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        if let Some(token) =
            self.send_service("migration", id, json!({ "action": "migration.detect" }), cx)
        {
            self.live_migration.detecting = true;
            self.live_migration
                .pending
                .insert((id, token), PendingRequest::Detect);
        }
    }

    pub(super) fn request_migration_cache_status(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        if let Some(token) = self.send_service(
            "migration",
            id,
            json!({ "action": "migration.cacheStatus" }),
            cx,
        ) {
            self.live_migration.checking_cache = true;
            self.live_migration
                .pending
                .insert((id, token), PendingRequest::CacheStatus);
        }
    }

    pub(super) fn request_migration_clear_cache(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        if let Some(token) = self.send_service(
            "migration",
            id,
            json!({ "action": "migration.clearCache" }),
            cx,
        ) {
            self.live_migration.clearing_cache = true;
            self.live_migration
                .pending
                .insert((id, token), PendingRequest::ClearCache);
        }
    }

    pub(super) fn request_migration_scan(
        &mut self,
        scan_id: String,
        source: String,
        source_dir: Option<String>,
        for_bot_modal: bool,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let payload = if let Some(dir) = source_dir {
            json!({
                "action": "migration.scan",
                "scanId": scan_id,
                "source": source,
                "sourceDir": dir,
            })
        } else {
            json!({
                "action": "migration.scan",
                "scanId": scan_id,
                "source": source,
            })
        };
        if let Some(token) = self.send_service("migration", id, payload, cx) {
            let req = if for_bot_modal {
                PendingRequest::BotScan { scan_id }
            } else {
                PendingRequest::WizardScan { scan_id }
            };
            self.live_migration.pending.insert((id, token), req);
        }
    }

    pub(super) fn request_migration_cancel_scan(
        &mut self,
        scan_id: String,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        if let Some(token) = self.send_service(
            "migration",
            id,
            json!({ "action": "migration.cancelScan", "scanId": scan_id }),
            cx,
        ) {
            self.live_migration
                .pending
                .insert((id, token), PendingRequest::CancelScan);
        }
    }

    pub(super) fn request_migration_inspect_offline(
        &mut self,
        scan_id: String,
        target_path: String,
        for_bot_kind: Option<BotOfflineKind>,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let payload = json!({
            "action": "migration.inspectOffline",
            "scanId": scan_id,
            "targetPath": target_path,
        });
        if let Some(token) = self.send_service("migration", id, payload, cx) {
            let req = match for_bot_kind {
                Some(kind) => PendingRequest::BotInspectOffline { kind },
                None => PendingRequest::WizardInspectOffline { scan_id },
            };
            self.live_migration.pending.insert((id, token), req);
        }
    }

    pub(super) fn request_migration_wizard_apply(&mut self, cx: &mut Context<Self>) {
        let Some(wiz) = self.live_migration.wizard.as_mut() else {
            return;
        };
        if wiz.applying {
            return;
        }
        let Some(preview) = wiz.preview.as_ref() else {
            return;
        };
        let payload = json!({
            "action": "migration.apply",
            "previewId": preview.preview_id,
            "importProjects": wiz.import_projects,
            "importSessions": wiz.import_sessions,
            "importBots": wiz.import_bots,
            "importRepoInitScripts": wiz.import_repo_init_scripts,
            "clearCacheAfter": true,
        });
        let id = self.active;
        if let Some(token) = self.send_service("migration", id, payload, cx) {
            if let Some(wiz) = self.live_migration.wizard.as_mut() {
                wiz.applying = true;
                wiz.apply_error = None;
            }
            self.live_migration
                .pending
                .insert((id, token), PendingRequest::WizardApply);
        }
    }

    pub(super) fn request_migration_bot_apply(&mut self, cx: &mut Context<Self>) {
        if self.live_migration.bot_modal.importing {
            return;
        }
        let Some(slot) = self.active_bot_import_slot().cloned() else {
            return;
        };
        let grants: Vec<Value> = self
            .live_migration
            .bot_modal
            .access_by_path
            .iter()
            .filter_map(|(path, choice)| match choice {
                BotAccessChoice::None => None,
                BotAccessChoice::Read => Some(json!({ "path": path, "access": "read" })),
                BotAccessChoice::Write => Some(json!({ "path": path, "access": "write" })),
            })
            .collect();
        let payload = json!({
            "action": "migration.apply",
            "previewId": slot.preview_id,
            "importProjects": false,
            "importSessions": false,
            "importBots": true,
            "importRepoInitScripts": false,
            "clearCacheAfter": true,
            "botOverrides": [{
                "botId": slot.bot.id,
                "name": slot.bot.proposed_name,
                "handle": slot.bot.proposed_handle,
                "grants": grants,
            }],
        });
        let id = self.active;
        if let Some(token) = self.send_service("migration", id, payload, cx) {
            self.live_migration.bot_modal.importing = true;
            self.live_migration.bot_modal.import_error = None;
            self.live_migration.pending.insert(
                (id, token),
                PendingRequest::BotApply {
                    bot_name: slot.bot.proposed_name,
                },
            );
        }
    }

    pub(super) fn request_migration_discover_sessions(
        &mut self,
        explicit_query: Option<String>,
        cursor: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let query = explicit_query
            .or_else(|| {
                self.live_migration
                    .sessions_modal
                    .search_input
                    .as_ref()
                    .map(|ent| ent.read(cx).value().to_string())
            })
            .unwrap_or_default();
        let trimmed = query.trim().to_owned();
        let scope_project = if self.live_migration.sessions_modal.scope == SessionScope::Project {
            self.live_migration
                .sessions_modal
                .scoped_project_path
                .clone()
        } else {
            None
        };
        let mut obj = serde_json::Map::new();
        obj.insert(
            "action".to_owned(),
            Value::String("migration.discoverSessions".to_owned()),
        );
        if let Some(path) = scope_project {
            obj.insert("projectPath".to_owned(), Value::String(path));
        }
        if !trimmed.is_empty() {
            obj.insert("query".to_owned(), Value::String(trimmed));
        } else {
            obj.insert("hideImported".to_owned(), Value::Bool(true));
        }
        if let Some(c) = cursor.as_ref() {
            obj.insert("cursor".to_owned(), Value::String(c.clone()));
        }
        obj.insert("includeUnregistered".to_owned(), Value::Bool(true));
        obj.insert("includeProtocol".to_owned(), Value::Bool(true));

        let append = cursor.is_some();
        let id = self.active;
        if let Some(token) = self.send_service("migration", id, Value::Object(obj), cx) {
            if append {
                self.live_migration.sessions_modal.loading_more = true;
            } else {
                self.live_migration.sessions_modal.loading = true;
                self.live_migration.sessions_modal.error = None;
            }
            self.live_migration
                .pending
                .insert((id, token), PendingRequest::DiscoverSessions { append });
        }
    }

    pub(super) fn request_migration_preview_session(
        &mut self,
        session: &WireDiscoveredSession,
        cx: &mut Context<Self>,
    ) {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "action".to_owned(),
            Value::String("migration.previewSession".to_owned()),
        );
        obj.insert(
            "dedupeKey".to_owned(),
            Value::String(session.dedupe_key.clone()),
        );
        obj.insert(
            "harnessId".to_owned(),
            Value::String(session.harness_id.clone()),
        );
        obj.insert(
            "nativeSessionId".to_owned(),
            Value::String(session.acp_session_id.clone()),
        );
        if let Some(agent) = session.agent_id.as_ref() {
            obj.insert("agentId".to_owned(), Value::String(agent.clone()));
        }
        let id = self.active;
        if let Some(token) = self.send_service("migration", id, Value::Object(obj), cx) {
            self.live_migration.sessions_modal.preview_loading = true;
            self.live_migration.sessions_modal.preview_error = None;
            self.live_migration.pending.insert(
                (id, token),
                PendingRequest::PreviewSession {
                    dedupe_key: session.dedupe_key.clone(),
                },
            );
        }
    }

    pub(super) fn request_migration_import_session(
        &mut self,
        session: WireDiscoveredSession,
        fork: bool,
        continue_with_agent: Option<String>,
        override_cwd: Option<String>,
        open_after_import: bool,
        cx: &mut Context<Self>,
    ) {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "action".to_owned(),
            Value::String("migration.importSession".to_owned()),
        );
        obj.insert(
            "dedupeKey".to_owned(),
            Value::String(session.dedupe_key.clone()),
        );
        obj.insert(
            "harnessId".to_owned(),
            Value::String(session.harness_id.clone()),
        );
        obj.insert(
            "acpSessionId".to_owned(),
            Value::String(session.acp_session_id.clone()),
        );
        if let Some(agent) = session.agent_id.as_ref() {
            obj.insert("agentId".to_owned(), Value::String(agent.clone()));
        }
        if self.live_migration.sessions_modal.no_project {
            obj.insert("noProject".to_owned(), Value::Bool(true));
        }
        if let Some(cwd) = override_cwd {
            obj.insert("overrideCwd".to_owned(), Value::String(cwd));
        }
        if fork {
            obj.insert("fork".to_owned(), Value::Bool(true));
        }
        if let Some(target_agent) = continue_with_agent {
            obj.insert(
                "continueWithAgentId".to_owned(),
                Value::String(target_agent),
            );
            obj.insert("tier".to_owned(), Value::String("replica".to_owned()));
        }
        if let Some(remote_id) = session.remote_session_id.as_ref() {
            obj.insert(
                "remoteSessionId".to_owned(),
                Value::String(remote_id.clone()),
            );
        }
        obj.insert("autoAddProject".to_owned(), Value::Bool(true));

        let dedupe_key = session.dedupe_key.clone();
        let id = self.active;
        if let Some(token) = self.send_service("migration", id, Value::Object(obj), cx) {
            self.live_migration.sessions_modal.busy_row_key = Some(dedupe_key.clone());
            self.live_migration.sessions_modal.action_error = None;
            self.live_migration.pending.insert(
                (id, token),
                PendingRequest::ImportSession {
                    dedupe_key,
                    session: Box::new(session),
                    open_after_import,
                },
            );
        }
    }

    pub(super) fn request_migration_import_batch(
        &mut self,
        sessions: Vec<WireDiscoveredSession>,
        override_cwd_by_key: HashMap<String, String>,
        is_retry: bool,
        cx: &mut Context<Self>,
    ) {
        if sessions.is_empty() {
            return;
        }
        let no_project = self.live_migration.sessions_modal.no_project;
        let mut items = Vec::with_capacity(sessions.len());
        let mut keys = Vec::with_capacity(sessions.len());
        for s in &sessions {
            keys.push(s.dedupe_key.clone());
            let mut item = serde_json::Map::new();
            item.insert("clientKey".to_owned(), Value::String(s.dedupe_key.clone()));
            item.insert("dedupeKey".to_owned(), Value::String(s.dedupe_key.clone()));
            item.insert("harnessId".to_owned(), Value::String(s.harness_id.clone()));
            if let Some(agent) = s.agent_id.as_ref() {
                item.insert("agentId".to_owned(), Value::String(agent.clone()));
            }
            item.insert(
                "acpSessionId".to_owned(),
                Value::String(s.acp_session_id.clone()),
            );
            if no_project {
                item.insert("projectPath".to_owned(), Value::Null);
            }
            if let Some(cwd) = override_cwd_by_key.get(&s.dedupe_key) {
                item.insert("overrideCwd".to_owned(), Value::String(cwd.clone()));
            }
            item.insert("autoAddProject".to_owned(), Value::Bool(true));
            items.push(Value::Object(item));
        }

        let payload = json!({
            "action": "migration.importBatch",
            "items": items,
            "concurrency": 4,
            "autoAddProject": true,
        });

        let id = self.active;
        if let Some(token) = self.send_service("migration", id, payload, cx) {
            if !is_retry {
                self.live_migration.sessions_modal.batch_rows = sessions
                    .into_iter()
                    .map(|session| BatchRowState {
                        key: session.dedupe_key.clone(),
                        session,
                        status: BatchRowStatus::Running,
                        error: None,
                    })
                    .collect();
                self.live_migration.sessions_modal.batch_active = true;
            } else {
                for row in &mut self.live_migration.sessions_modal.batch_rows {
                    if keys.contains(&row.key) {
                        row.status = BatchRowStatus::Running;
                        row.error = None;
                    }
                }
            }
            self.live_migration.sessions_modal.batch_running = true;
            self.live_migration
                .pending
                .insert((id, token), PendingRequest::ImportBatch { keys });
        }
    }

    pub(super) fn request_migration_register_config_dir(
        &mut self,
        harness_id: String,
        config_dir: String,
        suggested_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "action".to_owned(),
            Value::String("migration.registerConfigDir".to_owned()),
        );
        obj.insert("harnessId".to_owned(), Value::String(harness_id));
        obj.insert("configDir".to_owned(), Value::String(config_dir.clone()));
        if let Some(name) = suggested_name.filter(|s| !s.trim().is_empty()) {
            obj.insert("name".to_owned(), Value::String(name));
        }
        let id = self.active;
        if let Some(token) = self.send_service("migration", id, Value::Object(obj), cx) {
            self.live_migration.sessions_modal.registering_dir = Some(config_dir.clone());
            self.live_migration.sessions_modal.action_error = None;
            self.live_migration.pending.insert(
                (id, token),
                PendingRequest::RegisterConfigDir { config_dir },
            );
        }
    }

    /// Prompts the OS native file/folder picker for choosing a workbench directory,
    /// an offline archive/folder, or a replacement `overrideCwd` directory.
    pub(super) fn pick_migration_path(
        &mut self,
        files: bool,
        directories: bool,
        on_pick: impl FnOnce(&mut Workbench, String, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.live_migration.picking {
            return;
        }
        let epoch = self.live_migration.picker_epoch;
        let row = self.active;
        self.live_migration.picking = true;
        cx.notify();
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files,
            directories,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let selected = dialog.await;
            let _ = this.update(cx, |this, cx| {
                this.live_migration.picking = false;
                if this.live_migration.picker_epoch != epoch || this.active != row {
                    cx.notify();
                    return;
                }
                if let Ok(Ok(Some(paths))) = selected
                    && let Some(first) = paths.first()
                    && let Some(path_str) = first.to_str()
                {
                    on_pick(this, path_str.to_owned(), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn active_bot_import_slot(&self) -> Option<&BotImportSourceSlot> {
        let modal = &self.live_migration.bot_modal;
        match modal.selected_key.as_deref() {
            Some("offline:zip") => modal.zip_slot.as_ref(),
            Some("offline:folder") => modal.folder_slot.as_ref(),
            Some(key) if key.starts_with("detected:") => {
                let id = &key["detected:".len()..];
                modal.detected_slots.iter().find(|s| s.bot.id == id)
            }
            _ => modal
                .zip_slot
                .as_ref()
                .or(modal.folder_slot.as_ref())
                .or_else(|| modal.detected_slots.first()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrelated_tokens_and_push_events_are_not_consumed() {
        let mut state = State::default();
        state.rebind_row(1);
        state.pending.insert((1, 5), PendingRequest::Detect);

        assert_eq!(
            state.apply_response(1, 99, 1, &Ok(json!({ "action": "snapshot" })), false),
            ApplyEffect::NotConsumed
        );
        assert!(state.pending.contains_key(&(1, 5)));

        assert_eq!(
            state.apply_response(0, 0, 1, &Ok(json!({ "event": "settings.updated" })), false,),
            ApplyEffect::NotConsumed
        );
    }

    #[test]
    fn detect_cache_clear_and_wizard_progress_transitions() {
        let mut state = State::default();
        state.rebind_row(0);
        state.pending.insert((0, 1), PendingRequest::Detect);

        let detect_payload = json!({
            "action": "migration.detect",
            "sources": [
                { "source": "orca", "label": "Orca", "detected": true, "summaryHint": "2 projects" },
                { "source": "t3", "label": "T3 Code", "detected": false }
            ],
            "cache": { "cached": true, "version": "0.1.0", "sizeBytes": 31488, "verified": true }
        });
        assert_eq!(
            state.apply_response(0, 1, 0, &Ok(detect_payload), false),
            ApplyEffect::Updated
        );
        assert_eq!(state.primary_detected_source(), Some("orca"));
        assert!(state.cache.cached);

        // Wizard progress updates on verifying, and ignores `error` stage to preserve failing step
        state.wizard = Some(WizardState {
            origin: WizardOrigin::Source {
                source: "orca".to_owned(),
                source_dir: None,
            },
            scan_id: "mig-1".to_owned(),
            stage: WizardStage::Scanning,
            progress: None,
            scan_error: None,
            preview: None,
            import_projects: true,
            import_sessions: true,
            import_bots: true,
            import_repo_init_scripts: false,
            applying: false,
            apply_error: None,
            receipt: None,
            show_skipped_details: false,
        });
        let progress_push = json!({
            "event": "migration.progress",
            "progress": {
                "scanId": "mig-1",
                "stage": "verifying",
                "percent": 62,
                "version": "0.1.0",
                "sizeBytes": 31488,
                "sha256Prefix": "abcdef012345"
            }
        });
        assert_eq!(
            state.apply_response(0, 0, 0, &Ok(progress_push), false),
            ApplyEffect::Updated
        );
        assert_eq!(
            state
                .wizard
                .as_ref()
                .and_then(|w| w.progress.as_ref())
                .map(|p| p.stage.as_str()),
            Some("verifying")
        );

        let err_push = json!({
            "event": "migration.progress",
            "progress": { "scanId": "mig-1", "stage": "error", "percent": 0 }
        });
        assert_eq!(
            state.apply_response(0, 0, 0, &Ok(err_push), false),
            ApplyEffect::Updated
        );
        assert_eq!(
            state
                .wizard
                .as_ref()
                .and_then(|w| w.progress.as_ref())
                .map(|p| p.stage.as_str()),
            Some("verifying")
        );

        // Scan completes -> Review stage with repo init scripts strictly OFF
        state.pending.insert(
            (0, 2),
            PendingRequest::WizardScan {
                scan_id: "mig-1".to_owned(),
            },
        );
        let scan_payload = json!({
            "action": "migration.scan",
            "previewId": "prev-1",
            "sourceLabel": "Orca",
            "isBotOnly": false,
            "migrator": { "version": "0.1.0", "sizeBytes": 31488 },
            "summary": {
                "projectsTotal": 2,
                "sessionsTotal": 5,
                "botsTotal": 1,
                "repoInitScriptsCount": 1,
                "skippedCount": 1,
                "skippedItems": [{ "category": "credential", "label": "auth.json", "reason": "secret" }]
            },
            "bots": [],
            "projects": []
        });
        assert_eq!(
            state.apply_response(0, 2, 0, &Ok(scan_payload), false),
            ApplyEffect::Updated
        );
        let wiz = state.wizard.as_ref().expect("wizard active");
        assert_eq!(wiz.stage, WizardStage::Review);
        assert!(wiz.import_projects);
        assert!(wiz.import_sessions);
        assert!(wiz.import_bots);
        assert!(!wiz.import_repo_init_scripts);

        // Clear cache notification
        state.pending.insert((0, 3), PendingRequest::ClearCache);
        let cleared = json!({
            "action": "migration.clearCache",
            "cleared": true,
            "cache": { "cached": false, "version": null, "sizeBytes": 0, "verified": false }
        });
        assert_eq!(
            state.apply_response(0, 3, 0, &Ok(cleared), true),
            ApplyEffect::Notify {
                message: "已清理迁移器缓存".to_owned(),
                refresh_projects: false,
                refresh_bots: false,
            }
        );
        assert!(!state.cache.cached);

        // Cache status check updates cache metadata and clears checking_cache flag
        state.checking_cache = true;
        state.pending.insert((0, 4), PendingRequest::CacheStatus);
        let status_payload = json!({
            "action": "migration.cacheStatus",
            "cache": { "cached": true, "version": "0.2.0", "sizeBytes": 32768, "verified": true }
        });
        assert_eq!(
            state.apply_response(0, 4, 0, &Ok(status_payload), false),
            ApplyEffect::Updated
        );
        assert!(!state.checking_cache);
        assert!(state.cache.cached);
        assert_eq!(state.cache.version.as_deref(), Some("0.2.0"));
        assert!(state.cache.verified);
    }

    #[test]
    fn primary_detected_source_respects_priority_order() {
        let mut state = State::default();
        assert_eq!(state.primary_detected_source(), None);

        state.sources = vec![
            WireDetectedSource {
                source: "paseo".to_owned(),
                detected: true,
                summary_hint: None,
            },
            WireDetectedSource {
                source: "t3".to_owned(),
                detected: true,
                summary_hint: None,
            },
        ];
        assert_eq!(state.primary_detected_source(), Some("t3"));
    }

    #[test]
    fn offline_bot_zip_hands_off_to_bot_modal_with_zero_default_grants() {
        let mut state = State::default();
        state.rebind_row(0);
        state.wizard = Some(WizardState {
            origin: WizardOrigin::Offline {
                target_path: "/tmp/helper.zip".to_owned(),
            },
            scan_id: "off-1".to_owned(),
            stage: WizardStage::Scanning,
            progress: None,
            scan_error: None,
            preview: None,
            import_projects: true,
            import_sessions: true,
            import_bots: true,
            import_repo_init_scripts: false,
            applying: false,
            apply_error: None,
            receipt: None,
            show_skipped_details: false,
        });
        state.pending.insert(
            (0, 4),
            PendingRequest::WizardInspectOffline {
                scan_id: "off-1".to_owned(),
            },
        );
        let payload = json!({
            "action": "migration.inspectOffline",
            "previewId": "prev-zip",
            "sourceLabel": "Offline package",
            "isBotOnly": true,
            "targetName": "helper.zip",
            "summary": { "botsTotal": 1 },
            "bots": [{
                "id": "bot-1",
                "origin": "kettu-zip",
                "proposedName": "Helper 2",
                "proposedHandle": "helper-2",
                "collided": true,
                "existingName": "Helper",
                "roleSource": "ROLE.md",
                "roleChars": 120,
                "memoriesCount": 2,
                "skillRefsCount": 1,
                "routinesCount": 1,
                "workspaceFileCount": 3,
                "zipChecked": true,
                "zipTraversalRejectedCount": 1,
                "skippedCredentialCount": 1,
                "secretMemoryLabels": ["keys.md"]
            }],
            "projects": [{ "path": "/repo/app", "name": "app" }]
        });
        assert_eq!(
            state.apply_response(0, 4, 0, &Ok(payload), false),
            ApplyEffect::Updated
        );
        assert!(state.wizard.is_none());
        assert!(state.bot_modal.open);
        assert_eq!(state.bot_modal.selected_key.as_deref(), Some("offline:zip"));
        assert!(state.bot_modal.access_by_path.is_empty());
    }

    #[test]
    fn cli_sessions_discovery_cwd_missing_and_register_rediscover() {
        let mut state = State::default();
        state.rebind_row(2);
        state
            .pending
            .insert((2, 10), PendingRequest::DiscoverSessions { append: false });
        let disc = json!({
            "action": "migration.discoverSessions",
            "sessions": [{
                "dedupeKey": "codex\0\0s1",
                "harnessId": "codex",
                "agentId": "codex",
                "acpSessionId": "s1",
                "title": "Fix parser",
                "cwd": "/missing",
                "cwdExists": false,
                "tier": "native",
                "imported": false
            }],
            "projects": [],
            "unregisteredConfigDirs": [{
                "harnessId": "claude-code",
                "configDir": "/Users/dev/.claude-work",
                "suggestedName": "Claude Code (work)",
                "canRegister": true,
                "sessionCount": 2
            }],
            "continueAgents": [{ "id": "claude-code", "name": "Claude Code" }]
        });
        assert_eq!(
            state.apply_response(2, 10, 2, &Ok(disc), false),
            ApplyEffect::Updated
        );
        assert_eq!(state.sessions_modal.sessions.len(), 1);
        assert_eq!(
            state.sessions_modal.focused_key.as_deref(),
            Some("codex\0\0s1")
        );

        let session = state.sessions_modal.sessions[0].clone();
        state.pending.insert(
            (2, 11),
            PendingRequest::ImportSession {
                dedupe_key: "codex\0\0s1".to_owned(),
                session: Box::new(session),
                open_after_import: false,
            },
        );
        let cwd_err = json!({
            "action": "migration.importSession",
            "ok": false,
            "dedupeKey": "codex\0\0s1",
            "needsOverrideCwd": true,
            "message": "missing"
        });
        assert_eq!(
            state.apply_response(2, 11, 2, &Ok(cwd_err), false),
            ApplyEffect::Updated
        );
        assert!(state.sessions_modal.pending_override_session.is_some());

        state.pending.insert(
            (2, 12),
            PendingRequest::RegisterConfigDir {
                config_dir: "/Users/dev/.claude-work".to_owned(),
            },
        );
        let reg = json!({
            "action": "migration.registerConfigDir",
            "name": "Claude Code (work)",
            "alreadyRegistered": false
        });
        assert_eq!(
            state.apply_response(2, 12, 2, &Ok(reg), false),
            ApplyEffect::TriggerRediscover("Claude Code (work)".to_owned())
        );
    }

    #[test]
    fn wizard_apply_refreshes_projects_and_import_open_closes_modal() {
        let mut state = State::default();
        state.rebind_row(0);
        state.wizard = Some(WizardState {
            origin: WizardOrigin::Source {
                source: "orca".to_owned(),
                source_dir: None,
            },
            scan_id: "mig-1".to_owned(),
            stage: WizardStage::Review,
            progress: None,
            scan_error: None,
            preview: None,
            import_projects: true,
            import_sessions: true,
            import_bots: false,
            import_repo_init_scripts: false,
            applying: true,
            apply_error: None,
            receipt: None,
            show_skipped_details: false,
        });
        state.pending.insert((0, 20), PendingRequest::WizardApply);
        let apply_ok = json!({
            "action": "migration.apply",
            "receipt": {
                "projectsAdded": 1,
                "sessionsImported": 2,
                "cacheCleared": true
            },
            "cache": { "cached": false, "version": null, "sizeBytes": 0, "verified": false }
        });
        assert_eq!(
            state.apply_response(0, 20, 0, &Ok(apply_ok), false),
            ApplyEffect::UpdatedRefresh {
                projects: true,
                bots: false,
            }
        );
        assert_eq!(
            state.wizard.as_ref().map(|w| w.stage),
            Some(WizardStage::Done)
        );
        assert!(!state.cache.cached);

        // Import & open closes the sessions modal and forwards the created session ID.
        state.sessions_modal.open = true;
        let sample = WireDiscoveredSession {
            dedupe_key: "claude-code\0\0s9".to_owned(),
            harness_id: "claude-code".to_owned(),
            agent_id: Some("claude-code".to_owned()),
            acp_session_id: "s9".to_owned(),
            remote_session_id: None,
            title: Some("Investigate".to_owned()),
            first_prompt: None,
            model: None,
            message_count: Some(4),
            cwd: Some("/repo".to_owned()),
            cwd_exists: true,
            attributed_project_path: Some("/repo".to_owned()),
            worktree_branch: None,
            external_worktree: false,
            config_dir: None,
            unregistered_config_dir: false,
            can_register_config_dir: false,
            suggested_agent_name: None,
            tier: "native".to_owned(),
            history_in_original_tool: false,
            held: Some(false),
            imported: false,
        };
        state.sessions_modal.sessions = vec![sample.clone()];
        state.pending.insert(
            (0, 21),
            PendingRequest::ImportSession {
                dedupe_key: sample.dedupe_key.clone(),
                session: Box::new(sample),
                open_after_import: true,
            },
        );
        let import_ok = json!({
            "action": "migration.importSession",
            "ok": true,
            "dedupeKey": "claude-code\0\0s9",
            "session": { "id": "kettu-sess-9" }
        });
        assert_eq!(
            state.apply_response(0, 21, 0, &Ok(import_ok), false),
            ApplyEffect::SessionImported {
                message: "Session imported".to_owned(),
                open_session_id: Some("kettu-sess-9".to_owned()),
            }
        );
        assert!(!state.sessions_modal.open);
        assert!(state.sessions_modal.sessions[0].imported);
    }

    #[test]
    fn detect_with_open_bot_modal_triggers_orca_scan_and_bot_apply_refreshes_bots() {
        let mut state = State::default();
        state.rebind_row(0);
        state.bot_modal.open = true;
        state.pending.insert((0, 30), PendingRequest::Detect);

        let detect_payload = json!({
            "action": "migration.detect",
            "sources": [
                { "source": "orca", "detected": true, "summaryHint": "1 bot" },
                { "source": "t3", "detected": true }
            ],
            "cache": { "cached": false, "version": null, "sizeBytes": 0, "verified": false }
        });
        assert_eq!(
            state.apply_response(0, 30, 0, &Ok(detect_payload), false),
            ApplyEffect::TriggerOrcaBotScan
        );
        assert_eq!(state.detected_workbenches(), vec!["orca", "t3"]);

        state.bot_modal.importing = true;
        state.pending.insert(
            (0, 31),
            PendingRequest::BotApply {
                bot_name: "Reviewer".to_owned(),
            },
        );
        let bot_apply = json!({
            "action": "migration.apply",
            "receipt": { "botsCreated": 1 },
            "cache": { "cached": false, "version": null, "sizeBytes": 0, "verified": false }
        });
        assert_eq!(
            state.apply_response(0, 31, 0, &Ok(bot_apply), false),
            ApplyEffect::Notify {
                message: "Imported Bot: Reviewer".to_owned(),
                refresh_projects: false,
                refresh_bots: true,
            }
        );
        assert!(!state.bot_modal.open);

        // Onboarding strip dismissal persists across rebind/reset while focus resets cleanly.
        state.dismiss_onboarding_strip();
        state.focus_source("orca");
        assert!(state.onboarding_strip_dismissed);
        assert_eq!(state.focused_source.as_deref(), Some("orca"));
        state.reset();
        assert!(state.onboarding_strip_dismissed);
        assert_eq!(state.focused_source, None);
    }
}
