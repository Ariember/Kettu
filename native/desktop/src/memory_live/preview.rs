//! Demo entries live only in this preview window. They use the same form and limits as the host.
use std::collections::{HashMap, HashSet};

use gpui::Context;

use super::{
    MemoryBackendCounts, MemoryBackendStatus, MemoryCapabilities, MemoryDraft, MemoryEntry,
    MemoryLayerState, MemoryLayerStatus, MemoryLayers, MemoryOverview, MemoryProject, MemoryScope,
    MemoryView, ProjectItem,
};
use crate::Workbench;

#[derive(Default)]
pub(super) struct Preview {
    entries: HashMap<MemoryScope, Vec<MemoryEntry>>,
    next_id: u64,
}

impl Preview {
    fn remove(&mut self, scope: &MemoryScope, id: &str) -> Option<MemoryEntry> {
        let entries = self.entries.get_mut(scope)?;
        let index = entries.iter().position(|entry| entry.id == id)?;
        Some(entries.remove(index))
    }

    fn save(
        &mut self,
        scope: &MemoryScope,
        id: Option<String>,
        draft: MemoryDraft,
        now: i64,
    ) -> Option<MemoryEntry> {
        let (id, created_at) = if let Some(id) = id {
            let old = self.remove(scope, &id)?;
            (id, old.created_at)
        } else {
            self.next_id += 1;
            (format!("preview-{}", self.next_id), now)
        };
        let entry = MemoryEntry {
            id,
            title: draft.title,
            description: draft.description,
            body: draft.body,
            created_at,
            updated_at: now,
            source_agent_id: None,
            source_kind: Some("user".into()),
            source_session_id: None,
            read_only: false,
            external_url: None,
        };
        self.entries
            .entry(scope.clone())
            .or_default()
            .insert(0, entry.clone());
        Some(entry)
    }
}

fn local_layer() -> MemoryLayerStatus {
    MemoryLayerStatus {
        backend_id: "builtin".into(),
        backend_name: "builtin".into(),
        external: false,
        overridden: false,
        state: MemoryLayerState::Ready,
        capabilities: MemoryCapabilities {
            semantic_search: false,
            write: true,
            update: true,
            delete: true,
        },
    }
}

impl Workbench {
    pub(super) fn ensure_memory_preview(&mut self) {
        if self.live_memory.overview.is_none() {
            let mut seen = HashSet::new();
            let projects = self
                .sessions
                .iter()
                .map(|s| s.project.clone())
                .filter(|path| !path.is_empty() && seen.insert(path.clone()))
                .map(|path| MemoryProject {
                    name: path
                        .trim_end_matches(['/', '\\'])
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(&path)
                        .to_owned(),
                    path,
                    count: 0,
                    count_unknown: false,
                })
                .collect();
            self.live_memory.overview = Some(MemoryOverview {
                enabled: true,
                bot_enabled: Some(true),
                routing: Default::default(),
                importable: 0,
                global_count: 0,
                global_entries: Some(Vec::new()),
                projects,
                layers: MemoryLayers {
                    global: local_layer(),
                    project: local_layer(),
                    bot: Some(local_layer()),
                },
            });
            self.live_memory.overview_loaded = true;
            self.live_memory.reconcile_selected_project();
        }
        if self.live_memory.query_dirty || !self.live_memory.query_loaded {
            self.live_memory.filter_builtin_global();
        }
        if !self.live_memory.catalog.project_loaded {
            self.refresh_preview_projects();
        }
    }

    pub(super) fn refresh_preview_projects(&mut self) {
        let memory = &mut self.live_memory;
        let Some(overview) = &memory.overview else {
            return;
        };
        let chosen = memory.selected_project_path();
        let needle = memory.search_query.to_lowercase();
        let mut items = Vec::new();
        for project in &overview.projects {
            if chosen.as_ref().is_some_and(|path| path != &project.path) {
                continue;
            }
            let scope = MemoryScope::Project {
                project: project.path.clone(),
            };
            let matches_project = chosen.is_none() && project.name.to_lowercase().contains(&needle);
            if let Some(entries) = memory.catalog.preview.entries.get(&scope) {
                items.extend(
                    entries
                        .iter()
                        .filter(|entry| matches_project || entry.matches(&needle))
                        .map(|entry| ProjectItem {
                            project: project.path.clone(),
                            entry: entry.clone(),
                        }),
                );
            }
        }
        items.sort_by_key(|item| std::cmp::Reverse(item.entry.updated_at));
        memory.catalog.project_total = Some(items.len());
        memory.catalog.projects = items;
        memory.catalog.project_loaded = true;
        memory.catalog.project_more = false;
        memory.catalog.project_error = None;
    }

    fn refresh_preview_overview(&mut self) {
        let memory = &mut self.live_memory;
        let Some(overview) = &mut memory.overview else {
            return;
        };
        let entries = &memory.catalog.preview.entries;
        let global = entries
            .get(&MemoryScope::Global)
            .cloned()
            .unwrap_or_default();
        overview.global_count = global.len();
        overview.global_entries = Some(global);
        for project in &mut overview.projects {
            let scope = MemoryScope::Project {
                project: project.path.clone(),
            };
            project.count = entries.get(&scope).map_or(0, Vec::len);
        }
        memory.reconcile_selected_project();
        memory.filter_builtin_global();
        self.refresh_preview_projects();
    }

    pub(super) fn preview_memory_switch(
        &mut self,
        bot: bool,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(overview) = &mut self.live_memory.overview {
            if bot {
                overview.bot_enabled = Some(enabled);
            } else {
                overview.enabled = enabled;
            }
            cx.notify();
        }
    }

    pub(super) fn preview_save_memory(
        &mut self,
        scope: MemoryScope,
        id: Option<String>,
        draft: MemoryDraft,
        cx: &mut Context<Self>,
    ) {
        let now = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
        if let Some(entry) = self
            .live_memory
            .catalog
            .preview
            .save(&scope, id, draft, now)
        {
            self.live_memory.editor_draft = Default::default();
            self.live_memory.editing_original = None;
            self.live_memory.view = MemoryView::Detail {
                scope,
                entry_id: entry.id.clone(),
                entry: Some(entry.into()),
                loading: false,
                error: None,
            };
            self.refresh_preview_overview();
        } else {
            self.live_memory.mutation_error = Some("not_found".into());
        }
        cx.notify();
    }

    pub(super) fn preview_remove_memory(
        &mut self,
        scope: MemoryScope,
        id: String,
        cx: &mut Context<Self>,
    ) {
        if self
            .live_memory
            .catalog
            .preview
            .remove(&scope, &id)
            .is_some()
        {
            self.live_memory.confirm_remove = None;
            self.live_memory.catalog.dialog_focus = None;
            self.live_memory.view = MemoryView::List;
            self.refresh_preview_overview();
            self.notice(self.theme.setting("memory.entry.remove.done"), cx);
        } else {
            self.live_memory.mutation_error = Some("not_found".into());
        }
        cx.notify();
    }

    pub(super) fn preview_open_memory_by_id(
        &mut self,
        scope: MemoryScope,
        id: String,
        cx: &mut Context<Self>,
    ) {
        let found = self
            .live_memory
            .catalog
            .preview
            .entries
            .get(&scope)
            .and_then(|items| items.iter().find(|entry| entry.id == id))
            .cloned();
        self.live_memory.view = MemoryView::Detail {
            scope,
            entry_id: id,
            entry: found.map(Into::into),
            loading: false,
            error: None,
        };
        cx.notify();
    }

    pub(super) fn preview_backend_status(&mut self, backend_id: String, cx: &mut Context<Self>) {
        let entries = &self.live_memory.catalog.preview.entries;
        let global = entries.get(&MemoryScope::Global).map_or(0, Vec::len);
        let project: usize = entries
            .iter()
            .filter(|(scope, _)| matches!(scope, MemoryScope::Project { .. }))
            .map(|(_, items)| items.len())
            .sum();
        self.live_memory.backend_status_error = None;
        self.live_memory.backend_statuses.insert(
            backend_id.clone(),
            MemoryBackendStatus {
                backend_id,
                state: MemoryLayerState::Ready,
                healthy: true,
                summary: None,
                counts: Some(MemoryBackendCounts {
                    global: Some(global),
                    project: Some(project),
                    bot: Some(0),
                }),
                quota: None,
                has_error: false,
            },
        );
        cx.notify();
    }

    pub(super) fn preview_move_memory(
        &mut self,
        project: String,
        id: String,
        cx: &mut Context<Self>,
    ) {
        let preview = &mut self.live_memory.catalog.preview;
        if let Some(entry) = preview.remove(&MemoryScope::Project { project }, &id) {
            preview
                .entries
                .entry(MemoryScope::Global)
                .or_default()
                .insert(0, entry.clone());
            self.live_memory.view = MemoryView::Detail {
                scope: MemoryScope::Global,
                entry_id: id,
                entry: Some(entry.into()),
                loading: false,
                error: None,
            };
            self.refresh_preview_overview();
            self.notice(self.theme.setting("memory.entry.move.done"), cx);
        } else {
            self.live_memory.mutation_error = Some("not_found".into());
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_preserve_identity_and_keep_other_projects_isolated() {
        let mut preview = Preview::default();
        let project = MemoryScope::Project {
            project: "p".into(),
        };
        let next = MemoryDraft {
            title: "First".into(),
            description: "Summary".into(),
            body: "Hello".into(),
        };
        let first = preview.save(&project, None, next.clone(), 42).unwrap();
        let edited = preview
            .save(
                &project,
                Some(first.id.clone()),
                MemoryDraft {
                    title: "Edited".into(),
                    ..next
                },
                64,
            )
            .unwrap();
        assert_eq!(edited.created_at, 42);
        assert_eq!(edited.updated_at, 64);
        assert_eq!(edited.id, first.id);
        assert!(preview.remove(&MemoryScope::Global, &edited.id).is_none());
        assert_eq!(
            preview.remove(&project, &edited.id).unwrap().title,
            "Edited"
        );
        assert!(preview.entries[&project].is_empty());
    }
}
