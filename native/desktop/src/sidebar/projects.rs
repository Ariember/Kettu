//! Sidebar project groups, inline group/project editors, multi-root Edit Project dialog,
//! folder health/status badges, and live project menu items.
pub(crate) mod edit_dialog;
pub(crate) mod edit_model;
pub(crate) mod folder_change;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{
    AnyElement, AppContext as _, ClickEvent, Context, Div, Entity, FontWeight, Hsla, Image,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement,
    Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde::{Deserialize, Serialize};

use super::{
    FolderStats, HoveredItem, Metrics, ProjectSortMode, SessionSortMode, SidebarData, SidebarPopup,
    icon_btn, menu_divider, rows,
};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
    worktrees_live::icons::{ProjectIcon, render_project_icon_mark},
};

pub(crate) const MAX_GROUP_NAME_CHARS: usize = 100;
pub(crate) const MAX_PROJECT_NAME_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ProjectGroup {
    pub id: String,
    pub name: String,
    pub order: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArchivedProject {
    pub path: String,
    pub name: String,
    pub missing: bool,
    pub archived_at: u64,
    pub handle: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LiveSessionSort {
    #[default]
    Activity,
    Created,
    Name,
    Custom,
}

impl LiveSessionSort {
    pub(super) fn to_sidebar_mode(self) -> SessionSortMode {
        match self {
            Self::Activity => SessionSortMode::Activity,
            Self::Created => SessionSortMode::Created,
            Self::Name => SessionSortMode::Title,
            Self::Custom => SessionSortMode::Custom,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LivePinnedSort {
    #[default]
    Pin,
    Activity,
    Created,
    Name,
    Custom,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProjectMeta {
    pub name: String,
    pub custom_name: bool,
    pub missing: bool,
    pub group_id: Option<String>,
    pub session_sort: LiveSessionSort,
    pub session_order: Vec<String>,
    pub order: Option<usize>,
    pub last_activity_at: Option<u64>,
    pub icon: Option<ProjectIcon>,
    pub folders: Vec<String>,
    pub missing_folders: Vec<String>,
    pub repositories: Vec<crate::host::live::projects::ProjectRepository>,
    pub ignore_repositories: Vec<String>,
    pub suggested_folders: Vec<crate::host::live::projects::SuggestedFolder>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NoProjectMeta {
    pub session_sort: LiveSessionSort,
    pub session_order: Vec<String>,
    pub pinned_session_sort: LivePinnedSort,
    pub pinned_session_order: Vec<String>,
    pub pinned_project_order: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SortTarget {
    Project(String),
    NoProject,
    Pinned,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingOp {
    CreateGroup {
        assign_path: Option<String>,
    },
    RenameGroup {
        id: String,
    },
    DeleteGroup {
        id: String,
    },
    ReorderGroups,
    MoveProject {
        path: String,
        group_id: Option<String>,
    },
    RenameProject {
        path: String,
    },
    EditProject {
        path: String,
        previous_folders: Vec<String>,
    },
    LoadProjectMcp {
        path: String,
    },
    ToggleProjectMcp {
        path: String,
        server_id: String,
    },
    AllowProjectMcpConfig {
        path: String,
    },
    SetSessionSort {
        target: SortTarget,
    },
    SetPinnedOrder,
    RescanProject {
        path: String,
    },
    ArchiveCheck {
        path: String,
    },
    ArchiveProject {
        path: String,
        name: String,
        force: bool,
    },
    UnarchiveProject {
        path: String,
        name: String,
        handle: String,
    },
}

impl PendingOp {
    pub(crate) fn expected_action(&self) -> &'static str {
        match self {
            Self::CreateGroup { .. } => "createGroup",
            Self::RenameGroup { .. } => "renameGroup",
            Self::DeleteGroup { .. } => "deleteGroup",
            Self::ReorderGroups => "reorderGroups",
            Self::MoveProject { .. } => "move",
            Self::RenameProject { .. } | Self::EditProject { .. } => "update",
            Self::LoadProjectMcp { .. } => "mcp",
            Self::ToggleProjectMcp { .. } => "toggleMcp",
            Self::AllowProjectMcpConfig { .. } => "allowMcpConfig",
            Self::SetSessionSort { .. } => "setSessionSort",
            Self::SetPinnedOrder => "setPinnedOrder",
            Self::RescanProject { .. } => "rescan",
            Self::ArchiveCheck { .. } => "archiveCheck",
            Self::ArchiveProject { .. } => "archive",
            Self::UnarchiveProject { .. } => "unarchive",
        }
    }
}

#[derive(Default)]
pub(crate) struct ProjectsMetaState {
    pub loaded: bool,
    pub loading: Option<u32>,
    pub load_error: Option<String>,
    pub pending_ops: HashMap<u32, PendingOp>,
    pub action_error: Option<String>,
    pub groups: Vec<ProjectGroup>,
    pub by_path: HashMap<String, ProjectMeta>,
    pub icon_images: HashMap<String, Arc<Image>>,
    pub icon_data_urls: HashMap<String, String>,
    pub archived_projects: Vec<ArchivedProject>,
    pub no_project: NoProjectMeta,
    pub reload_needed: bool,
    pub load_scheduled: Cell<bool>,
}

impl ProjectsMetaState {
    pub(crate) fn needs_initial_load(&self) -> bool {
        !self.loaded
            && self.loading.is_none()
            && self.load_error.is_none()
            && !self.load_scheduled.get()
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    pub(crate) fn has_pending_write(&self) -> bool {
        self.pending_ops
            .values()
            .any(|op| !matches!(op, PendingOp::LoadProjectMcp { .. }))
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.is_loading() || self.has_pending_write()
    }

    pub(crate) fn project_pending(&self, path: &str) -> bool {
        self.pending_ops.values().any(|op| match op {
            PendingOp::CreateGroup { assign_path } => assign_path.as_deref() == Some(path),
            PendingOp::MoveProject { path: p, .. }
            | PendingOp::RenameProject { path: p }
            | PendingOp::EditProject { path: p, .. }
            | PendingOp::RescanProject { path: p }
            | PendingOp::ArchiveCheck { path: p, .. }
            | PendingOp::ArchiveProject { path: p, .. } => p == path,
            PendingOp::SetSessionSort {
                target: SortTarget::Project(p),
            } => p == path,
            _ => false,
        })
    }

    pub(crate) fn unarchiving_handle(&self, handle: &str) -> bool {
        self.pending_ops
            .values()
            .any(|op| matches!(op, PendingOp::UnarchiveProject { handle: h, .. } if h == handle))
    }

    pub(crate) fn group_pending(&self, group_id: &str) -> bool {
        self.pending_ops.values().any(|op| match op {
            PendingOp::RenameGroup { id } | PendingOp::DeleteGroup { id } => id == group_id,
            PendingOp::ReorderGroups => true,
            _ => false,
        })
    }

    pub(crate) fn group_id_of(&self, path: &str) -> Option<&str> {
        self.by_path
            .get(path)
            .and_then(|meta| meta.group_id.as_deref())
    }

    pub(crate) fn session_sort_of(&self, path: &str) -> LiveSessionSort {
        if path.trim().is_empty() {
            self.no_project.session_sort
        } else {
            self.by_path
                .get(path)
                .map_or(LiveSessionSort::Activity, |meta| meta.session_sort)
        }
    }

    pub(crate) fn disconnect(&mut self) {
        self.loaded = false;
        self.loading = None;
        self.load_error = None;
        self.pending_ops.clear();
        self.action_error = None;
        self.groups.clear();
        self.by_path.clear();
        self.icon_images.clear();
        self.icon_data_urls.clear();
        self.archived_projects.clear();
        self.no_project = NoProjectMeta::default();
        self.reload_needed = false;
        self.load_scheduled.set(false);
    }
}

pub(super) enum ProjectEditor {
    CreateGroup {
        assign_project: Option<String>,
        input: Entity<InputState>,
    },
    RenameGroup {
        group_id: String,
        original: String,
        input: Entity<InputState>,
    },
    RenameProject {
        path: String,
        original: String,
        input: Entity<InputState>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ArchiveConfirmState {
    pub path: String,
    pub checking: bool,
    pub active_sessions: usize,
    pub running_sessions: usize,
    pub running_work_count: usize,
    pub has_drafts: bool,
}

#[derive(Default)]
pub(crate) struct SidebarProjectsState {
    pub(crate) meta: ProjectsMetaState,
    pub(crate) collapsed_groups: HashSet<String>,
    pub(crate) confirm_archive: Option<ArchiveConfirmState>,
    pub(crate) edit_dialog: Option<edit_dialog::EditProjectDialogState>,
    pub(crate) folder_change: folder_change::FolderChangeState,
    pub(super) editor: Option<ProjectEditor>,
    editor_sub: Option<Subscription>,
}

impl SidebarProjectsState {
    pub(crate) fn close_editor(&mut self) {
        self.editor = None;
        self.editor_sub = None;
    }

    pub(crate) fn disconnect(&mut self) {
        self.meta.disconnect();
        self.confirm_archive = None;
        self.edit_dialog = None;
        self.folder_change.disconnect();
        self.close_editor();
    }

    pub(crate) fn prune_stale_ui(&mut self) {
        let valid_groups: HashSet<&str> = self.meta.groups.iter().map(|g| g.id.as_str()).collect();
        self.collapsed_groups
            .retain(|id| valid_groups.contains(id.as_str()));
        if let Some(confirm) = &self.confirm_archive
            && !self.meta.by_path.contains_key(&confirm.path)
        {
            self.confirm_archive = None;
        }
        if let Some(dialog) = &self.edit_dialog
            && !self.meta.by_path.contains_key(&dialog.path)
        {
            self.edit_dialog = None;
        }
        let close = match &self.editor {
            Some(ProjectEditor::RenameGroup { group_id, .. }) => {
                !valid_groups.contains(group_id.as_str())
            }
            Some(ProjectEditor::RenameProject { path, .. }) => {
                !self.meta.by_path.contains_key(path)
            }
            _ => false,
        };
        if close {
            self.close_editor();
        }
    }

    pub(super) fn toggle_group_collapsed(&mut self, group_id: &str) {
        if !self.collapsed_groups.remove(group_id) {
            self.collapsed_groups.insert(group_id.to_owned());
        }
    }
}

pub(crate) fn valid_group_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

pub(crate) fn valid_group_name(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > MAX_GROUP_NAME_CHARS {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn valid_project_name(raw: &str) -> Option<Option<String>> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_PROJECT_NAME_CHARS {
        return None;
    }
    if trimmed.is_empty() {
        Some(None)
    } else {
        Some(Some(trimmed.to_owned()))
    }
}

pub(crate) fn project_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "project_unavailable" => t.tr(
            "This project is no longer available. Refresh and try again.",
            "该项目已不可用，请刷新后重试。",
        ),
        "not_found" => t.tr(
            "That group no longer exists. Refreshing project list.",
            "该分组已不存在，正在刷新项目列表。",
        ),
        "conflict" => t.tr(
            "Projects changed while saving. Refreshing latest state.",
            "保存期间项目列表已变化，正在同步最新状态。",
        ),
        "session_busy" => t.tr(
            "Wait for active or running sessions in this project to finish.",
            "此项目存在活跃或运行中的会话，暂不可归档。",
        ),
        "operation_restricted" => t.tr(
            "This project action is unavailable right now.",
            "当前状态下无法执行此项目操作。",
        ),
        "invalid_request" => t.tr("Check the name and try again.", "请检查名称格式后重试。"),
        _ => t.tr(
            "Could not update projects on the local host.",
            "未能更新本机项目配置。",
        ),
    }
}

fn session_sort_label(mode: LiveSessionSort, t: Theme) -> &'static str {
    match mode {
        LiveSessionSort::Activity => t.tr("Recent activity", "按最近活跃"),
        LiveSessionSort::Created => t.tr("Created", "按创建时间"),
        LiveSessionSort::Name => t.tr("Name", "按名称排序"),
        LiveSessionSort::Custom => t.tr("Custom", "自定义"),
    }
}

fn pinned_sort_label(mode: LivePinnedSort, t: Theme) -> &'static str {
    match mode {
        LivePinnedSort::Pin => t.tr("Pin order", "按置顶顺序"),
        LivePinnedSort::Activity => t.tr("Recent activity", "按最近活跃"),
        LivePinnedSort::Created => t.tr("Created", "按创建时间"),
        LivePinnedSort::Name => t.tr("Name", "按名称排序"),
        LivePinnedSort::Custom => t.tr("Custom", "自定义"),
    }
}

impl Workbench {
    pub(super) fn schedule_live_projects_load(&self, cx: &mut Context<Self>) {
        let needs_meta = self.sidebar.projects.meta.needs_initial_load();
        let needs_folder_change = self.sidebar.projects.folder_change.needs_initial_load();
        if !self.services_ready() || (!needs_meta && !needs_folder_change) {
            return;
        }
        if self.sidebar.projects.meta.load_scheduled.get() {
            return;
        }
        self.sidebar.projects.meta.load_scheduled.set(true);
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, cx| {
                this.sidebar.projects.meta.load_scheduled.set(false);
                if this.services_ready() {
                    if this.sidebar.projects.meta.needs_initial_load() {
                        this.load_live_projects_meta(cx);
                    }
                    if this.sidebar.projects.folder_change.needs_initial_load() {
                        this.load_live_folder_change(cx);
                    }
                }
            });
        });
    }

    fn bind_project_editor(
        &mut self,
        initial: String,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let entity = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(placeholder);
            input.set_value(initial, window, cx);
            input
        });
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_project_editor(cx);
                }
                _ => {}
            },
        );
        entity.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.sidebar.projects.confirm_archive = None;
        self.sidebar.projects.editor_sub = Some(sub);
        entity
    }

    pub(super) fn open_create_group_editor(
        &mut self,
        assign_project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.close_popups();
        let ph = self.theme.tr("Group name", "分组名称");
        let input = self.bind_project_editor(String::new(), ph, window, cx);
        self.sidebar.projects.editor = Some(ProjectEditor::CreateGroup {
            assign_project,
            input,
        });
        cx.notify();
    }

    pub(super) fn open_rename_group_editor(
        &mut self,
        group_id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.close_popups();
        let ph = self.theme.tr("Group name", "分组名称");
        let input = self.bind_project_editor(current_name.clone(), ph, window, cx);
        self.sidebar.projects.editor = Some(ProjectEditor::RenameGroup {
            group_id,
            original: current_name,
            input,
        });
        cx.notify();
    }

    pub(super) fn open_rename_project_editor(
        &mut self,
        path: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.close_popups();
        let ph = self
            .theme
            .tr("Leave blank to use folder name", "留空以恢复文件夹名");
        let input = self.bind_project_editor(current_name.clone(), ph, window, cx);
        self.sidebar.projects.editor = Some(ProjectEditor::RenameProject {
            path,
            original: current_name,
            input,
        });
        cx.notify();
    }

    pub(super) fn submit_project_editor(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.projects.meta.has_pending_write() {
            return;
        }
        let action = match &self.sidebar.projects.editor {
            Some(ProjectEditor::CreateGroup {
                assign_project,
                input,
            }) => {
                let value = input.read(cx).value().to_string();
                (0u8, String::new(), assign_project.clone(), value)
            }
            Some(ProjectEditor::RenameGroup {
                group_id,
                original,
                input,
            }) => {
                let value = input.read(cx).value().to_string();
                if valid_group_name(&value).as_deref() == Some(original.as_str()) {
                    self.sidebar.projects.close_editor();
                    cx.notify();
                    return;
                }
                (1u8, group_id.clone(), None, value)
            }
            Some(ProjectEditor::RenameProject {
                path,
                original,
                input,
            }) => {
                let value = input.read(cx).value().to_string();
                if let Some(Some(trimmed)) = valid_project_name(&value)
                    && trimmed == *original
                {
                    self.sidebar.projects.close_editor();
                    cx.notify();
                    return;
                }
                (2u8, path.clone(), None, value)
            }
            None => return,
        };
        match action {
            (0, _, assign_project, value) => {
                self.create_live_project_group(&value, assign_project, cx);
            }
            (1, group_id, _, value) => {
                self.rename_live_project_group(&group_id, &value, cx);
            }
            (2, path, _, value) => {
                self.rename_live_project(&path, &value, cx);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_inline_editor_box(
        &self,
        id: &'static str,
        title: Option<String>,
        input: &Entity<InputState>,
        invalid: bool,
        saving: bool,
        aria: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let esc_input = input.clone();
        col()
            .id(id)
            .w_full()
            .mt(px(4.))
            .mb(px(4.))
            .p(px(6.))
            .gap(px(4.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(if invalid {
                t.c("danger")
            } else {
                t.c("border-default")
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && !esc_input.read(cx).is_composing() {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.sidebar.projects.close_editor();
                    cx.notify();
                }
            }))
            .when_some(title, |el, heading| {
                el.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-muted"))
                        .child(heading),
                )
            })
            .child(
                row()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .h(px(26.))
                            .px(px(4.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(if invalid {
                                t.c("danger")
                            } else {
                                t.c("edit-ring")
                            })
                            .child(
                                Input::new(input)
                                    .id(SharedString::from(format!("{id}-input")))
                                    .aria_label(aria)
                                    .appearance(false)
                                    .h(px(21.)),
                            ),
                    )
                    .child(
                        icon_btn(
                            SharedString::from(format!("{id}-save")),
                            (24., 24.),
                            6.,
                            "Tick02Icon",
                            14.,
                            t.tr("Save", "保存"),
                            if invalid || saving {
                                t.c("shell-faint")
                            } else {
                                t.c("shell-ink")
                            },
                            t.c("shell-chip"),
                            t,
                        )
                        .when(!invalid && !saving, |btn| {
                            btn.on_click(cx.listener(|this, _, _, cx| {
                                this.submit_project_editor(cx);
                            }))
                        }),
                    )
                    .child(
                        icon_btn(
                            SharedString::from(format!("{id}-cancel")),
                            (24., 24.),
                            6.,
                            "Cancel01Icon",
                            13.5,
                            t.tr("Cancel", "取消"),
                            t.c("shell-muted"),
                            t.c("shell-chip"),
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar.projects.close_editor();
                            cx.notify();
                        })),
                    ),
            )
    }

    pub(super) fn append_projects_status_and_create_editor(
        &self,
        mut scroller: Stateful<Div>,
        m: Metrics,
        child_ix: &mut usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if self.live.is_none() {
            return scroller;
        }
        scroller = self.append_folder_change_sidebar_banner(scroller, m, child_ix, cx);
        let t = self.theme;
        let meta = &self.sidebar.projects.meta;

        if !meta.loaded && meta.is_loading() {
            scroller = scroller.child(
                row()
                    .w_full()
                    .h(m.snap(24.0))
                    .px(m.row_pad)
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Loading project groups…", "正在载入项目分组…")),
            );
            *child_ix += 1;
        } else if meta.load_error.is_some() {
            scroller = scroller.child(
                row()
                    .id("projects-meta-load-error")
                    .w_full()
                    .px(m.row_pad)
                    .py(px(4.))
                    .gap(px(6.))
                    .justify_between()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .child(t.tr("Could not load project groups.", "未能载入项目分组。")),
                    )
                    .child(
                        div()
                            .id("projects-meta-retry")
                            .role(Role::Button)
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .text_size(px(11.5))
                            .text_color(t.c("shell-ink"))
                            .bg(t.c("shell-chip"))
                            .hover(|s| s.bg(t.c("shell-select")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.services_ready() {
                                    this.load_live_projects_meta(cx);
                                } else if this.live.as_ref().is_some_and(|l| l.error.is_some()) {
                                    this.retry_live(this.active, window, cx);
                                }
                            }))
                            .child(t.tr("Retry", "重试")),
                    ),
            );
            *child_ix += 1;
        } else if let Some(code) = &meta.action_error {
            scroller = scroller.child(
                row()
                    .id("projects-meta-action-error")
                    .w_full()
                    .px(m.row_pad)
                    .py(px(3.))
                    .gap(px(4.))
                    .justify_between()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .child(project_error_label(code, t)),
                    )
                    .child(
                        icon_btn(
                            "projects-meta-error-dismiss",
                            (20., 20.),
                            5.,
                            "Cancel01Icon",
                            12.,
                            t.tr("Dismiss", "关闭提示"),
                            t.c("shell-muted"),
                            t.c("shell-chip"),
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar.projects.meta.action_error = None;
                            cx.notify();
                        })),
                    ),
            );
            *child_ix += 1;
        }

        if let Some(ProjectEditor::CreateGroup {
            assign_project,
            input,
        }) = &self.sidebar.projects.editor
        {
            let value = input.read(cx).value();
            let invalid = valid_group_name(&value).is_none();
            let heading = if let Some(path) = assign_project {
                let name = self
                    .live
                    .as_ref()
                    .map_or(path.as_str(), |live| live.project_name(path));
                Some(if t.zh {
                    format!("新建分组并移入「{name}」")
                } else {
                    format!("New group for “{name}”")
                })
            } else {
                Some(t.tr("New project group", "新建项目分组").to_owned())
            };
            scroller = scroller.child(self.render_inline_editor_box(
                "projects-create-group",
                heading,
                input,
                invalid,
                meta.has_pending_write(),
                t.tr("Group name", "分组名称"),
                cx,
            ));
            *child_ix += 1;
        }
        scroller
    }

    /// Renders a project's custom sidebar icon (decoded image, emoji, or tinted built-in icon).
    /// Returns `None` when the project uses the default folder mark or while an image decodes.
    pub(super) fn render_live_custom_project_icon(
        &self,
        path: &str,
        size: f32,
        default_color: Hsla,
    ) -> Option<AnyElement> {
        let spec = self
            .sidebar
            .projects
            .meta
            .by_path
            .get(path)
            .and_then(|meta| meta.icon.as_ref())?;
        let image = self.sidebar.projects.meta.icon_images.get(path);
        match spec {
            ProjectIcon::Image { .. } if image.is_none() => return None,
            ProjectIcon::Emoji { value } if value.trim().is_empty() => return None,
            _ => {}
        }
        Some(render_project_icon_mark(
            Some(spec),
            image,
            false,
            size,
            default_color,
            self.theme,
        ))
    }

    /// Computes multi-root folder health (primary missing, missing added folders, total added
    /// folders) for a live project so sidebar rows can render missing / `+N` badges.
    #[allow(dead_code)]
    pub(crate) fn project_folder_health(
        &self,
        project_key: &str,
    ) -> Option<edit_model::ProjectFolderHealth> {
        let project = self.live.as_ref()?.project(project_key)?;
        Some(edit_model::ProjectFolderHealth::from_project(project))
    }

    /// Renders a compact sidebar pill when a project has missing folders or multiple source
    /// folders (`+N`), suitable for wiring into `sidebar.rs`'s project header row.
    pub(crate) fn render_project_folder_status_badge(
        &self,
        project_key: &str,
    ) -> Option<AnyElement> {
        let health = self.project_folder_health(project_key)?;
        let t = self.theme;
        let label = health.badge_label(t)?;
        let (bg, fg) = if health.any_missing() {
            (t.c("danger-tint"), t.c("danger"))
        } else {
            (t.c("shell-chip"), t.c("shell-muted"))
        };
        Some(
            row()
                .flex_shrink_0()
                .h(px(17.))
                .px(px(5.))
                .rounded(px(999.))
                .bg(bg)
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(label)
                .into_any_element(),
        )
    }

    pub(super) fn append_project_archive_confirm_if_active(
        &self,
        mut scroller: Stateful<Div>,
        project_key: &str,
        child_ix: &mut usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Some(confirm) = self
            .sidebar
            .projects
            .confirm_archive
            .as_ref()
            .filter(|c| c.path == project_key)
        else {
            return scroller;
        };
        let Some(live) = &self.live else {
            return scroller;
        };
        let t = self.theme;
        let name = live.project_name(project_key);
        let pinned = live
            .project(project_key)
            .is_some_and(|p| p.pinned_at().is_some());
        let hard_error = self.project_archive_precondition_error(project_key);
        let stops_running = confirm.running_sessions > 0 || confirm.running_work_count > 0;
        let submit_disabled = hard_error.is_some() || confirm.checking;
        let path_confirm = project_key.to_owned();
        let title = if t.zh {
            format!("归档「{name}」？")
        } else {
            format!("Archive “{name}”?")
        };
        let active_note = (confirm.active_sessions > 0).then(|| {
            if t.zh {
                format!("{} 个活跃会话将移至已归档。", confirm.active_sessions)
            } else if confirm.active_sessions == 1 {
                "1 active session will move to Archived.".to_owned()
            } else {
                format!(
                    "{} active sessions will move to Archived.",
                    confirm.active_sessions
                )
            }
        });
        let running_note = if stops_running {
            let count = confirm.running_sessions.max(confirm.running_work_count);
            Some(if t.zh {
                format!("此项目有 {count} 个运行中的会话或后台任务，归档时会先停止它们。")
            } else {
                format!("{count} running session(s) or background task(s) will be stopped.")
            })
        } else {
            None
        };
        scroller = scroller.child(
            col()
                .id("projects-archive-confirm")
                .w_full()
                .mt(px(4.))
                .mb(px(4.))
                .p(px(8.))
                .gap(px(5.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(if stops_running {
                    t.c("danger-border")
                } else {
                    t.c("border-default")
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.sidebar.projects.confirm_archive = None;
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-muted"))
                        .whitespace_normal()
                        .child(t.tr(
                            "Hides this project from the sidebar. Its folder, settings and history stay kept and can be restored from Archived.",
                            "项目将从侧栏隐藏，本地目录、设置与历史会话均会保留，可随时在「已归档」中恢复。",
                        )),
                )
                .when(confirm.checking, |el| {
                    el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Checking running work…", "正在检查运行中的任务…")),
                    )
                })
                .when_some(active_note, |el, note| {
                    el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .whitespace_normal()
                            .child(note),
                    )
                })
                .when_some(running_note, |el, note| {
                    el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("warning"))
                            .whitespace_normal()
                            .child(note),
                    )
                })
                .when(confirm.has_drafts, |el| {
                    el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("warning"))
                            .whitespace_normal()
                            .child(t.tr(
                                "Unsent drafts in this project will be discarded if archived now.",
                                "此项目存在未发送草稿，继续归档将隐藏这些会话。",
                            )),
                    )
                })
                .when(pinned, |el| {
                    el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Its sidebar pin will be cleared.",
                                "同时将解除此项目的侧栏置顶。",
                            )),
                    )
                })
                .when_some(hard_error, |el, reason| {
                    el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("danger"))
                            .whitespace_normal()
                            .child(reason),
                    )
                })
                .child(
                    row()
                        .w_full()
                        .mt(px(2.))
                        .gap(px(6.))
                        .justify_end()
                        .child(
                            div()
                                .id("projects-archive-cancel")
                                .role(Role::Button)
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sidebar.projects.confirm_archive = None;
                                    cx.notify();
                                }))
                                .child(t.tr("Cancel", "取消")),
                        )
                        .child(
                            div()
                                .id("projects-archive-submit")
                                .role(Role::Button)
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(6.))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .when(!submit_disabled, |btn| {
                                    btn.cursor_pointer()
                                        .focusable()
                                        .tab_stop(true)
                                        .bg(if stops_running {
                                            t.c("danger-tint")
                                        } else {
                                            t.c("shell-select")
                                        })
                                        .text_color(if stops_running {
                                            t.c("danger")
                                        } else {
                                            t.c("shell-ink")
                                        })
                                        .hover(|s| s.bg(t.c("shell-chip")))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.force_archive_live_project(&path_confirm, cx);
                                        }))
                                })
                                .when(submit_disabled, |btn| {
                                    btn.opacity(0.45)
                                        .bg(t.c("shell-hover"))
                                        .text_color(t.c("shell-faint"))
                                })
                                .child(if stops_running {
                                    t.tr("Stop & archive", "停止运行并归档")
                                } else {
                                    t.tr("Archive", "归档项目")
                                }),
                        ),
                ),
        );
        *child_ix += 1;
        scroller
    }

    pub(super) fn append_archived_projects_link(
        &self,
        mut scroller: Stateful<Div>,
        m: Metrics,
        child_ix: &mut usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if self.live.is_none() || self.sidebar.projects.meta.archived_projects.is_empty() {
            return scroller;
        }
        let t = self.theme;
        let count = self.sidebar.projects.meta.archived_projects.len();
        let label = if t.zh {
            format!("已归档项目（{count}）")
        } else {
            format!("Archived projects ({count})")
        };
        scroller = scroller.child(
            row()
                .id("sidebar-archived-projects-link")
                .role(Role::Button)
                .w_full()
                .h(m.snap(26.0))
                .mt(m.snap(8.0))
                .px(m.row_pad)
                .gap(px(6.))
                .rounded(px(6.))
                .flex_shrink_0()
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .text_size(px(11.5))
                .text_color(t.c("shell-faint"))
                .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar.close_popups();
                    this.load_archives(0, cx);
                    this.load_live_projects_meta(cx);
                }))
                .child(icon("Archive01Icon", 13., t.c("shell-faint")))
                .child(div().min_w_0().truncate().child(label)),
        );
        *child_ix += 1;
        scroller
    }

    pub(super) fn append_project_rename_editor_if_active(
        &self,
        mut scroller: Stateful<Div>,
        project_key: &str,
        child_ix: &mut usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if let Some(ProjectEditor::RenameProject { path, input, .. }) =
            &self.sidebar.projects.editor
            && path == project_key
        {
            let value = input.read(cx).value();
            let invalid = valid_project_name(&value).is_none();
            scroller = scroller.child(
                self.render_inline_editor_box(
                    "projects-rename-project",
                    Some(
                        self.theme
                            .tr("Project display name", "项目显示名称")
                            .to_owned(),
                    ),
                    input,
                    invalid,
                    self.sidebar.projects.meta.has_pending_write(),
                    self.theme.tr("Project display name", "项目显示名称"),
                    cx,
                ),
            );
            *child_ix += 1;
        }
        scroller
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn append_project_group_section(
        &self,
        mut scroller: Stateful<Div>,
        group: &ProjectGroup,
        member_projects: &[&str],
        data: &SidebarData<'_>,
        child_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let m = data.m;
        let t = self.theme;
        let chip = t.c("shell-chip");
        let group_id = group.id.clone();
        let open = !self.sidebar.projects.collapsed_groups.contains(&group.id);
        let hovered = matches!(
            &self.sidebar.hovered,
            Some(HoveredItem::ProjectGroup(id)) if id == &group.id
        );
        let menu_open = matches!(
            &self.sidebar.popup,
            Some(SidebarPopup::ProjectGroup { group_id: id, .. }) if id == &group.id
        );
        let show_tools = hovered || menu_open;
        let saving = self.sidebar.projects.meta.group_pending(&group.id);

        let mut group_stats = FolderStats::default();
        for &proj in member_projects {
            group_stats.merge(self.project_folder_stats(proj, data, false));
        }

        if let Some(ProjectEditor::RenameGroup {
            group_id: id,
            input,
            ..
        }) = &self.sidebar.projects.editor
            && id == &group.id
        {
            let value = input.read(cx).value();
            let invalid = valid_group_name(&value).is_none();
            scroller = scroller.child(self.render_inline_editor_box(
                "projects-rename-group",
                Some(t.tr("Rename project group", "重命名项目分组").to_owned()),
                input,
                invalid,
                self.sidebar.projects.meta.has_pending_write(),
                t.tr("Rename project group", "重命名项目分组"),
                cx,
            ));
            *child_ix += 1;
        } else {
            let (g_hov, g_ctx, g_toggle, g_more) = (
                group_id.clone(),
                group_id.clone(),
                group_id.clone(),
                group_id.clone(),
            );
            scroller = scroller.child(
                row()
                    .id(SharedString::from(format!("group-row:{}", group.id)))
                    .w_full()
                    .h(m.sec_h)
                    .mt(m.snap(8.0))
                    .px(m.row_pad)
                    .rounded(px(6.))
                    .justify_between()
                    .flex_shrink_0()
                    .when(menu_open, |el| el.bg(t.c("shell-hover")))
                    .when(hovered && !menu_open, |el| {
                        el.child(self.sidebar.hover_fill.target())
                    })
                    .on_hover(cx.listener(move |this, &hov, _, cx| {
                        this.set_hovered(HoveredItem::ProjectGroup(g_hov.clone()), hov, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.sidebar.popup = Some(SidebarPopup::ProjectGroup {
                                group_id: g_ctx.clone(),
                                pos: ev.position,
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        row()
                            .id(SharedString::from(format!("group-toggle:{}", group.id)))
                            .role(Role::Button)
                            .aria_label(group.name.clone())
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .gap(px(4.))
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sidebar.close_popups();
                                this.sidebar.projects.toggle_group_collapsed(&g_toggle);
                                cx.notify();
                            }))
                            .child(crate::ui::chevron(
                                SharedString::from(format!("group-chev:{}", group.id)),
                                open,
                                12.,
                                t.c("shell-faint"),
                                t,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if show_tools {
                                        t.c("shell-ink")
                                    } else {
                                        t.c("shell-muted")
                                    })
                                    .child(group.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-faint"))
                                    .child(member_projects.len().to_string()),
                            )
                            .when(saving, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-faint"))
                                        .child(t.tr("Saving…", "保存中…")),
                                )
                            }),
                    )
                    .when(!open && !show_tools && !group_stats.is_empty(), |el| {
                        el.child(self.render_collapsed_stats_indicator(
                            SharedString::from(format!("group-dots:{}", group.id)),
                            group_stats,
                        ))
                    })
                    .when(show_tools, |el| {
                        el.child(
                            icon_btn(
                                SharedString::from(format!("group-more:{}", group.id)),
                                (22., 22.),
                                6.,
                                "MoreHorizontalIcon",
                                14.,
                                t.tr("Group options", "分组操作"),
                                t.c("shell-muted"),
                                chip,
                                t,
                            )
                            .when(menu_open, |b| b.bg(chip))
                            .on_click(cx.listener(
                                move |this, ev: &ClickEvent, _, cx| {
                                    let same = matches!(
                                        &this.sidebar.popup,
                                        Some(SidebarPopup::ProjectGroup { group_id: id, .. })
                                            if id == &g_more
                                    );
                                    this.sidebar.popup = if same {
                                        None
                                    } else {
                                        Some(SidebarPopup::ProjectGroup {
                                            group_id: g_more.clone(),
                                            pos: ev.position(),
                                        })
                                    };
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            );
            *child_ix += 1;
        }

        let target_ix = *child_ix;
        if let Some(body) = crate::ui::disclosure_opt(
            SharedString::from(format!("group-body:{}", group.id)),
            open,
            t,
            window,
            cx,
            |window, cx| {
                let mut inner = col()
                    .id(SharedString::from(format!("group-inner:{}", group.id)))
                    .w_full();
                if member_projects.is_empty() {
                    inner = inner.child(
                        row()
                            .w_full()
                            .h(m.snap(24.0))
                            .pl(m.snap(20.0))
                            .pr(m.row_pad)
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("No projects in this group.", "此分组暂无项目。")),
                    );
                } else {
                    for &proj_key in member_projects {
                        inner = self.append_project_folder(
                            inner,
                            proj_key,
                            false,
                            data,
                            &mut { target_ix },
                            window,
                            cx,
                        );
                    }
                }
                inner.into_any_element()
            },
        ) {
            scroller = scroller.child(body);
            *child_ix += 1;
        }
        scroller
    }

    pub(super) fn render_group_popup_items(
        &self,
        group_id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = self.theme;
        let groups = &self.sidebar.projects.meta.groups;
        let Some((index, group)) = groups.iter().enumerate().find(|(_, g)| g.id == group_id) else {
            return vec![
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Group no longer exists.", "分组已不存在。"))
                    .into_any_element(),
            ];
        };
        let busy = self.sidebar.projects.meta.has_pending_write() || !self.services_ready();
        let mut items: Vec<AnyElement> = Vec::new();
        let gid_rename = group.id.clone();
        let gname_rename = group.name.clone();
        items.push(
            self.render_popup_item(
                "grp-menu-rename",
                "PencilEdit01Icon",
                t.tr("Rename", "重命名"),
                None,
                cx.listener(move |this, _, window, cx| {
                    if !busy {
                        this.open_rename_group_editor(
                            gid_rename.clone(),
                            gname_rename.clone(),
                            window,
                            cx,
                        );
                    }
                }),
            )
            .into_any_element(),
        );

        if index > 0 {
            let mut up_ids: Vec<String> = groups.iter().map(|g| g.id.clone()).collect();
            up_ids.swap(index - 1, index);
            items.push(
                self.render_popup_item(
                    "grp-menu-up",
                    "ArrowUp01Icon",
                    t.tr("Move up", "上移"),
                    None,
                    cx.listener(move |this, _, _, cx| {
                        this.sidebar.close_popups();
                        this.reorder_live_project_groups(up_ids.clone(), cx);
                    }),
                )
                .into_any_element(),
            );
        }
        if index + 1 < groups.len() {
            let mut down_ids: Vec<String> = groups.iter().map(|g| g.id.clone()).collect();
            down_ids.swap(index, index + 1);
            items.push(
                self.render_popup_item(
                    "grp-menu-down",
                    "ArrowDown01Icon",
                    t.tr("Move down", "下移"),
                    None,
                    cx.listener(move |this, _, _, cx| {
                        this.sidebar.close_popups();
                        this.reorder_live_project_groups(down_ids.clone(), cx);
                    }),
                )
                .into_any_element(),
            );
        }

        items.push(menu_divider(t).into_any_element());
        items.push(
            self.render_popup_item(
                "grp-menu-new",
                "Add01Icon",
                t.tr("New group…", "新建分组…"),
                None,
                cx.listener(|this, _, window, cx| {
                    this.open_create_group_editor(None, window, cx);
                }),
            )
            .into_any_element(),
        );
        let gid_delete = group.id.clone();
        items.push(
            self.render_popup_item(
                "grp-menu-ungroup",
                "Layers01Icon",
                t.tr("Ungroup", "解散分组"),
                None,
                cx.listener(move |this, _, _, cx| {
                    this.sidebar.close_popups();
                    this.delete_live_project_group(&gid_delete, cx);
                }),
            )
            .into_any_element(),
        );
        items
    }

    pub(super) fn render_pinned_sort_popup_items(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = self.theme;
        let current = self.sidebar.projects.meta.no_project.pinned_session_sort;
        let mut items = vec![
            div()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("shell-faint"))
                .child(t.tr("Sort pinned sessions", "排序置顶会话"))
                .into_any_element(),
        ];
        for (idx, mode) in [
            LivePinnedSort::Pin,
            LivePinnedSort::Activity,
            LivePinnedSort::Created,
            LivePinnedSort::Name,
            LivePinnedSort::Custom,
        ]
        .into_iter()
        .filter(|&mode| mode != LivePinnedSort::Custom || current == LivePinnedSort::Custom)
        .enumerate()
        {
            let active = current == mode;
            items.push(
                self.render_popup_item(
                    ("pinned-sort-opt", idx),
                    if active {
                        "Tick02Icon"
                    } else {
                        "ArrowUpDownIcon"
                    },
                    pinned_sort_label(mode, t),
                    None,
                    cx.listener(move |this, _, _, cx| {
                        this.sidebar.close_popups();
                        this.set_live_pinned_sort(mode, cx);
                    }),
                )
                .into_any_element(),
            );
        }
        items
    }

    pub(super) fn render_live_project_menu_extras(
        &self,
        project_key: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(live) = &self.live else {
            return Vec::new();
        };
        let t = self.theme;
        let is_scratch = project_key.trim().is_empty();
        let has_handle = !is_scratch && live.project_handle(project_key).is_some();
        let meta = &self.sidebar.projects.meta;
        let current_sort = meta.session_sort_of(project_key);
        let current_group = meta.group_id_of(project_key).map(str::to_owned);
        let ready = self.services_ready() && !meta.has_pending_write();

        let mut items: Vec<AnyElement> = Vec::new();
        if !self.services_ready() {
            if is_scratch || has_handle {
                items.push(menu_divider(t).into_any_element());
                items.push(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .text_size(px(11.5))
                        .text_color(t.c("shell-faint"))
                        .child(t.tr(
                            "Connect to manage groups and sorting",
                            "连接后可管理分组与排序",
                        ))
                        .into_any_element(),
                );
            }
            return items;
        }

        if has_handle && ready {
            let path = project_key.to_owned();
            let path_edit = project_key.to_owned();
            let path_settings = project_key.to_owned();
            let path_worktrees = project_key.to_owned();
            let path_change_folder = project_key.to_owned();
            let current_name = live.project_name(project_key).to_owned();
            let folder_changing = self.sidebar.projects.folder_change.is_in_progress();
            items.push(
                self.render_popup_item(
                    "proj-menu-edit",
                    "PencilEdit01Icon",
                    t.tr("Edit project…", "编辑项目…"),
                    None,
                    cx.listener(move |this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.open_edit_project_dialog(path_edit.clone(), window, cx);
                    }),
                )
                .into_any_element(),
            );
            items.push(
                self.render_popup_item(
                    "proj-menu-settings",
                    "Settings02Icon",
                    t.tr("Project settings…", "项目设置…"),
                    None,
                    cx.listener(move |this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.open_project_config(path_settings.clone(), window, cx);
                    }),
                )
                .into_any_element(),
            );
            items.push(
                self.render_popup_item(
                    "proj-menu-change-folder",
                    "FolderOpenIcon",
                    if folder_changing {
                        t.tr("Changing folder…", "正在更换文件夹…")
                    } else {
                        t.tr("Change folder…", "更改文件夹…")
                    },
                    None,
                    cx.listener(move |this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.pick_project_change_folder(path_change_folder.clone(), window, cx);
                    }),
                )
                .into_any_element(),
            );
            items.push(
                self.render_popup_item(
                    "proj-menu-worktree-settings",
                    "GitForkIcon",
                    t.tr("Worktree settings…", "工作树设置…"),
                    None,
                    cx.listener(move |this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.open_project_worktree_settings(path_worktrees.clone(), window, cx);
                    }),
                )
                .into_any_element(),
            );
            items.push(
                self.render_popup_item(
                    "proj-menu-rename",
                    "PencilEdit01Icon",
                    t.tr("Rename project…", "重命名项目…"),
                    None,
                    cx.listener(move |this, _, window, cx| {
                        this.open_rename_project_editor(
                            path.clone(),
                            current_name.clone(),
                            window,
                            cx,
                        );
                    }),
                )
                .into_any_element(),
            );
        }

        // Persisted session sort section (works for both real projects with handle and No project).
        if is_scratch || has_handle {
            let finished_count = self.project_finished_archivable_count(project_key);
            if ready && finished_count > 0 {
                let archive_proj = project_key.to_owned();
                items.push(
                    self.render_popup_item(
                        "proj-menu-archive-finished",
                        "Archive01Icon",
                        t.tr("Archive finished sessions", "归档已完成会话"),
                        Some(finished_count.to_string()),
                        cx.listener(move |this, _, window, cx| {
                            this.sidebar.close_popups();
                            this.archive_finished_sessions_in_project(&archive_proj, window, cx);
                        }),
                    )
                    .into_any_element(),
                );
            }
            if ready {
                let import_proj = (!is_scratch).then(|| project_key.to_owned());
                items.push(
                    self.render_popup_item(
                        "proj-menu-import-sessions",
                        "ComputerTerminal01Icon",
                        t.tr("Import CLI sessions…", "导入 CLI 会话…"),
                        None,
                        cx.listener(move |this, _, window, cx| {
                            this.sidebar.close_popups();
                            this.settings
                                .open_section(crate::settings::SectionId::Migration);
                            this.navigate(crate::Page::Settings, window, cx);
                            this.open_migration_cli_sessions(
                                import_proj.clone(),
                                is_scratch,
                                window,
                                cx,
                            );
                        }),
                    )
                    .into_any_element(),
                );
            }
            items.push(menu_divider(t).into_any_element());
            items.push(
                div()
                    .px(px(8.))
                    .py(px(3.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Sort sessions", "会话排序"))
                    .into_any_element(),
            );
            for (idx, mode) in [
                LiveSessionSort::Activity,
                LiveSessionSort::Created,
                LiveSessionSort::Name,
                LiveSessionSort::Custom,
            ]
            .into_iter()
            .filter(|&mode| {
                mode != LiveSessionSort::Custom || current_sort == LiveSessionSort::Custom
            })
            .enumerate()
            {
                let active = current_sort == mode;
                let target = if is_scratch {
                    SortTarget::NoProject
                } else {
                    SortTarget::Project(project_key.to_owned())
                };
                items.push(
                    self.render_popup_item(
                        ("proj-sort-opt", idx),
                        if active {
                            "Tick02Icon"
                        } else {
                            "ArrowUpDownIcon"
                        },
                        session_sort_label(mode, t),
                        None,
                        cx.listener(move |this, _, _, cx| {
                            this.sidebar.close_popups();
                            this.set_live_session_sort(target.clone(), mode, cx);
                        }),
                    )
                    .into_any_element(),
                );
            }
        }

        // Group assignment & manual move section (real authorized projects only).
        if has_handle {
            items.push(menu_divider(t).into_any_element());
            items.push(
                div()
                    .px(px(8.))
                    .py(px(3.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Move to group", "移入分组"))
                    .into_any_element(),
            );
            for (idx, group) in meta.groups.iter().enumerate() {
                let active = current_group.as_deref() == Some(group.id.as_str());
                let path = project_key.to_owned();
                let gid = group.id.clone();
                let name = group.name.clone();
                items.push(
                    row()
                        .id(("proj-group-opt", idx))
                        .w_full()
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("shell-select")))
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.sidebar.close_popups();
                            if !active {
                                this.move_live_project(&path, None, Some(Some(&gid)), cx);
                            }
                        }))
                        .child(
                            row()
                                .size(px(16.))
                                .justify_center()
                                .flex_shrink_0()
                                .child(icon(
                                    if active { "Tick02Icon" } else { "Layers01Icon" },
                                    14.,
                                    if active {
                                        t.c("shell-ink")
                                    } else {
                                        t.c("shell-muted")
                                    },
                                )),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .into_any_element(),
                );
            }
            if current_group.is_some() {
                let path = project_key.to_owned();
                items.push(
                    self.render_popup_item(
                        "proj-group-remove",
                        "Cancel01Icon",
                        t.tr("Remove from group", "移出分组"),
                        None,
                        cx.listener(move |this, _, _, cx| {
                            this.sidebar.close_popups();
                            this.move_live_project(&path, None, Some(None), cx);
                        }),
                    )
                    .into_any_element(),
                );
            }
            let path_for_new = project_key.to_owned();
            items.push(
                self.render_popup_item(
                    "proj-group-new",
                    "Add01Icon",
                    t.tr("New group…", "新建分组…"),
                    None,
                    cx.listener(move |this, _, window, cx| {
                        this.open_create_group_editor(Some(path_for_new.clone()), window, cx);
                    }),
                )
                .into_any_element(),
            );

            // Reorder within current manual section for unpinned projects.
            if self.sidebar.project_sort == ProjectSortMode::Manual
                && live
                    .project(project_key)
                    .is_some_and(|p| p.pinned_at().is_none())
            {
                let mut section: Vec<&str> = live
                    .projects
                    .iter()
                    .filter(|p| p.pinned_at().is_none())
                    .map(|p| p.path.as_str())
                    .collect();
                rows::order_manual_projects(&mut section, &meta.by_path);
                let section: Vec<&str> = section
                    .into_iter()
                    .filter(|p| meta.group_id_of(p) == current_group.as_deref())
                    .collect();
                if let Some(pos) = section.iter().position(|&p| p == project_key) {
                    if pos > 0 {
                        let path = project_key.to_owned();
                        let before = section[pos - 1].to_owned();
                        let grp = current_group.clone();
                        items.push(
                            self.render_popup_item(
                                "proj-move-up",
                                "ArrowUp01Icon",
                                t.tr("Move up", "上移"),
                                None,
                                cx.listener(move |this, _, _, cx| {
                                    this.sidebar.close_popups();
                                    this.move_live_project(
                                        &path,
                                        Some(&before),
                                        Some(grp.as_deref()),
                                        cx,
                                    );
                                }),
                            )
                            .into_any_element(),
                        );
                    }
                    if pos + 1 < section.len() {
                        let path = project_key.to_owned();
                        let before = section.get(pos + 2).map(|s| (*s).to_owned());
                        let grp = current_group;
                        items.push(
                            self.render_popup_item(
                                "proj-move-down",
                                "ArrowDown01Icon",
                                t.tr("Move down", "下移"),
                                None,
                                cx.listener(move |this, _, _, cx| {
                                    this.sidebar.close_popups();
                                    this.move_live_project(
                                        &path,
                                        before.as_deref(),
                                        Some(grp.as_deref()),
                                        cx,
                                    );
                                }),
                            )
                            .into_any_element(),
                        );
                    }
                }
            }

            // Reorder pinned projects when pinned_projects has >= 2 entries.
            if ready
                && live
                    .project(project_key)
                    .is_some_and(|p| p.pinned_at().is_some())
            {
                let mut pinned_pairs: Vec<(u64, &str)> = live
                    .projects
                    .iter()
                    .filter_map(|p| p.pinned_at().map(|at| (at, p.path.as_str())))
                    .collect();
                pinned_pairs.sort_unstable();
                let mut pinned: Vec<&str> = pinned_pairs.into_iter().map(|(_, p)| p).collect();
                rows::order_pinned_projects(&mut pinned, &meta.no_project.pinned_project_order);
                if let Some(pos) = pinned.iter().position(|&p| p == project_key) {
                    if pos > 0 {
                        let mut up: Vec<String> = pinned.iter().map(|&p| p.to_owned()).collect();
                        up.swap(pos - 1, pos);
                        items.push(
                            self.render_popup_item(
                                "proj-pin-move-up",
                                "ArrowUp01Icon",
                                t.tr("Move pinned up", "置顶上移"),
                                None,
                                cx.listener(move |this, _, _, cx| {
                                    this.sidebar.close_popups();
                                    this.set_live_pinned_project_order(&up, cx);
                                }),
                            )
                            .into_any_element(),
                        );
                    }
                    if pos + 1 < pinned.len() {
                        let mut down: Vec<String> = pinned.iter().map(|&p| p.to_owned()).collect();
                        down.swap(pos, pos + 1);
                        items.push(
                            self.render_popup_item(
                                "proj-pin-move-down",
                                "ArrowDown01Icon",
                                t.tr("Move pinned down", "置顶下移"),
                                None,
                                cx.listener(move |this, _, _, cx| {
                                    this.sidebar.close_popups();
                                    this.set_live_pinned_project_order(&down, cx);
                                }),
                            )
                            .into_any_element(),
                        );
                    }
                }
            }

            if ready {
                items.push(menu_divider(t).into_any_element());
                let path_rescan = project_key.to_owned();
                items.push(
                    self.render_popup_item(
                        "proj-menu-rescan",
                        "RefreshIcon",
                        t.tr("Rescan repositories", "重新扫描仓库"),
                        None,
                        cx.listener(move |this, _, _, cx| {
                            this.sidebar.close_popups();
                            this.rescan_live_project(&path_rescan, cx);
                        }),
                    )
                    .into_any_element(),
                );
                let path_deep_scan = project_key.to_owned();
                items.push(
                    self.render_popup_item(
                        "proj-menu-deepscan",
                        "Search01Icon",
                        t.tr("Deep scan repositories…", "深度扫描仓库…"),
                        None,
                        cx.listener(move |this, _, window, cx| {
                            this.sidebar.close_popups();
                            this.open_project_deep_scan(path_deep_scan.clone(), window, cx);
                        }),
                    )
                    .into_any_element(),
                );
                let path_archive = project_key.to_owned();
                items.push(
                    self.render_popup_item(
                        "proj-menu-archive",
                        "Archive01Icon",
                        t.tr("Archive project", "归档项目"),
                        None,
                        cx.listener(move |this, _, _, cx| {
                            this.sidebar.close_popups();
                            this.request_archive_live_project(&path_archive, cx);
                        }),
                    )
                    .into_any_element(),
                );
                let path_remove = project_key.to_owned();
                items.push(
                    self.render_popup_item(
                        "proj-menu-remove",
                        "Delete02Icon",
                        t.tr("Remove project…", "移除项目…"),
                        None,
                        cx.listener(move |this, _, window, cx| {
                            this.sidebar.close_popups();
                            this.open_project_remove_confirm(path_remove.clone(), window, cx);
                        }),
                    )
                    .into_any_element(),
                );
            }
        }

        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_and_project_name_validation_matches_host_rules() {
        assert_eq!(valid_group_name("  AI Tools  "), Some("AI Tools".into()));
        assert_eq!(valid_group_name("   "), None);
        assert_eq!(valid_group_name("bad\nname"), None);
        assert_eq!(
            valid_group_name(&"a".repeat(MAX_GROUP_NAME_CHARS + 1)),
            None
        );

        assert_eq!(valid_project_name("   "), Some(None));
        assert_eq!(valid_project_name("  My App "), Some(Some("My App".into())));
        assert_eq!(valid_project_name("bad\tname"), None);
        assert_eq!(
            valid_project_name(&"x".repeat(MAX_PROJECT_NAME_CHARS + 1)),
            None
        );

        assert!(valid_group_id("grp-1"));
        assert!(!valid_group_id(""));
        assert!(!valid_group_id("bad id"));
    }

    #[test]
    fn disconnect_and_prune_clear_stale_project_ui_state() {
        let mut state = SidebarProjectsState::default();
        state.meta.loaded = true;
        state.meta.groups.push(ProjectGroup {
            id: "g1".into(),
            name: "Core".into(),
            order: 0,
        });
        state.collapsed_groups.insert("g1".into());
        state.collapsed_groups.insert("gone".into());
        state.confirm_archive = Some(ArchiveConfirmState {
            path: "/gone".into(),
            ..ArchiveConfirmState::default()
        });
        state.meta.archived_projects.push(ArchivedProject {
            path: "/old".into(),
            name: "Old".into(),
            missing: false,
            archived_at: 100,
            handle: "arch-1".into(),
        });
        state.prune_stale_ui();
        assert!(state.collapsed_groups.contains("g1"));
        assert!(!state.collapsed_groups.contains("gone"));
        assert!(state.confirm_archive.is_none());

        state.disconnect();
        assert!(!state.meta.loaded);
        assert!(state.meta.groups.is_empty());
        assert!(state.meta.archived_projects.is_empty());
        assert!(state.editor.is_none());
    }
}
