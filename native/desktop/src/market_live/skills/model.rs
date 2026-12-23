//! Serde wire types, view enums, and pure formatting/grouping helpers for
//! the live Marketplace Skills module.

use serde::Deserialize;

use crate::{catalog::data::TileBrand, ui::Theme};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillAgentOption {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) harness: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(crate) enum SkillAgents {
    All(String),
    List(Vec<String>),
}

impl Default for SkillAgents {
    fn default() -> Self {
        Self::All("all".to_owned())
    }
}

impl SkillAgents {
    pub(crate) fn is_all(&self) -> bool {
        matches!(self, Self::All(s) if s == "all")
    }

    pub(crate) fn includes(&self, agent_id: &str) -> bool {
        match self {
            Self::All(s) => s == "all",
            Self::List(ids) => ids.iter().any(|id| id == agent_id),
        }
    }

    pub(crate) fn toggled(&self, agent_id: &str, eligible: &[SkillAgentOption]) -> Self {
        let mut selected: Vec<String> = if self.is_all() {
            eligible.iter().map(|a| a.id.clone()).collect()
        } else if let Self::List(ids) = self {
            ids.clone()
        } else {
            Vec::new()
        };
        if let Some(pos) = selected.iter().position(|id| id == agent_id) {
            selected.remove(pos);
        } else {
            selected.push(agent_id.to_owned());
        }
        if !eligible.is_empty() && eligible.iter().all(|a| selected.iter().any(|s| s == &a.id)) {
            Self::All("all".to_owned())
        } else {
            Self::List(selected)
        }
    }

    pub(crate) fn to_wire(&self) -> serde_json::Value {
        match self {
            Self::All(_) => serde_json::Value::String("all".to_owned()),
            Self::List(ids) => serde_json::Value::Array(
                ids.iter()
                    .map(|id| serde_json::Value::String(id.clone()))
                    .collect(),
            ),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillUsage {
    #[serde(default)]
    pub(crate) observable: bool,
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default, rename = "unusedIn30Days")]
    pub(crate) unused_in30_days: bool,
    #[serde(default)]
    pub(crate) last_used_at: Option<u64>,
    #[serde(default)]
    pub(crate) disabled_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillUpdateInfo {
    #[serde(default)]
    pub(crate) current: Option<String>,
    #[serde(default)]
    pub(crate) latest: Option<String>,
    #[serde(default)]
    pub(crate) has_update: bool,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillRecentUpdate {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) from_version: Option<String>,
    #[serde(default)]
    pub(crate) to_version: Option<String>,
    #[serde(default)]
    pub(crate) updated_at: u64,
    #[serde(default)]
    pub(crate) automatic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct LocalSkillSource {
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct InstalledSkill {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) origin_label: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) agents: SkillAgents,
    #[serde(default)]
    pub(crate) on: bool,
    #[serde(default)]
    pub(crate) plugin_id: Option<String>,
    #[serde(default)]
    pub(crate) plugin_name: Option<String>,
    #[serde(default)]
    pub(crate) plugin_off: bool,
    #[serde(default)]
    pub(crate) can_remove: bool,
    #[serde(default)]
    pub(crate) can_update: bool,
    #[serde(default)]
    pub(crate) can_reload: bool,
    #[serde(default)]
    pub(crate) publisher: String,
    #[serde(default)]
    pub(crate) verified: bool,
    #[serde(default)]
    pub(crate) use_group: String,
    #[serde(default)]
    pub(crate) usage: SkillUsage,
    #[serde(default)]
    pub(crate) update: Option<SkillUpdateInfo>,
    #[serde(default)]
    pub(crate) recent_update: Option<SkillRecentUpdate>,
    #[serde(default)]
    pub(crate) local_source: Option<LocalSkillSource>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct BuiltinSkillItem {
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) group: Option<String>,
    #[serde(default)]
    pub(crate) disabled_by_group: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct ExternalSkillItem {
    pub(crate) handle: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) folder_short: String,
    #[serde(default)]
    pub(crate) agents: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SkillTerminalRow {
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) dir_short: String,
    #[serde(default)]
    pub(crate) on: bool,
    #[serde(default)]
    pub(crate) synced_count: usize,
    #[serde(default)]
    pub(crate) conflicts: Vec<String>,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillsStateErrors {
    #[serde(default)]
    pub(crate) catalog: bool,
    #[serde(default)]
    pub(crate) usage: bool,
    #[serde(default)]
    pub(crate) terminal: bool,
    #[serde(default)]
    pub(crate) builtin: bool,
    #[serde(default)]
    pub(crate) local_sources: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillsStateResponse {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) generated_at: u64,
    #[serde(default)]
    pub(crate) cloud_enabled: bool,
    #[serde(default)]
    pub(crate) can_edit: bool,
    #[serde(default)]
    pub(crate) unused_count: usize,
    #[serde(default)]
    pub(crate) updates_count: usize,
    #[serde(default)]
    pub(crate) rollbacks_count: usize,
    #[serde(default)]
    pub(crate) local_changed_count: usize,
    #[serde(default)]
    pub(crate) installed: Vec<InstalledSkill>,
    #[serde(default)]
    pub(crate) builtin: Vec<BuiltinSkillItem>,
    #[serde(default)]
    pub(crate) external: Vec<ExternalSkillItem>,
    #[serde(default)]
    pub(crate) terminal: Vec<SkillTerminalRow>,
    #[serde(default)]
    pub(crate) recent_updates: Vec<SkillRecentUpdate>,
    #[serde(default)]
    pub(crate) agents: Vec<SkillAgentOption>,
    #[serde(default)]
    pub(crate) errors: SkillsStateErrors,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SkillFileEntry {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillNameConflict {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) origin_label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillDetailResponse {
    pub(crate) action: String,
    pub(crate) kind: String,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) missing: bool,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) publisher: String,
    #[serde(default)]
    pub(crate) official: bool,
    #[serde(default)]
    pub(crate) trust: String,
    #[serde(default)]
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) source_label: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) allowed_tools: Vec<String>,
    #[serde(default)]
    pub(crate) markdown: String,
    #[serde(default)]
    pub(crate) markdown_total_bytes: usize,
    #[serde(default)]
    pub(crate) markdown_loaded_bytes: usize,
    #[serde(default)]
    pub(crate) has_more_markdown: bool,
    #[serde(default)]
    pub(crate) about: Option<String>,
    #[serde(default)]
    pub(crate) files: Vec<SkillFileEntry>,
    #[serde(default)]
    pub(crate) files_total_count: usize,
    #[serde(default)]
    pub(crate) has_more_files: bool,
    #[serde(default)]
    pub(crate) truncated: bool,
    #[serde(default)]
    pub(crate) installed: Option<InstalledSkill>,
    #[serde(default)]
    pub(crate) builtin: Option<BuiltinSkillItem>,
    #[serde(default)]
    pub(crate) name_conflict: Option<SkillNameConflict>,
    #[serde(default)]
    pub(crate) asks_before_install: bool,
    #[serde(default)]
    pub(crate) can_install: bool,
    #[serde(default)]
    pub(crate) update: Option<SkillUpdateInfo>,
    #[serde(default)]
    pub(crate) recent_update: Option<SkillRecentUpdate>,
    #[serde(default)]
    pub(crate) local_source: Option<LocalSkillSource>,
    #[serde(default)]
    pub(crate) agents: Vec<SkillAgentOption>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillDetailChunkResponse {
    pub(crate) action: String,
    pub(crate) kind: String,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) markdown_chunk: String,
    #[serde(default)]
    pub(crate) markdown_offset: usize,
    #[serde(default)]
    pub(crate) markdown_loaded_bytes: usize,
    #[serde(default)]
    pub(crate) markdown_total_bytes: usize,
    #[serde(default)]
    pub(crate) has_more_markdown: bool,
    #[serde(default)]
    pub(crate) files: Vec<SkillFileEntry>,
    #[serde(default)]
    pub(crate) files_offset: usize,
    #[serde(default)]
    pub(crate) files_total_count: usize,
    #[serde(default)]
    pub(crate) has_more_files: bool,
    #[serde(default)]
    pub(crate) truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillConfirmRequest {
    pub(crate) source_kind: String,
    pub(crate) target_id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) source_label: String,
    #[serde(default)]
    pub(crate) trust: String,
    #[serde(default)]
    pub(crate) allowed_tools: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillConflictExisting {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) origin_label: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) skill_md: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct SkillConflictIncoming {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) path_short: String,
    #[serde(default)]
    pub(crate) skill_md: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SkillConflict {
    pub(crate) existing: SkillConflictExisting,
    pub(crate) incoming: SkillConflictIncoming,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct GithubInspectItem {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) subpath: String,
    #[serde(default)]
    pub(crate) github_url: Option<String>,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) valid: bool,
    #[serde(default)]
    pub(crate) problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct GithubInspectResponse {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) owner: String,
    #[serde(default)]
    pub(crate) repo: String,
    #[serde(default, rename = "ref")]
    pub(crate) ref_name: Option<String>,
    #[serde(default)]
    pub(crate) canonical_url: String,
    #[serde(default)]
    pub(crate) items: Vec<GithubInspectItem>,
    #[serde(default)]
    pub(crate) other_kinds_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct LocalPreviewItem {
    pub(crate) folder: String,
    #[serde(default)]
    pub(crate) folder_short: String,
    #[serde(default)]
    pub(crate) relative_label: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) display_name: Option<String>,
    #[serde(default)]
    pub(crate) needs_name: bool,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) license: Option<String>,
    #[serde(default)]
    pub(crate) allowed_tools: Vec<String>,
    #[serde(default)]
    pub(crate) files: Vec<SkillFileEntry>,
    #[serde(default)]
    pub(crate) total_bytes: u64,
    #[serde(default)]
    pub(crate) conflict_kind: String,
    #[serde(default)]
    pub(crate) conflict: Option<SkillConflict>,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct LocalInspectResponse {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) path_short: String,
    #[serde(default)]
    pub(crate) common_parent_short: Option<String>,
    #[serde(default)]
    pub(crate) items: Vec<LocalPreviewItem>,
    #[serde(default)]
    pub(crate) ready_count: usize,
    #[serde(default)]
    pub(crate) error_count: usize,
    #[serde(default)]
    pub(crate) existing_conflict_count: usize,
    #[serde(default)]
    pub(crate) batch_duplicate_count: usize,
    #[serde(default)]
    pub(crate) has_any_conflict: bool,
    #[serde(default)]
    pub(crate) total_files: usize,
    #[serde(default)]
    pub(crate) total_bytes: u64,
    #[serde(default)]
    pub(crate) unique_allowed_tools: Vec<String>,
    #[serde(default)]
    pub(crate) other_kinds_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct LocalSyncAsk {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) tools: Vec<String>,
    pub(crate) digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct LocalSyncFailure {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) name: String,
    pub(crate) title: String,
    pub(crate) reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct LocalSyncResponse {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) synced_ids: Vec<String>,
    #[serde(default)]
    pub(crate) same_ids: Vec<String>,
    #[serde(default)]
    pub(crate) asks: Vec<LocalSyncAsk>,
    #[serde(default)]
    pub(crate) failed: Vec<LocalSyncFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct InstallOutcomeResponse {
    pub(crate) action: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) confirm_request: Option<SkillConfirmRequest>,
    #[serde(default)]
    pub(crate) conflict: Option<SkillConflict>,
    #[serde(default)]
    pub(crate) handle: Option<String>,
    #[serde(default)]
    pub(crate) skill: Option<InstalledSkill>,
    #[serde(default)]
    pub(crate) installed_count: Option<usize>,
    #[serde(default)]
    pub(crate) failed_count: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct TerminalListResponse {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) rows: Vec<SkillTerminalRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub(crate) struct UninstallResponse {
    pub(crate) action: String,
    pub(crate) skill_id: String,
    #[serde(default)]
    pub(crate) title: String,
    pub(crate) undo_token: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SkillGroupBy {
    #[default]
    None,
    Use,
    Publisher,
}

impl SkillGroupBy {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::None => t.tr("None", "不分组"),
            Self::Use => t.tr("Use", "按场景"),
            Self::Publisher => t.tr("Publisher", "按发布者"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SkillDetailTarget {
    Installed(String),
    Catalog(String),
    Community(String),
    Builtin(String),
}

impl SkillDetailTarget {
    pub(crate) fn kind_wire(&self) -> &'static str {
        match self {
            Self::Installed(_) => "installed",
            Self::Catalog(_) => "catalog",
            Self::Community(_) => "community",
            Self::Builtin(_) => "builtin",
        }
    }

    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Installed(id) | Self::Catalog(id) | Self::Community(id) | Self::Builtin(id) => {
                id.as_str()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConflictOrigin {
    ExternalHandle(String),
    LocalFolder(String),
}

#[derive(Clone, Debug)]
pub(crate) enum ActiveDialog {
    InstallConfirm {
        request: SkillConfirmRequest,
        agents: SkillAgents,
    },
    LocalAdd {
        inspecting: bool,
        picking: bool,
        preview: Option<LocalInspectResponse>,
        agents: SkillAgents,
        error: Option<String>,
    },
    GithubAdd {
        scanning: bool,
        result: Option<GithubInspectResponse>,
        error: Option<String>,
    },
    Conflict {
        origin: ConflictOrigin,
        conflict: SkillConflict,
        agents: SkillAgents,
    },
    LocalSyncConfirm {
        asks: Vec<LocalSyncAsk>,
    },
    UninstallConfirm {
        skill_id: String,
        title: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct UndoBanner {
    pub(crate) skill_id: String,
    pub(crate) title: String,
    pub(crate) undo_token: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingKind {
    State,
    Detail(SkillDetailTarget),
    DetailChunk(SkillDetailTarget),
    InstallCatalog(String),
    InstallCommunity(String),
    InspectGithub,
    InstallGithub,
    InspectLocal,
    InstallLocal,
    ImportExternal(String),
    ImportExternalAll,
    SyncLocal,
    SetEnabled(String),
    SetEnabledBatch,
    SetAgents(String),
    SetBuiltinEnabled(String),
    ListTerminal,
    SetTerminalSync(String),
    CheckUpdates,
    CheckSkillUpdate(String),
    Update(String),
    Reload(String),
    RollBack(String),
    Uninstall(String),
    UndoUninstall,
}

pub(crate) fn use_group_label(group: &str, t: Theme) -> &'static str {
    match group {
        "docs" => t.tr("Documents & Research", "文档与调研"),
        "frontend" => t.tr("Frontend & Design", "前端与设计"),
        "backend" => t.tr("Backend & Cloud", "后端与云服务"),
        "mobile" => t.tr("Mobile", "移动端"),
        "dev" => t.tr("Development & Automation", "开发与自动化"),
        "security" => t.tr("Security", "安全"),
        _ => t.tr("Other", "其他"),
    }
}

pub(crate) fn use_group_dot_token(group: &str) -> &'static str {
    match group {
        "docs" => "tile-sky",
        "frontend" => "tile-pink",
        "backend" => "tile-teal",
        "mobile" => "tile-cyan",
        "dev" => "tile-violet",
        "security" => "tile-amber",
        _ => "shell-faint",
    }
}

pub(crate) fn use_group_order(group: &str) -> usize {
    match group {
        "docs" => 0,
        "frontend" => 1,
        "backend" => 2,
        "mobile" => 3,
        "dev" => 4,
        "security" => 5,
        _ => 6,
    }
}

pub(crate) fn skill_tile_brand(use_group: &str) -> TileBrand {
    match use_group {
        "frontend" => TileBrand::DesignTeal,
        "backend" | "mobile" => TileBrand::WorkflowTeal,
        _ => TileBrand::ReviewViolet,
    }
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) fn format_relative_days(timestamp_ms: u64, now_ms: u64, t: Theme) -> String {
    if timestamp_ms == 0 || now_ms < timestamp_ms {
        return t.tr("Today", "今天").to_owned();
    }
    let days = (now_ms - timestamp_ms) / (24 * 60 * 60 * 1000);
    if days == 0 {
        t.tr("Today", "今天").to_owned()
    } else if days == 1 {
        t.tr("Yesterday", "昨天").to_owned()
    } else if t.zh {
        format!("{days} 天前")
    } else {
        format!("{days}d ago")
    }
}

fn agent_display_name<'a>(id: &'a str, options: &'a [SkillAgentOption]) -> &'a str {
    options
        .iter()
        .find(|a| a.id == id)
        .map(|a| a.name.as_str())
        .unwrap_or(id)
}

pub(crate) fn format_who_can_use(
    agents: &SkillAgents,
    options: &[SkillAgentOption],
    t: Theme,
) -> String {
    if agents.is_all() {
        return t.tr("All agents", "全部智能体").to_owned();
    }
    let SkillAgents::List(ids) = agents else {
        return t.tr("All agents", "全部智能体").to_owned();
    };
    if ids.is_empty() {
        return t.tr("No agents", "未分配智能体").to_owned();
    }
    if ids.len() == 1 {
        return agent_display_name(&ids[0], options).to_owned();
    }
    if ids.len() == 2 {
        let a = agent_display_name(&ids[0], options);
        let b = agent_display_name(&ids[1], options);
        return if t.zh {
            format!("{a}、{b}")
        } else {
            format!("{a} & {b}")
        };
    }
    if t.zh {
        format!(
            "{} 等 {} 个智能体",
            agent_display_name(&ids[0], options),
            ids.len()
        )
    } else {
        format!(
            "{} +{} agents",
            agent_display_name(&ids[0], options),
            ids.len() - 1
        )
    }
}

pub(crate) fn skill_matches_query(skill: &InstalledSkill, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = query.to_lowercase();
    skill.title.to_lowercase().contains(&q)
        || skill.name.to_lowercase().contains(&q)
        || skill.description.to_lowercase().contains(&q)
        || skill.publisher.to_lowercase().contains(&q)
        || skill.origin_label.to_lowercase().contains(&q)
}
