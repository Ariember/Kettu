//! The two memory sections have independent loading, paging and failure states.
//! Provider and import operations are bound to the active service instance.
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    time::Duration,
};

use gpui::{Context, Window};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    MEMORY_PAGE_SIZE, MemoryEntry, MemoryLayerState, MemoryOverview, MemoryScope, MemoryView,
    QueryResponse, State, preview::Preview,
};
use crate::{Workbench, ui::Theme};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryBackend {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) plugin_id: String,
    pub(crate) layers: Vec<String>,
    pub(crate) state: MemoryLayerState,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Providers {
    pub(crate) default_backend: String,
    #[serde(default)]
    pub(crate) layer_overrides: BTreeMap<String, String>,
}

impl Default for Providers {
    fn default() -> Self {
        Self {
            default_backend: "builtin".to_owned(),
            layer_overrides: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub(crate) struct Routing {
    pub(crate) providers: Providers,
    #[serde(default)]
    pub(crate) backends: Vec<MemoryBackend>,
}

impl Routing {
    pub(crate) fn backend(&self, id: &str) -> Option<&MemoryBackend> {
        self.backends.iter().find(|backend| backend.id == id)
    }

    pub(crate) fn label(&self, id: &str, t: Theme) -> String {
        if id == "builtin" {
            return t.setting("memory.providers.builtinOption").to_owned();
        }
        self.backend(id)
            .map(|backend| backend.name.clone())
            .unwrap_or_else(|| id.rsplit(':').next().unwrap_or(id).to_owned())
    }

    pub(crate) fn configurable(&self) -> bool {
        self.providers.default_backend != "builtin"
            || !self.providers.layer_overrides.is_empty()
            || !self.backends.is_empty()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct ProjectItem {
    pub(crate) project: String,
    pub(crate) entry: MemoryEntry,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AllEntries {
    items: Vec<ProjectItem>,
    query: String,
    total: usize,
    has_more: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ImportChoice {
    pub(crate) index: usize,
    pub(crate) title: String,
    pub(crate) description: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ImportGroup {
    pub(crate) agent: String,
    pub(crate) project: String,
    pub(crate) count: usize,
    pub(crate) items: Vec<ImportChoice>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Scan {
    pub(crate) scan: u64,
    pub(crate) groups: Vec<ImportGroup>,
}

impl Scan {
    pub(crate) fn count(&self) -> usize {
        self.groups.iter().map(|group| group.count).sum()
    }
}

#[derive(Clone, Debug)]
enum Change {
    Bot(bool),
    Routing {
        partial: Option<MemoryBackend>,
        reset: Option<&'static str>,
    },
    Import,
}

#[derive(Clone, Debug)]
struct Pending {
    row: usize,
    token: u32,
    change: Change,
}

#[derive(Clone, Debug)]
struct ProjectQuery {
    row: usize,
    token: u32,
    project: Option<String>,
    query: String,
    append: bool,
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) all_projects: bool,
    pub(crate) projects: Vec<ProjectItem>,
    pub(crate) project_total: Option<usize>,
    pub(crate) project_loaded: bool,
    pub(crate) project_error: Option<String>,
    pub(crate) project_more: bool,
    pub(crate) expanded: bool,
    pub(crate) per_layer: Option<bool>,
    pub(crate) import_open: bool,
    pub(crate) dialog_focus: Option<gpui::FocusHandle>,
    pub(crate) scan: Option<Scan>,
    pub(crate) scan_error: Option<String>,
    pub(crate) global_keys: BTreeSet<usize>,
    pub(super) preview: Preview,
    project_pending: Option<ProjectQuery>,
    scan_pending: Option<(usize, u32)>,
    pending: Option<Pending>,
    search_generation: u64,
}

impl Catalog {
    pub(super) fn is_mutating(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn loading_project(&self) -> bool {
        self.project_pending.is_some()
    }

    pub(super) fn invalidate_projects(&mut self) {
        self.project_pending = None;
        self.project_loaded = false;
        self.project_error = None;
    }

    pub(super) fn clear_projects(&mut self) {
        self.invalidate_projects();
        self.projects.clear();
        self.project_more = false;
        self.project_total = None;
        self.expanded = false;
    }

    pub(crate) fn close_import(&mut self) {
        self.import_open = false;
        self.dialog_focus = None;
        self.global_keys.clear();
    }

    fn merge_project_page(
        &mut self,
        mut items: Vec<ProjectItem>,
        has_more: bool,
        total: Option<usize>,
        append: bool,
    ) {
        if !append {
            self.projects.clear();
        }
        let mut seen: HashSet<_> = self
            .projects
            .iter()
            .map(|item| (item.project.clone(), item.entry.id.clone()))
            .collect();
        items.retain(|item| seen.insert((item.project.clone(), item.entry.id.clone())));
        self.projects.extend(items);
        self.project_loaded = true;
        self.project_more = has_more;
        self.project_total = total.or_else(|| append.then_some(self.project_total).flatten());
        self.project_error = None;
    }
}

impl State {
    pub(crate) fn leave_page(&mut self) {
        if self.inputs.is_none() {
            return;
        }
        self.inputs = None;
        self.view = MemoryView::List;
        self.editor_draft = Default::default();
        self.editing_original = None;
        self.editor_validation = None;
        self.confirm_remove = None;
        self.detail_pending = None;
        self.mutation_pending = None;
        self.backend_status_pending.clear();
        self.backend_status_error = None;
        self.undo_pending = None;
        self.catalog.pending = None;
        self.catalog.scan_pending = None;
        self.catalog.close_import();
        self.catalog.scan = None;
        self.catalog.scan_error = None;
        self.catalog.search_generation = self.catalog.search_generation.wrapping_add(1);
        self.catalog.clear_projects();
        self.search_query.clear();
        self.reset_query_for_scope_change();
        self.overview_dirty = true;
    }

    pub(super) fn filter_builtin_global(&mut self) -> bool {
        let Some(overview) = &self.overview else {
            return false;
        };
        if overview.layers.global.external {
            return false;
        }
        let Some(entries) = &overview.global_entries else {
            return false;
        };
        let needle = self.search_query.to_lowercase();
        self.query_items = entries
            .iter()
            .filter(|entry| entry.matches(&needle))
            .cloned()
            .collect();
        self.query_total = Some(entries.len());
        self.query_mode = None;
        self.query_dirty = false;
        self.query_loaded = true;
        self.query_has_more = false;
        self.query_error = None;
        self.query_pending = None;
        true
    }

    fn project_result(&mut self, pending: &ProjectQuery, value: Value) -> Result<(), String> {
        let invalid = || "invalid_response".to_owned();
        let (items, more, total) = match &pending.project {
            Some(project) => {
                let response: QueryResponse =
                    serde_json::from_value(value).map_err(|_| invalid())?;
                if response.query != pending.query
                    || response.scope
                        != (MemoryScope::Project {
                            project: project.clone(),
                        })
                {
                    return Err(invalid());
                }
                let items = response
                    .items
                    .into_iter()
                    .map(|entry| ProjectItem {
                        project: project.clone(),
                        entry,
                    })
                    .collect();
                (items, response.has_more, response.total)
            }
            None => {
                let response: AllEntries = serde_json::from_value(value).map_err(|_| invalid())?;
                if response.query != pending.query {
                    return Err(invalid());
                }
                (response.items, response.has_more, Some(response.total))
            }
        };
        let overview = self.overview.as_ref().ok_or_else(invalid)?;
        if items
            .iter()
            .any(|item| !overview.projects.iter().any(|p| p.path == item.project))
        {
            return Err(invalid());
        }
        self.catalog
            .merge_project_page(items, more, total, pending.append);
        Ok(())
    }

    pub(crate) fn selected_project_path(&self) -> Option<String> {
        if self.catalog.all_projects {
            None
        } else {
            self.selected_project.clone()
        }
    }
}

impl MemoryEntry {
    pub(super) fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || [&self.title, &self.description, &self.body]
                .into_iter()
                .any(|value| value.to_lowercase().contains(needle))
    }
}

fn layer_label(layer: &str, t: Theme) -> &'static str {
    t.setting(match layer {
        "global" => "memory.providers.layerShort.global",
        "project" => "memory.providers.layerShort.project",
        _ => "memory.providers.layerShort.bot",
    })
}

fn change_notice(
    overview: &mut MemoryOverview,
    change: &Change,
    value: &Value,
    t: Theme,
) -> Result<Option<String>, String> {
    let invalid = || "invalid_response".to_owned();
    match change {
        Change::Bot(enabled) => {
            if value["enabled"].as_bool() != Some(*enabled) {
                return Err(invalid());
            }
            overview.bot_enabled = Some(*enabled);
            Ok(None)
        }
        Change::Routing { partial, reset } => {
            let routing = &mut overview.routing;
            routing.providers =
                serde_json::from_value(value["providers"].clone()).map_err(|_| invalid())?;
            if let Some(layer) = reset {
                return Ok(Some(
                    t.setting("memory.degraded.switchedBuiltinToast")
                        .replace("{{layer}}", layer_label(layer, t)),
                ));
            }
            Ok(partial.as_ref().map(|backend| {
                let layers = backend
                    .layers
                    .iter()
                    .map(|l| layer_label(l, t))
                    .collect::<Vec<_>>()
                    .join(if t.zh { "和" } else { " and " });
                t.setting("memory.providers.routedPartialToast")
                    .replace("{{name}}", &backend.name)
                    .replace("{{layers}}", &layers)
                    .replace(
                        "{{defaultName}}",
                        &routing.label(&routing.providers.default_backend, t),
                    )
            }))
        }
        Change::Import => {
            let count = value["imported"].as_u64().ok_or_else(invalid)?;
            let skipped = value["skipped"].as_u64().ok_or_else(invalid)?;
            let key = match (skipped > 0, !t.zh && count == 1) {
                (true, true) => "memory.import.importedSkipped_one",
                (true, false) => "memory.import.importedSkipped_other",
                (false, true) => "memory.import.imported_one",
                (false, false) => "memory.import.imported_other",
            };
            Ok(Some(
                t.setting(key)
                    .replace("{{count}}", &count.to_string())
                    .replace("{{skipped}}", &skipped.to_string()),
            ))
        }
    }
}

impl Workbench {
    pub(crate) fn escape_memory_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live_memory.mutation_busy()
            || self.live_memory.inputs.as_ref().is_some_and(|inputs| {
                inputs.title.read(cx).is_composing()
                    || inputs.description.read(cx).is_composing()
                    || inputs.body.read(cx).is_composing()
                    || inputs.search.read(cx).is_composing()
            })
        {
            return true;
        }
        if self.live_memory.catalog.import_open {
            self.live_memory.catalog.close_import();
        } else if self.live_memory.confirm_remove.is_some() {
            self.dismiss_memory_delete(cx);
        } else if matches!(self.live_memory.view, MemoryView::Editor { .. }) {
            self.cancel_memory_editor(cx);
        } else if !matches!(self.live_memory.view, MemoryView::List) {
            self.back_to_live_memory_list(cx);
        } else if !self.live_memory.search_query.is_empty()
            || self
                .live_memory
                .inputs
                .as_ref()
                .is_some_and(|inputs| !inputs.search.read(cx).value().is_empty())
        {
            self.clear_live_memory_search(window, cx);
        } else {
            return false;
        }
        cx.notify();
        true
    }

    pub(super) fn schedule_memory_search(&mut self, query: String, cx: &mut Context<Self>) {
        let generation = self.live_memory.catalog.search_generation.wrapping_add(1);
        self.live_memory.catalog.search_generation = generation;
        if self.live.is_none() || query.is_empty() {
            self.submit_live_memory_search(query, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.live_memory.catalog.search_generation == generation
                    && this.memory_settings_visible()
                {
                    this.submit_live_memory_search(query, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn ensure_memory_catalog(&mut self, cx: &mut Context<Self>) {
        let memory = &self.live_memory;
        if !matches!(memory.view, MemoryView::List) || memory.overview_pending.is_some() {
            return;
        }
        let Some(overview) = &memory.overview else {
            return;
        };
        let need_scan = overview.importable != 0
            && memory.catalog.scan.is_none()
            && memory.catalog.scan_error.is_none()
            && memory.catalog.scan_pending.is_none();
        let need_projects = !overview.projects.is_empty()
            && overview.layers.project.is_ready()
            && !memory.catalog.project_loaded
            && !memory.catalog.loading_project()
            && memory.catalog.project_error.is_none();
        if need_projects {
            self.request_memory_projects(false, cx);
        }
        if need_scan {
            self.scan_memory_import(cx);
        }
    }

    pub(crate) fn choose_memory_project(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        let Some(overview) = &self.live_memory.overview else {
            return;
        };
        if let Some(project) = path {
            if !overview.projects.iter().any(|item| item.path == project) {
                return;
            }
            self.live_memory.catalog.all_projects = false;
            self.live_memory.selected_project = Some(project);
        } else {
            if overview.layers.project.external
                || !overview.projects.iter().any(|item| item.count != 0)
            {
                return;
            }
            self.live_memory.catalog.all_projects = true;
        }
        self.live_memory.catalog.clear_projects();
        self.request_memory_projects(false, cx);
        cx.notify();
    }

    pub(crate) fn request_memory_projects(&mut self, append: bool, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.refresh_preview_projects();
            cx.notify();
            return;
        }
        let memory = &self.live_memory;
        let project = memory.selected_project_path();
        let query = memory.search_query.clone();
        let offset = if append {
            memory.catalog.projects.len()
        } else {
            0
        };
        let payload = if let Some(path) = &project {
            json!({"action":"query", "scope":{"layer":"project","project":path},
                "query":query,"offset":offset,"limit":MEMORY_PAGE_SIZE})
        } else if memory.catalog.all_projects {
            json!({"action":"queryProjects", "query":query,"offset":offset,"limit":MEMORY_PAGE_SIZE})
        } else {
            return;
        };
        let row = self.active;
        if let Some(token) = self.send_service("memory", row, payload, cx) {
            self.live_memory.catalog.project_pending = Some(ProjectQuery {
                row,
                token,
                project,
                query,
                append,
            });
            self.live_memory.catalog.project_error = None;
        } else {
            self.live_memory.catalog.project_error = Some("request_failed".into());
        }
        cx.notify();
    }

    pub(crate) fn scan_memory_import(&mut self, cx: &mut Context<Self>) {
        if self.live_memory.mutation_busy() || self.live.is_none() {
            return;
        }
        let id = self.active;
        let token = self.send_service("memory", id, json!({"action":"scanImport"}), cx);
        let state = &mut self.live_memory.catalog;
        state.global_keys.clear();
        state.scan = None;
        state.scan_pending = token.map(|token| (id, token));
        state.scan_error = token.is_none().then(|| "request_failed".to_owned());
        cx.notify();
    }

    pub(crate) fn import_memory_records(&mut self, cx: &mut Context<Self>) {
        let catalog = &self.live_memory.catalog;
        let Some(scan) = &catalog.scan else {
            return;
        };
        if scan.count() == 0 {
            return;
        }
        self.submit_memory_change(Change::Import,
            json!({"action":"applyImport","scan":scan.scan,"global":catalog.global_keys,"confirmed":true}),cx);
    }

    pub(crate) fn set_bot_memory(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.live.is_none() {
            self.preview_memory_switch(true, enabled, cx);
            return;
        }
        self.submit_memory_change(
            Change::Bot(enabled),
            json!({"action":"setBotEnabled","enabled":enabled}),
            cx,
        );
    }

    pub(crate) fn set_memory_provider(
        &mut self,
        layer: &'static str,
        backend: Option<String>,
        reset: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(overview) = &self.live_memory.overview else {
            return;
        };
        let partial = backend
            .as_deref()
            .and_then(|id| overview.routing.backend(id))
            .filter(|backend| layer == "default" && backend.layers.len() < 3)
            .cloned();
        self.submit_memory_change(
            Change::Routing {
                partial,
                reset: reset.then_some(layer),
            },
            json!({"action":"configureProvider","layer":layer,"backend":backend,
                "reset":reset,"previous":overview.routing.providers}),
            cx,
        );
    }

    fn submit_memory_change(&mut self, change: Change, payload: Value, cx: &mut Context<Self>) {
        if self.live_memory.mutation_busy() {
            return;
        }
        let row = self.active;
        if let Some(token) = self.send_service("memory", row, payload, cx) {
            self.live_memory.catalog.pending = Some(Pending { row, token, change });
            self.live_memory.mutation_error = None;
        } else {
            self.live_memory.mutation_error = Some("request_failed".into());
        }
        cx.notify();
    }

    pub(super) fn accept_memory_catalog_response(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let memory = &mut self.live_memory;
        if let Some(pending) = memory
            .catalog
            .project_pending
            .take_if(|p| p.token == token && p.row == id)
        {
            if id == self.active
                && pending.query == memory.search_query
                && pending.project == memory.selected_project_path()
            {
                if let Err(error) = result
                    .clone()
                    .and_then(|v| memory.project_result(&pending, v))
                {
                    memory.catalog.project_error = Some(error);
                }
            } else {
                memory.catalog.invalidate_projects();
            }
        } else if memory.catalog.scan_pending == Some((id, token)) {
            memory.catalog.scan_pending = None;
            if id == self.active {
                match result.clone().and_then(|v| {
                    serde_json::from_value(v).map_err(|_| "invalid_response".to_owned())
                }) {
                    Ok(scan) => memory.catalog.scan = Some(scan),
                    Err(error) => memory.catalog.scan_error = Some(error),
                }
            }
        } else if let Some(pending) = memory
            .catalog
            .pending
            .take_if(|p| p.token == token && p.row == id)
        {
            if id != self.active {
                memory.overview_dirty = true;
            } else if let Some(overview) = &mut memory.overview {
                let outcome = result
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|value| change_notice(overview, &pending.change, value, self.theme));
                match outcome {
                    Ok(notice) => {
                        if matches!(
                            pending.change,
                            Change::Routing {
                                partial: Some(_),
                                ..
                            }
                        ) {
                            memory.catalog.per_layer = Some(true);
                        }
                        memory.catalog.close_import();
                        memory.catalog.scan = None;
                        memory.catalog.scan_error = None;
                        memory.overview_dirty = true;
                        memory.query_dirty = true;
                        if let Some(notice) = notice {
                            self.notice(notice, cx);
                        }
                    }
                    Err(error) => {
                        if matches!(pending.change, Change::Import) {
                            memory.catalog.scan = None;
                            memory.catalog.scan_error = Some(error);
                        } else {
                            memory.mutation_error = Some(error);
                        }
                        memory.overview_dirty = true;
                    }
                }
            }
        } else {
            return false;
        }
        cx.notify();
        true
    }
}
