//! Project settings, repository discovery / deep scan (`projects.deepScan`,
//! `projects.cancelDeepScan`, `projects.addRepository`), custom icon picker &
//! detection (`projects.detectIcons`, local image upload, emoji, built-in icons +
//! color swatches), project MCP overview (`projects.mcp`), and upstream-matching
//! remove project confirmation (`projects.remove`).
use std::{collections::HashMap, sync::Arc};

use super::{
    PanelMode, error_label,
    folders::FolderPurpose,
    icons::{
        BUILTIN_ICONS, COLOR_SWATCHES, CURATED_EMOJIS, ProjectIcon, decode_project_icon_image,
        icon_color_hsla, prepare_project_icon_data_url, prepare_project_icon_file,
        render_project_icon_mark,
    },
    view::{BtnTone, MONO_FONT, action_btn, icon_btn},
};
use crate::{
    Pane, Workbench,
    ui::{col, icon, row},
};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, Image, MouseButton,
    PathPromptOptions, SharedString, Window, div, img, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputState},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum IconTab {
    #[default]
    Icons,
    Emoji,
    Image,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DetectedIcon {
    pub relative_path: String,
    pub mime_type: String,
    pub data_url: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeepScanProgress {
    pub path: String,
    pub scan_id: String,
    pub scanned_dirs: usize,
    pub max_dirs: usize,
    pub found_count: usize,
    pub current_depth: usize,
    pub max_depth: usize,
    #[serde(default)]
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeepScanSummary {
    pub scanned_dirs: usize,
    pub max_dirs: usize,
    #[serde(default)]
    pub added: Vec<String>,
    pub found_count: usize,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeclaredMcpServer {
    pub name: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub files: Vec<String>,
    pub consent: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectMcpOverview {
    #[serde(default)]
    pub declared: Vec<DeclaredMcpServer>,
    #[serde(default)]
    pub consent_status: Option<String>,
    #[serde(default)]
    pub unsupported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectRepoEntry {
    pub path: String,
    pub name: String,
    pub source: String,
    pub git: bool,
    #[serde(default)]
    pub missing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotProjectDetail {
    path: String,
    #[serde(default)]
    icon: Option<ProjectIcon>,
    #[serde(default)]
    repositories: Vec<ProjectRepoEntry>,
    #[serde(default)]
    ignore_repositories: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetectIconsReply {
    action: String,
    #[serde(default)]
    icons: Vec<DetectedIcon>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeepScanReply {
    action: String,
    result: DeepScanSummary,
    #[serde(default)]
    projects: Vec<SnapshotProjectDetail>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelDeepScanReply {
    action: String,
    cancelled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddRepositoryReply {
    action: String,
    repository_path: String,
    #[serde(default)]
    already_present: bool,
    #[serde(default)]
    projects: Vec<SnapshotProjectDetail>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpReply {
    action: String,
    overview: ProjectMcpOverview,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListDetailReply {
    action: String,
    #[serde(default)]
    projects: Vec<SnapshotProjectDetail>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProjectReply {
    action: String,
    #[serde(default)]
    projects: Vec<SnapshotProjectDetail>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveProjectReply {
    action: String,
}

#[derive(Default)]
pub(super) struct ProjectState {
    pub project_path: String,
    pub list_token: Option<u32>,
    pub current_icon: Option<ProjectIcon>,
    pub current_icon_image: Option<Arc<Image>>,
    pub icon_tab: IconTab,
    pub selected_color: Option<String>,
    pub emoji_input: Option<Entity<InputState>>,
    pub icon_uploading: bool,
    pub repositories: Vec<ProjectRepoEntry>,
    pub ignore_repositories: Vec<String>,
    pub icons_token: Option<u32>,
    pub icons_loaded: bool,
    pub detected_icons: Vec<DetectedIcon>,
    pub detected_previews: HashMap<String, Arc<Image>>,
    pub icons_error: Option<String>,
    pub deep_scan_token: Option<u32>,
    pub cancel_scan_token: Option<u32>,
    pub deep_scan_progress: Option<DeepScanProgress>,
    pub deep_scan_result: Option<DeepScanSummary>,
    pub deep_scan_error: Option<String>,
    pub add_repo_token: Option<u32>,
    pub add_repo_input: Option<Entity<InputState>>,
    pub add_repo_error: Option<String>,
    pub mcp_token: Option<u32>,
    pub mcp_overview: Option<ProjectMcpOverview>,
    pub mcp_error: Option<String>,
    pub update_token: Option<u32>,
    pub remove_confirm: bool,
    pub remove_token: Option<u32>,
    pub action_error: Option<String>,
}

impl ProjectState {
    pub(super) fn owns_token(&self, token: u32) -> bool {
        self.list_token == Some(token)
            || self.icons_token == Some(token)
            || self.deep_scan_token == Some(token)
            || self.cancel_scan_token == Some(token)
            || self.add_repo_token == Some(token)
            || self.mcp_token == Some(token)
            || self.update_token == Some(token)
            || self.remove_token == Some(token)
    }

    pub(super) fn reset_for(&mut self, project_path: String, open_remove: bool) {
        self.project_path = project_path;
        self.list_token = None;
        self.current_icon = None;
        self.current_icon_image = None;
        self.icon_tab = IconTab::Icons;
        self.selected_color = None;
        self.icon_uploading = false;
        self.repositories.clear();
        self.ignore_repositories.clear();
        self.icons_token = None;
        self.icons_loaded = false;
        self.detected_icons.clear();
        self.detected_previews.clear();
        self.icons_error = None;
        self.deep_scan_token = None;
        self.cancel_scan_token = None;
        self.deep_scan_progress = None;
        self.deep_scan_result = None;
        self.deep_scan_error = None;
        self.add_repo_token = None;
        self.add_repo_error = None;
        self.mcp_token = None;
        self.mcp_overview = None;
        self.mcp_error = None;
        self.update_token = None;
        self.remove_confirm = open_remove;
        self.remove_token = None;
        self.action_error = None;
    }

    pub(super) fn receive_deep_scan_progress(&mut self, data: &Value) -> bool {
        let Ok(progress) = serde_json::from_value::<DeepScanProgress>(data["progress"].clone())
        else {
            return false;
        };
        if progress.path != self.project_path {
            return false;
        }
        if progress.done {
            self.deep_scan_progress = None;
        } else {
            self.deep_scan_progress = Some(progress);
        }
        true
    }

    fn apply_projects_detail(&mut self, projects: Vec<SnapshotProjectDetail>) -> Option<String> {
        let found = projects.into_iter().find(|p| p.path == self.project_path)?;
        self.repositories = found.repositories;
        self.ignore_repositories = found.ignore_repositories;
        self.current_icon = found.icon.clone();
        if let Some(ProjectIcon::Icon { color, .. }) = &self.current_icon {
            self.selected_color = color.clone();
        }
        match &self.current_icon {
            Some(ProjectIcon::Image {
                data_url: Some(url),
                ..
            }) => Some(url.clone()),
            _ => {
                self.current_icon_image = None;
                None
            }
        }
    }
}

impl Workbench {
    pub(crate) fn open_project_config(
        &mut self,
        project_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_config_inner(project_path, false, false, window, cx);
    }

    #[allow(dead_code)]
    pub(crate) fn open_project_deep_scan(
        &mut self,
        project_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_config_inner(project_path, true, false, window, cx);
    }

    pub(crate) fn open_project_remove_confirm(
        &mut self,
        project_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_config_inner(project_path, false, true, window, cx);
    }

    fn open_project_config_inner(
        &mut self,
        project_path: String,
        start_deep_scan: bool,
        open_remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || project_path.trim().is_empty() {
            return;
        }
        let project_name = self.live.as_ref().map_or_else(
            || project_path.clone(),
            |l| l.project_name(&project_path).to_owned(),
        );
        self.live_worktrees.mode = PanelMode::ProjectConfig {
            project_path: project_path.clone(),
            project_name,
        };
        self.live_worktrees.visible = true;
        self.live_worktrees.owner = Some(self.active);
        self.live_worktrees
            .project
            .reset_for(project_path.clone(), open_remove);
        if let Some(meta) = self.sidebar.projects.meta.by_path.get(&project_path) {
            self.live_worktrees.project.current_icon = meta.icon.clone();
            if let Some(ProjectIcon::Icon { color, .. }) = &meta.icon {
                self.live_worktrees.project.selected_color = color.clone();
            }
            if let Some(cached) = self.sidebar.projects.meta.icon_images.get(&project_path) {
                self.live_worktrees.project.current_icon_image = Some(cached.clone());
            }
        }
        self.close_turn_review(cx);
        self.show_pane(Some(Pane::Git), cx);
        self.focus_panel(window, cx);
        self.touch_live_project(&project_path, cx);
        self.request_project_detail_list(cx);
        self.request_project_mcp(cx);
        if start_deep_scan {
            self.start_project_deep_scan(cx);
        }
        cx.notify();
    }

    pub(super) fn sync_project_config_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_worktrees.project.add_repo_input.is_none() {
            let ph = self.theme.tr(
                "Absolute path to a Git repository…",
                "输入 Git 仓库的绝对路径…",
            );
            self.live_worktrees.project.add_repo_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(ph)));
        }
        if self.live_worktrees.project.emoji_input.is_none() {
            let ph = self.theme.tr("Paste an emoji…", "粘贴单个 Emoji…");
            self.live_worktrees.project.emoji_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(ph)));
        }
    }

    fn current_project_handle(&self) -> Option<String> {
        let path = &self.live_worktrees.project.project_path;
        self.live
            .as_ref()
            .and_then(|l| l.project_handle(path))
            .map(str::to_owned)
    }

    fn decode_current_icon_async(
        &mut self,
        project_path: String,
        data_url: String,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { decode_project_icon_image(&data_url) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live_worktrees.project.project_path == project_path {
                    app.live_worktrees.project.current_icon_image = decoded;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn decode_detected_previews_async(
        &mut self,
        project_path: String,
        candidates: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if candidates.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    let mut map = HashMap::new();
                    for (rel, url) in candidates {
                        if let Some(image) = decode_project_icon_image(&url) {
                            map.insert(rel, image);
                        }
                    }
                    map
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live_worktrees.project.project_path == project_path {
                    app.live_worktrees.project.detected_previews = decoded;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn request_project_detail_list(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        if let Some(token) = self.send_service("projects", 0, json!({ "action": "list" }), cx) {
            self.live_worktrees.project.list_token = Some(token);
        }
    }

    pub(super) fn request_project_detect_icons(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_worktrees.project.icons_token.is_some() {
            return;
        }
        let Some(handle) = self.current_project_handle() else {
            return;
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "detectIcons", "handle": handle }),
            cx,
        ) {
            self.live_worktrees.project.icons_token = Some(token);
            self.live_worktrees.project.icons_error = None;
            cx.notify();
        }
    }

    pub(super) fn pick_custom_project_icon_file(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready()
            || self.live_worktrees.project.update_token.is_some()
            || self.live_worktrees.project.icon_uploading
        {
            return;
        }
        let project_path = self.live_worktrees.project.project_path.clone();
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        self.live_worktrees.project.icon_uploading = true;
        self.live_worktrees.project.icons_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let picked = match dialog.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let Some(file_path) = picked else {
                let _ = this.update(cx, |app, cx| {
                    app.live_worktrees.project.icon_uploading = false;
                    cx.notify();
                });
                return;
            };
            let prepared = cx
                .background_executor()
                .spawn(async move { prepare_project_icon_file(&file_path) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.live_worktrees.project.icon_uploading = false;
                if app.live_worktrees.project.project_path != project_path {
                    return;
                }
                match prepared {
                    Ok(data_url) => app.send_project_icon_update(
                        Some(ProjectIcon::Image {
                            value: String::new(),
                            data_url: Some(data_url),
                        }),
                        cx,
                    ),
                    Err(code) => {
                        app.live_worktrees.project.icons_error = Some(code.to_owned());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn apply_detected_project_icon(&mut self, data_url: String, cx: &mut Context<Self>) {
        if !self.services_ready()
            || self.live_worktrees.project.update_token.is_some()
            || self.live_worktrees.project.icon_uploading
        {
            return;
        }
        let project_path = self.live_worktrees.project.project_path.clone();
        self.live_worktrees.project.icon_uploading = true;
        self.live_worktrees.project.icons_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { prepare_project_icon_data_url(&data_url) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.live_worktrees.project.icon_uploading = false;
                if app.live_worktrees.project.project_path != project_path {
                    return;
                }
                match prepared {
                    Ok(png_url) => app.send_project_icon_update(
                        Some(ProjectIcon::Image {
                            value: String::new(),
                            data_url: Some(png_url),
                        }),
                        cx,
                    ),
                    Err(code) => {
                        app.live_worktrees.project.icons_error = Some(code.to_owned());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn send_project_icon_update(
        &mut self,
        next_icon: Option<ProjectIcon>,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() || self.live_worktrees.project.update_token.is_some() {
            return;
        }
        let Some(handle) = self.current_project_handle() else {
            return;
        };
        let icon_val = match next_icon {
            Some(ref spec) => json!(spec),
            None => Value::Null,
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "update", "handle": handle, "icon": icon_val }),
            cx,
        ) {
            self.live_worktrees.project.update_token = Some(token);
            self.live_worktrees.project.action_error = None;
            self.live_worktrees.project.icons_error = None;
            cx.notify();
        }
    }

    pub(super) fn apply_project_icon_preset(
        &mut self,
        icon_name: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let next = icon_name.map(|name| ProjectIcon::Icon {
            value: name.to_owned(),
            color: self.live_worktrees.project.selected_color.clone(),
        });
        if next.is_none() {
            self.live_worktrees.project.selected_color = None;
        }
        self.send_project_icon_update(next, cx);
    }

    pub(super) fn apply_project_icon_color(
        &mut self,
        color: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.live_worktrees.project.selected_color = color.clone();
        let target_name = match &self.live_worktrees.project.current_icon {
            Some(ProjectIcon::Icon { value, .. }) => value.clone(),
            _ => "folder".to_owned(),
        };
        self.send_project_icon_update(
            Some(ProjectIcon::Icon {
                value: target_name,
                color,
            }),
            cx,
        );
    }

    pub(super) fn apply_project_icon_emoji(&mut self, raw: &str, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        self.send_project_icon_update(
            Some(ProjectIcon::Emoji {
                value: trimmed.to_owned(),
            }),
            cx,
        );
    }

    pub(super) fn start_project_deep_scan(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_worktrees.project.deep_scan_token.is_some() {
            return;
        }
        let Some(handle) = self.current_project_handle() else {
            return;
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "deepScan", "handle": handle }),
            cx,
        ) {
            self.live_worktrees.project.deep_scan_token = Some(token);
            self.live_worktrees.project.deep_scan_error = None;
            self.live_worktrees.project.deep_scan_result = None;
            cx.notify();
        }
    }

    pub(super) fn cancel_project_deep_scan(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_worktrees.project.cancel_scan_token.is_some() {
            return;
        }
        let Some(handle) = self.current_project_handle() else {
            return;
        };
        let scan_id = self
            .live_worktrees
            .project
            .deep_scan_progress
            .as_ref()
            .map(|p| p.scan_id.clone());
        let payload = if let Some(id) = scan_id {
            json!({ "action": "cancelDeepScan", "handle": handle, "scanId": id })
        } else {
            json!({ "action": "cancelDeepScan", "handle": handle })
        };
        if let Some(token) = self.send_service("projects", 0, payload, cx) {
            self.live_worktrees.project.cancel_scan_token = Some(token);
            cx.notify();
        }
    }

    pub(super) fn submit_project_add_repository(
        &mut self,
        repo_path: String,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() || self.live_worktrees.project.add_repo_token.is_some() {
            return;
        }
        let trimmed = repo_path.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let Some(handle) = self.current_project_handle() else {
            return;
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({
                "action": "addRepository",
                "handle": handle,
                "repositoryPath": trimmed,
            }),
            cx,
        ) {
            self.live_worktrees.project.add_repo_token = Some(token);
            self.live_worktrees.project.add_repo_error = None;
            cx.notify();
        }
    }

    pub(super) fn request_project_mcp(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_worktrees.project.mcp_token.is_some() {
            return;
        }
        let Some(handle) = self.current_project_handle() else {
            return;
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "mcp", "handle": handle }),
            cx,
        ) {
            self.live_worktrees.project.mcp_token = Some(token);
            self.live_worktrees.project.mcp_error = None;
            cx.notify();
        }
    }

    pub(super) fn restore_ignored_repository(
        &mut self,
        relative_path: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() || self.live_worktrees.project.update_token.is_some() {
            return;
        }
        let Some(handle) = self.current_project_handle() else {
            return;
        };
        let next: Vec<String> = self
            .live_worktrees
            .project
            .ignore_repositories
            .iter()
            .filter(|entry| entry.as_str() != relative_path)
            .cloned()
            .collect();
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "update", "handle": handle, "ignoreRepositories": next }),
            cx,
        ) {
            self.live_worktrees.project.update_token = Some(token);
            self.live_worktrees.project.action_error = None;
            cx.notify();
        }
    }

    pub(super) fn confirm_remove_project(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_worktrees.project.remove_token.is_some() {
            return;
        }
        let Some(handle) = self.current_project_handle() else {
            return;
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "remove", "handle": handle }),
            cx,
        ) {
            self.live_worktrees.project.remove_token = Some(token);
            self.live_worktrees.project.action_error = None;
            cx.notify();
        }
    }

    pub(super) fn receive_project_config_reply(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let project_path = self.live_worktrees.project.project_path.clone();
        if self.live_worktrees.project.list_token == Some(token) {
            self.live_worktrees.project.list_token = None;
            if let Ok(value) = result
                && let Ok(reply) = serde_json::from_value::<ListDetailReply>(value)
                && reply.action == "list"
                && let Some(data_url) = self
                    .live_worktrees
                    .project
                    .apply_projects_detail(reply.projects)
            {
                self.decode_current_icon_async(project_path, data_url, cx);
            }
            cx.notify();
            return;
        }
        if self.live_worktrees.project.icons_token == Some(token) {
            self.live_worktrees.project.icons_token = None;
            self.live_worktrees.project.icons_loaded = true;
            match result {
                Ok(value) => match serde_json::from_value::<DetectIconsReply>(value) {
                    Ok(reply) if reply.action == "detectIcons" => {
                        let pairs: Vec<(String, String)> = reply
                            .icons
                            .iter()
                            .map(|c| (c.relative_path.clone(), c.data_url.clone()))
                            .collect();
                        self.live_worktrees.project.detected_icons = reply.icons;
                        self.live_worktrees.project.detected_previews.clear();
                        self.live_worktrees.project.icons_error = None;
                        self.decode_detected_previews_async(project_path, pairs, cx);
                    }
                    _ => self.live_worktrees.project.icons_error = Some("request_failed".into()),
                },
                Err(code) => self.live_worktrees.project.icons_error = Some(code),
            }
            cx.notify();
            return;
        }
        if self.live_worktrees.project.deep_scan_token == Some(token) {
            self.live_worktrees.project.deep_scan_token = None;
            self.live_worktrees.project.cancel_scan_token = None;
            self.live_worktrees.project.deep_scan_progress = None;
            match result {
                Ok(value) => match serde_json::from_value::<DeepScanReply>(value) {
                    Ok(reply) if reply.action == "deepScan" => {
                        let summary = reply.result;
                        if let Some(url) = self
                            .live_worktrees
                            .project
                            .apply_projects_detail(reply.projects)
                        {
                            self.decode_current_icon_async(project_path, url, cx);
                        }
                        let msg = if summary.cancelled {
                            self.theme
                                .tr("Deep scan cancelled.", "已取消深度扫描。")
                                .to_owned()
                        } else if self.theme.zh {
                            format!(
                                "扫描完成：检查 {} 个目录，发现 {} 个仓库（新增 {} 个）。",
                                summary.scanned_dirs,
                                summary.found_count,
                                summary.added.len()
                            )
                        } else {
                            format!(
                                "Deep scan finished: checked {} dirs, found {} repos ({} new).",
                                summary.scanned_dirs,
                                summary.found_count,
                                summary.added.len()
                            )
                        };
                        self.live_worktrees.project.deep_scan_result = Some(summary);
                        self.live_worktrees.project.deep_scan_error = None;
                        self.notice(msg, cx);
                    }
                    _ => {
                        self.live_worktrees.project.deep_scan_error = Some("request_failed".into());
                    }
                },
                Err(code) => self.live_worktrees.project.deep_scan_error = Some(code),
            }
            cx.notify();
            return;
        }
        if self.live_worktrees.project.cancel_scan_token == Some(token) {
            self.live_worktrees.project.cancel_scan_token = None;
            if let Ok(value) = result
                && let Ok(reply) = serde_json::from_value::<CancelDeepScanReply>(value)
                && reply.action == "cancelDeepScan"
                && reply.cancelled
            {
                self.notice(
                    self.theme.tr("Cancelling deep scan…", "正在取消深度扫描…"),
                    cx,
                );
            }
            cx.notify();
            return;
        }
        if self.live_worktrees.project.add_repo_token == Some(token) {
            self.live_worktrees.project.add_repo_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<AddRepositoryReply>(value) {
                    Ok(reply) if reply.action == "addRepository" => {
                        let _ = self
                            .live_worktrees
                            .project
                            .apply_projects_detail(reply.projects);
                        self.live_worktrees.project.add_repo_error = None;
                        let msg = if reply.already_present {
                            self.theme
                                .tr(
                                    "Repository is already in this project.",
                                    "该仓库已在当前项目中。",
                                )
                                .to_owned()
                        } else if self.theme.zh {
                            format!("已添加仓库：{}", reply.repository_path)
                        } else {
                            format!("Added repository: {}", reply.repository_path)
                        };
                        self.notice(msg, cx);
                    }
                    _ => {
                        self.live_worktrees.project.add_repo_error = Some("request_failed".into());
                    }
                },
                Err(code) => self.live_worktrees.project.add_repo_error = Some(code),
            }
            cx.notify();
            return;
        }
        if self.live_worktrees.project.mcp_token == Some(token) {
            self.live_worktrees.project.mcp_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<McpReply>(value) {
                    Ok(reply) if reply.action == "mcp" => {
                        self.live_worktrees.project.mcp_overview = Some(reply.overview);
                        self.live_worktrees.project.mcp_error = None;
                    }
                    _ => self.live_worktrees.project.mcp_error = Some("request_failed".into()),
                },
                Err(code) => self.live_worktrees.project.mcp_error = Some(code),
            }
            cx.notify();
            return;
        }
        if self.live_worktrees.project.update_token == Some(token) {
            self.live_worktrees.project.update_token = None;
            match result {
                Ok(value) => {
                    if let Ok(reply) = serde_json::from_value::<UpdateProjectReply>(value)
                        && reply.action == "update"
                        && let Some(data_url) = self
                            .live_worktrees
                            .project
                            .apply_projects_detail(reply.projects)
                    {
                        self.decode_current_icon_async(project_path, data_url, cx);
                    }
                    self.live_worktrees.project.action_error = None;
                    self.notice(
                        self.theme
                            .tr("Project settings updated.", "已更新项目设置。"),
                        cx,
                    );
                    self.load_live_projects_meta(cx);
                }
                Err(code) => self.live_worktrees.project.action_error = Some(code),
            }
            cx.notify();
            return;
        }
        if self.live_worktrees.project.remove_token == Some(token) {
            self.live_worktrees.project.remove_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<RemoveProjectReply>(value) {
                    Ok(reply) if reply.action == "remove" => {
                        self.live_worktrees.project.remove_confirm = false;
                        if let Some(live) = &mut self.live {
                            live.remove_project(&project_path);
                        }
                        self.notice(
                            self.theme
                                .tr("Removed project from Oinas.", "已从 Oinas 移除该项目。"),
                            cx,
                        );
                        self.close_live_worktree_info(cx);
                        self.load_live_projects_meta(cx);
                    }
                    _ => self.live_worktrees.project.action_error = Some("request_failed".into()),
                },
                Err(code) => self.live_worktrees.project.action_error = Some(code),
            }
            cx.notify();
        }
    }
}

pub(super) fn render(
    this: &Workbench,
    project_path: &str,
    project_name: &str,
    width: f32,
    height: f32,
    cx: &Context<Workbench>,
) -> AnyElement {
    let t = this.theme;
    let narrow = width < 360.;
    let state = &this.live_worktrees.project;
    let ready = this.services_ready();
    let scanning = state.deep_scan_token.is_some() || state.deep_scan_progress.is_some();
    let icon_busy = !ready || state.update_token.is_some() || state.icon_uploading;
    let is_git = this
        .live
        .as_ref()
        .and_then(|l| l.project(project_path))
        .is_some_and(|p| p.git);
    let proj_for_wt = project_path.to_owned();
    let proj_for_browse = project_path.to_owned();
    let proj_for_rescan = project_path.to_owned();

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
                        "proj-cfg-back",
                        Some("ArrowLeft01Icon"),
                        if narrow {
                            t.tr("Back", "返回")
                        } else {
                            t.tr("Back to Git", "返回 Git")
                        },
                        BtnTone::Subtle,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_live_worktree_info(cx);
                    })),
                )
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(render_project_icon_mark(
                            state.current_icon.as_ref(),
                            state.current_icon_image.as_ref(),
                            is_git,
                            15.,
                            t.c("text-tertiary"),
                            t,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.5))
                                .child(if t.zh {
                                    format!("项目设置 · {project_name}")
                                } else {
                                    format!("Project settings · {project_name}")
                                }),
                        ),
                ),
        )
        .child(
            action_btn(
                "proj-cfg-worktrees",
                Some("GitForkIcon"),
                t.tr("Worktrees", "工作树"),
                BtnTone::Subtle,
                !ready,
                t,
            )
            .when(ready, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    this.open_project_worktree_settings(proj_for_wt.clone(), window, cx);
                }))
            }),
        );

    let mut body = col().w_full().min_w_0().p(px(12.)).gap(px(10.));

    if let Some(code) = state.action_error.as_deref() {
        body = body.child(
            div()
                .w_full()
                .p(px(9.))
                .rounded(px(8.))
                .bg(t.c("danger-tint"))
                .border_1()
                .border_color(t.c("danger-border"))
                .text_size(px(12.))
                .text_color(t.c("danger"))
                .child(error_label(code, t)),
        );
    }

    // 1. Repositories & Deep Scan Discovery card
    let mut repos_card = col()
        .w_full()
        .min_w_0()
        .p(px(11.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(6.))
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("GitBranchIcon", 13.5, t.c("text-tertiary")))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Repositories & discovery", "仓库列表与发现扫描")),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(5.))
                        .child(
                            action_btn(
                                "proj-cfg-rescan",
                                Some("RefreshIcon"),
                                t.tr("Rescan", "重新扫描"),
                                BtnTone::Subtle,
                                !ready || scanning,
                                t,
                            )
                            .when(ready && !scanning, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    this.rescan_live_project(&proj_for_rescan, cx);
                                    this.request_project_detail_list(cx);
                                }))
                            }),
                        )
                        .when(!scanning, |r| {
                            r.child(
                                action_btn(
                                    "proj-cfg-deepscan",
                                    Some("Search01Icon"),
                                    t.tr("Deep scan", "深度扫描"),
                                    BtnTone::Primary,
                                    !ready,
                                    t,
                                )
                                .when(ready, |d| {
                                    d.on_click(cx.listener(|this, _, _, cx| {
                                        this.start_project_deep_scan(cx);
                                    }))
                                }),
                            )
                        })
                        .when(scanning, |r| {
                            r.child(
                                action_btn(
                                    "proj-cfg-cancel-scan",
                                    Some("Cancel01Icon"),
                                    t.tr("Cancel scan", "取消扫描"),
                                    BtnTone::Danger,
                                    state.cancel_scan_token.is_some(),
                                    t,
                                )
                                .when(
                                    state.cancel_scan_token.is_none(),
                                    |d| {
                                        d.on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_project_deep_scan(cx);
                                        }))
                                    },
                                ),
                            )
                        }),
                ),
        );

    if let Some(progress) = &state.deep_scan_progress {
        let text = if t.zh {
            format!(
                "正在深度扫描：已检查 {}/{} 个目录（深度 {}/{}），已发现 {} 个仓库…",
                progress.scanned_dirs,
                progress.max_dirs,
                progress.current_depth,
                progress.max_depth,
                progress.found_count
            )
        } else {
            format!(
                "Deep scanning: {}/{} dirs (depth {}/{}), {} repos found…",
                progress.scanned_dirs,
                progress.max_dirs,
                progress.current_depth,
                progress.max_depth,
                progress.found_count
            )
        };
        repos_card = repos_card.child(
            div()
                .w_full()
                .p(px(8.))
                .rounded(px(7.))
                .bg(t.c("bg-subtle"))
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(text),
        );
    } else if let Some(summary) = &state.deep_scan_result {
        let text = if summary.cancelled {
            t.tr("Deep scan cancelled.", "已取消深度扫描。").to_owned()
        } else if t.zh {
            format!(
                "已检查 {}/{} 个目录，发现 {} 个仓库（新增 {} 个）{}。",
                summary.scanned_dirs,
                summary.max_dirs,
                summary.found_count,
                summary.added.len(),
                if summary.truncated {
                    "，达到扫描上限"
                } else {
                    ""
                }
            )
        } else {
            format!(
                "Scanned {}/{} dirs, found {} repos ({} new){}.",
                summary.scanned_dirs,
                summary.max_dirs,
                summary.found_count,
                summary.added.len(),
                if summary.truncated {
                    " (limit reached)"
                } else {
                    ""
                }
            )
        };
        repos_card = repos_card.child(
            div()
                .w_full()
                .p(px(8.))
                .rounded(px(7.))
                .bg(t.c("bg-subtle"))
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(text),
        );
    }

    if let Some(code) = state.deep_scan_error.as_deref() {
        repos_card = repos_card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("danger"))
                .child(error_label(code, t)),
        );
    }

    if state.repositories.is_empty() {
        repos_card = repos_card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "No repositories listed yet. Run Rescan, Deep scan, or add a repository folder below.",
                    "暂未列出仓库。可点击重新扫描、深度扫描或在下方手动添加仓库目录。",
                )),
        );
    } else {
        for repo in &state.repositories {
            let source_label = match repo.source.as_str() {
                "discovered" => t.tr("Discovered", "已发现"),
                "added" => t.tr("Added", "手动添加"),
                _ => t.tr("Primary", "主目录"),
            };
            repos_card = repos_card.child(
                row()
                    .w_full()
                    .min_w_0()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(7.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                row()
                                    .gap(px(5.))
                                    .child(icon(
                                        if repo.git {
                                            "GitBranchIcon"
                                        } else {
                                            "Folder01Icon"
                                        },
                                        12.5,
                                        t.c("text-tertiary"),
                                    ))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(repo.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(repo.path.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .bg(t.c("bg-surface"))
                            .text_size(px(10.5))
                            .text_color(if repo.missing {
                                t.c("danger")
                            } else {
                                t.c("text-tertiary")
                            })
                            .child(if repo.missing {
                                t.tr("Missing", "缺失")
                            } else {
                                source_label
                            }),
                    ),
            );
        }
    }

    if !state.ignore_repositories.is_empty() {
        repos_card = repos_card
            .child(div().w_full().h(px(1.)).bg(t.c("border-subtle")))
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Ignored repositories", "已忽略的仓库")),
            );
        for (idx, rel) in state.ignore_repositories.iter().enumerate() {
            let rel_restore = rel.clone();
            repos_card = repos_card.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(7.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(rel.clone()),
                    )
                    .child(
                        action_btn(
                            ("proj-cfg-restore-repo", idx),
                            None,
                            t.tr("Restore", "恢复"),
                            BtnTone::Outline,
                            !ready || state.update_token.is_some(),
                            t,
                        )
                        .when(ready && state.update_token.is_none(), |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.restore_ignored_repository(&rel_restore, cx);
                            }))
                        }),
                    ),
            );
        }
    }

    if let Some(input) = &state.add_repo_input {
        let input_for_submit = input.clone();
        repos_card = repos_card
            .child(div().w_full().h(px(1.)).bg(t.c("border-subtle")))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(140.))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(7.))
                            .bg(t.c("bg-app"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                Input::new(input)
                                    .id("proj-cfg-add-repo-input")
                                    .appearance(false)
                                    .font_family(MONO_FONT)
                                    .h(px(21.)),
                            ),
                    )
                    .child(
                        action_btn(
                            "proj-cfg-add-repo-submit",
                            Some("Add01Icon"),
                            t.tr("Add repo", "添加仓库"),
                            BtnTone::Outline,
                            !ready || state.add_repo_token.is_some(),
                            t,
                        )
                        .when(
                            ready && state.add_repo_token.is_none(),
                            |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    let val = input_for_submit.read(cx).value().to_string();
                                    this.submit_project_add_repository(val, cx);
                                }))
                            },
                        ),
                    )
                    .child(
                        action_btn(
                            "proj-cfg-browse-repo",
                            Some("FolderAddIcon"),
                            t.tr("Browse…", "浏览目录…"),
                            BtnTone::Subtle,
                            !ready,
                            t,
                        )
                        .when(ready, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                this.open_host_folder_browser(
                                    FolderPurpose::AddRepository {
                                        project_path: proj_for_browse.clone(),
                                    },
                                    window,
                                    cx,
                                );
                            }))
                        }),
                    ),
            );
    }
    if let Some(code) = state.add_repo_error.as_deref() {
        repos_card = repos_card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("danger"))
                .child(error_label(code, t)),
        );
    }
    body = body.child(repos_card);

    // 2. Project Custom Icon Picker (Icons + Colors / Emoji / Image upload + Repo detection)
    let mut icon_card = col()
        .w_full()
        .min_w_0()
        .p(px(11.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(6.))
                .child(
                    row()
                        .gap(px(7.))
                        .child(
                            div()
                                .size(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .bg(t.c("bg-subtle"))
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .child(render_project_icon_mark(
                                    state.current_icon.as_ref(),
                                    state.current_icon_image.as_ref(),
                                    is_git,
                                    16.,
                                    t.c("text-secondary"),
                                    t,
                                )),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Project icon", "项目自定义图标")),
                        ),
                )
                .child(
                    action_btn(
                        "proj-cfg-reset-icon",
                        None,
                        t.tr("Reset", "恢复默认"),
                        BtnTone::Subtle,
                        icon_busy || state.current_icon.is_none(),
                        t,
                    )
                    .when(!icon_busy && state.current_icon.is_some(), |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.apply_project_icon_preset(None, cx);
                        }))
                    }),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(px(4.))
                .p(px(3.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .children(
                    [
                        (IconTab::Icons, "proj-icon-tab-icons", t.tr("Icons", "图标")),
                        (IconTab::Emoji, "proj-icon-tab-emoji", t.tr("Emoji", "表情")),
                        (IconTab::Image, "proj-icon-tab-image", t.tr("Image", "图片")),
                    ]
                    .into_iter()
                    .map(|(tab, id, label)| {
                        let active = state.icon_tab == tab;
                        div()
                            .id(id)
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(24.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .bg(if active {
                                t.c("bg-surface")
                            } else {
                                gpui::transparent_black()
                            })
                            .text_color(if active {
                                t.c("text-primary")
                            } else {
                                t.c("text-secondary")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_worktrees.project.icon_tab = tab;
                                if tab == IconTab::Image
                                    && !this.live_worktrees.project.icons_loaded
                                    && this.live_worktrees.project.icons_token.is_none()
                                {
                                    this.request_project_detect_icons(cx);
                                }
                                cx.notify();
                            }))
                            .child(label)
                    }),
                ),
        );

    match state.icon_tab {
        IconTab::Icons => {
            let active_tint = icon_color_hsla(state.selected_color.as_deref(), t)
                .unwrap_or_else(|| t.c("text-secondary"));
            icon_card = icon_card
                .child(
                    row().w_full().flex_wrap().gap(px(4.)).children(
                        BUILTIN_ICONS
                            .iter()
                            .enumerate()
                            .map(|(i, &(wire, glyph, en, zh))| {
                                let selected = matches!(
                                    &state.current_icon,
                                    Some(ProjectIcon::Icon { value, .. }) if value == wire
                                );
                                let tip: SharedString = t.tr(en, zh).into();
                                div()
                                    .id(("proj-icon-preset", i))
                                    .size(px(28.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .bg(if selected {
                                        t.c("control-on-tint")
                                    } else {
                                        t.c("bg-subtle")
                                    })
                                    .border_1()
                                    .border_color(if selected {
                                        t.c("control-on")
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .when(icon_busy, |d| d.opacity(0.45))
                                    .when(!icon_busy, |d| {
                                        d.cursor_pointer()
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.apply_project_icon_preset(Some(wire), cx);
                                            }))
                                    })
                                    .child(icon(glyph, 15., active_tint))
                            }),
                    ),
                )
                .child(
                    row().w_full().flex_wrap().gap(px(6.)).pt(px(2.)).children(
                        COLOR_SWATCHES
                            .iter()
                            .enumerate()
                            .map(|(i, &(color_opt, en, zh))| {
                                let selected = state.selected_color.as_deref() == color_opt;
                                let tip: SharedString = t.tr(en, zh).into();
                                let dot = icon_color_hsla(color_opt, t);
                                div()
                                    .id(("proj-icon-color", i))
                                    .size(px(20.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(if selected {
                                        t.c("text-primary")
                                    } else {
                                        t.c("border-default")
                                    })
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .when(!icon_busy, |d| {
                                        let owned = color_opt.map(str::to_owned);
                                        d.cursor_pointer().on_click(cx.listener(
                                            move |this, _, _, cx| {
                                                this.apply_project_icon_color(owned.clone(), cx);
                                            },
                                        ))
                                    })
                                    .child(
                                        div()
                                            .size(px(12.))
                                            .rounded_full()
                                            .when_some(dot, |d, fill| d.bg(fill))
                                            .when(dot.is_none(), |d| {
                                                d.border_1().border_color(t.c("text-tertiary"))
                                            }),
                                    )
                            }),
                    ),
                );
        }
        IconTab::Emoji => {
            if let Some(emoji_ent) = &state.emoji_input {
                let emoji_submit = emoji_ent.clone();
                icon_card = icon_card.child(
                    row()
                        .w_full()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(7.))
                                .bg(t.c("bg-app"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Input::new(emoji_ent)
                                        .id("proj-icon-emoji-input")
                                        .appearance(false)
                                        .h(px(21.)),
                                ),
                        )
                        .child(
                            action_btn(
                                "proj-icon-emoji-apply",
                                Some("Tick02Icon"),
                                t.tr("Apply", "应用"),
                                BtnTone::Outline,
                                icon_busy,
                                t,
                            )
                            .when(!icon_busy, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    let val = emoji_submit.read(cx).value().to_string();
                                    this.apply_project_icon_emoji(&val, cx);
                                }))
                            }),
                        ),
                );
            }
            icon_card = icon_card.child(row().w_full().flex_wrap().gap(px(4.)).children(
                CURATED_EMOJIS.iter().enumerate().map(|(i, &emoji)| {
                    let selected = matches!(
                        &state.current_icon,
                        Some(ProjectIcon::Emoji { value }) if value == emoji
                    );
                    div()
                        .id(("proj-icon-emoji", i))
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .bg(if selected {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .text_size(px(15.))
                        .when(!icon_busy, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_project_icon_emoji(emoji, cx);
                                }))
                        })
                        .child(emoji)
                }),
            ));
        }
        IconTab::Image => {
            icon_card = icon_card.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(6.))
                    .p(px(8.))
                    .rounded(px(7.))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "PNG, WebP, SVG or ICO (auto-resized to 64×64)",
                                "支持 PNG、WebP、SVG 或 ICO（自动缩至 64×64）",
                            )),
                    )
                    .child(
                        row()
                            .gap(px(5.))
                            .child(
                                action_btn(
                                    "proj-cfg-upload-icon",
                                    Some("Add01Icon"),
                                    if state.icon_uploading {
                                        t.tr("Processing…", "处理中…")
                                    } else {
                                        t.tr("Choose image…", "选择图片…")
                                    },
                                    BtnTone::Primary,
                                    icon_busy,
                                    t,
                                )
                                .when(!icon_busy, |d| {
                                    d.on_click(cx.listener(|this, _, _, cx| {
                                        this.pick_custom_project_icon_file(cx);
                                    }))
                                }),
                            )
                            .child(
                                action_btn(
                                    "proj-cfg-detect-icons",
                                    Some("Search01Icon"),
                                    if state.icons_token.is_some() {
                                        t.tr("Detecting…", "检测中…")
                                    } else {
                                        t.tr("Detect repo", "检测仓库")
                                    },
                                    BtnTone::Outline,
                                    !ready || state.icons_token.is_some(),
                                    t,
                                )
                                .when(
                                    ready && state.icons_token.is_none(),
                                    |d| {
                                        d.on_click(cx.listener(|this, _, _, cx| {
                                            this.request_project_detect_icons(cx);
                                        }))
                                    },
                                ),
                            ),
                    ),
            );

            if state.icons_loaded {
                if state.detected_icons.is_empty() {
                    icon_card = icon_card.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "No logo or favicon files detected in this repository.",
                                "未在仓库中检测到可用的 Logo 或 Favicon 文件。",
                            )),
                    );
                } else {
                    for (idx, candidate) in state.detected_icons.iter().enumerate() {
                        let dims = match (candidate.width, candidate.height) {
                            (Some(w), Some(h)) => format!("{w}×{h}"),
                            _ => candidate.mime_type.clone(),
                        };
                        let preview = state
                            .detected_previews
                            .get(&candidate.relative_path)
                            .cloned();
                        let data_url = candidate.data_url.clone();
                        icon_card = icon_card.child(
                            row()
                                .id(("proj-detected-icon", idx))
                                .w_full()
                                .justify_between()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(5.))
                                .rounded(px(6.))
                                .bg(t.c("bg-subtle"))
                                .when(!icon_busy, |d| {
                                    d.cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.apply_detected_project_icon(data_url.clone(), cx);
                                        }))
                                })
                                .child(
                                    row()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(7.))
                                        .child(
                                            div()
                                                .size(px(22.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(4.))
                                                .bg(t.c("bg-surface"))
                                                .when_some(preview, |d, pic| {
                                                    d.child(
                                                        img(pic)
                                                            .size(px(18.))
                                                            .object_fit(gpui::ObjectFit::Contain),
                                                    )
                                                })
                                                .when(
                                                    !state
                                                        .detected_previews
                                                        .contains_key(&candidate.relative_path),
                                                    |d| {
                                                        d.child(icon(
                                                            "File01Icon",
                                                            12.,
                                                            t.c("text-tertiary"),
                                                        ))
                                                    },
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(MONO_FONT)
                                                .text_size(px(11.))
                                                .child(candidate.relative_path.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(dims),
                                ),
                        );
                    }
                }
            }
        }
    }

    if let Some(code) = state.icons_error.as_deref() {
        icon_card = icon_card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("danger"))
                .child(error_label(code, t)),
        );
    }
    body = body.child(icon_card);

    // 3. Project MCP Overview card (`projects.mcp`)
    let mcp_refresh_tip: SharedString = t.tr("Refresh project MCP", "刷新项目 MCP").into();
    let mut mcp_card = col()
        .w_full()
        .min_w_0()
        .p(px(11.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            row()
                .w_full()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Project MCP (.mcp.json)", "项目级 MCP（.mcp.json）")),
                )
                .child(
                    icon_btn(
                        "proj-cfg-mcp-refresh",
                        "RefreshIcon",
                        !ready || state.mcp_token.is_some(),
                        t,
                    )
                    .tooltip(move |window, cx| {
                        Tooltip::new(mcp_refresh_tip.clone()).build(window, cx)
                    })
                    .when(ready && state.mcp_token.is_none(), |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.request_project_mcp(cx);
                        }))
                    }),
                ),
        );

    if let Some(code) = state.mcp_error.as_deref() {
        mcp_card = mcp_card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("danger"))
                .child(error_label(code, t)),
        );
    } else if state.mcp_token.is_some() && state.mcp_overview.is_none() {
        mcp_card = mcp_card.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Reading project MCP configuration…",
                    "正在读取项目 MCP 配置…",
                )),
        );
    } else if let Some(overview) = &state.mcp_overview {
        if overview.unsupported {
            mcp_card = mcp_card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "This host does not expose project MCP inspection.",
                        "当前主机不支持项目 MCP 概览。",
                    )),
            );
        } else if overview.declared.is_empty() {
            mcp_card = mcp_card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "No MCP servers declared in this project folder.",
                        "此项目目录中未声明项目级 MCP 服务。",
                    )),
            );
        } else {
            for server in &overview.declared {
                let consent_label = match server.consent.as_str() {
                    "allowed" => t.tr("Allowed", "已授权"),
                    "skipped" => t.tr("Skipped", "已跳过"),
                    _ => t.tr("Pending", "待授权"),
                };
                mcp_card = mcp_card.child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .bg(t.c("bg-subtle"))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(server.name.clone()),
                                )
                                .when(!server.target.is_empty(), |c| {
                                    c.child(
                                        div()
                                            .truncate()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-secondary"))
                                            .child(server.target.clone()),
                                    )
                                })
                                .when(!server.files.is_empty(), |c| {
                                    c.child(
                                        div()
                                            .truncate()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(server.files.join(", ")),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .bg(t.c("bg-surface"))
                                .text_size(px(10.5))
                                .text_color(if server.consent == "allowed" {
                                    t.c("success")
                                } else {
                                    t.c("warning")
                                })
                                .child(consent_label),
                        ),
                );
            }
            if matches!(
                overview.consent_status.as_deref(),
                Some("skipped") | Some("mixed")
            ) {
                mcp_card = mcp_card.child(
                    div()
                        .w_full()
                        .p(px(8.))
                        .rounded(px(7.))
                        .bg(t.c("warning-tint"))
                        .text_size(px(11.))
                        .text_color(t.c("warning"))
                        .child(t.tr(
                            "Some project-declared MCP configs are currently skipped by folder consent.",
                            "部分项目级 MCP 配置当前处于跳过授权状态。",
                        )),
                );
            }
        }
    }
    body = body.child(mcp_card);

    // 4. Remove Project confirmation matching upstream `RemoveProjectDialog`
    if state.remove_confirm {
        let removing = state.remove_token.is_some();
        body = body.child(
            col()
                .w_full()
                .p(px(11.))
                .gap(px(8.))
                .rounded(px(9.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("danger-border"))
                .child(
                    row()
                        .gap(px(6.))
                        .child(icon("Delete02Icon", 14., t.c("danger")))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.5))
                                .child(if t.zh {
                                    format!("移除项目「{project_name}」？")
                                } else {
                                    format!("Remove “{project_name}”?")
                                }),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "Its sessions in Oinas will be removed and running sessions will stop. Your folder on disk stays untouched.",
                            "该项目在 Oinas 中的会话会被移除并停止运行中的会话，但磁盘上的本地目录不会被删除。",
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .justify_end()
                        .gap(px(7.))
                        .child(
                            action_btn(
                                "proj-cfg-remove-cancel",
                                None,
                                t.tr("Cancel", "取消"),
                                BtnTone::Outline,
                                removing,
                                t,
                            )
                            .when(!removing, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| {
                                    this.live_worktrees.project.remove_confirm = false;
                                    cx.notify();
                                }))
                            }),
                        )
                        .child(
                            action_btn(
                                "proj-cfg-remove-confirm",
                                Some("Delete02Icon"),
                                if removing {
                                    t.tr("Removing…", "正在移除…")
                                } else {
                                    t.tr("Remove project", "确认移除")
                                },
                                BtnTone::Danger,
                                !ready || removing,
                                t,
                            )
                            .when(ready && !removing, |d| {
                                d.on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_remove_project(cx);
                                }))
                            }),
                        ),
                ),
        );
    } else {
        body = body.child(
            row().w_full().justify_between().child(
                action_btn(
                    "proj-cfg-ask-remove",
                    Some("Delete02Icon"),
                    t.tr("Remove project…", "移除项目…"),
                    BtnTone::Danger,
                    !ready,
                    t,
                )
                .when(ready, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.live_worktrees.project.remove_confirm = true;
                        cx.notify();
                    }))
                }),
            ),
        );
    }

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
                .id("proj-cfg-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(body),
        )
        .into_any_element()
}
