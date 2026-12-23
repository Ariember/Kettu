//! Host folder browser backed by upstream `paths.places`, `paths.drives`,
//! `paths.complete`, and `paths.mkdir` — usable for both adding a project
//! (`projects.add`) and choosing a repository folder (`projects.addRepository`).
use super::{
    PanelMode, error_label,
    view::{BtnTone, MONO_FONT, action_btn, icon_btn},
};
use crate::{
    Pane, Workbench,
    ui::{col, icon, row},
};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, MouseButton, SharedString, Window,
    div, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputState},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FolderPurpose {
    AddProject,
    AddRepository { project_path: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct PathVolume {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct PathEntry {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub repo: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlacesReply {
    action: String,
    #[serde(default)]
    home: String,
    #[serde(default)]
    volumes: Vec<PathVolume>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DrivesReply {
    action: String,
    #[serde(default)]
    drives: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompleteReply {
    action: String,
    folder: String,
    #[serde(default)]
    entries: Vec<PathEntry>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MkdirReply {
    action: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddProjectReply {
    action: String,
    #[serde(default)]
    project: Option<crate::host::live::Project>,
}

#[derive(Default)]
pub(super) struct FolderBrowserState {
    pub purpose: Option<FolderPurpose>,
    pub home: String,
    pub volumes: Vec<PathVolume>,
    pub drives: Vec<String>,
    pub current_folder: String,
    pub showing_drives: bool,
    pub entries: Vec<PathEntry>,
    pub selected_path: Option<String>,
    pub places_token: Option<u32>,
    pub drives_token: Option<u32>,
    pub complete_token: Option<u32>,
    pub mkdir_token: Option<u32>,
    pub submit_token: Option<u32>,
    pub creating_folder: bool,
    pub mkdir_input: Option<Entity<InputState>>,
    pub error: Option<String>,
}

impl FolderBrowserState {
    pub(super) fn owns_token(&self, token: u32) -> bool {
        self.places_token == Some(token)
            || self.drives_token == Some(token)
            || self.complete_token == Some(token)
            || self.mkdir_token == Some(token)
            || self.submit_token == Some(token)
    }

    fn reset(&mut self, purpose: FolderPurpose) {
        self.purpose = Some(purpose);
        self.showing_drives = false;
        self.entries.clear();
        self.selected_path = None;
        self.places_token = None;
        self.drives_token = None;
        self.complete_token = None;
        self.mkdir_token = None;
        self.submit_token = None;
        self.creating_folder = false;
        self.error = None;
    }
}

pub(super) fn join_host_path(folder: &str, name: &str) -> String {
    let sep = if folder.contains('\\') { '\\' } else { '/' };
    if folder.ends_with('/') || folder.ends_with('\\') {
        format!("{folder}{name}")
    } else {
        format!("{folder}{sep}{name}")
    }
}

pub(super) fn parent_host_path(folder: &str) -> Option<String> {
    let trimmed = folder.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    // Windows drive root like `C:`
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return None;
    }
    let sep_idx = trimmed.rfind(['/', '\\'])?;
    if sep_idx == 0 {
        return Some("/".to_owned());
    }
    let prefix = &trimmed[..sep_idx];
    if prefix.len() == 2 && prefix.as_bytes()[1] == b':' {
        return Some(format!("{prefix}\\"));
    }
    Some(prefix.to_owned())
}

impl Workbench {
    pub(crate) fn open_host_folder_browser(
        &mut self,
        purpose: FolderPurpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        let start = match &purpose {
            FolderPurpose::AddRepository { project_path } => project_path.clone(),
            FolderPurpose::AddProject => "~".to_owned(),
        };
        self.live_worktrees.mode = PanelMode::FolderBrowser;
        self.live_worktrees.visible = true;
        self.live_worktrees.owner = Some(self.active);
        self.live_worktrees.folders.reset(purpose);
        self.close_turn_review(cx);
        self.show_pane(Some(Pane::Git), cx);
        self.focus_panel(window, cx);
        self.request_folder_places(cx);
        self.request_folder_drives(cx);
        self.request_folder_complete(&start, cx);
        cx.notify();
    }

    pub(super) fn sync_folder_browser_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_worktrees.folders.mkdir_input.is_none() {
            let ph = self.theme.tr("New folder name", "新建文件夹名称");
            self.live_worktrees.folders.mkdir_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(ph)));
        }
    }

    fn request_folder_places(&mut self, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service("projects", 0, json!({ "action": "pathPlaces" }), cx)
        {
            self.live_worktrees.folders.places_token = Some(token);
        }
    }

    fn request_folder_drives(&mut self, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service("projects", 0, json!({ "action": "pathDrives" }), cx)
        {
            self.live_worktrees.folders.drives_token = Some(token);
        }
    }

    pub(super) fn request_folder_complete(&mut self, raw_path: &str, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let listing = if raw_path == "~" {
            "~/".to_owned()
        } else if raw_path.ends_with('/') || raw_path.ends_with('\\') {
            raw_path.to_owned()
        } else if raw_path.contains('\\') {
            format!("{raw_path}\\")
        } else {
            format!("{raw_path}/")
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "pathComplete", "path": listing }),
            cx,
        ) {
            self.live_worktrees.folders.complete_token = Some(token);
            self.live_worktrees.folders.showing_drives = false;
            self.live_worktrees.folders.selected_path = None;
            self.live_worktrees.folders.error = None;
            cx.notify();
        }
    }

    pub(super) fn submit_folder_mkdir(&mut self, name: String, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_worktrees.folders.mkdir_token.is_some() {
            return;
        }
        let parent = self.live_worktrees.folders.current_folder.clone();
        let trimmed = name.trim().to_owned();
        if parent.is_empty() || trimmed.is_empty() {
            return;
        }
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "pathMkdir", "parent": parent, "name": trimmed }),
            cx,
        ) {
            self.live_worktrees.folders.mkdir_token = Some(token);
            self.live_worktrees.folders.error = None;
            cx.notify();
        }
    }

    pub(super) fn confirm_folder_selection(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_worktrees.folders.submit_token.is_some() {
            return;
        }
        let chosen = self
            .live_worktrees
            .folders
            .selected_path
            .clone()
            .unwrap_or_else(|| self.live_worktrees.folders.current_folder.clone());
        if chosen.is_empty() {
            return;
        }
        match self.live_worktrees.folders.purpose.clone() {
            Some(FolderPurpose::AddProject) => {
                if let Some(token) = self.send_service(
                    "projects",
                    0,
                    json!({ "action": "addProject", "path": chosen }),
                    cx,
                ) {
                    self.live_worktrees.folders.submit_token = Some(token);
                    self.live_worktrees.folders.error = None;
                    cx.notify();
                }
            }
            Some(FolderPurpose::AddRepository { project_path }) => {
                let project_name = self.live.as_ref().map_or_else(
                    || project_path.clone(),
                    |l| l.project_name(&project_path).to_owned(),
                );
                self.live_worktrees.mode = PanelMode::ProjectConfig {
                    project_path,
                    project_name,
                };
                self.submit_project_add_repository(chosen, cx);
                cx.notify();
            }
            None => {}
        }
    }

    pub(super) fn receive_folder_browser_reply(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_worktrees.folders;
        if state.places_token == Some(token) {
            state.places_token = None;
            if let Ok(value) = result
                && let Ok(reply) = serde_json::from_value::<PlacesReply>(value)
                && reply.action == "pathPlaces"
            {
                state.home = reply.home;
                state.volumes = reply.volumes;
            }
            cx.notify();
            return;
        }
        if state.drives_token == Some(token) {
            state.drives_token = None;
            if let Ok(value) = result
                && let Ok(reply) = serde_json::from_value::<DrivesReply>(value)
                && reply.action == "pathDrives"
            {
                state.drives = reply.drives;
            }
            cx.notify();
            return;
        }
        if state.complete_token == Some(token) {
            state.complete_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<CompleteReply>(value) {
                    Ok(reply) if reply.action == "pathComplete" => {
                        state.current_folder = reply.folder;
                        state.entries = reply
                            .entries
                            .into_iter()
                            .filter(|e| e.kind == "folder")
                            .collect();
                        state.error = reply.error;
                    }
                    _ => state.error = Some("request_failed".into()),
                },
                Err(code) => state.error = Some(code),
            }
            cx.notify();
            return;
        }
        if state.mkdir_token == Some(token) {
            state.mkdir_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<MkdirReply>(value) {
                    Ok(reply) if reply.action == "pathMkdir" => {
                        state.creating_folder = false;
                        state.selected_path = Some(reply.path);
                        let current = state.current_folder.clone();
                        self.notice(self.theme.tr("Folder created.", "已新建文件夹。"), cx);
                        self.request_folder_complete(&current, cx);
                    }
                    _ => state.error = Some("request_failed".into()),
                },
                Err(code) => state.error = Some(code),
            }
            cx.notify();
            return;
        }
        if state.submit_token == Some(token) {
            state.submit_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<AddProjectReply>(value) {
                    Ok(reply) if reply.action == "addProject" => {
                        if let Some(project) = reply.project
                            && let Some(live) = &mut self.live
                        {
                            let _ = live.add_project(project);
                        }
                        self.notice(self.theme.tr("Project added.", "已添加项目。"), cx);
                        self.close_live_worktree_info(cx);
                        self.load_live_projects_meta(cx);
                    }
                    _ => state.error = Some("request_failed".into()),
                },
                Err(code) => state.error = Some(code),
            }
            cx.notify();
        }
    }
}

pub(super) fn render(
    this: &Workbench,
    width: f32,
    height: f32,
    cx: &Context<Workbench>,
) -> AnyElement {
    let t = this.theme;
    let state = &this.live_worktrees.folders;
    let loading = state.complete_token.is_some();
    let submitting = state.submit_token.is_some();
    let parent = if state.showing_drives {
        None
    } else {
        parent_host_path(&state.current_folder)
    };
    let can_go_drives = !state.showing_drives && parent.is_none() && !state.drives.is_empty();
    let title = match &state.purpose {
        Some(FolderPurpose::AddRepository { .. }) => {
            t.tr("Choose repository folder", "选择仓库目录")
        }
        _ => t.tr("Browse host folders", "浏览主机目录"),
    };
    let up_tip: SharedString = t.tr("Parent folder", "上一级目录").into();

    let header = row()
        .flex_none()
        .w_full()
        .min_h(px(38.))
        .px(px(10.))
        .py(px(6.))
        .gap(px(8.))
        .justify_between()
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .child(
                    action_btn(
                        "folder-browser-back",
                        Some("ArrowLeft01Icon"),
                        t.tr("Back", "返回"),
                        BtnTone::Subtle,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        match this.live_worktrees.folders.purpose.clone() {
                            Some(FolderPurpose::AddRepository { project_path }) => {
                                let project_name = this.live.as_ref().map_or_else(
                                    || project_path.clone(),
                                    |l| l.project_name(&project_path).to_owned(),
                                );
                                this.live_worktrees.mode = PanelMode::ProjectConfig {
                                    project_path,
                                    project_name,
                                };
                                cx.notify();
                            }
                            _ => this.close_live_worktree_info(cx),
                        }
                    })),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.5))
                        .child(title),
                ),
        )
        .child(
            action_btn(
                "folder-browser-new-dir",
                Some("FolderAddIcon"),
                t.tr("New folder", "新建文件夹"),
                BtnTone::Subtle,
                state.showing_drives || state.current_folder.is_empty(),
                t,
            )
            .when(
                !state.showing_drives && !state.current_folder.is_empty(),
                |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.live_worktrees.folders.creating_folder =
                            !this.live_worktrees.folders.creating_folder;
                        cx.notify();
                    }))
                },
            ),
        );

    let mut body = col().w_full().min_w_0().p(px(12.)).gap(px(8.));

    // Places & drives quick bar
    if !state.home.is_empty() || !state.volumes.is_empty() || !state.drives.is_empty() {
        let mut quick = row().w_full().flex_wrap().gap(px(5.));
        if !state.home.is_empty() {
            let home = state.home.clone();
            quick = quick.child(
                action_btn(
                    "folder-place-home",
                    Some("Folder01Icon"),
                    t.tr("Home", "主目录"),
                    BtnTone::Subtle,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_folder_complete(&home, cx);
                })),
            );
        }
        for (idx, vol) in state.volumes.iter().enumerate() {
            let vol_path = vol.path.clone();
            quick = quick.child(
                action_btn(
                    ("folder-place-vol", idx),
                    None,
                    vol.name.clone(),
                    BtnTone::Subtle,
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.request_folder_complete(&vol_path, cx);
                })),
            );
        }
        if !state.drives.is_empty() {
            quick = quick.child(
                action_btn(
                    "folder-place-drives",
                    None,
                    t.tr("This PC", "此电脑"),
                    BtnTone::Subtle,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_worktrees.folders.showing_drives = true;
                    this.live_worktrees.folders.selected_path = None;
                    cx.notify();
                })),
            );
        }
        body = body.child(quick);
    }

    // Current path & Up button
    body = body.child(
        row()
            .w_full()
            .gap(px(6.))
            .p(px(7.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                icon_btn(
                    "folder-browser-up",
                    "ArrowUp01Icon",
                    parent.is_none() && !can_go_drives,
                    t,
                )
                .tooltip(move |window, cx| Tooltip::new(up_tip.clone()).build(window, cx))
                .when(parent.is_some() || can_go_drives, |d| {
                    let parent_target = parent.clone();
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = &parent_target {
                            this.request_folder_complete(p, cx);
                        } else {
                            this.live_worktrees.folders.showing_drives = true;
                            this.live_worktrees.folders.selected_path = None;
                            cx.notify();
                        }
                    }))
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(MONO_FONT)
                    .text_size(px(11.5))
                    .child(if state.showing_drives {
                        t.tr("This PC", "此电脑").to_owned()
                    } else if state.current_folder.is_empty() {
                        t.tr("Loading…", "加载中…").to_owned()
                    } else {
                        state.current_folder.clone()
                    }),
            ),
    );

    // Inline mkdir row (`paths.mkdir`)
    if state.creating_folder
        && let Some(mkdir_ent) = &state.mkdir_input
    {
        let mkdir_submit = mkdir_ent.clone();
        body = body.child(
            row()
                .w_full()
                .gap(px(6.))
                .p(px(7.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Input::new(mkdir_ent)
                                .id("folder-browser-mkdir-input")
                                .appearance(false)
                                .h(px(22.)),
                        ),
                )
                .child(
                    action_btn(
                        "folder-browser-mkdir-ok",
                        Some("Tick02Icon"),
                        t.tr("Create", "创建"),
                        BtnTone::Primary,
                        state.mkdir_token.is_some(),
                        t,
                    )
                    .when(state.mkdir_token.is_none(), |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            let name = mkdir_submit.read(cx).value().to_string();
                            this.submit_folder_mkdir(name, cx);
                        }))
                    }),
                ),
        );
    }

    if let Some(code) = state.error.as_deref() {
        body = body.child(
            div()
                .w_full()
                .p(px(8.))
                .rounded(px(7.))
                .bg(t.c("danger-tint"))
                .border_1()
                .border_color(t.c("danger-border"))
                .text_size(px(11.5))
                .text_color(t.c("danger"))
                .child(error_label(code, t)),
        );
    }

    // Folder or Drives list
    let mut list = col()
        .w_full()
        .p(px(6.))
        .gap(px(3.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"));

    if state.showing_drives {
        for (idx, drive) in state.drives.iter().enumerate() {
            let target = drive.clone();
            list = list.child(
                row()
                    .id(("folder-drive", idx))
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_folder_complete(&target, cx);
                    }))
                    .child(icon("Folder01Icon", 14., t.c("text-tertiary")))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .child(drive.clone()),
                    ),
            );
        }
    } else if loading && state.entries.is_empty() {
        list = list.child(
            div()
                .p(px(10.))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Loading folders…", "正在读取目录…")),
        );
    } else if state.entries.is_empty() {
        list = list.child(
            div()
                .p(px(10.))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("No subfolders here.", "此目录下没有子文件夹。")),
        );
    } else {
        for (idx, entry) in state.entries.iter().enumerate() {
            let full = join_host_path(&state.current_folder, &entry.name);
            let selected = state.selected_path.as_deref() == Some(full.as_str());
            let open_path = full.clone();
            let select_path = full;
            list = list.child(
                row()
                    .id(("folder-entry", idx))
                    .w_full()
                    .justify_between()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .bg(if selected {
                        t.c("shell-select")
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(
                        row()
                            .id(("folder-entry-select", idx))
                            .flex_1()
                            .min_w_0()
                            .gap(px(7.))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_worktrees.folders.selected_path =
                                    Some(select_path.clone());
                                cx.notify();
                            }))
                            .child(icon(
                                if entry.repo {
                                    "GitBranchIcon"
                                } else {
                                    "Folder01Icon"
                                },
                                13.5,
                                t.c(if entry.repo {
                                    "control-on"
                                } else {
                                    "text-tertiary"
                                }),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(entry.name.clone()),
                            ),
                    )
                    .child(
                        action_btn(
                            ("folder-entry-open", idx),
                            None,
                            t.tr("Open", "进入"),
                            BtnTone::Subtle,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_folder_complete(&open_path, cx);
                        })),
                    ),
            );
        }
    }

    body = body.child(list).child(
        row().w_full().justify_end().gap(px(7.)).child(
            action_btn(
                "folder-browser-choose",
                Some("Tick02Icon"),
                if submitting {
                    t.tr("Opening…", "正在打开…")
                } else if state.selected_path.is_some() {
                    t.tr("Use selected folder", "选择所选目录")
                } else {
                    t.tr("Use current folder", "选择当前目录")
                },
                BtnTone::Primary,
                state.showing_drives || state.current_folder.is_empty() || submitting,
                t,
            )
            .when(
                !state.showing_drives && !state.current_folder.is_empty() && !submitting,
                |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_folder_selection(cx);
                    }))
                },
            ),
        ),
    );

    col()
        .w(px(width))
        .h(px(height))
        .min_w_0()
        .min_h_0()
        .bg(t.c("bg-app"))
        .text_color(t.c("text-primary"))
        .text_size(px(t.ui))
        .overflow_hidden()
        .child(header)
        .child(
            div()
                .id("folder-browser-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(body),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_path_join_and_parent_handle_posix_and_windows() {
        assert_eq!(join_host_path("/home/user", "repo"), "/home/user/repo");
        assert_eq!(join_host_path("C:\\", "code"), "C:\\code");
        assert_eq!(join_host_path("C:\\code", "kettu"), "C:\\code\\kettu");

        assert_eq!(
            parent_host_path("/home/user/repo"),
            Some("/home/user".into())
        );
        assert_eq!(parent_host_path("/home"), Some("/".into()));
        assert_eq!(parent_host_path("/"), None);
        assert_eq!(parent_host_path("C:\\code\\kettu"), Some("C:\\code".into()));
        assert_eq!(parent_host_path("C:\\code"), Some("C:\\".into()));
        assert_eq!(parent_host_path("C:\\"), None);
    }
}
