//! Wire transport and snapshot reconciliation for live project lifecycle, groups, sorting, and renames.
use crate::{
    Workbench,
    host::live::projects::same_project_path,
    sidebar::{
        projects::{
            ArchiveConfirmState, ArchivedProject, LivePinnedSort, LiveSessionSort, NoProjectMeta,
            PendingOp, ProjectGroup, ProjectMeta, ProjectsMetaState, SortTarget,
            edit_model::{ProjectUpdatePatch, WireManagedMcpServer, WireProjectMcpOverview},
            project_error_label, valid_group_id, valid_group_name, valid_project_name,
        },
        session_is_running,
    },
    worktrees_live::icons::{ProjectIcon, decode_project_icon_image},
};
use gpui::{Context, PathPromptOptions};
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
    custom_name: bool,
    #[serde(default)]
    missing: bool,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    session_sort: Option<LiveSessionSort>,
    #[serde(default)]
    session_order: Vec<String>,
    #[serde(default)]
    order: Option<usize>,
    #[serde(default)]
    last_activity_at: Option<u64>,
    #[serde(default)]
    icon: Option<ProjectIcon>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    missing_folders: Vec<String>,
    #[serde(default)]
    repositories: Vec<super::ProjectRepository>,
    #[serde(default)]
    ignore_repositories: Vec<String>,
    #[serde(default)]
    suggested_folders: Vec<super::SuggestedFolder>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpBundleReply {
    action: String,
    overview: WireProjectMcpOverview,
    #[serde(default)]
    managed: Vec<WireManagedMcpServer>,
    #[serde(default)]
    managed_supported: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveCheckReply {
    action: String,
    #[serde(default)]
    active_sessions: usize,
    #[serde(default)]
    running_sessions: usize,
    #[serde(default)]
    running_work_count: usize,
    #[serde(default)]
    needs_confirm: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireNoProjectMeta {
    #[serde(default)]
    session_sort: Option<LiveSessionSort>,
    #[serde(default)]
    session_order: Vec<String>,
    #[serde(default)]
    pinned_session_sort: Option<LivePinnedSort>,
    #[serde(default)]
    pinned_session_order: Vec<String>,
    #[serde(default)]
    pinned_project_order: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotReply {
    action: String,
    #[serde(default)]
    group: Option<ProjectGroup>,
    #[serde(default)]
    project: Option<super::Project>,
    #[serde(default)]
    archived_path: Option<String>,
    groups: Vec<ProjectGroup>,
    projects: Vec<WireProjectMeta>,
    #[serde(default)]
    archived_projects: Vec<ArchivedProject>,
    no_project: WireNoProjectMeta,
}

enum LiveOpCommit {
    None,
    Unarchive(super::Project),
    Rescan {
        path: String,
        missing: bool,
        git: bool,
    },
}

struct ValidatedSnapshot {
    groups: Vec<ProjectGroup>,
    by_path: HashMap<String, ProjectMeta>,
    archived_projects: Vec<ArchivedProject>,
    no_project: NoProjectMeta,
    created_group_id: Option<String>,
    live_op: LiveOpCommit,
}

fn validate_snapshot(
    mut reply: SnapshotReply,
    op: Option<&PendingOp>,
    live: &super::Live,
) -> Result<ValidatedSnapshot, &'static str> {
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

    let mut seen_archived = HashSet::new();
    let mut seen_archived_handles = HashSet::new();
    let mut archived_projects = Vec::with_capacity(reply.archived_projects.len());
    for archived in reply.archived_projects {
        if archived.path.is_empty()
            || archived.handle.is_empty()
            || archived.handle.len() > 64
            || archived.archived_at >= 1_u64 << 53
            || !seen_archived.insert(archived.path.clone())
            || !seen_archived_handles.insert(archived.handle.clone())
        {
            return Err("conflict");
        }
        archived_projects.push(archived);
    }

    let mut seen_active = HashSet::new();
    for wire in &reply.projects {
        if wire.path.is_empty()
            || !seen_active.insert(wire.path.clone())
            || seen_archived.contains(&wire.path)
        {
            return Err("conflict");
        }
    }

    let live_op = match op {
        Some(PendingOp::ArchiveProject { path, .. }) => {
            if reply.archived_path.as_deref() != Some(path.as_str())
                || !seen_archived.contains(path)
                || seen_active.contains(path)
            {
                return Err("conflict");
            }
            // Removal happens once via `validated.archived_projects`.
            LiveOpCommit::None
        }
        Some(PendingOp::UnarchiveProject { path, .. }) => {
            let Some(restored) = reply.project.take() else {
                return Err("conflict");
            };
            if restored.path != *path
                || restored.handle().is_none()
                || !seen_active.contains(path)
                || seen_archived.contains(path)
            {
                return Err("conflict");
            }
            live.validate_add_project(&restored, |existing| seen_archived.contains(existing))?;
            LiveOpCommit::Unarchive(restored)
        }
        Some(PendingOp::RescanProject { path }) => {
            let Some(rescanned) = reply.project.take() else {
                return Err("conflict");
            };
            if rescanned.path != *path
                || !rescanned.valid()
                || live.project(path).is_none()
                || rescanned.handle() != live.project_handle(path)
                || !seen_active.contains(path)
                || seen_archived.contains(path)
            {
                return Err("conflict");
            }
            LiveOpCommit::Rescan {
                path: path.clone(),
                missing: rescanned.missing,
                git: rescanned.git,
            }
        }
        _ => LiveOpCommit::None,
    };

    let authorized_paths: HashSet<&str> = live
        .projects
        .iter()
        .map(|p| p.path.as_str())
        .filter(|path| !seen_archived.contains(*path))
        .collect();

    let mut by_path = HashMap::new();
    for wire in reply.projects {
        // Never register or display roots outside the authorized live catalog.
        let unarchived_target =
            matches!(&live_op, LiveOpCommit::Unarchive(restored) if restored.path == wire.path);
        if !authorized_paths.contains(wire.path.as_str()) && !unarchived_target {
            continue;
        }
        let group_id = wire
            .group_id
            .filter(|id| valid_group_ids.contains(id.as_str()));
        by_path.insert(
            wire.path,
            ProjectMeta {
                name: wire.name,
                custom_name: wire.custom_name,
                missing: wire.missing,
                group_id,
                session_sort: wire.session_sort.unwrap_or_default(),
                session_order: wire.session_order,
                order: wire.order,
                last_activity_at: wire.last_activity_at,
                icon: wire.icon,
                folders: wire.folders,
                missing_folders: wire.missing_folders,
                repositories: wire.repositories,
                ignore_repositories: wire.ignore_repositories,
                suggested_folders: wire.suggested_folders,
            },
        );
    }

    let pinned_project_order: Vec<String> = reply
        .no_project
        .pinned_project_order
        .into_iter()
        .filter(|entry| entry == "no-project" || by_path.contains_key(entry))
        .collect();

    Ok(ValidatedSnapshot {
        groups,
        by_path,
        archived_projects,
        no_project: NoProjectMeta {
            session_sort: reply.no_project.session_sort.unwrap_or_default(),
            session_order: reply.no_project.session_order,
            pinned_session_sort: reply.no_project.pinned_session_sort.unwrap_or_default(),
            pinned_session_order: reply.no_project.pinned_session_order,
            pinned_project_order,
        },
        created_group_id: reply.group.map(|g| g.id),
        live_op,
    })
}

fn commit_snapshot(
    validated: ValidatedSnapshot,
    state: &mut ProjectsMetaState,
    live: &mut super::Live,
) -> Option<String> {
    for archived in &validated.archived_projects {
        live.remove_project(&archived.path);
    }
    match validated.live_op {
        LiveOpCommit::None => {}
        LiveOpCommit::Unarchive(restored) => live.insert_validated_project(restored),
        LiveOpCommit::Rescan { path, missing, git } => {
            if let Some(current) = live.projects.iter_mut().find(|p| p.path == path) {
                current.missing = missing;
                current.git = git;
            }
        }
    }
    for project in &mut live.projects {
        if let Some(meta) = validated.by_path.get(&project.path) {
            if !meta.name.is_empty() {
                project.name = meta.name.clone();
            }
            project.custom_name = meta.custom_name;
            project.missing = meta.missing;
            project.folders = meta.folders.clone();
            project.missing_folders = meta.missing_folders.clone();
            project.repositories = meta.repositories.clone();
            project.ignore_repositories = meta.ignore_repositories.clone();
            project.suggested_folders = meta.suggested_folders.clone();
            if !meta.repositories.is_empty() {
                project.git = meta.repositories.iter().any(|r| r.git);
            }
        }
    }

    state.groups = validated.groups;
    state.by_path = validated.by_path;
    state.archived_projects = validated.archived_projects;
    state.no_project = validated.no_project;
    state.loaded = true;
    state.load_error = None;
    validated.created_group_id
}

fn apply_snapshot(
    state: &mut ProjectsMetaState,
    reply: SnapshotReply,
    op: Option<&PendingOp>,
    live: &mut super::Live,
) -> Result<Option<String>, &'static str> {
    let validated = validate_snapshot(reply, op, live)?;
    Ok(commit_snapshot(validated, state, live))
}

impl Workbench {
    /// Hard preconditions that prevent archiving regardless of user confirmation.
    pub(crate) fn project_archive_precondition_error(&self, path: &str) -> Option<&'static str> {
        let live = self.live.as_ref()?;
        let t = self.theme;
        if path.trim().is_empty() {
            return Some(t.tr("No project cannot be archived.", "无项目不可归档。"));
        }
        if !self.services_ready() {
            return Some(t.tr("Connect to local services first.", "请先连接本机服务。"));
        }
        if live.project_handle(path).is_none() {
            return Some(t.tr("Check the project and try again.", "请核对项目后重试。"));
        }
        if self.sidebar.projects.meta.has_pending_write() || live.project_pin_pending(path) {
            return Some(t.tr(
                "Wait for pending project changes to finish.",
                "请等待当前项目更改完成。",
            ));
        }
        None
    }

    fn local_project_archive_counts(&self, path: &str) -> (usize, usize, bool) {
        let mut active = 0usize;
        let mut running = 0usize;
        let mut has_drafts = false;
        for sess in &self.sessions {
            if sess.archived || sess.project != path {
                continue;
            }
            active += 1;
            if !sess.draft.trim().is_empty() {
                has_drafts = true;
            }
            if sess.waiting
                || session_is_running(sess)
                || sess.live.permissions > 0
                || sess.live.changing()
                || sess.live.archiving()
            {
                running += 1;
            }
        }
        (active, running, has_drafts)
    }

    fn sync_project_icon_images(&mut self, cx: &mut Context<Self>) {
        let meta = &mut self.sidebar.projects.meta;
        let valid_paths: HashSet<String> = meta.by_path.keys().cloned().collect();
        meta.icon_images.retain(|k, _| valid_paths.contains(k));
        meta.icon_data_urls.retain(|k, _| valid_paths.contains(k));

        let mut to_decode: Vec<(String, String)> = Vec::new();
        for (path, entry) in &meta.by_path {
            match &entry.icon {
                Some(ProjectIcon::Image {
                    data_url: Some(url),
                    ..
                }) => {
                    if meta.icon_data_urls.get(path).map(String::as_str) != Some(url.as_str()) {
                        meta.icon_data_urls.insert(path.clone(), url.clone());
                        meta.icon_images.remove(path);
                        to_decode.push((path.clone(), url.clone()));
                    }
                }
                _ => {
                    meta.icon_data_urls.remove(path);
                    meta.icon_images.remove(path);
                }
            }
        }
        if to_decode.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    let mut out = Vec::new();
                    for (path, url) in to_decode {
                        if let Some(img) = decode_project_icon_image(&url) {
                            out.push((path, url, img));
                        }
                    }
                    out
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                let mut changed = false;
                for (path, url, img) in decoded {
                    if app
                        .sidebar
                        .projects
                        .meta
                        .icon_data_urls
                        .get(&path)
                        .map(String::as_str)
                        == Some(url.as_str())
                    {
                        app.sidebar.projects.meta.icon_images.insert(path, img);
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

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

    pub(crate) fn save_live_project_edit(
        &mut self,
        path: &str,
        patch: ProjectUpdatePatch,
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
        if self.sidebar.projects.meta.has_pending_write() || patch.is_empty() {
            return false;
        }
        let Some((handle, previous_folders)) = self.live.as_ref().and_then(|live| {
            let project = live.project(path)?;
            Some((
                project.handle()?.to_owned(),
                project
                    .all_folders()
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            ))
        }) else {
            self.notice(
                t.tr("Check the project and try again.", "请核对项目后重试。"),
                cx,
            );
            return false;
        };
        let payload = patch.into_wire_payload(&handle);
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return false;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::EditProject {
                path: path.to_owned(),
                previous_folders,
            },
        );
        cx.notify();
        true
    }

    pub(crate) fn request_dialog_worktrees(
        &mut self,
        path: &str,
        changes: Option<serde_json::Map<String, Value>>,
        cx: &mut Context<Self>,
    ) {
        let write = changes.is_some();
        let token = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(path))
            .filter(|_| self.services_ready())
            .map(str::to_owned)
            .and_then(|handle| {
                let payload = match changes {
                    Some(changes) => {
                        json!({"action":"updateWorktreeSettings","handle":handle,"changes":changes})
                    }
                    None => json!({"action":"worktreeSettings","handle":handle}),
                };
                self.send_service("projects", 0, payload, cx)
            });
        if let Some(d) = self
            .sidebar
            .projects
            .edit_dialog
            .as_mut()
            .filter(|d| d.path == path)
            && let Some(state) = &mut d.worktrees
        {
            if write {
                state.saving_token = token;
                d.saving = token.is_some();
                d.submit_error = token
                    .is_none()
                    .then(|| project_error_label("request_failed", self.theme).to_owned());
            } else {
                state.loading_token = token;
                state.load_error = token.is_none().then(|| "request_failed".to_owned());
            }
        }
        if let Some(token) = token {
            self.sidebar.projects.meta.pending_ops.insert(
                token,
                PendingOp::ProjectWorktrees {
                    path: path.to_owned(),
                    write,
                },
            );
        }
        cx.notify();
    }

    pub(crate) fn load_live_project_skills(&mut self, path: &str, cx: &mut Context<Self>) {
        self.request_live_project_skills(path, None, cx);
    }

    pub(crate) fn request_live_project_skills(
        &mut self,
        path: &str,
        change: Option<(&[String], bool)>,
        cx: &mut Context<Self>,
    ) {
        if !self
            .sidebar
            .projects
            .edit_dialog
            .as_ref()
            .is_some_and(|d| d.path == path && d.skills.token.is_none())
        {
            return;
        }
        let token = self.live.as_ref().and_then(|live| live.project_handle(path))
            .filter(|_|self.services_ready()).map(str::to_owned).and_then(|handle| {
                let payload = match change {
                    None => json!({ "action": "skills", "handle": handle }),
                    Some((ids, enabled)) => json!({ "action":"toggleSkills", "handle":handle,"ids":ids,"enabled":enabled }),
                };
                self.send_service("projects", 0, payload, cx)
            });
        if let Some(d) = &mut self.sidebar.projects.edit_dialog {
            d.skills.token = token;
            d.skills.error = token
                .is_none()
                .then(|| project_error_label("request_failed", self.theme).to_owned());
        }
        if let Some(token) = token {
            self.sidebar.projects.meta.pending_ops.insert(
                token,
                PendingOp::ProjectSkills {
                    path: path.to_owned(),
                    write: change.is_some(),
                },
            );
        }
        cx.notify();
    }

    pub(crate) fn load_live_project_mcp(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(path))
            .map(str::to_owned)
        else {
            return;
        };
        let payload = json!({ "action": "mcp", "handle": handle });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        if let Some(dialog) = &mut self.sidebar.projects.edit_dialog
            && dialog.path == path
        {
            dialog.mcp.loading = true;
            dialog.mcp.error = None;
        }
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::LoadProjectMcp {
                path: path.to_owned(),
            },
        );
        cx.notify();
    }

    pub(crate) fn toggle_live_project_mcp(
        &mut self,
        path: &str,
        server_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            return;
        }
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(path))
            .map(str::to_owned)
        else {
            return;
        };
        let payload = json!({
            "action": "toggleMcp",
            "handle": handle,
            "serverId": server_id,
            "enabled": enabled,
        });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        if let Some(dialog) = &mut self.sidebar.projects.edit_dialog
            && dialog.path == path
        {
            dialog.mcp.busy_ids.insert(server_id.to_owned());
            dialog.mcp.error = None;
        }
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::ToggleProjectMcp {
                path: path.to_owned(),
                server_id: server_id.to_owned(),
            },
        );
        cx.notify();
    }

    pub(crate) fn allow_live_project_mcp_config(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(path))
            .map(str::to_owned)
        else {
            return;
        };
        let payload = json!({ "action": "allowMcpConfig", "handle": handle });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        if let Some(dialog) = &mut self.sidebar.projects.edit_dialog
            && dialog.path == path
        {
            dialog.mcp.allowing_consent = true;
            dialog.mcp.error = None;
        }
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::AllowProjectMcpConfig {
                path: path.to_owned(),
            },
        );
        cx.notify();
    }

    #[allow(dead_code)]
    pub(crate) fn set_live_session_sort(
        &mut self,
        target: SortTarget,
        sort: LiveSessionSort,
        cx: &mut Context<Self>,
    ) {
        self.set_live_session_sort_with_order(target, sort, None, cx);
    }

    pub(crate) fn set_live_session_sort_with_order(
        &mut self,
        target: SortTarget,
        sort: LiveSessionSort,
        order: Option<Vec<String>>,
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
        let mut payload = match &target {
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
        if let Some(order) = order
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("order".to_owned(), json!(order));
        }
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
        self.set_live_pinned_sort_with_order(sort, None, cx);
    }

    pub(crate) fn set_live_pinned_sort_with_order(
        &mut self,
        sort: LivePinnedSort,
        order: Option<Vec<String>>,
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
        let mut payload = json!({ "action": "setSessionSort", "target": "pinned", "sort": sort });
        if let Some(order) = order
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("order".to_owned(), json!(order));
        }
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

    pub(crate) fn set_live_pinned_project_order(
        &mut self,
        paths: &[String],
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
        if self.sidebar.projects.meta.has_pending_write() || paths.is_empty() {
            return;
        }
        let mut handles = Vec::with_capacity(paths.len());
        for path in paths {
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
            handles.push(handle);
        }
        let payload = json!({ "action": "setPinnedOrder", "handles": handles });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar
            .projects
            .meta
            .pending_ops
            .insert(token, PendingOp::SetPinnedOrder);
        cx.notify();
    }

    pub(crate) fn rescan_live_project(&mut self, path: &str, cx: &mut Context<Self>) {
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
        let payload = json!({ "action": "rescan", "handle": handle });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::RescanProject {
                path: path.to_owned(),
            },
        );
        cx.notify();
    }

    /// Upstream-parity archive entrypoint: queries host `archiveCheck`, archives
    /// immediately when idle, or opens the confirmation card when running work exists.
    pub(crate) fn request_archive_live_project(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(reason) = self.project_archive_precondition_error(path) {
            self.notice(reason, cx);
            return;
        }
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(path))
            .map(str::to_owned)
        else {
            return;
        };
        let (local_active, local_running, has_drafts) = self.local_project_archive_counts(path);
        if local_running > 0 || has_drafts {
            self.sidebar.projects.close_editor();
            self.sidebar.projects.confirm_archive = Some(ArchiveConfirmState {
                path: path.to_owned(),
                checking: true,
                active_sessions: local_active,
                running_sessions: local_running,
                running_work_count: 0,
                has_drafts,
            });
        }
        let payload = json!({ "action": "archiveCheck", "handle": handle });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::ArchiveCheck {
                path: path.to_owned(),
            },
        );
        cx.notify();
    }

    pub(crate) fn archive_live_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.send_archive_live_project(path, false, cx);
    }

    /// Confirmed force archive: stops running sessions/background work on the host and archives.
    pub(crate) fn force_archive_live_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.send_archive_live_project(path, true, cx);
    }

    fn send_archive_live_project(&mut self, path: &str, force: bool, cx: &mut Context<Self>) {
        if let Some(reason) = self.project_archive_precondition_error(path) {
            self.notice(reason, cx);
            return;
        }
        let Some((handle, name)) = self.live.as_ref().and_then(|live| {
            let project = live.project(path)?;
            Some((project.handle()?.to_owned(), project.name.clone()))
        }) else {
            return;
        };
        let payload = if force {
            json!({ "action": "archive", "handle": handle, "force": true })
        } else {
            json!({ "action": "archive", "handle": handle })
        };
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::ArchiveProject {
                path: path.to_owned(),
                name,
                force,
            },
        );
        cx.notify();
    }

    pub(crate) fn unarchive_live_project(&mut self, handle: &str, cx: &mut Context<Self>) {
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
        let Some((path, name)) = self
            .sidebar
            .projects
            .meta
            .archived_projects
            .iter()
            .find(|p| p.handle == handle)
            .map(|p| (p.path.clone(), p.name.clone()))
        else {
            self.notice(
                t.tr("Check the project and try again.", "请核对项目后重试。"),
                cx,
            );
            return;
        };
        let payload = json!({ "action": "unarchive", "handle": handle });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar.projects.meta.action_error = None;
        self.sidebar.projects.meta.pending_ops.insert(
            token,
            PendingOp::UnarchiveProject {
                path,
                name,
                handle: handle.to_owned(),
            },
        );
        cx.notify();
    }

    pub(crate) fn request_project_editors_list(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || !self.services_ready() {
            return;
        }
        if self.live_files.editors.loading || (!force && self.live_files.editors.loaded) {
            return;
        }
        let Some(token) = self.send_service("projects", 0, json!({ "action": "editorsList" }), cx)
        else {
            return;
        };
        self.live_files.editors.loading = true;
        self.sidebar
            .projects
            .meta
            .pending_ops
            .insert(token, PendingOp::EditorsList);
        cx.notify();
    }

    pub(crate) fn open_project_in_editor(
        &mut self,
        project_path: &str,
        editor_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || !self.services_ready() {
            return;
        }
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(project_path))
            .map(str::to_owned)
        else {
            return;
        };
        let payload = json!({
            "action": "editorsOpen",
            "handle": handle,
            "editorId": editor_id,
        });
        let Some(token) = self.send_service("projects", 0, payload, cx) else {
            return;
        };
        self.sidebar
            .projects
            .meta
            .pending_ops
            .insert(token, PendingOp::EditorsOpen);
        cx.notify();
    }

    pub(crate) fn choose_project_editor_app(
        &mut self,
        project_path: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || !self.services_ready() {
            return;
        }
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(&project_path))
            .map(str::to_owned)
        else {
            return;
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: cfg!(target_os = "macos"),
            multiple: false,
            prompt: Some(
                self.theme
                    .tr("Choose an application", "选择应用程序")
                    .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Ok(Some(paths))) = result
                    && let Some(picked) = paths.into_iter().next()
                    && !this.is_remote_workspace()
                    && this.services_ready()
                {
                    let payload = json!({
                        "action": "editorsChoose",
                        "handle": handle,
                        "programPath": picked.to_string_lossy().into_owned(),
                    });
                    if let Some(token) = this.send_service("projects", 0, payload, cx) {
                        this.sidebar
                            .projects
                            .meta
                            .pending_ops
                            .insert(token, PendingOp::EditorsChoose);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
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
                    apply_snapshot(&mut self.sidebar.projects.meta, reply, None, live)
                        .map_err(str::to_owned)
                });
            match parsed {
                Ok(_) => {
                    self.sidebar.projects.prune_stale_ui();
                    self.sync_project_icon_images(cx);
                }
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
        match &op {
            PendingOp::ProjectWorktrees { path, write } => {
                #[derive(Deserialize)]
                struct Reply {
                    path: String,
                    action: String,
                    #[serde(default)]
                    unsupported: bool,
                    settings: Option<crate::worktrees_live::settings::ProjectWorktreeSettings>,
                }
                let Some(d) = self
                    .sidebar
                    .projects
                    .edit_dialog
                    .as_mut()
                    .filter(|d| d.path == *path)
                else {
                    return;
                };
                let Some(s) = d.worktrees.as_mut().filter(|state| {
                    state.loading_token == Some(token) || state.saving_token == Some(token)
                }) else {
                    return;
                };
                if *write {
                    s.saving_token = None;
                    d.saving = false;
                } else {
                    s.loading_token = None;
                }
                let reply = result
                    .and_then(|value| {
                        serde_json::from_value::<Reply>(value)
                            .map_err(|_| "request_failed".to_owned())
                    })
                    .and_then(|r| {
                        if r.action != op.expected_action() || r.path != *path {
                            return Err("conflict".to_owned());
                        }
                        if !*write && r.unsupported {
                            return Ok(None);
                        }
                        r.settings
                            .map(Some)
                            .ok_or_else(|| "request_failed".to_owned())
                    });
                match reply {
                    Ok(Some(settings)) => {
                        s.apply_loaded(settings);
                        if *write {
                            // Only close the dialog after the independent project edit also succeeds.
                            self.submit_edit_project_dialog(cx);
                        }
                    }
                    Ok(None) => s.unsupported = true,
                    Err(code) if *write => {
                        d.submit_error = Some(project_error_label(&code, self.theme).to_owned())
                    }
                    Err(code) => s.load_error = Some(code),
                }
                cx.notify();
                return;
            }
            PendingOp::ProjectSkills { path, .. } => {
                if let Some(dialog) = &mut self.sidebar.projects.edit_dialog
                    && dialog.path == *path
                    && dialog.skills.token == Some(token)
                {
                    dialog
                        .skills
                        .receive(path, op.expected_action(), result, self.theme);
                }
                cx.notify();
                return;
            }
            PendingOp::LoadProjectMcp { path }
            | PendingOp::ToggleProjectMcp { path, .. }
            | PendingOp::AllowProjectMcpConfig { path } => {
                let expected = op.expected_action();
                let parsed = result
                    .and_then(|v| {
                        serde_json::from_value::<McpBundleReply>(v)
                            .map_err(|_| "request_failed".to_owned())
                    })
                    .and_then(|reply| {
                        if reply.action == expected {
                            Ok(reply)
                        } else {
                            Err("conflict".to_owned())
                        }
                    });
                let path_owned = path.clone();
                if let Some(dialog) = &mut self.sidebar.projects.edit_dialog
                    && dialog.path == path_owned
                {
                    match &op {
                        PendingOp::LoadProjectMcp { .. } => dialog.mcp.loading = false,
                        PendingOp::ToggleProjectMcp { server_id, .. } => {
                            dialog.mcp.busy_ids.remove(server_id);
                        }
                        PendingOp::AllowProjectMcpConfig { .. } => {
                            dialog.mcp.allowing_consent = false;
                        }
                        _ => {}
                    }
                    match parsed {
                        Ok(reply) => {
                            dialog.mcp.apply_bundle(
                                reply.overview,
                                reply.managed,
                                reply.managed_supported,
                            );
                            if matches!(op, PendingOp::AllowProjectMcpConfig { .. }) {
                                self.notice(
                                    self.theme.tr(
                                        "Project config MCP servers allowed.",
                                        "已允许此项目的配置文件 MCP 服务。",
                                    ),
                                    cx,
                                );
                            }
                        }
                        Err(code) => {
                            dialog.mcp.error =
                                Some(project_error_label(&code, self.theme).to_owned());
                        }
                    }
                }
                cx.notify();
                return;
            }
            PendingOp::EditorsList | PendingOp::EditorsOpen | PendingOp::EditorsChoose => {
                #[derive(Deserialize)]
                struct ProjectEditorsReply {
                    action: String,
                    #[serde(default)]
                    editors: Option<Vec<crate::files_live::ExternalEditor>>,
                    #[serde(default)]
                    last: Option<String>,
                }
                let expected = op.expected_action();
                if matches!(op, PendingOp::EditorsList) {
                    self.live_files.editors.loading = false;
                }
                match result {
                    Ok(value) => {
                        if let Ok(reply) = serde_json::from_value::<ProjectEditorsReply>(value)
                            && reply.action == expected
                        {
                            if let Some(editors) = reply.editors {
                                self.live_files.editors.editors = editors;
                                self.live_files.editors.loaded = true;
                            }
                            if reply.last.is_some() || matches!(op, PendingOp::EditorsList) {
                                self.live_files.editors.last = reply.last;
                            }
                        } else if matches!(op, PendingOp::EditorsList) {
                            self.live_files.editors.loaded = true;
                        }
                    }
                    Err(code) => {
                        if matches!(op, PendingOp::EditorsList) {
                            self.live_files.editors.loaded = true;
                        } else {
                            self.notice(crate::host::live::label(&code, self.theme), cx);
                        }
                    }
                }
                cx.notify();
                return;
            }
            _ => {}
        }
        if let PendingOp::ArchiveCheck { path } = op {
            let (local_active, local_running, has_drafts) =
                self.local_project_archive_counts(&path);
            match result
                .and_then(|v| {
                    serde_json::from_value::<ArchiveCheckReply>(v)
                        .map_err(|_| "request_failed".to_owned())
                })
                .and_then(|r| {
                    if r.action == "archiveCheck" {
                        Ok(r)
                    } else {
                        Err("conflict".to_owned())
                    }
                }) {
                Ok(reply) if !reply.needs_confirm && local_running == 0 && !has_drafts => {
                    self.sidebar.projects.confirm_archive = None;
                    self.archive_live_project(&path, cx);
                }
                Ok(reply) => {
                    self.sidebar.projects.close_editor();
                    self.sidebar.projects.confirm_archive = Some(ArchiveConfirmState {
                        path,
                        checking: false,
                        active_sessions: reply.active_sessions.max(local_active),
                        running_sessions: reply.running_sessions.max(local_running),
                        running_work_count: reply.running_work_count,
                        has_drafts,
                    });
                }
                Err(_) => {
                    // Fail safe: if host running-work check failed, ask confirmation before stopping.
                    self.sidebar.projects.close_editor();
                    self.sidebar.projects.confirm_archive = Some(ArchiveConfirmState {
                        path,
                        checking: false,
                        active_sessions: local_active,
                        running_sessions: local_running.max(1),
                        running_work_count: 0,
                        has_drafts,
                    });
                }
            }
            cx.notify();
            return;
        }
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
                apply_snapshot(&mut self.sidebar.projects.meta, reply, Some(&op), live)
                    .map_err(str::to_owned)
            });

        match outcome {
            Ok(created_group_id) => {
                self.sidebar.projects.meta.action_error = None;
                let t = self.theme;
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
                    PendingOp::EditProject {
                        path,
                        previous_folders,
                    } => {
                        // A shared folder can still be a project's primary path after an edit.
                        if let Some(active) = self.sessions.get_mut(self.active)
                            && active.is_draft()
                            && previous_folders
                                .iter()
                                .any(|folder| same_project_path(&active.project, folder))
                            && self.live.as_ref().is_some_and(|live| {
                                live.project_for_folder(&active.project).is_none()
                            })
                        {
                            active.project = path.clone();
                        }
                        self.sidebar.projects.edit_dialog = None;
                        self.notice(t.tr("Project settings saved.", "已保存项目设置。"), cx);
                    }
                    PendingOp::MoveProject {
                        group_id: Some(gid),
                        ..
                    } => {
                        self.sidebar.projects.collapsed_groups.remove(&gid);
                    }
                    PendingOp::ArchiveProject { path, name, .. } => {
                        if self
                            .sidebar
                            .projects
                            .confirm_archive
                            .as_ref()
                            .is_some_and(|c| c.path == path)
                        {
                            self.sidebar.projects.confirm_archive = None;
                        }
                        self.sidebar.close_popups();
                        let msg = if t.zh {
                            format!("已归档「{name}」，可随时在「已归档」中恢复。")
                        } else {
                            format!("Archived “{name}”. Restore any time from Archived.")
                        };
                        self.notice(msg, cx);
                    }
                    PendingOp::UnarchiveProject { path, name, .. } => {
                        if let Some(gid) = self
                            .sidebar
                            .projects
                            .meta
                            .group_id_of(&path)
                            .map(str::to_owned)
                        {
                            self.sidebar.projects.collapsed_groups.remove(&gid);
                        }
                        let msg = if t.zh {
                            format!("已恢复项目「{name}」。")
                        } else {
                            format!("Restored “{name}”.")
                        };
                        self.notice(msg, cx);
                    }
                    PendingOp::RescanProject { path } => {
                        let refresh_mcp = self
                            .sidebar
                            .projects
                            .edit_dialog
                            .as_mut()
                            .filter(|d| d.path == path)
                            .map(|d| {
                                d.rescanning = false;
                            })
                            .is_some();
                        if refresh_mcp {
                            self.load_live_project_mcp(&path, cx);
                            self.load_live_project_skills(&path, cx);
                        }
                        self.notice(
                            t.tr("Project repositories rescanned.", "已完成项目仓库扫描。"),
                            cx,
                        );
                    }
                    _ => {}
                }
                self.sidebar.projects.prune_stale_ui();
                self.sync_project_icon_images(cx);
                if self.sidebar.projects.meta.reload_needed {
                    self.sidebar.projects.meta.reload_needed = false;
                    self.load_live_projects_meta(cx);
                }
            }
            Err(code) => {
                if code == "session_busy"
                    && let PendingOp::ArchiveProject {
                        path, force: false, ..
                    } = op
                {
                    let (local_active, local_running, has_drafts) =
                        self.local_project_archive_counts(&path);
                    self.sidebar.projects.close_editor();
                    self.sidebar.projects.confirm_archive = Some(ArchiveConfirmState {
                        path,
                        checking: false,
                        active_sessions: local_active,
                        running_sessions: local_running,
                        running_work_count: 1,
                        has_drafts,
                    });
                    cx.notify();
                    return;
                }
                let message = project_error_label(&code, self.theme);
                if let PendingOp::EditProject { path, .. } = &op
                    && let Some(dialog) = &mut self.sidebar.projects.edit_dialog
                    && dialog.path == *path
                {
                    dialog.saving = false;
                    dialog.submit_error = Some(message.to_owned());
                } else if let PendingOp::RescanProject { path } = &op
                    && let Some(dialog) = &mut self.sidebar.projects.edit_dialog
                    && dialog.path == *path
                {
                    dialog.rescanning = false;
                    dialog.submit_error = Some(message.to_owned());
                }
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
    use crate::host::live::{Live, Project};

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
    fn snapshot_ignores_unlisted_roots_sanitizes_groups_and_revokes_archived() {
        let mut live = Live::default();
        live.update_project_catalog(vec![
            live_project("/a", "Alpha"),
            live_project("/b", "Beta"),
            live_project("/archived", "Old"),
        ])
        .unwrap();
        let mut state = ProjectsMetaState::default();
        let reply: SnapshotReply = serde_json::from_value(json!({
            "action": "list",
            "groups": [
                {"id": "g2", "name": "Second", "order": 1},
                {"id": "g1", "name": "First", "order": 0}
            ],
            "projects": [
                {
                    "path": "/a",
                    "name": "Alpha Renamed",
                    "groupId": "g1",
                    "sessionSort": "name",
                    "order": 1,
                    "icon": {"kind": "icon", "value": "rocket", "color": "blue"}
                },
                {"path": "/b", "name": "Beta", "groupId": "missing-group", "order": 0},
                {"path": "/rogue", "name": "Rogue", "groupId": "g1"}
            ],
            "archivedProjects": [
                {"path": "/archived", "name": "Old", "missing": false, "archivedAt": 500, "handle": "arch-1"}
            ],
            "noProject": {
                "sessionSort": "created",
                "pinnedSessionSort": "activity",
                "pinnedProjectOrder": ["/b", "/rogue", "/a"]
            }
        }))
        .unwrap();

        apply_snapshot(&mut state, reply, None, &mut live).unwrap();
        assert!(state.loaded);
        assert_eq!(state.groups.len(), 2);
        assert_eq!(state.groups[0].id, "g1");
        assert_eq!(state.groups[1].id, "g2");
        assert!(!state.by_path.contains_key("/rogue"));
        assert!(!live.projects.iter().any(|p| p.path == "/archived"));
        assert_eq!(state.archived_projects.len(), 1);
        assert_eq!(state.archived_projects[0].path, "/archived");
        assert_eq!(state.by_path["/a"].group_id.as_deref(), Some("g1"));
        assert_eq!(state.by_path["/a"].session_sort, LiveSessionSort::Name);
        assert_eq!(
            state.by_path["/a"].icon,
            Some(ProjectIcon::Icon {
                value: "rocket".into(),
                color: Some("blue".into())
            })
        );
        assert_eq!(state.by_path["/b"].group_id, None);
        assert_eq!(live.projects[0].name, "Alpha Renamed");
        assert_eq!(state.no_project.session_sort, LiveSessionSort::Created);
        assert_eq!(
            state.no_project.pinned_session_sort,
            LivePinnedSort::Activity
        );
        assert_eq!(state.no_project.pinned_project_order, ["/b", "/a"]);

        state.disconnect();
        assert!(!state.loaded);
        assert!(state.groups.is_empty());
        assert!(state.by_path.is_empty());
        assert!(state.archived_projects.is_empty());
        assert_eq!(state.no_project, NoProjectMeta::default());
    }

    #[test]
    fn invalid_trailing_entries_and_mismatched_ops_preserve_prior_live_and_meta() {
        let pinned_alpha: Project = serde_json::from_value(json!({
            "path": "/a", "name": "Alpha", "missing": false, "git": false,
            "handle": "h-a", "pinnedAt": 42
        }))
        .unwrap();
        let mut live = Live::default();
        live.update_project_catalog(vec![pinned_alpha, live_project("/b", "Beta")])
            .unwrap();
        let mut state = ProjectsMetaState::default();
        let seed: SnapshotReply = serde_json::from_value(json!({
            "action": "list",
            "groups": [{"id": "g1", "name": "Core", "order": 0}],
            "projects": [
                {"path": "/a", "name": "Alpha", "groupId": "g1", "sessionSort": "name"},
                {"path": "/b", "name": "Beta"}
            ],
            "archivedProjects": [],
            "noProject": {"pinnedProjectOrder": ["/a"]}
        }))
        .unwrap();
        apply_snapshot(&mut state, seed, None, &mut live).unwrap();

        let bad_cases: Vec<(Option<PendingOp>, Value)> = vec![
            // Trailing invalid archived entry must not remove earlier /b from live.
            (
                None,
                json!({
                    "action": "list",
                    "groups": [],
                    "projects": [{"path": "/a", "name": "Changed"}],
                    "archivedProjects": [
                        {"path": "/b", "name": "Beta", "missing": false, "archivedAt": 10, "handle": "ok"},
                        {"path": "/b", "name": "Dup", "missing": false, "archivedAt": 11, "handle": "ok2"}
                    ],
                    "noProject": {}
                }),
            ),
            // Active/archive intersection must fail atomically.
            (
                Some(PendingOp::ArchiveProject {
                    path: "/a".into(),
                    name: "Alpha".into(),
                    force: false,
                }),
                json!({
                    "action": "archive",
                    "archivedPath": "/a",
                    "groups": [],
                    "projects": [{"path": "/a", "name": "Alpha"}, {"path": "/b", "name": "Beta"}],
                    "archivedProjects": [
                        {"path": "/a", "name": "Alpha", "missing": false, "archivedAt": 20, "handle": "arch-a"}
                    ],
                    "noProject": {}
                }),
            ),
            // Rescan missing target project or returning wrong project must fail.
            (
                Some(PendingOp::RescanProject { path: "/a".into() }),
                json!({
                    "action": "rescan",
                    "groups": [],
                    "projects": [{"path": "/a", "name": "Alpha"}, {"path": "/b", "name": "Beta"}],
                    "archivedProjects": [],
                    "noProject": {}
                }),
            ),
            (
                Some(PendingOp::RescanProject { path: "/a".into() }),
                json!({
                    "action": "rescan",
                    "project": {"path": "/b", "name": "Beta", "missing": true, "git": true, "handle": "h-Beta", "pinnedAt": null},
                    "groups": [],
                    "projects": [{"path": "/a", "name": "Alpha"}, {"path": "/b", "name": "Beta"}],
                    "archivedProjects": [],
                    "noProject": {}
                }),
            ),
            // Unarchive with trailing duplicate active entry must not add /c to live.
            (
                Some(PendingOp::UnarchiveProject {
                    path: "/c".into(),
                    name: "C".into(),
                    handle: "arch-c".into(),
                }),
                json!({
                    "action": "unarchive",
                    "project": {"path": "/c", "name": "C", "missing": false, "git": true, "handle": "h-c", "pinnedAt": null},
                    "groups": [],
                    "projects": [
                        {"path": "/a", "name": "Alpha"},
                        {"path": "/c", "name": "C"},
                        {"path": "/c", "name": "Dup"}
                    ],
                    "archivedProjects": [],
                    "noProject": {}
                }),
            ),
        ];

        for (op, payload) in bad_cases {
            let reply: SnapshotReply = serde_json::from_value(payload).unwrap();
            assert!(apply_snapshot(&mut state, reply, op.as_ref(), &mut live).is_err());
            assert_eq!(live.projects.len(), 2);
            assert_eq!(live.project("/a").unwrap().name, "Alpha");
            assert_eq!(live.project("/a").unwrap().pinned_at(), Some(42));
            assert!(!live.project("/a").unwrap().git);
            assert!(live.project("/b").is_some());
            assert!(live.project("/c").is_none());
            assert_eq!(state.groups.len(), 1);
            assert_eq!(state.by_path["/a"].group_id.as_deref(), Some("g1"));
            assert_eq!(state.no_project.pinned_project_order, ["/a"]);
        }

        // Valid rescan commits target git/missing update.
        let rescan_ok: SnapshotReply = serde_json::from_value(json!({
            "action": "rescan",
            "project": {"path": "/a", "name": "Alpha", "missing": false, "git": true, "handle": "h-a", "pinnedAt": 42},
            "groups": [{"id": "g1", "name": "Core", "order": 0}],
            "projects": [
                {"path": "/a", "name": "Alpha", "groupId": "g1", "sessionSort": "name"},
                {"path": "/b", "name": "Beta"}
            ],
            "archivedProjects": [],
            "noProject": {"pinnedProjectOrder": ["/a"]}
        }))
        .unwrap();
        let rescan_op = PendingOp::RescanProject { path: "/a".into() };
        apply_snapshot(&mut state, rescan_ok, Some(&rescan_op), &mut live).unwrap();
        assert!(live.project("/a").unwrap().git);
        assert_eq!(live.project("/a").unwrap().pinned_at(), Some(42));

        // Force-archive commits archived project and removes it from live catalog.
        let check_reply: ArchiveCheckReply = serde_json::from_value(json!({
            "action": "archiveCheck",
            "activeSessions": 3,
            "runningSessions": 1,
            "runningWorkCount": 2,
            "needsConfirm": true
        }))
        .unwrap();
        assert!(check_reply.needs_confirm);
        assert_eq!(check_reply.active_sessions, 3);
        assert_eq!(check_reply.running_sessions, 1);
        assert_eq!(check_reply.running_work_count, 2);

        let force_archive_ok: SnapshotReply = serde_json::from_value(json!({
            "action": "archive",
            "archivedPath": "/a",
            "groups": [{"id": "g1", "name": "Core", "order": 0}],
            "projects": [{"path": "/b", "name": "Beta"}],
            "archivedProjects": [
                {"path": "/a", "name": "Alpha", "missing": false, "archivedAt": 999, "handle": "arch-a"}
            ],
            "noProject": {"pinnedProjectOrder": []}
        }))
        .unwrap();
        let force_op = PendingOp::ArchiveProject {
            path: "/a".into(),
            name: "Alpha".into(),
            force: true,
        };
        apply_snapshot(&mut state, force_archive_ok, Some(&force_op), &mut live).unwrap();
        assert!(live.project("/a").is_none());
        assert_eq!(state.archived_projects.len(), 1);
        assert_eq!(state.archived_projects[0].path, "/a");
    }

    #[test]
    fn snapshot_reconciles_multi_root_folders_missing_folders_repos_and_suggestions() {
        let mut live = Live::default();
        live.update_project_catalog(vec![live_project("/work/alpha", "Alpha")])
            .unwrap();
        let mut state = ProjectsMetaState::default();
        let reply: SnapshotReply = serde_json::from_value(json!({
            "action": "list",
            "groups": [],
            "projects": [{
                "path": "/work/alpha",
                "name": "Alpha",
                "customName": true,
                "missing": false,
                "folders": ["/work/alpha", "/work/shared", "/work/gone"],
                "missingFolders": ["/work/gone"],
                "repositories": [
                    { "path": "/work/alpha", "name": "alpha", "source": "root", "git": false },
                    { "path": "/work/alpha/packages/api", "name": "api", "source": "discovered", "git": true },
                    { "path": "/work/shared", "name": "shared", "source": "added", "git": false }
                ],
                "ignoreRepositories": ["packages/legacy"],
                "suggestedFolders": [
                    { "path": "/work/docs", "name": "docs" }
                ]
            }],
            "archivedProjects": [],
            "noProject": {}
        }))
        .unwrap();

        apply_snapshot(&mut state, reply, None, &mut live).expect("apply multi-root snapshot");
        let proj = live.project("/work/alpha").expect("alpha project");
        assert!(proj.custom_name);
        assert!(proj.git);
        assert_eq!(
            proj.all_folders(),
            vec!["/work/alpha", "/work/shared", "/work/gone"]
        );
        assert_eq!(proj.added_folders(), vec!["/work/shared", "/work/gone"]);
        assert!(proj.is_folder_missing("/work/gone"));
        assert!(!proj.is_folder_missing("/work/shared"));
        assert_eq!(proj.repositories.len(), 3);
        assert_eq!(proj.ignore_repositories, vec!["packages/legacy".to_owned()]);
        assert_eq!(proj.suggested_folders.len(), 1);
        assert_eq!(
            live.project_for_folder("/work/shared")
                .map(|p| p.path.as_str()),
            Some("/work/alpha")
        );

        let meta = state.by_path.get("/work/alpha").expect("alpha meta");
        assert_eq!(meta.folders.len(), 3);
        assert_eq!(meta.missing_folders, vec!["/work/gone".to_owned()]);
    }
}
