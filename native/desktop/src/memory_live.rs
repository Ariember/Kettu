//! Live Settings > Memory state, host service responses, and pure validation helpers
//! for GPUI `--live` mode (`memory.*`).
mod catalog;
mod preview;

use catalog::Catalog;
pub(crate) use catalog::ProjectItem;

use std::collections::HashSet;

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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryOverview {
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) bot_enabled: Option<bool>,
    #[serde(default)]
    pub(crate) global_entries: Option<Vec<MemoryEntry>>,
    #[serde(default)]
    pub(crate) importable: usize,
    #[serde(default)]
    pub(crate) global_count: usize,
    #[serde(default)]
    pub(crate) projects: Vec<MemoryProject>,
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
    pub(crate) source_session_id: Option<String>,
    #[serde(default)]
    pub(crate) read_only: bool,
    #[serde(default)]
    pub(crate) external_url: Option<String>,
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
struct UndoResponse {
    revision: u64,
    status: UndoStatus,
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
    last_locale: Option<bool>,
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

    undo_pending: Option<(usize, u32)>,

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
    /// section must not scan project memory directories.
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
            .and_then(|ov| {
                ov.global_entries.as_deref().or_else(|| {
                    (self.query_loaded && !self.query_dirty && self.query_error.is_none())
                        .then_some(self.query_items.as_slice())
                })
            })
            .unwrap_or_default();
        let projects = overview.is_some()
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
        self.overview.is_some()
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
        self.catalog.all_projects =
            nonempty != 0 && (self.catalog.all_projects || (!keep && nonempty > 1));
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

        if self
            .undo_pending
            .take_if(|(row, tok)| *row == id && *tok == token)
            .is_some()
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

        if let Some(inputs) = &mut self.live_memory.inputs
            && inputs.last_locale != Some(t.zh)
        {
            inputs.last_locale = Some(t.zh);
            inputs.search.update(cx, |s, cx| {
                s.set_placeholder(t.setting("memory.search.placeholder"), window, cx);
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

    /// Undoes a built-in memory write token via `memory.undo`.
    #[allow(dead_code)]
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
            self.live_memory.undo_pending = Some((id, token));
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
            ]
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
        state.catalog.all_projects = false;
        assert_eq!(
            state.selected_project_path().as_deref(),
            Some("/repo/alpha")
        );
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
    fn undo_response_reloads_on_undone_and_reports_changed_or_gone() {
        let mut state = State {
            overview_loaded: true,
            revision: 3,
            ..State::default()
        };

        state.undo_pending = Some((0, 77));
        let undone = state.apply_response(
            0,
            77,
            0,
            Ok(json!({
                "action": "undo",
                "revision": 4,
                "status": "undone",
                "undo": "abc123456-deadbeef",
                "results": [{ "undo": "abc123456-deadbeef", "status": "undone" }]
            })),
        );
        assert!(undone.changed);
        assert!(undone.reload_overview);
        assert!(undone.reload_query);
        assert_eq!(undone.notice, Some(NoticeKind::Undone));
        assert!(state.overview_dirty);
        assert!(state.query_dirty);
        assert!(state.mutation_error.is_none());

        state.overview_dirty = false;
        state.query_dirty = false;
        state.undo_pending = Some((0, 78));
        let changed = state.apply_response(
            0,
            78,
            0,
            Ok(json!({
                "action": "undo",
                "revision": 5,
                "status": "changed",
                "undo": "abc123456-11111111",
                "results": [{ "undo": "abc123456-11111111", "status": "changed" }]
            })),
        );
        assert!(changed.changed);
        assert!(!changed.reload_overview);
        assert!(!changed.reload_query);
        assert_eq!(changed.notice, Some(NoticeKind::UndoChanged));

        state.undo_pending = Some((0, 79));
        let gone = state.apply_response(
            0,
            79,
            0,
            Ok(json!({
                "action": "undo",
                "revision": 6,
                "status": "gone",
                "undo": "abc123456-99999999",
                "results": [{ "undo": "abc123456-99999999", "status": "gone" }]
            })),
        );
        assert!(gone.changed);
        assert!(!gone.reload_overview);
        assert_eq!(gone.notice, Some(NoticeKind::UndoGone));

        state.undo_pending = Some((0, 80));
        let failed = state.apply_response(0, 80, 0, Err("request_failed".into()));
        assert!(failed.changed);
        assert_eq!(state.mutation_error.as_deref(), Some("request_failed"));
    }

    #[test]
    fn load_and_mutation_errors_surface_and_stale_conflicts_trigger_reload() {
        let mut state = State {
            overview_pending: Some(PendingOverview {
                id: 0,
                token: 1,
                manual: false,
            }),
            ..State::default()
        };
        let err_fx = state.apply_response(0, 1, 0, Err("request_failed".into()));
        assert!(err_fx.changed);
        assert_eq!(state.overview_error.as_deref(), Some("request_failed"));

        state.mutation_pending = Some(PendingMutation {
            id: 0,
            token: 2,
            kind: MutationKind::Save,
        });
        let conflict_fx = state.apply_response(0, 2, 0, Err("conflict".into()));
        assert!(conflict_fx.changed);
        assert!(conflict_fx.reload_overview);
        assert!(conflict_fx.reload_query);
        assert_eq!(state.mutation_error.as_deref(), Some("conflict"));

        let unknown_push = state.apply_response(
            0,
            0,
            0,
            Ok(json!({ "event": "unknown_event", "revision": 99 })),
        );
        assert!(!unknown_push.changed);
    }
}
