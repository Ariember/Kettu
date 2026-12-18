//! Wire transport and snapshot reconciliation for live project groups, sorting, and renames.
use crate::{
    Workbench,
    sidebar::projects::{
        LivePinnedSort, LiveSessionSort, NoProjectMeta, PendingOp, ProjectGroup, ProjectMeta,
        ProjectsMetaState, SortTarget, project_error_label, valid_group_id, valid_group_name,
        valid_project_name,
    },
};
use gpui::Context;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const MAX_GROUPS: usize = 100;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireProjectMeta {
    path: String,
    name: String,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    session_sort: Option<LiveSessionSort>,
    #[serde(default)]
    order: Option<usize>,
    #[serde(default)]
    last_activity_at: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireNoProjectMeta {
    #[serde(default)]
    session_sort: Option<LiveSessionSort>,
    #[serde(default)]
    pinned_session_sort: Option<LivePinnedSort>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotReply {
    action: String,
    #[serde(default)]
    group: Option<ProjectGroup>,
    groups: Vec<ProjectGroup>,
    projects: Vec<WireProjectMeta>,
    no_project: WireNoProjectMeta,
}

fn apply_snapshot(
    state: &mut ProjectsMetaState,
    reply: SnapshotReply,
    live_projects: &mut [super::Project],
) -> Result<Option<String>, &'static str> {
    if reply.groups.len() > MAX_GROUPS {
        return Err("request_failed");
    }
    let mut seen_groups = HashSet::new();
    let mut groups = Vec::with_capacity(reply.groups.len());
    for (index, group) in reply.groups.into_iter().enumerate() {
        if !valid_group_id(&group.id)
            || valid_group_name(&group.name).is_none()
            || !seen_groups.insert(group.id.clone())
        {
            return Err("request_failed");
        }
        groups.push((group.order, index, group));
    }
    groups.sort_by_key(|(order, index, _)| (*order, *index));
    let groups: Vec<ProjectGroup> = groups
        .into_iter()
        .enumerate()
        .map(|(order, (_, _, mut group))| {
            group.order = order;
            group
        })
        .collect();
    let valid_group_ids: HashSet<&str> = groups.iter().map(|g| g.id.as_str()).collect();
    let authorized_paths: HashSet<&str> = live_projects.iter().map(|p| p.path.as_str()).collect();

    let mut seen_paths = HashSet::new();
    let mut by_path = HashMap::new();
    for wire in reply.projects {
        if wire.path.is_empty() || !seen_paths.insert(wire.path.clone()) {
            return Err("conflict");
        }
        // Never register or display roots outside the authorized live catalog.
        if !authorized_paths.contains(wire.path.as_str()) {
            continue;
        }
        let group_id = wire
            .group_id
            .filter(|id| valid_group_ids.contains(id.as_str()));
        by_path.insert(
            wire.path,
            ProjectMeta {
                name: wire.name,
                group_id,
                session_sort: wire.session_sort.unwrap_or_default(),
                order: wire.order,
                last_activity_at: wire.last_activity_at,
            },
        );
    }

    for project in live_projects {
        if let Some(meta) = by_path.get(&project.path)
            && !meta.name.is_empty()
        {
            project.name = meta.name.clone();
        }
    }

    state.groups = groups;
    state.by_path = by_path;
    state.no_project = NoProjectMeta {
        session_sort: reply.no_project.session_sort.unwrap_or_default(),
        pinned_session_sort: reply.no_project.pinned_session_sort.unwrap_or_default(),
    };
    state.loaded = true;
    state.load_error = None;
    Ok(reply.group.map(|g| g.id))
}

impl Workbench {
    pub(crate) fn load_live_projects_meta(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let Some(token) = self.send_service("projects", 0, json!({ "action": "list" }), cx) else {
            return;
        };
        self.sidebar.projects.meta.loading = Some(token);
        self.sidebar.projects.meta.load_error = None;
        self.sidebar.projects.meta.reload_needed = false;
        cx.notify();
    }

    pub(crate) fn create_live_project_group(
        &mut self,
        raw_name: &str,
        assign_project: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return false;
        }
        if self.sidebar.projects.meta.has_pending_write() {
            return false;
        }
        let Some(name) = valid_group_name(raw_name) else {
            self.notice(
                t.tr(
                    "Enter a group name (up to 100 characters, single line).",
                    "请输入单行分组名称（最多 100 个字符）。",
                ),
                cx,
            );
            return false;
        };
        let payload = if let Some(path) = &assign_project {
            let Some(handle) = self
                .live
                .as_ref()
                .and_then(|live| live.project_handle(path))
                .map(str::to_owned)
            else {
                self.notice(
                    t.tr("Check the project and try again.", "请核对项目后重试。"),
                    cx,
                );
                return false;
            };
            json!({ "action": "createGroup", "name": name, "handle": handle })
        } else {
            json!({ "action": "createGroup", "name": name })
        };
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return false;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::CreateGroup {
                assign_path: assign_project,
            },
        );
        cx.notify();
        true
    }

    pub(crate) fn rename_live_project_group(
        &mut self,
        group_id: &str,
        raw_name: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return false;
        }
        if self.sidebar.projects.meta.has_pending_write() || !valid_group_id(group_id) {
            return false;
        }
        let Some(name) = valid_group_name(raw_name) else {
            self.notice(
                t.tr(
                    "Enter a group name (up to 100 characters, single line).",
                    "请输入单行分组名称（最多 100 个字符）。",
                ),
                cx,
            );
            return false;
        };
        let payload = json!({ "action": "renameGroup", "id": group_id, "name": name });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return false;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::RenameGroup {
                id: group_id.to_owned(),
            },
        );
        cx.notify();
        true
    }

    pub(crate) fn delete_live_project_group(&mut self, group_id: &str, cx: &mut Context<Self>) {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }
        if self.sidebar.projects.meta.has_pending_write() || !valid_group_id(group_id) {
            return;
        }
        let payload = json!({ "action": "deleteGroup", "id": group_id });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::DeleteGroup {
                id: group_id.to_owned(),
            },
        );
        cx.notify();
    }

    pub(crate) fn reorder_live_project_groups(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if !self.services_ready()
            || self.sidebar.projects.meta.has_pending_write()
            || ids.is_empty()
        {
            return;
        }
        let payload = json!({ "action": "reorderGroups", "ids": ids });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar
            .projects
            .meta
            .pending_ops
            .insert(token, PendingOp::ReorderGroups);
        cx.notify();
    }

    pub(crate) fn move_live_project(
        &mut self,
        path: &str,
        before_path: Option<&str>,
        group_id: Option<Option<&str>>,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }
        if self.sidebar.projects.meta.has_pending_write() {
            return;
        }
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(path))
            .map(str::to_owned)
        else {
            self.notice(
                t.tr("Check the project and try again.", "请核对项目后重试。"),
                cx,
            );
            return;
        };
        let mut obj = serde_json::Map::new();
        obj.insert("action".into(), json!("move"));
        obj.insert("handle".into(), json!(handle));
        if let Some(before) = before_path {
            let Some(before_handle) = self
                .live
                .as_ref()
                .and_then(|live| live.project_handle(before))
                .map(str::to_owned)
            else {
                self.notice(
                    t.tr("Check the project and try again.", "请核对项目后重试。"),
                    cx,
                );
                return;
            };
            obj.insert("beforeHandle".into(), json!(before_handle));
        } else if group_id.is_none() {
            obj.insert("beforeHandle".into(), Value::Null);
        }
        if let Some(target_group) = group_id {
            match target_group {
                Some(id) if valid_group_id(id) => {
                    obj.insert("groupId".into(), json!(id));
                }
                None => {
                    obj.insert("groupId".into(), Value::Null);
                }
                _ => return,
            }
        }
        let Some(token) = self.send_service("projects", 0, Value::Object(obj), cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::MoveProject {
                path: path.to_owned(),
                group_id: group_id.flatten().map(str::to_owned),
            },
        );
        cx.notify();
    }

    pub(crate) fn rename_live_project(
        &mut self,
        path: &str,
        raw_name: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return false;
        }
        if self.sidebar.projects.meta.has_pending_write() {
            return false;
        }
        let Some(name) = valid_project_name(raw_name) else {
            self.notice(
                t.tr(
                    "Project name must be a single line up to 200 characters.",
                    "项目名称须为单行文本，最多 200 个字符。",
                ),
                cx,
            );
            return false;
        };
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(path))
            .map(str::to_owned)
        else {
            self.notice(
                t.tr("Check the project and try again.", "请核对项目后重试。"),
                cx,
            );
            return false;
        };
        let payload = json!({ "action": "update", "handle": handle, "name": name });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return false;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::RenameProject {
                path: path.to_owned(),
            },
        );
        cx.notify();
        true
    }

    pub(crate) fn set_live_session_sort(
        &mut self,
        target: SortTarget,
        sort: LiveSessionSort,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }
        if self.sidebar.projects.meta.has_pending_write() {
            return;
        }
        let payload = match &target {
            SortTarget::Project(path) => {
                let Some(handle) = self
                    .live
                    .as_ref()
                    .and_then(|live| live.project_handle(path))
                    .map(str::to_owned)
                else {
                    self.notice(
                        t.tr("Check the project and try again.", "请核对项目后重试。"),
                        cx,
                    );
                    return;
                };
                json!({ "action": "setSessionSort", "target": "project", "handle": handle, "sort": sort })
            }
            SortTarget::NoProject => {
                json!({ "action": "setSessionSort", "target": "noProject", "sort": sort })
            }
            SortTarget::Pinned => return,
        };
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar
            .projects
            .meta
            .pending_ops
            .insert(token, PendingOp::SetSessionSort { target });
        cx.notify();
    }

    pub(crate) fn set_live_pinned_sort(&mut self, sort: LivePinnedSort, cx: &mut Context<Self>) {
        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return;
        }
        if self.sidebar.projects.meta.has_pending_write() {
            return;
        }
        let payload = json!({ "action": "setSessionSort", "target": "pinned", "sort": sort });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::SetSessionSort {
                target: SortTarget::Pinned,
            },
        );
        cx.notify();
    }

    pub(super) fn receive_projects_meta(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        if id != 0 {
            return;
        }
        if token == 0 {
            if self.services_ready()
                && let Ok(data) = result
                && data["event"] == "changed"
            {
                if self.sidebar.projects.meta.is_busy() {
                    self.sidebar.projects.meta.reload_needed = true;
                } else {
                    self.load_live_projects_meta(cx);
                }
            }
            return;
        }

        if self.sidebar.projects.meta.loading == Some(token) {
            self.sidebar.projects.meta.loading = None;
            let parsed = result
                .and_then(|value| {
                    serde_json::from_value::<SnapshotReply>(value)
                        .map_err(|_| "request_failed".into())
                })
                .and_then(|reply| {
                    if reply.action != "list" {
                        return Err("conflict".into());
                    }
                    let Some(live) = self.live.as_mut() else {
                        return Err("request_failed".into());
                    };
                    apply_snapshot(&mut self.sidebar.projects.meta, reply, &mut live.projects)
                        .map_err(str::to_owned)
                });
            match parsed {
                Ok(_) => self.sidebar.projects.prune_stale_ui(),
                Err(code) => self.sidebar.projects.meta.load_error = Some(code),
            }
            if self.sidebar.projects.meta.reload_needed {
                self.sidebar.projects.meta.reload_needed = false;
                self.load_live_projects_meta(cx);
            }
            cx.notify();
            return;
        }

        let Some(op) = self.sidebar.projects.meta.pending_ops.remove(&token) else {
            return;
        };
        let expected = op.expected_action();
        let outcome = result
            .and_then(|value| {
                serde_json::from_value::<SnapshotReply>(value).map_err(|_| "conflict".into())
            })
            .and_then(|reply| {
                if reply.action != expected {
                    return Err("conflict".into());
                }
                let Some(live) = self.live.as_mut() else {
                    return Err("request_failed".into());
                };
                apply_snapshot(&mut self.sidebar.projects.meta, reply, &mut live.projects)
                    .map_err(str::to_owned)
            });

        match outcome {
            Ok(created_group_id) => {
                self.sidebar.projects.meta.action_error = None;
                match op {
                    PendingOp::CreateGroup { .. } => {
                        self.sidebar.projects.close_editor();
                        if let Some(gid) = created_group_id {
                            self.sidebar.projects.collapsed_groups.remove(&gid);
                        }
                    }
                    PendingOp::RenameGroup { .. } | PendingOp::RenameProject { .. } => {
                        self.sidebar.projects.close_editor();
                    }
                    PendingOp::MoveProject {
                        group_id: Some(gid),
                        ..
                    } => {
                        self.sidebar.projects.collapsed_groups.remove(&gid);
                    }
                    _ => {}
                }
                self.sidebar.projects.prune_stale_ui();
                if self.sidebar.projects.meta.reload_needed {
                    self.sidebar.projects.meta.reload_needed = false;
                    self.load_live_projects_meta(cx);
                }
            }
            Err(code) => {
                let message = project_error_label(&code, self.theme);
                self.sidebar.projects.meta.action_error = Some(code.clone());
                self.notice(message, cx);
                if matches!(
                    code.as_str(),
                    "conflict" | "not_found" | "project_unavailable"
                ) {
                    self.load_live_projects_meta(cx);
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::live::Project;

    fn live_project(path: &str, name: &str) -> Project {
        serde_json::from_value(json!({
            "path": path,
            "name": name,
            "missing": false,
            "handle": format!("h-{name}"),
            "pinnedAt": null
        }))
        .unwrap()
    }

    #[test]
    fn snapshot_ignores_unlisted_roots_and_sanitizes_orphan_groups() {
        let mut live_projects = vec![live_project("/a", "Alpha"), live_project("/b", "Beta")];
        let mut state = ProjectsMetaState::default();
        let reply: SnapshotReply = serde_json::from_value(json!({
            "action": "list",
            "groups": [
                {"id": "g2", "name": "Second", "order": 1},
                {"id": "g1", "name": "First", "order": 0}
            ],
            "projects": [
                {"path": "/a", "name": "Alpha Renamed", "customName": true, "groupId": "g1", "sessionSort": "name", "order": 1},
                {"path": "/b", "name": "Beta", "groupId": "missing-group", "order": 0},
                {"path": "/rogue", "name": "Rogue", "groupId": "g1"}
            ],
            "noProject": {
                "sessionSort": "created",
                "pinnedSessionSort": "activity"
            }
        }))
        .unwrap();

        apply_snapshot(&mut state, reply, &mut live_projects).unwrap();
        assert!(state.loaded);
        assert_eq!(state.groups.len(), 2);
        assert_eq!(state.groups[0].id, "g1");
        assert_eq!(state.groups[1].id, "g2");
        assert!(!state.by_path.contains_key("/rogue"));
        assert_eq!(state.by_path["/a"].group_id.as_deref(), Some("g1"));
        assert_eq!(state.by_path["/a"].session_sort, LiveSessionSort::Name);
        assert_eq!(state.by_path["/b"].group_id, None);
        assert_eq!(live_projects[0].name, "Alpha Renamed");
        assert_eq!(state.no_project.session_sort, LiveSessionSort::Created);
        assert_eq!(
            state.no_project.pinned_session_sort,
            LivePinnedSort::Activity
        );

        state.disconnect();
        assert!(!state.loaded);
        assert!(state.groups.is_empty());
        assert!(state.by_path.is_empty());
        assert_eq!(state.no_project, NoProjectMeta::default());
    }
}
