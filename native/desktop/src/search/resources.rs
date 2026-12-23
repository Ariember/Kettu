//! Live Bots, Tasks, Workflows, Artifacts and Routines integration for Ctrl+K global search.
//! Reuses loaded live business state for Bots, Artifacts and Routines directly, and reads
//! lightweight whitelisted Tasks and Workflows projections through the `search` service.
use std::{
    collections::{HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    time::{SystemTime, UNIX_EPOCH},
};

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    artifacts_live::{ArtifactSummary, format_relative_time},
    bots_live::{LiveBot, LiveBotMode, build_edit_payload},
    routines_live::{LiveView, WireRoutine, WireRun},
    ui::Theme,
};

use super::{
    global::{EntryKind, GlobalScope, GlobalTarget, LeadingVisual, SearchCandidate},
    index::{collapse_whitespace, fold_str},
};

const MAX_RESOURCE_ITEMS: usize = 200;
const MAX_ID_CHARS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResourceKind {
    Bots,
    Tasks,
    Workflows,
    Artifacts,
    Routines,
}

impl ResourceKind {
    const ALL: [Self; 5] = [
        Self::Bots,
        Self::Tasks,
        Self::Workflows,
        Self::Artifacts,
        Self::Routines,
    ];

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Bots => t.tr("Bots", "Bot"),
            Self::Tasks => t.tr("Tasks", "需求"),
            Self::Workflows => t.tr("Workflows", "工作流"),
            Self::Artifacts => t.tr("Artifacts", "产物"),
            Self::Routines => t.tr("Routines", "定时任务"),
        }
    }

    pub(super) fn for_scope(scope: GlobalScope) -> &'static [Self] {
        match scope {
            GlobalScope::All => &Self::ALL,
            GlobalScope::Bots => &[Self::Bots],
            GlobalScope::Tasks => &[Self::Tasks],
            GlobalScope::Workflows => &[Self::Workflows],
            GlobalScope::Artifacts => &[Self::Artifacts],
            GlobalScope::Routines => &[Self::Routines],
            GlobalScope::Sessions
            | GlobalScope::Conversations
            | GlobalScope::Projects
            | GlobalScope::Settings => &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResourceBanner {
    Connecting(ResourceKind),
    Offline(ResourceKind),
    Loading(ResourceKind),
    LoadingMore,
    Unsupported(ResourceKind),
    Failed(Vec<ResourceKind>),
    Truncated(ResourceKind),
}

impl ResourceBanner {
    pub(super) fn retryable(&self) -> bool {
        matches!(self, Self::Failed(_))
    }

    pub(super) fn replaces_empty(&self) -> bool {
        matches!(
            self,
            Self::Connecting(_)
                | Self::Offline(_)
                | Self::Loading(_)
                | Self::Unsupported(_)
                | Self::Failed(_)
        )
    }

    pub(super) fn label_for(&self, t: Theme, remote: bool) -> String {
        match self {
            Self::Connecting(_) => {
                if remote {
                    t.tr("Connecting to remote computer…", "正在连接远程电脑…")
                        .to_owned()
                } else {
                    t.tr("Connecting to local services…", "正在连接本机服务…")
                        .to_owned()
                }
            }
            Self::Offline(kind) => {
                if t.zh {
                    if remote {
                        format!("请先重新连接远程电脑后再搜索{}。", kind.label(t))
                    } else {
                        format!("请重新连接本机服务后再搜索{}。", kind.label(t))
                    }
                } else {
                    format!("Reconnect to search {}.", kind.label(t))
                }
            }
            Self::Loading(kind) => {
                if t.zh {
                    format!("正在加载{}…", kind.label(t))
                } else {
                    format!("Loading {}…", kind.label(t))
                }
            }
            Self::LoadingMore => t
                .tr("Loading more workspace results…", "正在加载更多工作区结果…")
                .to_owned(),
            Self::Unsupported(kind) => {
                if t.zh {
                    format!("此主机暂不支持{}。", kind.label(t))
                } else {
                    format!("{} are not available on this host.", kind.label(t))
                }
            }
            Self::Failed(kinds) => {
                if kinds.len() == 1 {
                    let name = kinds[0].label(t);
                    if t.zh {
                        format!("未能加载{name}。")
                    } else {
                        format!("Could not load {name}.")
                    }
                } else {
                    let sep = t.tr(", ", "、");
                    let names: Vec<&str> = kinds.iter().map(|k| k.label(t)).collect();
                    if t.zh {
                        format!("部分分类加载失败：{}。", names.join(sep))
                    } else {
                        format!("Some categories could not be loaded: {}.", names.join(sep))
                    }
                }
            }
            Self::Truncated(kind) => {
                if t.zh {
                    format!("仅显示前 {MAX_RESOURCE_ITEMS} 条{}。", kind.label(t))
                } else {
                    format!("Showing the first {MAX_RESOURCE_ITEMS} {}.", kind.label(t))
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn label(&self, t: Theme) -> String {
        self.label_for(t, false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct TaskResource {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) workflow_name: String,
    pub(super) project_name: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) status: String,
    pub(super) running: bool,
    pub(super) needs_you: bool,
    pub(super) error: bool,
    pub(super) pinned: bool,
    pub(super) updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WorkflowResource {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) step_count: usize,
    pub(super) approval: String,
    pub(super) enabled: bool,
    pub(super) usable: bool,
    pub(super) added_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceSection<T> {
    items: Vec<T>,
    truncated: bool,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourcesReply {
    action: String,
    tasks: Option<ResourceSection<TaskResource>>,
    workflows: Option<ResourceSection<WorkflowResource>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirtyPush {
    event: String,
    kind: String,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn valid_line(text: &str) -> bool {
    !text.trim().is_empty() && !text.chars().any(char::is_control)
}

fn valid_opt_line(text: Option<&str>) -> bool {
    text.is_none_or(valid_line)
}

fn validate_tasks(section: &ResourceSection<TaskResource>) -> bool {
    if section.items.len() > MAX_RESOURCE_ITEMS {
        return false;
    }
    if section.error.is_some() && !section.items.is_empty() {
        return false;
    }
    let mut seen = HashSet::with_capacity(section.items.len());
    section.items.iter().all(|item| {
        valid_id(&item.id)
            && seen.insert(item.id.as_str())
            && valid_line(&item.title)
            && valid_line(&item.workflow_name)
            && valid_opt_line(item.project_name.as_deref())
            && valid_opt_line(item.branch.as_deref())
            && matches!(
                item.status.as_str(),
                "running" | "done" | "dropped" | "cancelled"
            )
            && item.updated_at >= 0
    })
}

fn validate_workflows(section: &ResourceSection<WorkflowResource>) -> bool {
    if section.items.len() > MAX_RESOURCE_ITEMS {
        return false;
    }
    if section.error.is_some() && !section.items.is_empty() {
        return false;
    }
    let mut seen = HashSet::with_capacity(section.items.len());
    section.items.iter().all(|item| {
        valid_id(&item.id)
            && seen.insert(item.id.as_str())
            && valid_line(&item.name)
            && valid_opt_line(item.description.as_deref())
            && matches!(
                item.approval.as_str(),
                "approved" | "pending" | "changed" | "official"
            )
            && item.added_at >= 0
    })
}

pub(super) struct ResourceSlot<T> {
    pub(super) items: Vec<T>,
    pub(super) loaded: bool,
    pub(super) dirty: bool,
    pub(super) truncated: bool,
    pub(super) error: Option<String>,
}

impl<T> Default for ResourceSlot<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            loaded: false,
            dirty: false,
            truncated: false,
            error: None,
        }
    }
}

impl<T> ResourceSlot<T> {
    fn apply(&mut self, section: ResourceSection<T>) {
        self.dirty = false;
        if let Some(code) = section.error {
            self.error = Some(code);
            if !self.loaded {
                self.items.clear();
                self.truncated = false;
            }
        } else {
            self.items = section.items;
            self.truncated = section.truncated;
            self.loaded = true;
            self.error = None;
        }
    }

    fn fail(&mut self, code: String) {
        self.dirty = false;
        self.error = Some(code);
        if !self.loaded {
            self.items.clear();
            self.truncated = false;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingResources {
    id: usize,
    token: u32,
    tasks: bool,
    workflows: bool,
}

#[derive(Default)]
pub(super) struct LiveResources {
    bound_row: Option<usize>,
    last_zh: Option<bool>,
    pending: Option<PendingResources>,
    pub(super) tasks: ResourceSlot<TaskResource>,
    pub(super) workflows: ResourceSlot<WorkflowResource>,
    pub(super) revision: u64,
}

impl LiveResources {
    pub(super) fn disconnect(&mut self) {
        *self = Self::default();
    }

    pub(super) fn clear_errors_for_reopen(&mut self) {
        let mut changed = false;
        if self.tasks.error.take().is_some() {
            if self.tasks.loaded {
                self.tasks.dirty = true;
            }
            changed = true;
        }
        if self.workflows.error.take().is_some() {
            if self.workflows.loaded {
                self.workflows.dirty = true;
            }
            changed = true;
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(super) fn switch_row(&mut self, row: usize) {
        if self.bound_row == Some(row) {
            return;
        }
        self.bound_row = Some(row);
        self.pending = None;
        self.tasks = ResourceSlot::default();
        self.workflows = ResourceSlot::default();
        self.revision = self.revision.wrapping_add(1);
    }

    pub(super) fn sync_locale(&mut self, zh: bool) {
        if self.last_zh == Some(zh) {
            return;
        }
        let changed = self.last_zh.is_some();
        self.last_zh = Some(zh);
        if changed && (self.workflows.loaded || self.workflows.error.is_some()) {
            self.workflows.dirty = true;
            self.workflows.error = None;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(super) fn is_tasks_loading(&self) -> bool {
        self.pending.is_some_and(|p| p.tasks)
    }

    pub(super) fn is_workflows_loading(&self) -> bool {
        self.pending.is_some_and(|p| p.workflows)
    }

    fn needs_fetch(&self, want_tasks: bool, want_workflows: bool) -> (bool, bool) {
        let pending_tasks = self.is_tasks_loading();
        let pending_workflows = self.is_workflows_loading();
        let tasks = want_tasks
            && !pending_tasks
            && (self.tasks.dirty || (!self.tasks.loaded && self.tasks.error.is_none()));
        let workflows = want_workflows
            && !pending_workflows
            && (self.workflows.dirty || (!self.workflows.loaded && self.workflows.error.is_none()));
        (tasks, workflows)
    }

    pub(super) fn receive(
        &mut self,
        id: usize,
        token: u32,
        active_row: usize,
        result: Result<Value, String>,
    ) -> bool {
        if token == 0 {
            let Ok(val) = result else {
                return false;
            };
            let Ok(push) = serde_json::from_value::<DirtyPush>(val) else {
                return false;
            };
            if push.event != "resourcesDirty" {
                return false;
            }
            match push.kind.as_str() {
                "tasks" => {
                    self.tasks.dirty = true;
                    self.revision = self.revision.wrapping_add(1);
                    return true;
                }
                "workflows" => {
                    self.workflows.dirty = true;
                    self.revision = self.revision.wrapping_add(1);
                    return true;
                }
                _ => return false,
            }
        }

        let Some(pending) = self.pending else {
            return false;
        };
        if (id, token) != (pending.id, pending.token) {
            return false;
        }
        self.pending = None;
        if id != active_row {
            return true;
        }

        match result {
            Ok(val) => {
                let parsed = serde_json::from_value::<ResourcesReply>(val)
                    .ok()
                    .filter(|r| {
                        r.action == "resources"
                            && r.tasks.is_some() == pending.tasks
                            && r.workflows.is_some() == pending.workflows
                            && r.tasks.as_ref().is_none_or(validate_tasks)
                            && r.workflows.as_ref().is_none_or(validate_workflows)
                    });
                if let Some(reply) = parsed {
                    if let Some(tasks) = reply.tasks {
                        self.tasks.apply(tasks);
                    }
                    if let Some(workflows) = reply.workflows {
                        self.workflows.apply(workflows);
                    }
                } else {
                    if pending.tasks {
                        self.tasks.fail("bad_reply".into());
                    }
                    if pending.workflows {
                        self.workflows.fail("bad_reply".into());
                    }
                }
            }
            Err(code) => {
                if pending.tasks {
                    self.tasks.fail(code.clone());
                }
                if pending.workflows {
                    self.workflows.fail(code);
                }
            }
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct LiveResourcesStamp {
    resources_revision: u64,
    bots_hash: u64,
    artifacts_hash: u64,
    routines_hash: u64,
    flags: u8,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn bot_handle_tag(handle: &str) -> Option<String> {
    let clean = handle.trim().trim_start_matches('@');
    (!clean.is_empty()).then(|| format!("@{clean}"))
}

fn routine_state_label(r: &WireRoutine, t: Theme) -> &'static str {
    if let Some(active) = r.active_run.as_ref().filter(|run| run.is_active()) {
        return match active.status.as_str() {
            "queued" => t.tr("Queued", "排队中"),
            _ => t.tr("Running", "运行中"),
        };
    }
    match r.state.as_str() {
        "on" => t.tr("On", "开启"),
        "paused" => t.tr("Paused at limit", "限额暂停"),
        "done" => t.tr("Done", "已完成"),
        _ => t.tr("Off", "已关闭"),
    }
}

fn routine_activity_at(r: &WireRoutine) -> i64 {
    r.active_run
        .as_ref()
        .and_then(run_time)
        .or_else(|| r.last_run.as_ref().and_then(run_time))
        .unwrap_or(0)
}

fn run_time(run: &WireRun) -> Option<i64> {
    run.started_at.or(run.scheduled_for).or(run.ended_at)
}

fn hash_bots(bots: &[LiveBot]) -> u64 {
    let mut h = DefaultHasher::new();
    bots.len().hash(&mut h);
    for bot in bots {
        bot.id.hash(&mut h);
        bot.name.hash(&mut h);
        bot.handle.hash(&mut h);
        bot.description.hash(&mut h);
        bot.paused.hash(&mut h);
        bot.status.hash(&mut h);
        bot.active_count.hash(&mut h);
        bot.needs_you_count.hash(&mut h);
        bot.avatar.palette.hash(&mut h);
        bot.avatar.text.hash(&mut h);
    }
    h.finish()
}

fn hash_artifacts(items: &[ArtifactSummary]) -> u64 {
    let mut h = DefaultHasher::new();
    items.len().hash(&mut h);
    for item in items {
        item.id.hash(&mut h);
        item.title.hash(&mut h);
        item.kind.idx().hash(&mut h);
        item.project.hash(&mut h);
        item.project_name.hash(&mut h);
        item.session_title.hash(&mut h);
        item.version.hash(&mut h);
        item.updated_at.hash(&mut h);
        item.deleted_at.hash(&mut h);
    }
    h.finish()
}

fn hash_routines(routines: &[WireRoutine], t: Theme) -> u64 {
    let mut h = DefaultHasher::new();
    routines.len().hash(&mut h);
    for r in routines {
        r.id.hash(&mut h);
        r.name.hash(&mut h);
        r.state.hash(&mut h);
        r.enabled.hash(&mut h);
        r.project_name.hash(&mut h);
        r.project_path.hash(&mut h);
        r.schedule.display(t).hash(&mut h);
        routine_activity_at(r).hash(&mut h);
        r.active_run
            .as_ref()
            .map(|run| run.status.as_str())
            .hash(&mut h);
    }
    h.finish()
}

impl Workbench {
    pub(super) fn live_resources_stamp(&self, t: Theme) -> LiveResourcesStamp {
        if self.live.is_none() {
            return LiveResourcesStamp::default();
        }
        let mut flags = 0u8;
        if self.live_bots.is_loaded_for(self.active) {
            flags |= 1 << 0;
        }
        if self.live_artifacts.loaded {
            flags |= 1 << 1;
        }
        if self.live_routines.loaded {
            flags |= 1 << 2;
        }
        if self.finder.resources.tasks.loaded {
            flags |= 1 << 3;
        }
        if self.finder.resources.workflows.loaded {
            flags |= 1 << 4;
        }
        LiveResourcesStamp {
            resources_revision: self.finder.resources.revision,
            bots_hash: hash_bots(&self.live_bots.bots),
            artifacts_hash: hash_artifacts(&self.live_artifacts.items),
            routines_hash: hash_routines(&self.live_routines.routines, t),
            flags,
        }
    }

    pub(super) fn sync_live_search_resources(
        &mut self,
        scope: GlobalScope,
        cx: &mut Context<Self>,
    ) -> Option<ResourceBanner> {
        let live = self.live.as_ref()?;
        let kinds = ResourceKind::for_scope(scope);
        if kinds.is_empty() {
            return None;
        }

        let active = self.active;
        let ready = self.services_ready();
        let host_offline = live.error.is_some();

        if ready {
            let need_bots = kinds.contains(&ResourceKind::Bots);
            let need_tasks = kinds.contains(&ResourceKind::Tasks);
            let need_workflows = kinds.contains(&ResourceKind::Workflows);
            let need_artifacts = kinds.contains(&ResourceKind::Artifacts);
            let need_routines = kinds.contains(&ResourceKind::Routines);

            // Guard already-loaded bots so Ctrl+K does not trigger invisible chatHistory reads
            // or unnecessary agentOptions/listResources fetches.
            if need_bots
                && !self.live_bots.is_loading()
                && (self.live_bots.dirty
                    || (!self.live_bots.is_loaded_for(active) && self.live_bots.error.is_none()))
            {
                self.ensure_live_bots_list(cx);
            }
            if need_artifacts {
                self.ensure_live_artifacts_loaded(cx);
            }
            if need_routines {
                self.ensure_live_routines_loaded(cx);
            }
            if need_tasks || need_workflows {
                self.finder.resources.switch_row(active);
                self.finder.resources.sync_locale(self.theme.zh);
                let (fetch_tasks, fetch_workflows) = self
                    .finder
                    .resources
                    .needs_fetch(need_tasks, need_workflows);
                if fetch_tasks || fetch_workflows {
                    self.request_live_search_resources(fetch_tasks, fetch_workflows, cx);
                }
            }
        }

        self.resource_banner(scope, ready, host_offline)
    }

    fn resource_banner(
        &self,
        scope: GlobalScope,
        ready: bool,
        host_offline: bool,
    ) -> Option<ResourceBanner> {
        let kinds = ResourceKind::for_scope(scope);
        if kinds.is_empty() {
            return None;
        }

        if !ready {
            if kinds.len() == 1 && !self.resource_loaded(kinds[0]) {
                return Some(if host_offline {
                    ResourceBanner::Offline(kinds[0])
                } else {
                    ResourceBanner::Connecting(kinds[0])
                });
            }
            return None;
        }

        let mut failed = Vec::new();
        let mut unsupported_single = None;
        let mut any_initial_loading = false;
        let mut truncated_single = None;

        for &kind in kinds {
            let loaded = self.resource_loaded(kind);
            let loading = self.resource_loading(kind);
            let unsupported = self.resource_unsupported(kind);
            let error = self.resource_failed(kind);
            if unsupported {
                if kinds.len() == 1 {
                    unsupported_single = Some(kind);
                }
            } else if error {
                failed.push(kind);
            } else if loading && !loaded {
                any_initial_loading = true;
            }
            if kinds.len() == 1 && loaded && self.resource_truncated(kind) {
                truncated_single = Some(kind);
            }
        }

        if let Some(kind) = unsupported_single {
            return Some(ResourceBanner::Unsupported(kind));
        }
        if !failed.is_empty() {
            return Some(ResourceBanner::Failed(failed));
        }
        if any_initial_loading {
            return Some(if kinds.len() == 1 {
                ResourceBanner::Loading(kinds[0])
            } else {
                ResourceBanner::LoadingMore
            });
        }
        truncated_single.map(ResourceBanner::Truncated)
    }

    fn resource_loaded(&self, kind: ResourceKind) -> bool {
        match kind {
            ResourceKind::Bots => self.live_bots.is_loaded_for(self.active),
            ResourceKind::Tasks => self.finder.resources.tasks.loaded,
            ResourceKind::Workflows => self.finder.resources.workflows.loaded,
            ResourceKind::Artifacts => self.live_artifacts.loaded,
            ResourceKind::Routines => self.live_routines.loaded,
        }
    }

    fn resource_loading(&self, kind: ResourceKind) -> bool {
        match kind {
            ResourceKind::Bots => self.live_bots.is_loading(),
            ResourceKind::Tasks => self.finder.resources.is_tasks_loading(),
            ResourceKind::Workflows => self.finder.resources.is_workflows_loading(),
            ResourceKind::Artifacts => self.live_artifacts.is_list_loading(),
            ResourceKind::Routines => self.live_routines.is_list_loading(),
        }
    }

    fn resource_unsupported(&self, kind: ResourceKind) -> bool {
        let code = match kind {
            ResourceKind::Tasks => self.finder.resources.tasks.error.as_deref(),
            ResourceKind::Workflows => self.finder.resources.workflows.error.as_deref(),
            ResourceKind::Bots | ResourceKind::Artifacts | ResourceKind::Routines => None,
        };
        matches!(code, Some("unsupported_op" | "operation_restricted"))
    }

    fn resource_failed(&self, kind: ResourceKind) -> bool {
        if self.resource_unsupported(kind) {
            return false;
        }
        match kind {
            ResourceKind::Bots => self.live_bots.error.is_some(),
            ResourceKind::Tasks => self.finder.resources.tasks.error.is_some(),
            ResourceKind::Workflows => self.finder.resources.workflows.error.is_some(),
            ResourceKind::Artifacts => self.live_artifacts.list_error.is_some(),
            ResourceKind::Routines => self.live_routines.load_error.is_some(),
        }
    }

    fn resource_truncated(&self, kind: ResourceKind) -> bool {
        match kind {
            ResourceKind::Tasks => self.finder.resources.tasks.truncated,
            ResourceKind::Workflows => self.finder.resources.workflows.truncated,
            ResourceKind::Artifacts => self.live_artifacts.items_truncated,
            ResourceKind::Bots | ResourceKind::Routines => false,
        }
    }

    fn request_live_search_resources(
        &mut self,
        tasks: bool,
        workflows: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || (!tasks && !workflows) {
            return;
        }
        let mut kinds = Vec::with_capacity(2);
        if tasks {
            kinds.push("tasks");
        }
        if workflows {
            kinds.push("workflows");
        }
        let id = self.active;
        let payload = json!({ "action": "resources", "kinds": kinds });
        if let Some(token) = self.send_service("search", id, payload, cx) {
            self.finder.resources.pending = Some(PendingResources {
                id,
                token,
                tasks,
                workflows,
            });
            if tasks {
                self.finder.resources.tasks.dirty = false;
                self.finder.resources.tasks.error = None;
            }
            if workflows {
                self.finder.resources.workflows.dirty = false;
                self.finder.resources.workflows.error = None;
            }
            self.finder.resources.revision = self.finder.resources.revision.wrapping_add(1);
            cx.notify();
        }
    }

    pub(super) fn retry_live_search_resources(
        &mut self,
        scope: GlobalScope,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let kinds = ResourceKind::for_scope(scope);
        let single = kinds.len() == 1;
        let retry_bots = kinds.contains(&ResourceKind::Bots)
            && (single || self.resource_failed(ResourceKind::Bots));
        let retry_artifacts = kinds.contains(&ResourceKind::Artifacts)
            && (single || self.resource_failed(ResourceKind::Artifacts));
        let retry_routines = kinds.contains(&ResourceKind::Routines)
            && (single || self.resource_failed(ResourceKind::Routines));
        let want_tasks = kinds.contains(&ResourceKind::Tasks)
            && (single || self.resource_failed(ResourceKind::Tasks));
        let want_workflows = kinds.contains(&ResourceKind::Workflows)
            && (single || self.resource_failed(ResourceKind::Workflows));

        if retry_bots {
            self.live_bots.error = None;
            self.live_bots.dirty = true;
            self.ensure_live_bots_list(cx);
        }
        if retry_artifacts {
            self.request_live_artifacts_list(cx);
        }
        if retry_routines {
            self.request_live_routines_list(cx);
        }

        if want_tasks || want_workflows {
            self.finder.resources.switch_row(self.active);
            if want_tasks {
                self.finder.resources.tasks.error = None;
                self.finder.resources.tasks.dirty = true;
            }
            if want_workflows {
                self.finder.resources.workflows.error = None;
                self.finder.resources.workflows.dirty = true;
            }
            self.request_live_search_resources(want_tasks, want_workflows, cx);
        }
        self.finder.global.invalidate();
        cx.notify();
    }

    pub(super) fn collect_live_resource_candidates(
        &self,
        t: Theme,
        out: &mut Vec<SearchCandidate>,
    ) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let now = now_ms();

        // 1. Live Bots (reuses live_bots state)
        for (idx, bot) in self.live_bots.bots.iter().enumerate() {
            let handle_tag = bot_handle_tag(&bot.handle);
            let raw_handle = handle_tag
                .as_deref()
                .and_then(|tag| tag.strip_prefix('@'))
                .unwrap_or("");
            let title = if !bot.name.trim().is_empty() {
                bot.name.trim().to_owned()
            } else if let Some(tag) = handle_tag.as_ref() {
                tag.clone()
            } else {
                bot.id.clone()
            };
            let bio = collapse_whitespace(&bot.description);
            let mut meta_parts: Vec<&str> = Vec::with_capacity(2);
            if let Some(tag) = handle_tag.as_deref() {
                meta_parts.push(tag);
            }
            if !bio.is_empty() {
                meta_parts.push(&bio);
            }
            let meta = (!meta_parts.is_empty()).then(|| meta_parts.join(" · "));
            let trailing = if bot.paused || bot.status == "paused" {
                Some(t.tr("Paused", "已暂停").to_owned())
            } else if bot.needs_you_count > 0 || bot.status == "needs_you" {
                Some(t.tr("Needs you", "等你处理").to_owned())
            } else if bot.status == "running" || bot.active_count > 0 {
                Some(t.tr("Working", "处理中").to_owned())
            } else {
                None
            };
            let mut exact_terms = vec![fold_str(&title)];
            if let Some(tag) = handle_tag.as_deref() {
                exact_terms.push(fold_str(tag));
            }
            if !raw_handle.is_empty() {
                exact_terms.push(fold_str(raw_handle));
            }
            let folded_primary = fold_str(&format!(
                "{title} {} {raw_handle}",
                handle_tag.as_deref().unwrap_or("")
            ));
            let folded_haystack = fold_str(&format!(
                "{title} {} {raw_handle} {bio}",
                handle_tag.as_deref().unwrap_or("")
            ));
            let badge = bot.avatar.badge_name(&title).to_owned();
            out.push(SearchCandidate {
                kind: EntryKind::Bot,
                visual: LeadingVisual::Bot {
                    palette: bot.avatar.palette(),
                    label: badge,
                },
                title,
                meta,
                detail: None,
                trailing,
                shortcut: None,
                exact_terms,
                folded_primary,
                folded_haystack,
                recency: 27_000 - idx as i64 * 10,
                target: GlobalTarget::LiveBot(bot.id.clone()),
            });
        }

        // 2. Live Tasks (lightweight whitelisted projection from tasks.list)
        let mut tasks: Vec<&TaskResource> = self.finder.resources.tasks.items.iter().collect();
        tasks.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.needs_you.cmp(&a.needs_you))
                .then_with(|| b.running.cmp(&a.running))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        for (idx, task) in tasks.into_iter().enumerate() {
            let title = if task.title.trim().is_empty() {
                task.workflow_name.clone()
            } else {
                task.title.clone()
            };
            let wf_label = (title != task.workflow_name).then_some(task.workflow_name.as_str());
            let mut meta_parts: Vec<&str> = Vec::with_capacity(2);
            if let Some(wf) = wf_label {
                meta_parts.push(wf);
            }
            if let Some(proj) = task.project_name.as_deref() {
                meta_parts.push(proj);
            }
            let meta = (!meta_parts.is_empty()).then(|| meta_parts.join(" · "));
            let trailing = if task.needs_you {
                t.tr("Needs you", "等你处理").to_owned()
            } else if task.error {
                t.tr("Error", "异常").to_owned()
            } else if task.running || task.status == "running" {
                t.tr("Running", "运行中").to_owned()
            } else if task.status == "done" {
                t.tr("Done", "已完成").to_owned()
            } else if task.status == "cancelled" {
                t.tr("Cancelled", "已取消").to_owned()
            } else if task.status == "dropped" {
                t.tr("Dropped", "已放弃").to_owned()
            } else {
                format_relative_time(task.updated_at, now, t)
            };
            let folded_primary = fold_str(&title);
            let folded_haystack = fold_str(&format!(
                "{title} {} {} {}",
                task.workflow_name,
                task.project_name.as_deref().unwrap_or(""),
                task.branch.as_deref().unwrap_or("")
            ));
            out.push(SearchCandidate {
                kind: EntryKind::Task,
                visual: LeadingVisual::Glyph("FlowIcon"),
                title,
                meta,
                detail: None,
                trailing: Some(trailing),
                shortcut: None,
                exact_terms: Vec::new(),
                folded_primary,
                folded_haystack,
                recency: 29_000 - idx as i64 * 10,
                target: GlobalTarget::LiveTask(task.id.clone()),
            });
        }

        // 3. Live Workflows (lightweight whitelisted projection from workflows.list)
        let mut workflows: Vec<&WorkflowResource> =
            self.finder.resources.workflows.items.iter().collect();
        workflows.sort_by(|a, b| {
            b.added_at
                .cmp(&a.added_at)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        for (idx, wf) in workflows.into_iter().enumerate() {
            let step_label = (wf.step_count > 0).then(|| {
                if t.zh {
                    format!("{} 步", wf.step_count)
                } else if wf.step_count == 1 {
                    "1 step".to_owned()
                } else {
                    format!("{} steps", wf.step_count)
                }
            });
            let mut meta_parts: Vec<&str> = Vec::with_capacity(2);
            if let Some(steps) = step_label.as_deref() {
                meta_parts.push(steps);
            }
            if let Some(desc) = wf.description.as_deref() {
                meta_parts.push(desc);
            }
            let meta = (!meta_parts.is_empty()).then(|| meta_parts.join(" · "));
            let trailing = if !wf.enabled {
                Some(t.tr("Disabled", "已停用").to_owned())
            } else if wf.approval != "approved" && wf.approval != "official" {
                Some(t.tr("Needs approval", "待审批").to_owned())
            } else if !wf.usable {
                Some(t.tr("Needs attention", "配置异常").to_owned())
            } else {
                None
            };
            let folded_primary = fold_str(&wf.name);
            let folded_haystack = fold_str(&format!(
                "{} {} {}",
                wf.name,
                wf.id,
                wf.description.as_deref().unwrap_or("")
            ));
            out.push(SearchCandidate {
                kind: EntryKind::Workflow,
                visual: LeadingVisual::Glyph("FlowIcon"),
                title: wf.name.clone(),
                meta,
                detail: None,
                trailing,
                shortcut: None,
                exact_terms: vec![fold_str(&wf.id)],
                folded_primary,
                folded_haystack,
                recency: 20_000 - idx as i64 * 10,
                target: GlobalTarget::LiveWorkflow(wf.id.clone()),
            });
        }

        // 4. Live Artifacts (reuses live_artifacts state, active items only)
        let mut artifacts: Vec<&ArtifactSummary> = self
            .live_artifacts
            .items
            .iter()
            .filter(|a| a.deleted_at.is_none())
            .collect();
        artifacts.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        for (idx, item) in artifacts.into_iter().enumerate() {
            let project_label = item
                .project_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    item.project
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|p| live.project_name(p))
                })
                .unwrap_or_else(|| t.tr("No project", "无项目"));
            let kind_label = item.kind.label(t);
            let version = format!("v{}", item.version);
            let meta = format!("{project_label} · {kind_label} · {version}");
            let trailing = format_relative_time(item.updated_at, now, t);
            let folded_primary = fold_str(&item.title);
            let folded_haystack = fold_str(&format!(
                "{} {project_label} {kind_label} {}",
                item.title,
                item.session_title.as_deref().unwrap_or("")
            ));
            out.push(SearchCandidate {
                kind: EntryKind::Artifact,
                visual: LeadingVisual::Glyph(item.kind.icon_name()),
                title: item.title.clone(),
                meta: Some(meta),
                detail: None,
                trailing: Some(trailing),
                shortcut: None,
                exact_terms: Vec::new(),
                folded_primary,
                folded_haystack,
                recency: 28_000 - idx as i64 * 10,
                target: GlobalTarget::LiveArtifact(item.id.clone()),
            });
        }

        // 5. Live Routines (reuses live_routines state)
        let mut routines: Vec<&WireRoutine> = self.live_routines.routines.iter().collect();
        routines.sort_by(|a, b| {
            routine_activity_at(b)
                .cmp(&routine_activity_at(a))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        for (idx, routine) in routines.into_iter().enumerate() {
            let schedule = routine.schedule.display(t);
            let project_label = routine
                .project_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    routine
                        .project_path
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|p| live.project_name(p))
                });
            let meta = match project_label {
                Some(proj) => format!("{proj} · {schedule}"),
                None => schedule.clone(),
            };
            let trailing = routine_state_label(routine, t).to_owned();
            let folded_primary = fold_str(&routine.name);
            let folded_haystack = fold_str(&format!(
                "{} {schedule} {}",
                routine.name,
                project_label.unwrap_or("")
            ));
            out.push(SearchCandidate {
                kind: EntryKind::Routine,
                visual: LeadingVisual::Glyph("Clock01Icon"),
                title: routine.name.clone(),
                meta: Some(meta),
                detail: None,
                trailing: Some(trailing),
                shortcut: None,
                exact_terms: Vec::new(),
                folded_primary,
                folded_haystack,
                recency: 26_000 - idx as i64 * 10,
                target: GlobalTarget::LiveRoutine(routine.id.clone()),
            });
        }
    }

    fn has_unsaved_live_bot_draft(&self, target_bot_id: &str, cx: &Context<Self>) -> bool {
        let name = self
            .live_bots
            .name_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let handle = self
            .live_bots
            .handle_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let role = self
            .live_bots
            .role_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        match &self.live_bots.mode {
            LiveBotMode::Browse => false,
            LiveBotMode::Create => {
                !name.trim().is_empty()
                    || !handle.trim().is_empty()
                    || !role.trim().is_empty()
                    || self.live_bots.form.palette_touched
                    || self.live_bots.form.chat_level_touched
                    || !self.live_bots.form.project_grants.is_empty()
            }
            LiveBotMode::Edit(editing_id) if editing_id == target_bot_id => false,
            LiveBotMode::Edit(editing_id) => {
                self.live_bots
                    .form
                    .baseline
                    .as_ref()
                    .is_none_or(|baseline| {
                        !matches!(
                            build_edit_payload(
                                editing_id,
                                baseline,
                                &self.live_bots.form,
                                &name,
                                &handle,
                                &role,
                            ),
                            Ok(None)
                        )
                    })
            }
        }
    }

    fn has_unsaved_live_artifact_draft(&self, target_id: &str, cx: &Context<Self>) -> bool {
        if self.live_artifacts.selected_id.as_deref() == Some(target_id) {
            return false;
        }
        let renaming_dirty = self
            .live_artifacts
            .renaming
            .as_ref()
            .is_some_and(|r| r.input.read(cx).value().trim() != r.original.trim());
        let comment_dirty = self
            .live_artifacts
            .new_comment
            .as_ref()
            .is_some_and(|c| !c.input.read(cx).value().trim().is_empty());
        let reply_dirty = self
            .live_artifacts
            .reply_input
            .as_ref()
            .is_some_and(|inp| !inp.read(cx).value().trim().is_empty());
        renaming_dirty || comment_dirty || reply_dirty
    }

    fn has_unsaved_live_routine_draft(&self, target_id: &str) -> bool {
        match &self.live_routines.view {
            LiveView::List => false,
            LiveView::NewDraft => {
                !self.live_routines.draft.name.trim().is_empty()
                    || !self.live_routines.draft.prompt.trim().is_empty()
            }
            LiveView::Detail(cur_id) if cur_id == target_id => false,
            LiveView::Detail(cur_id) => self
                .live_routines
                .routine(cur_id)
                .is_some_and(|orig| self.live_routines.draft.is_dirty(orig)),
        }
    }

    pub(super) fn open_live_search_bot(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            self.notice(
                if self.is_remote_workspace() {
                    self.theme.tr(
                        "Reconnect to open this Bot.",
                        "请先重新连接后再打开该 Bot。",
                    )
                } else {
                    self.theme.tr(
                        "Reconnect to open this Bot.",
                        "请先重新连接本机服务后再打开该 Bot。",
                    )
                },
                cx,
            );
            return;
        }
        if !self.live_bots.bots.iter().any(|b| b.id == bot_id) {
            self.finder.global.invalidate();
            self.notice(crate::host::live::label("not_found", self.theme), cx);
            return;
        }
        if self.has_unsaved_live_bot_draft(&bot_id, cx) {
            self.navigate(Page::Bots, window, cx);
            self.notice(
                self.theme.tr(
                    "Save or discard your unsaved Bot draft before switching Bots.",
                    "切换 Bot 前请先保存或放弃当前未保存的 Bot 草稿。",
                ),
                cx,
            );
            return;
        }
        self.navigate(Page::Bots, window, cx);
        if !self.live_bots.is_loaded_for(self.active) {
            self.ensure_live_bots_loaded(cx);
        }
        self.select_live_bot(bot_id, window, cx);
    }

    pub(super) fn open_live_search_task(
        &mut self,
        task_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            self.notice(
                if self.is_remote_workspace() {
                    self.theme.tr(
                        "Reconnect to open this task.",
                        "请先重新连接后再打开该需求。",
                    )
                } else {
                    self.theme.tr(
                        "Reconnect to open this task.",
                        "请先重新连接本机服务后再打开该需求。",
                    )
                },
                cx,
            );
            return;
        }
        if !self
            .finder
            .resources
            .tasks
            .items
            .iter()
            .any(|t| t.id == task_id)
        {
            self.finder.global.invalidate();
            self.notice(crate::host::live::label("not_found", self.theme), cx);
            return;
        }
        self.open_live_tasks(Some(task_id), window, cx);
    }

    pub(super) fn open_live_search_workflow(
        &mut self,
        workflow_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            self.notice(
                if self.is_remote_workspace() {
                    self.theme.tr(
                        "Reconnect to open this workflow.",
                        "请先重新连接后再打开该工作流。",
                    )
                } else {
                    self.theme.tr(
                        "Reconnect to open this workflow.",
                        "请先重新连接本机服务后再打开该工作流。",
                    )
                },
                cx,
            );
            return;
        }
        if !self
            .finder
            .resources
            .workflows
            .items
            .iter()
            .any(|w| w.id == workflow_id)
        {
            self.finder.global.invalidate();
            self.notice(crate::host::live::label("not_found", self.theme), cx);
            return;
        }
        self.open_live_workflows(window, cx);
        if self.live_workflows.workflow_by_id(&workflow_id).is_none()
            && !self.live_workflows.is_list_loading()
        {
            self.request_live_workflows_list(cx);
        }
        self.select_live_workflow(workflow_id, cx);
    }

    pub(super) fn open_live_search_artifact(
        &mut self,
        artifact_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            self.notice(
                if self.is_remote_workspace() {
                    self.theme.tr(
                        "Reconnect to open this artifact.",
                        "请先重新连接后再打开该产物。",
                    )
                } else {
                    self.theme.tr(
                        "Reconnect to open this artifact.",
                        "请先重新连接本机服务后再打开该产物。",
                    )
                },
                cx,
            );
            return;
        }
        if !self
            .live_artifacts
            .items
            .iter()
            .any(|a| a.id == artifact_id && a.deleted_at.is_none())
        {
            self.finder.global.invalidate();
            self.notice(crate::host::live::label("not_found", self.theme), cx);
            return;
        }
        if self.has_unsaved_live_artifact_draft(&artifact_id, cx) {
            self.navigate(Page::Artifacts, window, cx);
            self.notice(
                self.theme.tr(
                    "Save or cancel your unsaved artifact edit before opening another artifact.",
                    "打开其他产物前，请先保存或取消当前未保存的编辑或评论。",
                ),
                cx,
            );
            return;
        }
        self.navigate(Page::Artifacts, window, cx);
        self.ensure_live_artifacts_loaded(cx);
        self.open_live_artifact(artifact_id, cx);
    }

    pub(super) fn open_live_search_routine(
        &mut self,
        routine_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            self.notice(
                if self.is_remote_workspace() {
                    self.theme.tr(
                        "Reconnect to open this routine.",
                        "请先重新连接后再打开该定时任务。",
                    )
                } else {
                    self.theme.tr(
                        "Reconnect to open this routine.",
                        "请先重新连接本机服务后再打开该定时任务。",
                    )
                },
                cx,
            );
            return;
        }
        if self.live_routines.routine(&routine_id).is_none() {
            self.finder.global.invalidate();
            self.notice(crate::host::live::label("not_found", self.theme), cx);
            return;
        }
        if self.has_unsaved_live_routine_draft(&routine_id) {
            self.navigate(Page::Routines, window, cx);
            self.notice(
                self.theme.tr(
                    "Save or discard your unsaved routine draft before opening another routine.",
                    "打开其他定时任务前，请先保存或放弃当前未保存的草稿。",
                ),
                cx,
            );
            return;
        }
        self.navigate(Page::Routines, window, cx);
        self.ensure_live_routines_loaded(cx);
        self.open_live_routine_detail(&routine_id, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task(id: &str) -> Value {
        json!({
            "id": id,
            "title": "Ship release",
            "workflowName": "Release Flow",
            "projectName": "Orbit",
            "branch": "main",
            "status": "running",
            "running": true,
            "needsYou": false,
            "error": false,
            "pinned": false,
            "updatedAt": 1766010300000_i64
        })
    }

    fn sample_workflow(id: &str) -> Value {
        json!({
            "id": id,
            "name": "Release Flow",
            "description": "Ship cleanly",
            "stepCount": 3,
            "approval": "approved",
            "enabled": true,
            "usable": true,
            "addedAt": 1766005000000_i64
        })
    }

    #[test]
    fn resources_receive_validates_token_active_row_and_partial_failures() {
        let mut res = LiveResources::default();
        res.switch_row(2);
        res.pending = Some(PendingResources {
            id: 2,
            token: 10,
            tasks: true,
            workflows: true,
        });

        // Wrong row or wrong token must be ignored.
        assert!(!res.receive(1, 10, 2, Err("request_failed".into())));
        assert!(!res.receive(2, 9, 2, Err("request_failed".into())));
        assert!(res.is_tasks_loading());

        // Partial failure preserves workflows while marking tasks failed.
        let reply = json!({
            "action": "resources",
            "tasks": { "items": [], "truncated": false, "error": "request_failed" },
            "workflows": { "items": [sample_workflow("ship-release")], "truncated": false, "error": null }
        });
        assert!(res.receive(2, 10, 2, Ok(reply)));
        assert!(!res.is_tasks_loading());
        assert!(!res.tasks.loaded);
        assert_eq!(res.tasks.error.as_deref(), Some("request_failed"));
        assert!(res.workflows.loaded);
        assert_eq!(res.workflows.items.len(), 1);
        assert_eq!(res.workflows.items[0].id, "ship-release");
        assert!(res.workflows.error.is_none());

        // Does not auto-refetch failed tasks on every render until retried or reopened.
        assert_eq!(res.needs_fetch(true, true), (false, false));

        // Reopening clears transient errors so next open retries once.
        res.clear_errors_for_reopen();
        assert_eq!(res.needs_fetch(true, true), (true, false));

        // Push dirty event marks only the changed kind dirty.
        assert!(res.receive(
            0,
            0,
            2,
            Ok(json!({ "event": "resourcesDirty", "kind": "workflows" }))
        ));
        assert_eq!(res.needs_fetch(false, true), (false, true));

        // Switching UI language marks cached workflows dirty without disturbing tasks.
        res.workflows.dirty = false;
        res.tasks.loaded = true;
        res.tasks.error = None;
        res.sync_locale(false);
        assert_eq!(res.needs_fetch(true, true), (false, false));
        res.sync_locale(true);
        assert_eq!(res.needs_fetch(true, true), (false, true));
    }

    #[test]
    fn resources_rejects_malformed_or_unexpected_sections_and_row_drift() {
        let mut res = LiveResources::default();
        res.switch_row(1);
        res.pending = Some(PendingResources {
            id: 1,
            token: 5,
            tasks: true,
            workflows: false,
        });

        // Reply containing an unrequested workflows section is rejected as bad_reply.
        let bad = json!({
            "action": "resources",
            "tasks": { "items": [sample_task("t-1")], "truncated": false, "error": null },
            "workflows": { "items": [], "truncated": false, "error": null }
        });
        assert!(res.receive(1, 5, 1, Ok(bad)));
        assert!(!res.tasks.loaded);
        assert_eq!(res.tasks.error.as_deref(), Some("bad_reply"));

        // Response for an older active row is discarded without corrupting state.
        res.pending = Some(PendingResources {
            id: 1,
            token: 6,
            tasks: true,
            workflows: false,
        });
        let valid = json!({
            "action": "resources",
            "tasks": { "items": [sample_task("t-1")], "truncated": false, "error": null }
        });
        assert!(res.receive(1, 6, 3, Ok(valid)));
        assert!(!res.tasks.loaded);
    }

    #[test]
    fn resource_banner_labels_are_bilingual() {
        for zh in [false, true] {
            let t = Theme {
                dark: false,
                zh,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            };
            let partial =
                ResourceBanner::Failed(vec![ResourceKind::Tasks, ResourceKind::Workflows]).label(t);
            assert!(partial.contains(ResourceKind::Tasks.label(t)));
            assert!(partial.contains(ResourceKind::Workflows.label(t)));
            assert!(
                !ResourceBanner::Loading(ResourceKind::Bots)
                    .label(t)
                    .is_empty()
            );
            assert!(
                !ResourceBanner::Unsupported(ResourceKind::Tasks)
                    .label_for(t, true)
                    .is_empty()
            );
            assert!(!ResourceBanner::Unsupported(ResourceKind::Tasks).retryable());
            assert!(ResourceBanner::Unsupported(ResourceKind::Tasks).replaces_empty());
            assert!(
                !ResourceBanner::Connecting(ResourceKind::Bots)
                    .label_for(t, true)
                    .contains("local")
            );
        }
    }
}
