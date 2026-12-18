//! Live Settings > Memory state, host service responses, and pure validation helpers
//! for GPUI `--live` mode (`memory.*`).
use std::collections::HashSet;

use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset};

use crate::{Page, Workbench, settings::SectionId, ui::Theme};

pub(crate) const MEMORY_TITLE_CHARS: usize = 80;
pub(crate) const MEMORY_DESCRIPTION_CHARS: usize = 200;
pub(crate) const MEMORY_BODY_CHARS: usize = 8_000;
pub(crate) const MEMORY_PAGE_SIZE: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MemoryLayerTab {
    #[default]
    Global,
    Project,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "layer", rename_all = "lowercase")]
pub(crate) enum MemoryScope {
    Global,
    Project { project: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryProject {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) count: usize,
    #[serde(default)]
    pub(crate) count_unknown: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryCapabilities {
    #[serde(default)]
    pub(crate) semantic_search: bool,
    #[serde(default)]
    pub(crate) write: bool,
    #[serde(default)]
    pub(crate) update: bool,
    #[serde(default)]
    pub(crate) delete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MemoryLayerState {
    Ready,
    NeedsSetup,
    Disabled,
    Error,
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryLayerStatus {
    pub(crate) backend_name: String,
    #[serde(default)]
    pub(crate) external: bool,
    #[serde(default)]
    pub(crate) overridden: bool,
    pub(crate) state: MemoryLayerState,
    pub(crate) capabilities: MemoryCapabilities,
}

impl MemoryLayerStatus {
    pub(crate) fn is_ready(&self) -> bool {
        self.state == MemoryLayerState::Ready
    }

    pub(crate) fn is_degraded(&self) -> bool {
        self.external && !self.is_ready()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryLayers {
    pub(crate) global: MemoryLayerStatus,
    pub(crate) project: MemoryLayerStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryOverview {
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) importable: usize,
    #[serde(default)]
    pub(crate) global_count: usize,
    #[serde(default)]
    pub(crate) projects: Vec<MemoryProject>,
    pub(crate) layers: MemoryLayers,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryEntry {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) body: String,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    #[serde(default)]
    pub(crate) source_agent_id: Option<String>,
    #[serde(default)]
    pub(crate) read_only: bool,
    #[serde(default)]
    pub(crate) external_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SearchMode {
    Keyword,
    Semantic,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MemoryDraft {
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValidationError {
    TitleEmpty,
    TitleTooLong,
    DescriptionTooLong,
    BodyTooLong,
}

impl ValidationError {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::TitleEmpty => t.tr("Enter a title before saving.", "保存前请填写标题。"),
            Self::TitleTooLong => t.tr(
                "Title must be 80 characters or fewer.",
                "标题不能超过 80 个字符。",
            ),
            Self::DescriptionTooLong => t.tr(
                "Summary must be 200 characters or fewer.",
                "摘要不能超过 200 个字符。",
            ),
            Self::BodyTooLong => t.tr(
                "Details must be 8,000 characters or fewer.",
                "正文不能超过 8,000 个字符。",
            ),
        }
    }
}

pub(crate) fn normalize_one_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn validate_draft(draft: &MemoryDraft) -> Result<MemoryDraft, ValidationError> {
    let title = normalize_one_line(&draft.title);
    let description = normalize_one_line(&draft.description);
    let body = draft.body.replace("\r\n", "\n");
    if title.is_empty() {
        return Err(ValidationError::TitleEmpty);
    }
    if title.chars().count() > MEMORY_TITLE_CHARS {
        return Err(ValidationError::TitleTooLong);
    }
    if description.chars().count() > MEMORY_DESCRIPTION_CHARS {
        return Err(ValidationError::DescriptionTooLong);
    }
    if body.chars().count() > MEMORY_BODY_CHARS {
        return Err(ValidationError::BodyTooLong);
    }
    Ok(MemoryDraft {
        title,
        description,
        body,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum MemoryView {
    #[default]
    List,
    Detail {
        scope: MemoryScope,
        entry_id: String,
        entry: Option<MemoryEntry>,
        loading: bool,
        error: Option<String>,
    },
    Editor {
        scope: MemoryScope,
        entry_id: Option<String>,
        expected_updated_at: Option<i64>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverviewResponse {
    revision: u64,
    enabled: bool,
    #[serde(default)]
    importable: usize,
    #[serde(default)]
    global_count: usize,
    #[serde(default)]
    projects: Vec<MemoryProject>,
    layers: MemoryLayers,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryResponse {
    revision: u64,
    scope: MemoryScope,
    #[serde(default)]
    query: String,
    #[serde(default)]
    items: Vec<MemoryEntry>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    total: Option<usize>,
    #[serde(default)]
    mode: Option<SearchMode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetResponse {
    revision: u64,
    scope: MemoryScope,
    #[serde(default)]
    entry: Option<MemoryEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveResponse {
    revision: u64,
    scope: MemoryScope,
    #[serde(default)]
    created: bool,
    entry: MemoryEntry,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveResponse {
    revision: u64,
    scope: MemoryScope,
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveToGlobalResponse {
    revision: u64,
    entry: MemoryEntry,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetEnabledResponse {
    revision: u64,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushChangedEvent {
    event: String,
    revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingOverview {
    id: usize,
    token: u32,
    manual: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingQuery {
    id: usize,
    token: u32,
    scope: MemoryScope,
    query: String,
    append: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingDetail {
    id: usize,
    token: u32,
    scope: MemoryScope,
    entry_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MutationKind {
    Save,
    Remove,
    MoveToGlobal,
    SetEnabled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingMutation {
    id: usize,
    token: u32,
    kind: MutationKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoticeKind {
    Refreshed,
    Created,
    Saved,
    Removed,
    MovedToGlobal,
    Enabled,
    Disabled,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ReceiveEffects {
    changed: bool,
    reload_overview: bool,
    reload_query: bool,
    sync_inputs: bool,
    notice: Option<NoticeKind>,
}

pub(crate) struct LiveMemoryInputs {
    pub(crate) search: Entity<InputState>,
    pub(crate) title: Entity<InputState>,
    pub(crate) description: Entity<InputState>,
    pub(crate) body: Entity<TextareaState>,
    last_zh: Option<bool>,
    _subs: Vec<Subscription>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) overview: Option<MemoryOverview>,
    overview_loaded: bool,
    overview_dirty: bool,
    overview_pending: Option<PendingOverview>,
    pub(crate) overview_error: Option<String>,

    bound_row: Option<usize>,
    revision: u64,

    pub(crate) active_layer: MemoryLayerTab,
    pub(crate) selected_project: Option<String>,

    pub(crate) search_query: String,
    pub(crate) query_items: Vec<MemoryEntry>,
    pub(crate) query_has_more: bool,
    pub(crate) query_total: Option<usize>,
    pub(crate) query_mode: Option<SearchMode>,
    query_loaded: bool,
    query_dirty: bool,
    query_pending: Option<PendingQuery>,
    pub(crate) query_error: Option<String>,

    pub(crate) view: MemoryView,
    detail_pending: Option<PendingDetail>,
    pub(crate) editor_draft: MemoryDraft,
    pub(crate) editor_validation: Option<ValidationError>,

    mutation_pending: Option<PendingMutation>,
    pub(crate) mutation_error: Option<String>,

    pub(crate) confirm_toggle_enabled: Option<bool>,
    pub(crate) confirm_remove: Option<(MemoryScope, String, String)>,
    pub(crate) confirm_move_to_global: Option<(String, String, String)>,

    pub(crate) inputs: Option<LiveMemoryInputs>,
    syncing_inputs: bool,
}

impl State {
    pub(crate) fn overview_loading(&self) -> bool {
        self.overview_pending.is_some()
    }

    pub(crate) fn query_loading(&self) -> bool {
        self.query_pending.as_ref().is_some_and(|p| !p.append)
    }

    pub(crate) fn query_loading_more(&self) -> bool {
        self.query_pending.as_ref().is_some_and(|p| p.append)
    }

    pub(crate) fn query_loaded(&self) -> bool {
        self.query_loaded
    }

    pub(crate) fn mutation_busy(&self) -> bool {
        self.mutation_pending.is_some()
    }

    pub(crate) fn active_layer_status(&self) -> Option<&MemoryLayerStatus> {
        let ov = self.overview.as_ref()?;
        Some(match self.active_layer {
            MemoryLayerTab::Global => &ov.layers.global,
            MemoryLayerTab::Project => &ov.layers.project,
        })
    }

    pub(crate) fn current_scope(&self) -> Option<MemoryScope> {
        match self.active_layer {
            MemoryLayerTab::Global => Some(MemoryScope::Global),
            MemoryLayerTab::Project => {
                self.selected_project
                    .as_ref()
                    .map(|project| MemoryScope::Project {
                        project: project.clone(),
                    })
            }
        }
    }

    pub(crate) fn selected_project_info(&self) -> Option<&MemoryProject> {
        let path = self.selected_project.as_deref()?;
        self.overview
            .as_ref()?
            .projects
            .iter()
            .find(|proj| proj.path == path)
    }

    pub(crate) fn project_name_for<'a>(&'a self, path: &'a str) -> &'a str {
        self.overview
            .as_ref()
            .and_then(|ov| ov.projects.iter().find(|p| p.path == path))
            .map_or(path, |p| p.name.as_str())
    }

    pub(crate) fn current_scope_ready(&self) -> bool {
        self.active_layer_status()
            .is_some_and(MemoryLayerStatus::is_ready)
            && self.current_scope().is_some()
    }

    fn reconcile_selected_project(&mut self) {
        let Some(ov) = &self.overview else {
            self.selected_project = None;
            return;
        };
        let keep = self
            .selected_project
            .as_deref()
            .is_some_and(|path| ov.projects.iter().any(|p| p.path == path));
        if !keep {
            self.selected_project = ov
                .projects
                .iter()
                .find(|p| p.count > 0)
                .or_else(|| ov.projects.first())
                .map(|p| p.path.clone());
            if self.active_layer == MemoryLayerTab::Project {
                self.query_items.clear();
                self.query_loaded = false;
                self.query_has_more = false;
                self.query_total = None;
                self.query_dirty = true;
            }
        }
    }

    fn reset_query_for_scope_change(&mut self) {
        self.query_pending = None;
        self.query_items.clear();
        self.query_has_more = false;
        self.query_total = None;
        self.query_mode = None;
        self.query_loaded = false;
        self.query_error = None;
        self.query_dirty = true;
        self.confirm_remove = None;
        self.confirm_move_to_global = None;
        self.mutation_error = None;
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: Result<Value, String>,
    ) -> ReceiveEffects {
        if token == 0 {
            if id != 0 || (!self.overview_loaded && self.overview_pending.is_none()) {
                return ReceiveEffects::default();
            }
            let Ok(value) = result else {
                return ReceiveEffects::default();
            };
            let Ok(push) = serde_json::from_value::<PushChangedEvent>(value) else {
                return ReceiveEffects::default();
            };
            if push.event != "changed" || push.revision <= self.revision {
                return ReceiveEffects::default();
            }
            self.revision = push.revision;
            self.overview_dirty = true;
            self.query_dirty = true;
            return ReceiveEffects {
                changed: true,
                reload_overview: true,
                reload_query: matches!(self.view, MemoryView::List),
                sync_inputs: false,
                notice: None,
            };
        }

        if let Some(pending) = self
            .overview_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if id != active_row {
                self.overview_dirty = true;
                self.query_dirty = true;
                return ReceiveEffects {
                    changed: true,
                    reload_overview: true,
                    reload_query: false,
                    sync_inputs: false,
                    notice: None,
                };
            }
            return match result {
                Ok(value) => match serde_json::from_value::<OverviewResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                            self.overview = Some(MemoryOverview {
                                enabled: resp.enabled,
                                importable: resp.importable,
                                global_count: resp.global_count,
                                projects: resp.projects,
                                layers: resp.layers,
                            });
                            if self.confirm_toggle_enabled == Some(resp.enabled) {
                                self.confirm_toggle_enabled = None;
                            }
                            self.reconcile_selected_project();
                        }
                        self.overview_loaded = true;
                        self.overview_dirty = false;
                        self.overview_error = None;
                        let reload_query = matches!(self.view, MemoryView::List)
                            && self.current_scope_ready()
                            && (!self.query_loaded || self.query_dirty || pending.manual);
                        ReceiveEffects {
                            changed: true,
                            reload_overview: false,
                            reload_query,
                            sync_inputs: false,
                            notice: pending.manual.then_some(NoticeKind::Refreshed),
                        }
                    }
                    Err(_) => {
                        self.overview_error = Some("invalid_response".to_owned());
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                },
                Err(code) => {
                    self.overview_error = Some(code);
                    ReceiveEffects {
                        changed: true,
                        ..Default::default()
                    }
                }
            };
        }

        if let Some(pending) = self
            .query_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if id != active_row {
                self.query_dirty = true;
                return ReceiveEffects {
                    changed: true,
                    reload_overview: false,
                    reload_query: true,
                    sync_inputs: false,
                    notice: None,
                };
            }
            if self.current_scope().as_ref() != Some(&pending.scope)
                || self.search_query != pending.query
            {
                return ReceiveEffects::default();
            }
            return match result {
                Ok(value) => match serde_json::from_value::<QueryResponse>(value) {
                    Ok(resp) => {
                        if resp.scope != pending.scope || resp.query != pending.query {
                            return ReceiveEffects::default();
                        }
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        if pending.append {
                            let seen: HashSet<String> =
                                self.query_items.iter().map(|e| e.id.clone()).collect();
                            for item in resp.items {
                                if !seen.contains(&item.id) {
                                    self.query_items.push(item);
                                }
                            }
                        } else {
                            self.query_items = resp.items;
                        }
                        self.query_has_more = resp.has_more;
                        self.query_total = resp.total.or(self.query_total);
                        self.query_mode = resp.mode.or(self.query_mode);
                        self.query_loaded = true;
                        self.query_dirty = false;
                        self.query_error = None;
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                    Err(_) => {
                        self.query_error = Some("invalid_response".to_owned());
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                },
                Err(code) => {
                    self.query_error = Some(code);
                    ReceiveEffects {
                        changed: true,
                        ..Default::default()
                    }
                }
            };
        }

        if let Some(pending) = self
            .detail_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if id != active_row {
                return ReceiveEffects::default();
            }
            let matching_view = matches!(
                &self.view,
                MemoryView::Detail { scope, entry_id, .. }
                if scope == &pending.scope && entry_id == &pending.entry_id
            );
            if !matching_view {
                return ReceiveEffects::default();
            }
            return match result {
                Ok(value) => match serde_json::from_value::<GetResponse>(value) {
                    Ok(resp) => {
                        if resp.scope != pending.scope {
                            return ReceiveEffects::default();
                        }
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        self.view = MemoryView::Detail {
                            scope: pending.scope,
                            entry_id: pending.entry_id,
                            entry: resp.entry,
                            loading: false,
                            error: None,
                        };
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                    Err(_) => {
                        self.view = MemoryView::Detail {
                            scope: pending.scope,
                            entry_id: pending.entry_id,
                            entry: None,
                            loading: false,
                            error: Some("invalid_response".to_owned()),
                        };
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                },
                Err(code) => {
                    self.view = MemoryView::Detail {
                        scope: pending.scope,
                        entry_id: pending.entry_id,
                        entry: None,
                        loading: false,
                        error: Some(code),
                    };
                    ReceiveEffects {
                        changed: true,
                        ..Default::default()
                    }
                }
            };
        }

        let Some(pending) = self
            .mutation_pending
            .take_if(|p| p.token == token && p.id == id)
        else {
            return ReceiveEffects::default();
        };

        if id != active_row {
            self.overview_dirty = true;
            self.query_dirty = true;
            return ReceiveEffects {
                changed: true,
                reload_overview: true,
                reload_query: false,
                sync_inputs: false,
                notice: None,
            };
        }

        match (pending.kind, result) {
            (MutationKind::Save, Ok(value)) => {
                match serde_json::from_value::<SaveResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        self.mutation_error = None;
                        self.editor_validation = None;
                        self.editor_draft = MemoryDraft::default();
                        let entry_id = resp.entry.id.clone();
                        self.view = MemoryView::Detail {
                            scope: resp.scope,
                            entry_id,
                            entry: Some(resp.entry),
                            loading: false,
                            error: None,
                        };
                        self.overview_dirty = true;
                        self.query_dirty = true;
                        ReceiveEffects {
                            changed: true,
                            reload_overview: true,
                            reload_query: false,
                            sync_inputs: true,
                            notice: Some(if resp.created {
                                NoticeKind::Created
                            } else {
                                NoticeKind::Saved
                            }),
                        }
                    }
                    Err(_) => {
                        self.mutation_error = Some("invalid_response".to_owned());
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                }
            }
            (MutationKind::Remove, Ok(value)) => {
                match serde_json::from_value::<RemoveResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        self.mutation_error = None;
                        self.confirm_remove = None;
                        if self.current_scope().as_ref() == Some(&resp.scope) {
                            self.query_items.retain(|e| e.id != resp.id);
                        }
                        self.view = MemoryView::List;
                        self.overview_dirty = true;
                        self.query_dirty = true;
                        ReceiveEffects {
                            changed: true,
                            reload_overview: true,
                            reload_query: true,
                            sync_inputs: false,
                            notice: Some(NoticeKind::Removed),
                        }
                    }
                    Err(_) => {
                        self.mutation_error = Some("invalid_response".to_owned());
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                }
            }
            (MutationKind::MoveToGlobal, Ok(value)) => {
                match serde_json::from_value::<MoveToGlobalResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        self.mutation_error = None;
                        self.confirm_move_to_global = None;
                        self.active_layer = MemoryLayerTab::Global;
                        self.reset_query_for_scope_change();
                        let entry_id = resp.entry.id.clone();
                        self.view = MemoryView::Detail {
                            scope: MemoryScope::Global,
                            entry_id,
                            entry: Some(resp.entry),
                            loading: false,
                            error: None,
                        };
                        self.overview_dirty = true;
                        self.query_dirty = true;
                        ReceiveEffects {
                            changed: true,
                            reload_overview: true,
                            reload_query: false,
                            sync_inputs: false,
                            notice: Some(NoticeKind::MovedToGlobal),
                        }
                    }
                    Err(_) => {
                        self.mutation_error = Some("invalid_response".to_owned());
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                }
            }
            (MutationKind::SetEnabled, Ok(value)) => {
                match serde_json::from_value::<SetEnabledResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        self.mutation_error = None;
                        self.confirm_toggle_enabled = None;
                        if let Some(ov) = &mut self.overview {
                            ov.enabled = resp.enabled;
                        }
                        self.overview_dirty = true;
                        ReceiveEffects {
                            changed: true,
                            reload_overview: true,
                            reload_query: false,
                            sync_inputs: false,
                            notice: Some(if resp.enabled {
                                NoticeKind::Enabled
                            } else {
                                NoticeKind::Disabled
                            }),
                        }
                    }
                    Err(_) => {
                        self.mutation_error = Some("invalid_response".to_owned());
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                }
            }
            (_, Err(code)) => {
                self.mutation_error = Some(code.clone());
                let stale = matches!(code.as_str(), "conflict" | "not_found");
                if stale {
                    self.overview_dirty = true;
                    self.query_dirty = true;
                }
                ReceiveEffects {
                    changed: true,
                    reload_overview: stale,
                    reload_query: stale && matches!(self.view, MemoryView::List),
                    sync_inputs: false,
                    notice: None,
                }
            }
        }
    }
}

pub(crate) fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "operation_restricted" => t.tr(
            "This operation is restricted, read-only, or contains secret-like content.",
            "该操作受限、目标为只读，或内容包含疑似密钥信息。",
        ),
        "project_unavailable" | "invalid_path" => t.tr(
            "This project is not in the currently authorized workspace list.",
            "该项目不在当前已授权的项目列表中。",
        ),
        "conflict" => t.tr(
            "This memory changed on the host or conflicts with an existing entry. Refresh and try again.",
            "该记忆已在主机端变更或与现有条目冲突，请刷新后重试。",
        ),
        "not_found" => t.tr(
            "This memory entry no longer exists.",
            "该记忆条目已不存在。",
        ),
        "empty_text" => t.tr("Enter a title before saving.", "保存前请填写标题。"),
        "text_too_long" => t.tr(
            "One or more fields exceed the allowed character limit.",
            "部分字段超出允许的长度限制。",
        ),
        "invalid_request" => t.tr(
            "The memory request was invalid or missing confirmation.",
            "记忆请求参数无效或缺少确认。",
        ),
        _ => t.tr(
            "Couldn’t sync memory with the local host. Try again.",
            "未能与本机主机同步记忆，请重试。",
        ),
    }
}

pub(crate) fn format_memory_timestamp(ms: i64, zh: bool) -> String {
    let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000) else {
        return String::new();
    };
    let local = UtcOffset::current_local_offset()
        .map(|offset| utc.to_offset(offset))
        .unwrap_or(utc);
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    if local.date() == now.date() {
        format!("{:02}:{:02}", local.hour(), local.minute())
    } else if zh {
        format!(
            "{}月{}日 {:02}:{:02}",
            local.month() as u8,
            local.day(),
            local.hour(),
            local.minute()
        )
    } else {
        format!(
            "{:02}-{:02} {:02}:{:02}",
            local.month() as u8,
            local.day(),
            local.hour(),
            local.minute()
        )
    }
}

fn notice_label(kind: NoticeKind, t: Theme) -> &'static str {
    match kind {
        NoticeKind::Refreshed => t.tr("Memory refreshed.", "记忆已刷新。"),
        NoticeKind::Created => t.tr("Memory entry added.", "已添加记忆条目。"),
        NoticeKind::Saved => t.tr("Memory entry updated.", "已更新记忆条目。"),
        NoticeKind::Removed => t.tr("Memory entry deleted.", "已删除记忆条目。"),
        NoticeKind::MovedToGlobal => t.tr("Moved to global memory.", "已移至全局记忆。"),
        NoticeKind::Enabled => t.tr("Memory enabled.", "已开启记忆。"),
        NoticeKind::Disabled => t.tr("Memory turned off.", "已关闭记忆。"),
    }
}

impl Workbench {
    pub(crate) fn receive_memory(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        let fx = self.live_memory.apply_response(id, token, active, result);
        if fx.sync_inputs {
            self.sync_live_memory_inputs(window, cx);
        }
        if let Some(kind) = fx.notice {
            self.notice(notice_label(kind, self.theme), cx);
        }
        let memory_visible =
            self.page == Page::Settings && self.settings.section == SectionId::Memory;
        if memory_visible && self.services_ready() {
            if fx.reload_overview {
                self.request_live_memory_overview(false, cx);
            }
            if fx.reload_query {
                self.request_live_memory_query(false, cx);
            }
        }
        if fx.changed {
            cx.notify();
        }
    }

    pub(crate) fn ensure_live_memory_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.live_memory.inputs.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx));
            let title = cx.new(|cx| InputState::new(window, cx));
            let description = cx.new(|cx| InputState::new(window, cx));
            let body = cx.new(|cx| TextareaState::new(window, cx));

            let mut subs = Vec::with_capacity(4);
            subs.push(
                cx.subscribe_in(
                    &search,
                    window,
                    |this, entity, ev: &InputEvent, _, cx| match ev {
                        InputEvent::Change => {
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } if !entity.read(cx).is_composing() => {
                            let next = entity.read(cx).value().trim().to_owned();
                            this.submit_live_memory_search(next, cx);
                        }
                        _ => {}
                    },
                ),
            );
            subs.push(cx.subscribe(&title, |this, entity, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) && !this.live_memory.syncing_inputs {
                    this.live_memory.editor_draft.title = entity.read(cx).value().to_string();
                    this.live_memory.editor_validation = None;
                    this.live_memory.mutation_error = None;
                    cx.notify();
                }
            }));
            subs.push(
                cx.subscribe(&description, |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) && !this.live_memory.syncing_inputs {
                        this.live_memory.editor_draft.description =
                            entity.read(cx).value().to_string();
                        this.live_memory.editor_validation = None;
                        this.live_memory.mutation_error = None;
                        cx.notify();
                    }
                }),
            );
            subs.push(cx.subscribe(&body, |this, entity, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) && !this.live_memory.syncing_inputs {
                    this.live_memory.editor_draft.body = entity.read(cx).value().to_string();
                    this.live_memory.editor_validation = None;
                    this.live_memory.mutation_error = None;
                    cx.notify();
                }
            }));

            self.live_memory.inputs = Some(LiveMemoryInputs {
                search,
                title,
                description,
                body,
                last_zh: None,
                _subs: subs,
            });
            self.sync_live_memory_inputs(window, cx);
        }

        if let Some(inputs) = &mut self.live_memory.inputs
            && inputs.last_zh != Some(t.zh)
        {
            inputs.last_zh = Some(t.zh);
            let search = inputs.search.clone();
            let title = inputs.title.clone();
            let description = inputs.description.clone();
            let body = inputs.body.clone();
            search.update(cx, |s, cx| {
                s.set_placeholder(t.tr("Search memory…", "搜索记忆…"), window, cx);
            });
            title.update(cx, |s, cx| {
                s.set_placeholder(t.tr("Entry title", "记忆标题"), window, cx);
            });
            description.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "One-line summary shown in the session index",
                        "单行摘要，供会话索引展示",
                    ),
                    window,
                    cx,
                );
            });
            body.update(cx, |s, cx| {
                s.set_placeholder(
                    t.tr(
                        "Details in Markdown (no secrets or credentials)…",
                        "详细内容（支持 Markdown，请勿写入密钥或凭据）…",
                    ),
                    window,
                    cx,
                );
            });
        }
    }

    pub(crate) fn sync_live_memory_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = &self.live_memory.inputs else {
            return;
        };
        let title = inputs.title.clone();
        let description = inputs.description.clone();
        let body = inputs.body.clone();
        let draft = self.live_memory.editor_draft.clone();
        self.live_memory.syncing_inputs = true;
        title.update(cx, |s, cx| s.set_value(draft.title, window, cx));
        description.update(cx, |s, cx| s.set_value(draft.description, window, cx));
        body.update(cx, |s, cx| s.set_value(draft.body, window, cx));
        self.live_memory.syncing_inputs = false;
    }

    pub(crate) fn ensure_live_memory_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let active = self.active;
        if self.live_memory.bound_row != Some(active) {
            self.live_memory.bound_row = Some(active);
            self.live_memory.overview_pending = None;
            self.live_memory.query_pending = None;
            self.live_memory.detail_pending = None;
            self.live_memory.overview_dirty = true;
            self.live_memory.query_dirty = true;
        }

        let need_overview = self.live_memory.overview_pending.is_none()
            && ((!self.live_memory.overview_loaded && self.live_memory.overview_error.is_none())
                || self.live_memory.overview_dirty);
        if need_overview {
            self.request_live_memory_overview(false, cx);
        }

        let need_query = self.live_memory.overview_loaded
            && matches!(self.live_memory.view, MemoryView::List)
            && self.live_memory.current_scope_ready()
            && self.live_memory.query_pending.is_none()
            && ((!self.live_memory.query_loaded && self.live_memory.query_error.is_none())
                || self.live_memory.query_dirty);
        if need_query {
            self.request_live_memory_query(false, cx);
        }
    }

    pub(crate) fn refresh_live_memory(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        self.live_memory.overview_error = None;
        self.live_memory.query_error = None;
        self.live_memory.mutation_error = None;
        self.request_live_memory_overview(true, cx);
        if self.live_memory.current_scope_ready()
            && matches!(self.live_memory.view, MemoryView::List)
        {
            self.request_live_memory_query(false, cx);
        }
    }

    pub(crate) fn request_live_memory_overview(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service("memory", id, json!({ "action": "overview" }), cx) {
            self.live_memory.overview_pending = Some(PendingOverview { id, token, manual });
            self.live_memory.overview_dirty = false;
            cx.notify();
        }
    }

    pub(crate) fn request_live_memory_query(&mut self, append: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !self.live_memory.current_scope_ready()
        {
            return;
        }
        let Some(scope) = self.live_memory.current_scope() else {
            return;
        };
        let offset = if append {
            self.live_memory.query_items.len()
        } else {
            0
        };
        let query = self.live_memory.search_query.clone();
        let id = self.active;
        let payload = if query.is_empty() {
            json!({
                "action": "query",
                "scope": scope,
                "offset": offset,
                "limit": MEMORY_PAGE_SIZE,
            })
        } else {
            json!({
                "action": "query",
                "scope": scope,
                "query": query,
                "offset": offset,
                "limit": MEMORY_PAGE_SIZE,
            })
        };
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.query_pending = Some(PendingQuery {
                id,
                token,
                scope,
                query,
                append,
            });
            self.live_memory.query_dirty = false;
            if !append {
                self.live_memory.query_error = None;
            }
            cx.notify();
        }
    }

    pub(crate) fn switch_live_memory_layer(
        &mut self,
        layer: MemoryLayerTab,
        cx: &mut Context<Self>,
    ) {
        if self.live_memory.active_layer == layer {
            return;
        }
        self.live_memory.active_layer = layer;
        self.live_memory.view = MemoryView::List;
        self.live_memory.reset_query_for_scope_change();
        if self.live_memory.current_scope_ready() {
            self.request_live_memory_query(false, cx);
        }
        cx.notify();
    }

    pub(crate) fn select_live_memory_project(
        &mut self,
        project_path: String,
        cx: &mut Context<Self>,
    ) {
        let authorized = self
            .live_memory
            .overview
            .as_ref()
            .is_some_and(|ov| ov.projects.iter().any(|p| p.path == project_path));
        if !authorized {
            return;
        }
        if self.live_memory.selected_project.as_deref() == Some(project_path.as_str()) {
            return;
        }
        self.live_memory.selected_project = Some(project_path);
        self.live_memory.active_layer = MemoryLayerTab::Project;
        self.live_memory.view = MemoryView::List;
        self.live_memory.reset_query_for_scope_change();
        if self.live_memory.current_scope_ready() {
            self.request_live_memory_query(false, cx);
        }
        cx.notify();
    }

    pub(crate) fn submit_live_memory_search(&mut self, next: String, cx: &mut Context<Self>) {
        let trimmed = next.trim().to_owned();
        if self.live_memory.search_query == trimmed && self.live_memory.query_loaded {
            return;
        }
        self.live_memory.search_query = trimmed;
        self.live_memory.reset_query_for_scope_change();
        if self.live_memory.current_scope_ready() {
            self.request_live_memory_query(false, cx);
        }
        cx.notify();
    }

    pub(crate) fn clear_live_memory_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(inputs) = &self.live_memory.inputs {
            let search = inputs.search.clone();
            search.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        self.submit_live_memory_search(String::new(), cx);
    }

    pub(crate) fn open_live_memory_detail(
        &mut self,
        scope: MemoryScope,
        entry: MemoryEntry,
        cx: &mut Context<Self>,
    ) {
        let entry_id = entry.id.clone();
        self.live_memory.confirm_remove = None;
        self.live_memory.confirm_move_to_global = None;
        self.live_memory.mutation_error = None;
        self.live_memory.view = MemoryView::Detail {
            scope: scope.clone(),
            entry_id: entry_id.clone(),
            entry: Some(entry),
            loading: true,
            error: None,
        };
        self.request_live_memory_get(scope, entry_id, cx);
        cx.notify();
    }

    pub(crate) fn request_live_memory_get(
        &mut self,
        scope: MemoryScope,
        entry_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "get",
            "scope": scope,
            "id": entry_id,
        });
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.detail_pending = Some(PendingDetail {
                id,
                token,
                scope,
                entry_id,
            });
            cx.notify();
        }
    }

    pub(crate) fn open_live_memory_create(
        &mut self,
        scope: MemoryScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_memory.confirm_remove = None;
        self.live_memory.confirm_move_to_global = None;
        self.live_memory.mutation_error = None;
        self.live_memory.editor_validation = None;
        self.live_memory.editor_draft = MemoryDraft::default();
        self.live_memory.view = MemoryView::Editor {
            scope,
            entry_id: None,
            expected_updated_at: None,
        };
        self.sync_live_memory_inputs(window, cx);
        cx.notify();
    }

    pub(crate) fn open_live_memory_edit(
        &mut self,
        scope: MemoryScope,
        entry: MemoryEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.read_only {
            return;
        }
        self.live_memory.confirm_remove = None;
        self.live_memory.confirm_move_to_global = None;
        self.live_memory.mutation_error = None;
        self.live_memory.editor_validation = None;
        self.live_memory.editor_draft = MemoryDraft {
            title: entry.title,
            description: entry.description,
            body: entry.body,
        };
        self.live_memory.view = MemoryView::Editor {
            scope,
            entry_id: Some(entry.id),
            expected_updated_at: Some(entry.updated_at),
        };
        self.sync_live_memory_inputs(window, cx);
        cx.notify();
    }

    pub(crate) fn back_to_live_memory_list(&mut self, cx: &mut Context<Self>) {
        self.live_memory.view = MemoryView::List;
        self.live_memory.detail_pending = None;
        self.live_memory.confirm_remove = None;
        self.live_memory.confirm_move_to_global = None;
        self.live_memory.mutation_error = None;
        self.live_memory.editor_validation = None;
        if self.live_memory.current_scope_ready()
            && (!self.live_memory.query_loaded || self.live_memory.query_dirty)
        {
            self.request_live_memory_query(false, cx);
        }
        cx.notify();
    }

    pub(crate) fn save_live_memory_editor(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_memory.mutation_busy() {
            return;
        }
        let MemoryView::Editor {
            scope,
            entry_id,
            expected_updated_at,
        } = self.live_memory.view.clone()
        else {
            return;
        };
        let clean = match validate_draft(&self.live_memory.editor_draft) {
            Ok(draft) => draft,
            Err(err) => {
                self.live_memory.editor_validation = Some(err);
                cx.notify();
                return;
            }
        };
        self.live_memory.editor_validation = None;
        self.live_memory.mutation_error = None;
        let id = self.active;
        let payload = match (entry_id, expected_updated_at) {
            (Some(eid), Some(ts)) => json!({
                "action": "save",
                "scope": scope,
                "id": eid,
                "title": clean.title,
                "description": clean.description,
                "body": clean.body,
                "expectedUpdatedAt": ts,
            }),
            (Some(eid), None) => json!({
                "action": "save",
                "scope": scope,
                "id": eid,
                "title": clean.title,
                "description": clean.description,
                "body": clean.body,
            }),
            (None, _) => json!({
                "action": "save",
                "scope": scope,
                "title": clean.title,
                "description": clean.description,
                "body": clean.body,
            }),
        };
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.mutation_pending = Some(PendingMutation {
                id,
                token,
                kind: MutationKind::Save,
            });
            cx.notify();
        }
    }

    pub(crate) fn confirm_remove_live_memory(
        &mut self,
        scope: MemoryScope,
        entry_id: String,
        expected_updated_at: i64,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_memory.mutation_busy() {
            return;
        }
        self.live_memory.mutation_error = None;
        let id = self.active;
        let payload = json!({
            "action": "remove",
            "scope": scope,
            "id": entry_id,
            "confirmed": true,
            "expectedUpdatedAt": expected_updated_at,
        });
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.mutation_pending = Some(PendingMutation {
                id,
                token,
                kind: MutationKind::Remove,
            });
            cx.notify();
        }
    }

    pub(crate) fn confirm_move_live_memory_to_global(
        &mut self,
        project: String,
        entry_id: String,
        expected_updated_at: i64,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_memory.mutation_busy() {
            return;
        }
        self.live_memory.mutation_error = None;
        let id = self.active;
        let payload = json!({
            "action": "moveToGlobal",
            "project": project,
            "id": entry_id,
            "confirmed": true,
            "expectedUpdatedAt": expected_updated_at,
        });
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.mutation_pending = Some(PendingMutation {
                id,
                token,
                kind: MutationKind::MoveToGlobal,
            });
            cx.notify();
        }
    }

    pub(crate) fn confirm_set_live_memory_enabled(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_memory.mutation_busy() {
            return;
        }
        self.live_memory.mutation_error = None;
        let id = self.active;
        let payload = json!({
            "action": "setEnabled",
            "enabled": enabled,
            "confirmed": true,
        });
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.mutation_pending = Some(PendingMutation {
                id,
                token,
                kind: MutationKind::SetEnabled,
            });
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_overview_json(revision: u64) -> Value {
        json!({
            "action": "overview",
            "revision": revision,
            "enabled": true,
            "importable": 1,
            "globalCount": 2,
            "projects": [
                { "path": "/repo/alpha", "name": "Alpha", "count": 0 },
                { "path": "/repo/beta", "name": "Beta", "count": 3 }
            ],
            "layers": {
                "global": {
                    "backendId": "builtin",
                    "backendName": "builtin",
                    "external": false,
                    "overridden": false,
                    "state": "ready",
                    "capabilities": {
                        "semanticSearch": false,
                        "write": true,
                        "update": true,
                        "delete": true
                    }
                },
                "project": {
                    "backendId": "builtin",
                    "backendName": "builtin",
                    "external": false,
                    "overridden": false,
                    "state": "ready",
                    "capabilities": {
                        "semanticSearch": false,
                        "write": true,
                        "update": true,
                        "delete": true
                    }
                }
            }
        })
    }

    fn sample_entry_json(id: &str, title: &str, updated_at: i64) -> Value {
        json!({
            "id": id,
            "title": title,
            "description": "One line summary",
            "body": "Body text",
            "createdAt": 1_700_000_000_000_i64,
            "updatedAt": updated_at,
            "sourceAgentId": "codex",
            "readOnly": false
        })
    }

    #[test]
    fn rejects_mismatched_token_or_row_switch_without_corrupting_state() {
        let mut state = State {
            overview_pending: Some(PendingOverview {
                id: 1,
                token: 10,
                manual: false,
            }),
            ..State::default()
        };

        // Wrong token is ignored.
        let ignored = state.apply_response(1, 99, 1, Ok(sample_overview_json(1)));
        assert!(!ignored.changed);
        assert!(state.overview.is_none());
        assert!(state.overview_pending.is_some());

        // Row switched before response arrived: discard data and request reload.
        let switched = state.apply_response(1, 10, 2, Ok(sample_overview_json(1)));
        assert!(switched.changed);
        assert!(switched.reload_overview);
        assert!(state.overview.is_none());
        assert!(state.overview_dirty);
    }

    #[test]
    fn overview_reconciles_authorized_project_and_query_paginates_without_dupes() {
        let mut state = State {
            overview_pending: Some(PendingOverview {
                id: 0,
                token: 1,
                manual: false,
            }),
            ..State::default()
        };
        let fx = state.apply_response(0, 1, 0, Ok(sample_overview_json(2)));
        assert!(fx.changed);
        assert!(fx.reload_query);
        // Picks first non-empty authorized project ("/repo/beta").
        assert_eq!(state.selected_project.as_deref(), Some("/repo/beta"));

        // Page 1
        state.query_pending = Some(PendingQuery {
            id: 0,
            token: 2,
            scope: MemoryScope::Global,
            query: String::new(),
            append: false,
        });
        let p1 = state.apply_response(
            0,
            2,
            0,
            Ok(json!({
                "action": "query",
                "revision": 3,
                "scope": { "layer": "global" },
                "query": "",
                "items": [sample_entry_json("a", "First", 100)],
                "hasMore": true,
                "total": 2,
                "mode": "keyword"
            })),
        );
        assert!(p1.changed);
        assert_eq!(state.query_items.len(), 1);
        assert!(state.query_has_more);

        // Page 2 appends and deduplicates.
        state.query_pending = Some(PendingQuery {
            id: 0,
            token: 3,
            scope: MemoryScope::Global,
            query: String::new(),
            append: true,
        });
        let p2 = state.apply_response(
            0,
            3,
            0,
            Ok(json!({
                "action": "query",
                "revision": 4,
                "scope": { "layer": "global" },
                "query": "",
                "items": [
                    sample_entry_json("a", "First", 100),
                    sample_entry_json("b", "Second", 90)
                ],
                "hasMore": false,
                "total": 2,
                "mode": "keyword"
            })),
        );
        assert!(p2.changed);
        assert_eq!(state.query_items.len(), 2);
        assert!(!state.query_has_more);
    }

    #[test]
    fn push_changed_invalidates_only_when_revision_advances() {
        let mut state = State {
            overview_loaded: true,
            revision: 5,
            ..State::default()
        };

        let stale = state.apply_response(0, 0, 0, Ok(json!({ "event": "changed", "revision": 5 })));
        assert!(!stale.changed);

        let fresh = state.apply_response(0, 0, 0, Ok(json!({ "event": "changed", "revision": 6 })));
        assert!(fresh.changed);
        assert!(fresh.reload_overview);
        assert!(fresh.reload_query);
        assert!(state.overview_dirty);
        assert!(state.query_dirty);
    }

    #[test]
    fn draft_validation_enforces_bounds_and_single_line_title() {
        let empty = validate_draft(&MemoryDraft {
            title: "   \n ".into(),
            description: String::new(),
            body: String::new(),
        });
        assert_eq!(empty, Err(ValidationError::TitleEmpty));

        let long_title = validate_draft(&MemoryDraft {
            title: "x".repeat(MEMORY_TITLE_CHARS + 1),
            description: String::new(),
            body: String::new(),
        });
        assert_eq!(long_title, Err(ValidationError::TitleTooLong));

        let ok = validate_draft(&MemoryDraft {
            title: "  Use   pnpm \n here ".into(),
            description: "line1\nline2".into(),
            body: "a\r\nb".into(),
        })
        .unwrap();
        assert_eq!(ok.title, "Use pnpm here");
        assert_eq!(ok.description, "line1 line2");
        assert_eq!(ok.body, "a\nb");
    }
}
