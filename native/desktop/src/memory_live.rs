//! Live Settings > Memory state, host service responses, and pure validation helpers
//! for GPUI `--live` mode (`memory.*`).
mod catalog;
mod preview;

use catalog::Catalog;
pub(crate) use catalog::{MemoryBackend, ProjectItem, Routing};

use std::collections::{BTreeMap, HashMap, HashSet};

use gpui::{AppContext as _, Context, Entity, Focusable, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset};

use crate::{Workbench, actions::Overlay, settings::SectionId, ui::Theme};

pub(crate) const MEMORY_TITLE_CHARS: usize = 80;
pub(crate) const MEMORY_DESCRIPTION_CHARS: usize = 200;
pub(crate) const MEMORY_BODY_CHARS: usize = 8_000;
pub(crate) const MEMORY_PAGE_SIZE: usize = 20;

#[derive(Clone, Debug, Hash, PartialEq, Eq, Deserialize, Serialize)]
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
    #[serde(default)]
    pub(crate) backend_id: String,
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
    #[serde(default)]
    pub(crate) bot: Option<MemoryLayerStatus>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryBackendCounts {
    #[serde(default)]
    pub(crate) global: Option<usize>,
    #[serde(default)]
    pub(crate) project: Option<usize>,
    #[serde(default)]
    pub(crate) bot: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryBackendQuota {
    #[serde(default)]
    pub(crate) used: Option<usize>,
    #[serde(default)]
    pub(crate) limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryBackendStatus {
    pub(crate) backend_id: String,
    pub(crate) state: MemoryLayerState,
    pub(crate) healthy: bool,
    #[serde(default)]
    pub(crate) summary: Option<String>,
    #[serde(default)]
    pub(crate) counts: Option<MemoryBackendCounts>,
    #[serde(default)]
    pub(crate) quota: Option<MemoryBackendQuota>,
    #[serde(default)]
    pub(crate) has_error: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ForgottenNotice {
    pub(crate) plugin: String,
    pub(crate) title: String,
    pub(crate) undos: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryOverview {
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) bot_enabled: Option<bool>,
    #[serde(default)]
    pub(crate) routing: Routing,
    #[serde(default)]
    pub(crate) global_entries: Option<Vec<MemoryEntry>>,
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
    pub(crate) source_kind: Option<String>,
    #[serde(default)]
    pub(crate) source_session_id: Option<String>,
    #[serde(default)]
    pub(crate) read_only: bool,
    #[serde(default)]
    pub(crate) external_url: Option<String>,
}

impl MemoryEntry {
    pub(crate) fn is_plugin_source(&self) -> bool {
        self.source_kind.as_deref() == Some("plugin")
    }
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
        entry: Option<std::sync::Arc<MemoryEntry>>,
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
    #[serde(flatten)]
    overview: MemoryOverview,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum UndoStatus {
    Undone,
    Changed,
    Gone,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UndoResultItem {
    undo: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UndoResponse {
    revision: u64,
    status: UndoStatus,
    #[serde(default)]
    undo: Option<String>,
    #[serde(default)]
    results: Vec<UndoResultItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackendStatusResponse {
    revision: u64,
    #[serde(flatten)]
    status: MemoryBackendStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushChangedEvent {
    event: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushForgottenEvent {
    event: String,
    revision: u64,
    plugin: String,
    #[serde(default)]
    title: String,
    undo: String,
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
    Forgotten,
    Undone,
    UndoChanged,
    UndoGone,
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
    last_locale: Option<(bool, bool)>,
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

    pub(crate) catalog: Catalog,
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
    editing_original: Option<MemoryEntry>,
    pub(crate) editor_validation: Option<ValidationError>,

    mutation_pending: Option<PendingMutation>,
    pub(crate) mutation_error: Option<String>,

    pub(crate) confirm_remove: Option<(MemoryScope, String, String)>,

    pub(crate) forgotten: Vec<ForgottenNotice>,
    pub(crate) backend_statuses: BTreeMap<String, MemoryBackendStatus>,
    pub(crate) backend_status_error: Option<String>,
    backend_status_pending: HashMap<(usize, u32), String>,
    undo_pending: Option<(usize, u32, Option<String>)>,

    pub(crate) inputs: Option<LiveMemoryInputs>,
    syncing_inputs: bool,
}

impl State {
    pub(crate) fn dialog_open(&self) -> bool {
        self.catalog.import_open || self.confirm_remove.is_some()
    }

    pub(crate) fn editor_ready(&self) -> bool {
        !self.mutation_busy()
            && !self.editor_draft.title.trim().is_empty()
            && self.editing_original.as_ref().is_none_or(|entry| {
                entry.title != self.editor_draft.title
                    || entry.description != self.editor_draft.description
                    || entry.body != self.editor_draft.body
            })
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

    /// Settings search sees loaded summaries only. Typing into another
    /// section must not query a provider or scan project memory directories.
    pub(crate) fn search_entries(
        &self,
        active: usize,
        live: bool,
    ) -> impl Iterator<Item = (Option<&str>, &MemoryEntry)> {
        let overview = self.overview.as_ref().filter(|_| {
            self.overview_loaded
                && self.overview_error.is_none()
                && (!live
                    || (self.bound_row == Some(active)
                        && !self.overview_dirty
                        && self.overview_pending.is_none()))
        });
        let global = overview
            .filter(|ov| ov.layers.global.is_ready())
            .and_then(|ov| {
                ov.global_entries.as_deref().or_else(|| {
                    (self.query_loaded && !self.query_dirty && self.query_error.is_none())
                        .then_some(self.query_items.as_slice())
                })
            })
            .unwrap_or_default();
        let projects = overview.is_some_and(|ov| ov.layers.project.is_ready())
            && self.catalog.project_loaded
            && self.catalog.project_error.is_none();
        global.iter().map(|entry| (None, entry)).chain(
            self.catalog
                .projects
                .iter()
                .filter(move |_| projects)
                .map(|item| (Some(item.project.as_str()), &item.entry)),
        )
    }

    pub(crate) fn mutation_busy(&self) -> bool {
        self.mutation_pending.is_some() || self.catalog.is_mutating() || self.undo_pending.is_some()
    }

    pub(crate) fn backend_status_loading(&self, backend_id: &str) -> bool {
        self.backend_status_pending
            .values()
            .any(|id| id == backend_id)
    }

    pub(crate) fn any_backend_status_loading(&self) -> bool {
        !self.backend_status_pending.is_empty()
    }

    pub(crate) fn is_plugin_undo_busy(&self, plugin: &str) -> bool {
        match self.undo_pending.as_ref() {
            Some((_, _, Some(target))) => target == plugin,
            Some((_, _, None)) => self
                .forgotten
                .iter()
                .any(|n| n.plugin == plugin && n.undos.len() == 1),
            None => false,
        }
    }

    fn record_forgotten(&mut self, plugin: String, title: String, undo: String) {
        if let Some(existing) = self.forgotten.iter_mut().find(|n| n.plugin == plugin) {
            if !existing.undos.iter().any(|u| u == &undo) && existing.undos.len() < 32 {
                existing.undos.push(undo);
            }
            if !title.is_empty() {
                existing.title = title;
            }
            return;
        }
        if self.forgotten.len() >= 8 {
            self.forgotten.remove(0);
        }
        self.forgotten.push(ForgottenNotice {
            plugin,
            title,
            undos: vec![undo],
        });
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

    fn global_ready(&self) -> bool {
        self.overview
            .as_ref()
            .is_some_and(|ov| ov.layers.global.is_ready())
    }

    fn reconcile_selected_project(&mut self) {
        let Some(ov) = &self.overview else {
            self.selected_project = None;
            self.catalog.all_projects = false;
            return;
        };
        let nonempty = ov.projects.iter().filter(|p| p.count > 0).count();
        let keep = self
            .selected_project
            .as_ref()
            .is_some_and(|path| ov.projects.iter().any(|p| &p.path == path));
        self.catalog.all_projects = !ov.layers.project.external
            && nonempty != 0
            && (self.catalog.all_projects || (!keep && nonempty > 1));
        if !keep {
            self.selected_project = ov
                .projects
                .iter()
                .find(|p| p.count > 0)
                .or_else(|| ov.projects.first())
                .map(|p| p.path.clone());
        }
        self.catalog.invalidate_projects();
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
            if id != 0 {
                return ReceiveEffects::default();
            }
            let Ok(value) = result else {
                return ReceiveEffects::default();
            };
            match value.get("event").and_then(Value::as_str) {
                Some("forgotten") => {
                    let Ok(push) = serde_json::from_value::<PushForgottenEvent>(value) else {
                        return ReceiveEffects::default();
                    };
                    if push.event != "forgotten" || push.undo.is_empty() {
                        return ReceiveEffects::default();
                    }
                    if push.revision > self.revision {
                        self.revision = push.revision;
                    }
                    self.record_forgotten(push.plugin, push.title, push.undo);
                    self.overview_dirty = true;
                    self.query_dirty = true;
                    return ReceiveEffects {
                        changed: true,
                        reload_overview: self.overview_loaded,
                        reload_query: self.overview_loaded && matches!(self.view, MemoryView::List),
                        sync_inputs: false,
                        notice: Some(NoticeKind::Forgotten),
                    };
                }
                Some("changed") => {
                    if !self.overview_loaded && self.overview_pending.is_none() {
                        return ReceiveEffects::default();
                    }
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
                _ => return ReceiveEffects::default(),
            }
        }

        if let Some(_backend_id) = self.backend_status_pending.remove(&(id, token)) {
            if id != active_row {
                return ReceiveEffects::default();
            }
            return match result {
                Ok(value) => match serde_json::from_value::<BackendStatusResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        self.backend_status_error = None;
                        self.backend_statuses
                            .insert(resp.status.backend_id.clone(), resp.status);
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                    Err(_) => {
                        self.backend_status_error = Some("invalid_response".to_owned());
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                },
                Err(code) => {
                    self.backend_status_error = Some(code);
                    ReceiveEffects {
                        changed: true,
                        ..Default::default()
                    }
                }
            };
        }

        if let Some((_, _, plugin)) = self
            .undo_pending
            .take_if(|(row, tok, _)| *row == id && *tok == token)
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
                Ok(value) => match serde_json::from_value::<UndoResponse>(value) {
                    Ok(resp) => {
                        if resp.revision >= self.revision {
                            self.revision = resp.revision;
                        }
                        self.mutation_error = None;
                        if let Some(plugin) = plugin {
                            self.forgotten.retain(|n| n.plugin != plugin);
                        } else {
                            let mut handled: HashSet<&str> =
                                resp.results.iter().map(|item| item.undo.as_str()).collect();
                            if let Some(single) = resp.undo.as_deref() {
                                handled.insert(single);
                            }
                            if !handled.is_empty() {
                                for item in &mut self.forgotten {
                                    item.undos.retain(|u| !handled.contains(u.as_str()));
                                }
                                self.forgotten.retain(|n| !n.undos.is_empty());
                            }
                        }
                        let undone = resp.status == UndoStatus::Undone;
                        if undone {
                            self.overview_dirty = true;
                            self.query_dirty = true;
                        }
                        let notice = match resp.status {
                            UndoStatus::Undone => NoticeKind::Undone,
                            UndoStatus::Changed => NoticeKind::UndoChanged,
                            UndoStatus::Gone => NoticeKind::UndoGone,
                        };
                        ReceiveEffects {
                            changed: true,
                            reload_overview: undone,
                            reload_query: undone && matches!(self.view, MemoryView::List),
                            sync_inputs: false,
                            notice: Some(notice),
                        }
                    }
                    Err(_) => {
                        self.mutation_error = Some("invalid_response".to_owned());
                        ReceiveEffects {
                            changed: true,
                            ..Default::default()
                        }
                    }
                },
                Err(code) => {
                    self.mutation_error = Some(code);
                    ReceiveEffects {
                        changed: true,
                        ..Default::default()
                    }
                }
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
                            self.overview = Some(resp.overview);
                            self.query_dirty = true;
                            self.reconcile_selected_project();
                        }
                        self.overview_loaded = true;
                        self.overview_dirty = false;
                        self.overview_error = None;
                        let reload_query = matches!(self.view, MemoryView::List)
                            && self.global_ready()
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
            if pending.scope != MemoryScope::Global || self.search_query != pending.query {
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
                            entry: resp.entry.map(Into::into),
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
                        self.editing_original = None;
                        self.editor_draft = MemoryDraft::default();
                        let entry_id = resp.entry.id.clone();
                        self.view = MemoryView::Detail {
                            scope: resp.scope,
                            entry_id,
                            entry: Some(resp.entry.into()),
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
                        self.catalog.dialog_focus = None;
                        if resp.scope == MemoryScope::Global {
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
                        self.reset_query_for_scope_change();
                        let entry_id = resp.entry.id.clone();
                        self.view = MemoryView::Detail {
                            scope: MemoryScope::Global,
                            entry_id,
                            entry: Some(resp.entry.into()),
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
    let now = OffsetDateTime::now_utc().unix_timestamp() * 1000;
    relative_timestamp(ms, now, zh)
}

fn relative_timestamp(ms: i64, now: i64, zh: bool) -> String {
    let minutes = now.saturating_sub(ms).max(0) / 60_000;
    match minutes {
        0 => if zh { "刚刚" } else { "just now" }.to_owned(),
        1..=59 => {
            if zh {
                format!("{minutes} 分钟前")
            } else {
                format!("{minutes} min ago")
            }
        }
        60..=1439 => {
            if zh {
                format!("{} 小时前", minutes / 60)
            } else {
                format!("{} h ago", minutes / 60)
            }
        }
        1440..=2879 => if zh { "昨天" } else { "yesterday" }.to_owned(),
        2880..=10079 => {
            if zh {
                format!("{} 天前", minutes / 1440)
            } else {
                format!("{} days ago", minutes / 1440)
            }
        }
        _ => {
            let Ok(utc) = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
            else {
                return String::new();
            };
            let local = UtcOffset::local_offset_at(utc)
                .map(|offset| utc.to_offset(offset))
                .unwrap_or(utc);
            if zh {
                format!("{}月{}日", local.month() as u8, local.day())
            } else {
                format!("{} {}", &local.month().to_string()[..3], local.day())
            }
        }
    }
}

fn notice_label(kind: NoticeKind, t: Theme) -> &'static str {
    match kind {
        NoticeKind::Refreshed => t.tr("Memory refreshed.", "记忆已刷新。"),
        NoticeKind::Created => t.tr("Memory entry added.", "已添加记忆条目。"),
        NoticeKind::Saved => t.tr("Memory entry updated.", "已更新记忆条目。"),
        NoticeKind::Removed => t.setting("memory.entry.remove.done"),
        NoticeKind::MovedToGlobal => t.setting("memory.entry.move.done"),
        NoticeKind::Enabled => t.tr("Memory enabled.", "已开启记忆。"),
        NoticeKind::Disabled => t.tr("Memory turned off.", "已关闭记忆。"),
        NoticeKind::Forgotten => t.tr(
            "A plugin removed a memory entry. Open Settings › Memory to undo.",
            "有插件移除了记忆条目，可在「设置 › 记忆」中撤销。",
        ),
        NoticeKind::Undone => t.tr("Memory change undone.", "已撤销记忆变更。"),
        NoticeKind::UndoChanged => t.setting("memory.errors.changed"),
        NoticeKind::UndoGone => t.setting("memory.errors.gone"),
    }
}

impl Workbench {
    fn memory_settings_visible(&self) -> bool {
        self.overlay == Some(Overlay::Settings)
            && self.settings.section == SectionId::Memory
            && self.settings.host_scope.is_none()
    }

    pub(crate) fn receive_memory(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.active;
        if self.accept_memory_catalog_response(id, token, &result, cx) {
            return;
        }
        let fx = self.live_memory.apply_response(id, token, active, result);
        if fx.sync_inputs {
            self.sync_live_memory_inputs(window, cx);
        }
        if let Some(kind) = fx.notice {
            self.notice(notice_label(kind, self.theme), cx);
        }
        let memory_visible = self.memory_settings_visible();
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
            let title = cx.new(|cx| {
                InputState::new(window, cx)
                    .validate(|value, _| value.chars().count() <= MEMORY_TITLE_CHARS)
            });
            let description = cx.new(|cx| {
                InputState::new(window, cx)
                    .validate(|value, _| value.chars().count() <= MEMORY_DESCRIPTION_CHARS)
            });
            let body = cx.new(|cx| TextareaState::new(window, cx));

            let mut subs = Vec::with_capacity(4);
            subs.push(
                cx.subscribe_in(
                    &search,
                    window,
                    |this, entity, ev: &InputEvent, _, cx| match ev {
                        InputEvent::Change if !entity.read(cx).is_composing() => {
                            this.schedule_memory_search(
                                entity.read(cx).value().trim().to_owned(),
                                cx,
                            );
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
                last_locale: None,
                _subs: subs,
            });
            self.sync_live_memory_inputs(window, cx);
        }

        let semantic = self.live_memory.overview.as_ref().is_some_and(|ov| {
            [&ov.layers.global, &ov.layers.project]
                .iter()
                .any(|s| s.is_ready() && s.capabilities.semantic_search)
        });
        if let Some(inputs) = &mut self.live_memory.inputs
            && inputs.last_locale != Some((t.zh, semantic))
        {
            inputs.last_locale = Some((t.zh, semantic));
            inputs.search.update(cx, |s, cx| {
                s.set_placeholder(
                    t.setting(if semantic {
                        "memory.search.semanticPlaceholder"
                    } else {
                        "memory.search.placeholder"
                    }),
                    window,
                    cx,
                );
            });
            inputs.title.update(cx, |s, cx| {
                s.set_placeholder(t.setting("memory.editor.titlePlaceholder"), window, cx);
            });
            inputs.description.update(cx, |s, cx| {
                s.set_placeholder(
                    t.setting("memory.editor.descriptionPlaceholder"),
                    window,
                    cx,
                );
            });
            inputs.body.update(cx, |s, cx| {
                s.set_placeholder(t.setting("memory.editor.bodyPlaceholder"), window, cx);
            });
        }
    }

    fn focus_memory_title(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(inputs) = &self.live_memory.inputs {
            let focus = inputs.title.read(cx).focus_handle(cx);
            window.on_next_frame(move |window, cx| focus.focus(window, cx));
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
        if self.live.is_none() {
            self.ensure_memory_preview();
            return;
        }
        if !self.services_ready() {
            return;
        }
        let active = self.active;
        if self.live_memory.bound_row != Some(active) {
            self.live_memory.bound_row = Some(active);
            self.live_memory.overview_pending = None;
            self.live_memory.query_pending = None;
            self.live_memory.detail_pending = None;
            self.live_memory.catalog.invalidate_projects();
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
            && self.live_memory.global_ready()
            && self.live_memory.query_pending.is_none()
            && ((!self.live_memory.query_loaded && self.live_memory.query_error.is_none())
                || self.live_memory.query_dirty);
        if need_query {
            self.request_live_memory_query(false, cx);
        }
        self.ensure_memory_catalog(cx);
    }

    pub(crate) fn refresh_live_memory(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        self.live_memory.overview_error = None;
        self.live_memory.query_error = None;
        self.live_memory.mutation_error = None;
        self.request_live_memory_overview(true, cx);
        if self.live_memory.global_ready() && matches!(self.live_memory.view, MemoryView::List) {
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
        if !self.live_memory.global_ready() {
            return;
        }
        if self.live_memory.filter_builtin_global() {
            return;
        }
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let scope = MemoryScope::Global;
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

    pub(crate) fn submit_live_memory_search(&mut self, next: String, cx: &mut Context<Self>) {
        let trimmed = next.trim().to_owned();
        if self.live_memory.search_query == trimmed && self.live_memory.query_loaded {
            return;
        }
        self.live_memory.search_query = trimmed;
        self.live_memory.catalog.clear_projects();
        self.live_memory.reset_query_for_scope_change();
        if self.live_memory.global_ready() {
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

    /// Opens a global or project memory entry directly in Settings > Memory (e.g. from an
    /// in-session memory card link), ensuring Settings, project selection, and overview are ready.
    pub(crate) fn open_live_memory_entry_by_id(
        &mut self,
        scope: MemoryScope,
        entry_id: String,
        cx: &mut Context<Self>,
    ) {
        self.overlay = Some(Overlay::Settings);
        self.settings.section = SectionId::Memory;
        self.settings.host_scope = None;
        self.settings.open_menu = None;
        self.settings.scroll_epoch += 1;
        if let MemoryScope::Project { project } = &scope
            && !self.live_memory.catalog.all_projects
        {
            self.live_memory.selected_project = Some(project.clone());
        }
        self.live_memory.confirm_remove = None;
        self.live_memory.mutation_error = None;
        self.live_memory.view = MemoryView::Detail {
            scope: scope.clone(),
            entry_id: entry_id.clone(),
            entry: None,
            loading: true,
            error: None,
        };
        if self.live.is_none() {
            self.preview_open_memory_by_id(scope, entry_id, cx);
            return;
        }
        if self.services_ready()
            && self.live_memory.overview.is_none()
            && self.live_memory.overview_pending.is_none()
        {
            self.request_live_memory_overview(false, cx);
        }
        self.request_live_memory_get(scope, entry_id, cx);
        cx.notify();
    }

    pub(crate) fn open_live_memory_detail(
        &mut self,
        scope: MemoryScope,
        entry: MemoryEntry,
        cx: &mut Context<Self>,
    ) {
        let entry_id = entry.id.clone();
        self.settings.scroll_epoch += 1;
        self.live_memory.confirm_remove = None;
        self.live_memory.mutation_error = None;
        self.live_memory.view = MemoryView::Detail {
            scope: scope.clone(),
            entry_id: entry_id.clone(),
            entry: Some(entry.into()),
            loading: self.live.is_some(),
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
        self.live_memory.mutation_error = None;
        self.live_memory.editor_validation = None;
        self.live_memory.editor_draft = MemoryDraft::default();
        self.settings.scroll_epoch += 1;
        self.live_memory.editing_original = None;
        self.live_memory.view = MemoryView::Editor {
            scope,
            entry_id: None,
            expected_updated_at: None,
        };
        self.sync_live_memory_inputs(window, cx);
        self.focus_memory_title(window, cx);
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
        self.live_memory.mutation_error = None;
        self.live_memory.editor_validation = None;
        self.live_memory.editing_original = Some(entry.clone());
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
        self.focus_memory_title(window, cx);
        cx.notify();
    }

    pub(crate) fn cancel_memory_editor(&mut self, cx: &mut Context<Self>) {
        if self.live_memory.mutation_busy() {
            return;
        }
        if let Some(entry) = self.live_memory.editing_original.take()
            && let MemoryView::Editor { scope, .. } = self.live_memory.view.clone()
        {
            self.live_memory.editor_draft = Default::default();
            self.live_memory.editor_validation = None;
            self.live_memory.mutation_error = None;
            self.open_live_memory_detail(scope, entry, cx);
        } else {
            self.back_to_live_memory_list(cx);
        }
    }

    pub(crate) fn back_to_live_memory_list(&mut self, cx: &mut Context<Self>) {
        if self.live_memory.mutation_busy() {
            return;
        }
        self.settings.scroll_epoch += 1;
        self.live_memory.editing_original = None;
        self.live_memory.editor_draft = Default::default();
        self.live_memory.view = MemoryView::List;
        self.live_memory.detail_pending = None;
        self.live_memory.confirm_remove = None;
        self.live_memory.mutation_error = None;
        self.live_memory.editor_validation = None;
        if self.live_memory.global_ready()
            && (!self.live_memory.query_loaded || self.live_memory.query_dirty)
        {
            self.request_live_memory_query(false, cx);
        }
        cx.notify();
    }

    pub(crate) fn save_live_memory_editor(&mut self, cx: &mut Context<Self>) {
        if (self.live.is_some() && !self.services_ready()) || !self.live_memory.editor_ready() {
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
        if self.live.is_none() {
            self.preview_save_memory(scope, entry_id, clean, cx);
            return;
        }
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
        cx: &mut Context<Self>,
    ) {
        if (self.live.is_some() && !self.services_ready()) || self.live_memory.mutation_busy() {
            return;
        }
        self.live_memory.mutation_error = None;
        let id = self.active;
        if self.live.is_none() {
            self.preview_remove_memory(scope, entry_id, cx);
            return;
        }
        let payload = json!({
            "action": "remove",
            "scope": scope,
            "id": entry_id,
            "confirmed": true,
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
        cx: &mut Context<Self>,
    ) {
        if (self.live.is_some() && !self.services_ready()) || self.live_memory.mutation_busy() {
            return;
        }
        self.live_memory.mutation_error = None;
        let id = self.active;
        if self.live.is_none() {
            self.preview_move_memory(project, entry_id, cx);
            return;
        }
        let payload = json!({
            "action": "moveToGlobal",
            "project": project,
            "id": entry_id,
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
        if (self.live.is_some() && !self.services_ready()) || self.live_memory.mutation_busy() {
            return;
        }
        self.live_memory.mutation_error = None;
        let id = self.active;
        if self.live.is_none() {
            self.preview_memory_switch(false, enabled, cx);
            return;
        }
        let payload = json!({
            "action": "setEnabled",
            "enabled": enabled,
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

    pub(crate) fn request_memory_backend_status(
        &mut self,
        backend_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            self.preview_backend_status(backend_id, cx);
            return;
        }
        if !self.services_ready() || self.live_memory.backend_status_loading(&backend_id) {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "backendStatus",
            "backendId": backend_id,
        });
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.backend_status_error = None;
            self.live_memory
                .backend_status_pending
                .insert((id, token), backend_id);
            cx.notify();
        }
    }

    pub(crate) fn probe_active_memory_backends(&mut self, cx: &mut Context<Self>) {
        let Some(ov) = self.live_memory.overview.clone() else {
            return;
        };
        let mut ids: Vec<String> = Vec::new();
        let mut push_unique = |id: &str| {
            if !id.is_empty() && !ids.iter().any(|existing| existing == id) {
                ids.push(id.to_owned());
            }
        };
        push_unique(&ov.routing.providers.default_backend);
        push_unique(&ov.layers.global.backend_id);
        push_unique(&ov.layers.project.backend_id);
        if let Some(bot) = &ov.layers.bot {
            push_unique(&bot.backend_id);
        }
        for backend_id in ov.routing.providers.layer_overrides.values() {
            push_unique(backend_id);
        }
        if ids.is_empty() {
            ids.push("builtin".to_owned());
        }
        for backend_id in ids {
            self.request_memory_backend_status(backend_id, cx);
        }
    }

    /// Undoes a single plugin-forgotten memory token via `memory.undo`.
    pub(crate) fn undo_live_memory(&mut self, undo: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_memory.mutation_busy() {
            return;
        }
        self.live_memory.mutation_error = None;
        let id = self.active;
        let payload = json!({
            "action": "undo",
            "undo": undo,
        });
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.undo_pending = Some((id, token, None));
            cx.notify();
        }
    }

    pub(crate) fn undo_forgotten_memory_plugin(&mut self, plugin: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_memory.mutation_busy() {
            return;
        }
        let Some(undos) = self
            .live_memory
            .forgotten
            .iter()
            .find(|notice| notice.plugin == plugin)
            .map(|notice| notice.undos.clone())
        else {
            return;
        };
        if undos.is_empty() {
            return;
        }
        self.live_memory.mutation_error = None;
        let id = self.active;
        let payload = if undos.len() == 1 {
            json!({ "action": "undo", "undo": undos[0] })
        } else {
            json!({ "action": "undo", "undos": undos })
        };
        if let Some(token) = self.send_service("memory", id, payload, cx) {
            self.live_memory.undo_pending = Some((id, token, Some(plugin)));
            cx.notify();
        }
    }

    pub(crate) fn dismiss_forgotten_memory_plugin(&mut self, plugin: &str, cx: &mut Context<Self>) {
        let before = self.live_memory.forgotten.len();
        self.live_memory.forgotten.retain(|n| n.plugin != plugin);
        if self.live_memory.forgotten.len() != before {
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
    fn settings_search_is_bound_to_the_loaded_row_and_preserves_memory_scope() {
        let mut state = State {
            bound_row: Some(1),
            overview_pending: Some(PendingOverview {
                id: 1,
                token: 4,
                manual: false,
            }),
            ..Default::default()
        };
        let mut overview = sample_overview_json(1);
        let entry = sample_entry_json("same", "Project conventions", 44);
        overview["globalEntries"] = json!([entry.clone()]);
        assert!(state.apply_response(1, 4, 1, Ok(overview)).changed);
        state.catalog.project_loaded = true;
        state.catalog.projects.push(ProjectItem {
            project: "/repo/beta".into(),
            entry: serde_json::from_value(entry).unwrap(),
        });
        let scopes = state
            .search_entries(1, true)
            .map(|(scope, item)| (scope, item.id.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(scopes, [(None, "same"), (Some("/repo/beta"), "same")]);
        assert_eq!(state.search_entries(2, true).count(), 0);
        state.catalog.project_error = Some("no_access".into());
        assert_eq!(state.search_entries(1, true).count(), 1);
        state.overview_dirty = true;
        assert_eq!(state.search_entries(1, true).count(), 0);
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
    fn both_memory_lists_share_a_filter_without_losing_project_ids() {
        let mut response = sample_overview_json(1);
        response["globalEntries"] = json!([
            sample_entry_json("a", "Always use pnpm", 1),
            sample_entry_json("b", "Use Python", 2)
        ]);
        response["projects"][0]["count"] = json!(2);
        response["botEnabled"] = json!(false);
        let mut state = State {
            overview_pending: Some(PendingOverview {
                id: 0,
                token: 1,
                manual: false,
            }),
            ..Default::default()
        };
        state.apply_response(0, 1, 0, Ok(response));
        assert_eq!(state.overview.as_ref().unwrap().bot_enabled, Some(false));
        assert!(state.catalog.all_projects);
        assert_eq!(state.selected_project_path(), None);
        state.search_query = "PyThOn".into();
        assert!(state.filter_builtin_global());
        assert_eq!(state.query_items.len(), 1);
        assert_eq!(state.query_items[0].id, "b");
        assert_eq!(state.query_total, Some(2));
        state.overview.as_mut().unwrap().layers.project.external = true;
        state.reconcile_selected_project();
        assert!(!state.catalog.all_projects);
        assert!(state.selected_project_path().is_some());
    }

    #[test]
    fn editor_requires_a_new_or_changed_title_and_never_submits_an_unchanged_entry() {
        let mut state = State::default();
        assert!(!state.editor_ready());
        let entry: MemoryEntry =
            serde_json::from_value(sample_entry_json("one", "Title", 1)).unwrap();
        state.editor_draft = MemoryDraft {
            title: entry.title.clone(),
            description: entry.description.clone(),
            body: entry.body.clone(),
        };
        assert!(state.editor_ready());
        state.editing_original = Some(entry);
        assert!(!state.editor_ready());
        state.editor_draft.description.push_str(" changed");
        assert!(state.editor_ready());
        state.editor_draft.title = "  ".into();
        assert!(!state.editor_ready());
    }

    #[test]
    fn medium_dates_match_the_memory_timeline_at_the_day_boundaries() {
        let day = 86_400_000;
        assert_eq!(relative_timestamp(0, 59_999, false), "just now");
        assert_eq!(relative_timestamp(0, 60_000, true), "1 分钟前");
        assert_eq!(relative_timestamp(0, day - 1, false), "23 h ago");
        assert_eq!(relative_timestamp(0, day, true), "昨天");
        assert_eq!(relative_timestamp(0, day * 2, false), "2 days ago");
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

    #[test]
    fn forgotten_push_groups_by_plugin_and_undo_clears_notice() {
        let mut state = State {
            overview_loaded: true,
            revision: 3,
            ..State::default()
        };

        let first = state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "forgotten",
                "revision": 4,
                "plugin": "Notes",
                "title": "First fact",
                "undo": "abc123456-deadbeef"
            })),
        );
        assert!(first.changed);
        assert!(first.reload_overview);
        assert_eq!(state.forgotten.len(), 1);
        assert_eq!(state.forgotten[0].undos, vec!["abc123456-deadbeef"]);

        let second = state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "forgotten",
                "revision": 5,
                "plugin": "Notes",
                "title": "Second fact",
                "undo": "abc123456-11111111"
            })),
        );
        assert!(second.changed);
        assert_eq!(state.forgotten.len(), 1);
        assert_eq!(state.forgotten[0].undos.len(), 2);
        assert_eq!(state.forgotten[0].title, "Second fact");

        state.undo_pending = Some((0, 77, Some("Notes".into())));
        let undone = state.apply_response(
            0,
            77,
            0,
            Ok(json!({
                "action": "undo",
                "revision": 6,
                "status": "undone",
                "results": [
                    { "undo": "abc123456-deadbeef", "status": "undone" },
                    { "undo": "abc123456-11111111", "status": "undone" }
                ]
            })),
        );
        assert!(undone.changed);
        assert!(undone.reload_overview);
        assert_eq!(undone.notice, Some(NoticeKind::Undone));
        assert!(state.forgotten.is_empty());

        // Single-token undo (`undo_live_memory`) also prunes its forgotten notice cleanly.
        let pushed = state.apply_response(
            0,
            0,
            0,
            Ok(json!({
                "event": "forgotten",
                "revision": 7,
                "plugin": "SoloPlugin",
                "title": "Solo fact",
                "undo": "xyz987654-cafe1234"
            })),
        );
        assert_eq!(pushed.notice, Some(NoticeKind::Forgotten));
        assert_eq!(state.forgotten.len(), 1);
        state.undo_pending = Some((0, 78, None));
        assert!(state.is_plugin_undo_busy("SoloPlugin"));
        let single_done = state.apply_response(
            0,
            78,
            0,
            Ok(json!({
                "action": "undo",
                "revision": 8,
                "status": "undone",
                "undo": "xyz987654-cafe1234",
                "results": [{ "undo": "xyz987654-cafe1234", "status": "undone" }]
            })),
        );
        assert_eq!(single_done.notice, Some(NoticeKind::Undone));
        assert!(state.forgotten.is_empty());
    }

    #[test]
    fn backend_status_response_stores_counts_and_quota() {
        let mut state = State::default();
        state
            .backend_status_pending
            .insert((0, 88), "plugin:p0123456789ab:ext".into());
        let fx = state.apply_response(
            0,
            88,
            0,
            Ok(json!({
                "action": "backendStatus",
                "revision": 9,
                "backendId": "plugin:p0123456789ab:ext",
                "state": "ready",
                "healthy": true,
                "summary": "Connected",
                "counts": { "global": 4, "project": 7, "bot": 1 },
                "quota": { "used": 12, "limit": 500 },
                "hasError": false
            })),
        );
        assert!(fx.changed);
        let status = state
            .backend_statuses
            .get("plugin:p0123456789ab:ext")
            .expect("stored backend status");
        assert!(status.healthy);
        assert_eq!(status.summary.as_deref(), Some("Connected"));
        assert_eq!(status.counts.as_ref().and_then(|c| c.project), Some(7));
        assert_eq!(status.quota.as_ref().and_then(|q| q.used), Some(12));
    }
}
