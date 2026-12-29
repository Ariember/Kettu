//! Project worktree settings panel matching upstream `WorktreeSettingsDialog`
//! (`projects.worktreeSettings` / `projects.updateWorktreeSettings`).
use super::{
    PanelMode, error_label,
    view::{BtnTone, MONO_FONT, action_btn, icon_btn},
};
use crate::{
    Pane, Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, FontWeight, MouseButton, SharedString,
    Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _,
    checkbox::Checkbox,
    input::{Input, InputState, Textarea, TextareaState},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const DEFAULT_BRANCH_TEMPLATE: &str = "kettu/{slug}";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DefaultWorkspace {
    #[default]
    Inherit,
    Local,
    Worktree,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectWorktreeSettings {
    pub branch_template: String,
    #[serde(default)]
    pub copy: Vec<String>,
    #[serde(default)]
    pub setup: Option<String>,
    #[serde(default = "default_true")]
    pub wait_for_setup: bool,
    #[serde(default)]
    pub default_workspace: DefaultWorkspace,
    #[serde(default)]
    pub bots_on_current_branch: Option<bool>,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoadSettingsReply {
    action: String,
    #[serde(default)]
    unsupported: bool,
    #[serde(default)]
    settings: Option<ProjectWorktreeSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveSettingsReply {
    action: String,
    settings: ProjectWorktreeSettings,
}

#[derive(Default)]
pub(crate) struct SettingsState {
    pub project_path: String,
    pub loading_token: Option<u32>,
    pub saving_token: Option<u32>,
    pub unsupported: bool,
    pub load_error: Option<String>,
    pub save_error: Option<String>,
    pub loaded: Option<ProjectWorktreeSettings>,
    pub default_workspace: DefaultWorkspace,
    pub wait_for_setup: bool,
    pub bots_on_current_branch: bool,
    pub branch_input: Option<Entity<InputState>>,
    pub copy_input: Option<Entity<TextareaState>>,
    pub setup_input: Option<Entity<TextareaState>>,
    needs_input_sync: bool,
}

impl SettingsState {
    pub(super) fn owns_token(&self, token: u32) -> bool {
        self.loading_token == Some(token) || self.saving_token == Some(token)
    }

    pub(crate) fn reset_for(&mut self, project_path: String) {
        self.project_path = project_path;
        self.loading_token = None;
        self.saving_token = None;
        self.unsupported = false;
        self.load_error = None;
        self.save_error = None;
        self.loaded = None;
        self.default_workspace = DefaultWorkspace::Inherit;
        self.wait_for_setup = true;
        self.bots_on_current_branch = false;
        self.needs_input_sync = true;
    }

    pub(crate) fn apply_loaded(&mut self, settings: ProjectWorktreeSettings) {
        self.default_workspace = settings.default_workspace;
        self.wait_for_setup = settings.wait_for_setup;
        self.bots_on_current_branch = settings.bots_on_current_branch.unwrap_or(false);
        self.loaded = Some(settings);
        self.load_error = None;
        self.save_error = None;
        self.unsupported = false;
        self.needs_input_sync = true;
    }
}

impl SettingsState {
    pub(crate) fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Workbench>) {
        let state = self;
        if state.branch_input.is_none() {
            state.branch_input =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(DEFAULT_BRANCH_TEMPLATE)));
        }
        if state.copy_input.is_none() {
            state.copy_input = Some(cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 5)
                    .placeholder(".env")
            }));
        }
        if state.setup_input.is_none() {
            state.setup_input = Some(cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 4)
                    .placeholder("pnpm install")
            }));
        }
        if !state.needs_input_sync {
            return;
        }
        state.needs_input_sync = false;
        let Some(loaded) = state.loaded.clone() else {
            return;
        };
        if let Some(branch) = &state.branch_input {
            branch.update(cx, |st, cx| {
                st.set_value(loaded.branch_template.clone(), window, cx);
            });
        }
        if let Some(copy) = &state.copy_input {
            copy.update(cx, |st, cx| {
                st.set_value(loaded.copy.join("\n"), window, cx);
            });
        }
        if let Some(setup) = &state.setup_input {
            setup.update(cx, |st, cx| {
                st.set_value(loaded.setup.clone().unwrap_or_default(), window, cx);
            });
        }
    }

    pub(crate) fn changes(&self, cx: &Context<Workbench>) -> Map<String, Value> {
        let Some(opened) = self.loaded.as_ref().filter(|_| !self.needs_input_sync) else {
            return Map::new();
        };
        let branch_val = self
            .branch_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let copy_val = self
            .copy_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let setup_val = self
            .setup_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();

        build_settings_changes(
            opened,
            self.default_workspace,
            &branch_val,
            &copy_val,
            &setup_val,
            self.wait_for_setup,
            self.bots_on_current_branch,
        )
    }
}

pub(super) fn parse_copy_paths(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

pub(super) fn build_settings_changes(
    opened: &ProjectWorktreeSettings,
    default_workspace: DefaultWorkspace,
    branch_raw: &str,
    copy_raw: &str,
    setup_raw: &str,
    wait_for_setup: bool,
    bots_on_current_branch: bool,
) -> Map<String, Value> {
    let mut changes = Map::new();
    let branch = {
        let trimmed = branch_raw.trim();
        if trimmed.is_empty() {
            DEFAULT_BRANCH_TEMPLATE.to_owned()
        } else {
            trimmed.to_owned()
        }
    };
    if branch != opened.branch_template {
        changes.insert("branchTemplate".into(), json!(branch));
    }
    let copy = parse_copy_paths(copy_raw);
    let opened_copy = parse_copy_paths(&opened.copy.join("\n"));
    if copy != opened_copy {
        changes.insert("copy".into(), json!(copy));
    }
    let setup = {
        let trimmed = setup_raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    };
    let opened_setup = opened
        .setup
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if setup != opened_setup {
        changes.insert("setup".into(), json!(setup));
    }
    if wait_for_setup != opened.wait_for_setup {
        changes.insert("waitForSetup".into(), json!(wait_for_setup));
    }
    if default_workspace != opened.default_workspace {
        changes.insert("defaultWorkspace".into(), json!(default_workspace));
    }
    if let Some(opened_bots) = opened.bots_on_current_branch
        && bots_on_current_branch != opened_bots
    {
        changes.insert("botsOnCurrentBranch".into(), json!(bots_on_current_branch));
    }
    changes
}

impl Workbench {
    pub(crate) fn open_project_worktree_settings(
        &mut self,
        project_path: String,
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
        self.live_worktrees.mode = PanelMode::WorktreeSettings {
            project_path: project_path.clone(),
            project_name,
        };
        self.live_worktrees.visible = true;
        self.live_worktrees.owner = Some(self.active);
        self.live_worktrees.settings.reset_for(project_path);
        self.close_turn_review(cx);
        self.show_pane(Some(Pane::Git), cx);
        self.focus_panel(window, cx);
        self.request_project_worktree_settings(cx);
        cx.notify();
    }

    pub(super) fn request_project_worktree_settings(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let path = self.live_worktrees.settings.project_path.clone();
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|l| l.project_handle(&path))
            .map(str::to_owned)
        else {
            self.live_worktrees.settings.load_error = Some("project_unavailable".into());
            cx.notify();
            return;
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "worktreeSettings", "handle": handle }),
            cx,
        ) {
            self.live_worktrees.settings.loading_token = Some(token);
            self.live_worktrees.settings.load_error = None;
            cx.notify();
        }
    }

    pub(super) fn sync_worktree_settings_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_worktrees.settings.sync_inputs(window, cx);
    }

    pub(super) fn save_project_worktree_settings(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() || self.live_worktrees.settings.saving_token.is_some() {
            return;
        }
        let changes = self.live_worktrees.settings.changes(cx);
        if changes.is_empty() {
            self.notice(
                self.theme.tr("No changes to save.", "没有需要保存的更改。"),
                cx,
            );
            return;
        }
        let path = self.live_worktrees.settings.project_path.clone();
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|l| l.project_handle(&path))
            .map(str::to_owned)
        else {
            self.live_worktrees.settings.save_error = Some("project_unavailable".into());
            cx.notify();
            return;
        };
        let payload = json!({
            "action": "updateWorktreeSettings",
            "handle": handle,
            "changes": Value::Object(changes),
        });
        if let Some(token) = self.send_service("projects", 0, payload, cx) {
            self.live_worktrees.settings.saving_token = Some(token);
            self.live_worktrees.settings.save_error = None;
            cx.notify();
        }
    }

    pub(super) fn receive_worktree_settings_reply(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        if self.live_worktrees.settings.loading_token == Some(token) {
            self.live_worktrees.settings.loading_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<LoadSettingsReply>(value) {
                    Ok(reply) if reply.action == "worktreeSettings" => {
                        if reply.unsupported {
                            self.live_worktrees.settings.unsupported = true;
                            self.live_worktrees.settings.load_error = None;
                        } else if let Some(settings) = reply.settings {
                            self.live_worktrees.settings.apply_loaded(settings);
                        } else {
                            self.live_worktrees.settings.load_error = Some("request_failed".into());
                        }
                    }
                    _ => {
                        self.live_worktrees.settings.load_error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    self.live_worktrees.settings.load_error = Some(code);
                }
            }
            cx.notify();
            return;
        }
        if self.live_worktrees.settings.saving_token == Some(token) {
            self.live_worktrees.settings.saving_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<SaveSettingsReply>(value) {
                    Ok(reply) if reply.action == "updateWorktreeSettings" => {
                        self.live_worktrees.settings.apply_loaded(reply.settings);
                        self.notice(
                            self.theme
                                .tr("Worktree settings saved.", "已保存工作树设置。"),
                            cx,
                        );
                    }
                    _ => {
                        self.live_worktrees.settings.save_error = Some("request_failed".into());
                    }
                },
                Err(code) => {
                    self.live_worktrees.settings.save_error = Some(code);
                }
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
    let state = &this.live_worktrees.settings;
    let loading = state.loading_token.is_some();
    let saving = state.saving_token.is_some();
    let disabled = state.loaded.is_none() || saving || !this.services_ready();
    let refresh_tip: SharedString = t.tr("Reload settings", "重新加载设置").into();
    let proj_for_config = project_path.to_owned();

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
                        "wt-settings-back",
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
                        .gap(px(5.))
                        .child(icon("GitForkIcon", 13.5, t.c("text-tertiary")))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.5))
                                .child(if t.zh {
                                    format!("工作树设置 · {project_name}")
                                } else {
                                    format!("Worktree settings · {project_name}")
                                }),
                        ),
                ),
        )
        .child(
            row()
                .flex_none()
                .gap(px(4.))
                .child(
                    action_btn(
                        "wt-settings-open-project",
                        Some("Settings02Icon"),
                        t.tr("Project", "项目"),
                        BtnTone::Subtle,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_project_config(proj_for_config.clone(), window, cx);
                    })),
                )
                .child(
                    icon_btn("wt-settings-reload", "RefreshIcon", loading || saving, t)
                        .tooltip(move |window, cx| {
                            Tooltip::new(refresh_tip.clone()).build(window, cx)
                        })
                        .when(!loading && !saving, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| {
                                this.request_project_worktree_settings(cx);
                            }))
                        }),
                ),
        );

    let mut body = col().w_full().min_w_0().p(px(12.)).gap(px(10.));

    if state.unsupported {
        body = body.child(
            div()
                .p(px(12.))
                .rounded(px(9.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(12.))
                .text_color(t.c("text-secondary"))
                .child(t.tr(
                    "This host does not support project worktree settings.",
                    "当前主机不支持项目级工作树设置。",
                )),
        );
    } else if let Some(code) = state.load_error.as_deref() {
        body = body.child(
            row()
                .w_full()
                .p(px(10.))
                .gap(px(8.))
                .rounded(px(8.))
                .bg(t.c("danger-tint"))
                .border_1()
                .border_color(t.c("danger-border"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(t.c("danger"))
                        .child(error_label(code, t)),
                )
                .child(
                    action_btn(
                        "wt-settings-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        BtnTone::Outline,
                        loading,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_project_worktree_settings(cx);
                    })),
                ),
        );
    } else if state.loaded.is_none() {
        body = body.child(
            div()
                .p(px(14.))
                .text_size(px(12.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Loading worktree settings…", "正在载入工作树设置…")),
        );
    } else {
        body = body
            .child(workspace_field(state, SettingsOwner::Pane, disabled, t, cx))
            .child(worktree_fields(state, SettingsOwner::Pane, disabled, t, cx));

        if let Some(code) = state.save_error.as_deref() {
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

        body = body.child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .child(
                    action_btn(
                        "wt-settings-cancel",
                        None,
                        t.tr("Cancel", "取消"),
                        BtnTone::Outline,
                        saving,
                        t,
                    )
                    .when(!saving, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.close_live_worktree_info(cx);
                        }))
                    }),
                )
                .child(
                    action_btn(
                        "wt-settings-save",
                        Some("Tick02Icon"),
                        if saving {
                            t.tr("Saving…", "保存中…")
                        } else {
                            t.tr("Save", "保存设置")
                        },
                        BtnTone::Primary,
                        disabled,
                        t,
                    )
                    .when(!disabled, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.save_project_worktree_settings(cx);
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
                .id("wt-settings-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(body),
        )
        .into_any_element()
}

#[derive(Clone, Copy)]
pub(crate) enum SettingsOwner {
    Pane,
    ProjectDialog,
}

impl SettingsOwner {
    fn state(self, app: &mut Workbench) -> Option<&mut SettingsState> {
        match self {
            Self::Pane => Some(&mut app.live_worktrees.settings),
            Self::ProjectDialog => app
                .sidebar
                .projects
                .edit_dialog
                .as_mut()?
                .worktrees
                .as_mut(),
        }
    }
}

pub(crate) fn workspace_field(
    state: &SettingsState,
    owner: SettingsOwner,
    disabled: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    field_card(
            t.tr("Default workspace for new sessions", "新建会话的默认工作区"),
            t.tr(
                "Override whether new sessions in this project start in the local folder or a new worktree.",
                "设置此项目的新会话默认在本地目录还是新建工作树中启动。",
            ),
            row()
                .w_full()
                .gap(px(4.))
                .p(px(3.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .children([
                    (
                        DefaultWorkspace::Inherit,
                        t.tr("Follow global", "跟随全局"),
                        "wt-ws-inherit",
                    ),
                    (
                        DefaultWorkspace::Local,
                        t.tr("Local folder", "本地目录"),
                        "wt-ws-local",
                    ),
                    (
                        DefaultWorkspace::Worktree,
                        t.tr("Worktree", "独立工作树"),
                        "wt-ws-worktree",
                    ),
                ].into_iter().map(|(ws, label, id)| {
                    let active = state.default_workspace == ws;
                    div()
                        .id(id)
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(26.))
                        .px(px(6.))
                        .rounded(px(6.))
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
                        .when(!disabled, |d| {
                            d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(s) = owner.state(this) { s.default_workspace = ws; }
                                cx.notify();
                            }))
                        })
                        .child(label)
                })),
            t,
        )
}

pub(crate) fn worktree_fields(
    state: &SettingsState,
    owner: SettingsOwner,
    disabled: bool,
    t: Theme,
    cx: &Context<Workbench>,
) -> Div {
    let mut body = col().w_full().gap(px(10.));
    if let Some(branch_ent) = &state.branch_input {
        body = body.child(field_card(
            t.tr("Branch template", "分支名称模板"),
            t.tr(
                "Use {slug} for the session name slug (default: kettu/{slug}).",
                "使用 {slug} 表示会话名称标识（默认：kettu/{slug}）。",
            ),
            div()
                .w_full()
                .px(px(8.))
                .py(px(5.))
                .rounded(px(7.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-default"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Input::new(branch_ent)
                        .id("wt-settings-branch")
                        .appearance(false)
                        .font_family(MONO_FONT)
                        .h(px(22.)),
                ),
            t,
        ));
    }

    if let Some(copy_ent) = &state.copy_input {
        body = body.child(field_card(
                t.tr("Copy local files", "复制本地文件"),
                t.tr(
                    "One relative path per line, copied into each new worktree alongside .worktreeinclude.",
                    "每行填写一个相对路径，创建工作树时会与 .worktreeinclude 一并复制。",
                ),
                div()
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(7.))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Textarea::new(copy_ent)
                            .appearance(false)
                            .bordered(false)
                            .font_family(MONO_FONT)
                            .h(px(66.)),
                    ),
                t,
            ));
    }

    if let Some(setup_ent) = &state.setup_input {
        body = body.child(field_card(
            t.tr("Setup command", "初始化命令"),
            t.tr(
                "Shell command run inside each new worktree before the session starts.",
                "新建工作树后在其中执行的准备命令（如安装依赖）。",
            ),
            div()
                .w_full()
                .px(px(8.))
                .py(px(6.))
                .rounded(px(7.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-default"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Textarea::new(setup_ent)
                        .appearance(false)
                        .bordered(false)
                        .font_family(MONO_FONT)
                        .h(px(54.)),
                ),
            t,
        ));
    }

    body = body.child(
        col()
            .w_full()
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(9.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                Checkbox::new("wt-settings-wait")
                    .label(t.tr(
                        "Wait for setup command before sending the first message",
                        "等待初始化命令完成后再发送第一条消息",
                    ))
                    .checked(state.wait_for_setup)
                    .disabled(disabled)
                    .on_change(cx.listener(move |this, &checked, _, cx| {
                        if let Some(s) = owner.state(this) {
                            s.wait_for_setup = checked;
                        }
                        cx.notify();
                    })),
            )
            .when(
                state
                    .loaded
                    .as_ref()
                    .is_some_and(|s| s.bots_on_current_branch.is_some()),
                |c| {
                    c.child(
                        Checkbox::new("wt-settings-bots-branch")
                            .label(t.tr(
                                "Allow Bots to work on the current branch when requested",
                                "允许 Bot 在请求时直接于当前分支上工作",
                            ))
                            .checked(state.bots_on_current_branch)
                            .disabled(disabled)
                            .on_change(cx.listener(move |this, &checked, _, cx| {
                                if let Some(s) = owner.state(this) {
                                    s.bots_on_current_branch = checked;
                                }
                                cx.notify();
                            })),
                    )
                },
            ),
    );
    body
}

fn field_card(title: &'static str, hint: &'static str, control: impl IntoElement, t: Theme) -> Div {
    col()
        .w_full()
        .min_w_0()
        .p(px(10.))
        .gap(px(6.))
        .rounded(px(9.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .child(control)
        .child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(hint),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_diff_emits_only_changed_fields() {
        let opened = ProjectWorktreeSettings {
            branch_template: "kettu/{slug}".into(),
            copy: vec![".env".into()],
            setup: Some("pnpm install".into()),
            wait_for_setup: true,
            default_workspace: DefaultWorkspace::Inherit,
            bots_on_current_branch: Some(false),
        };
        let empty = build_settings_changes(
            &opened,
            DefaultWorkspace::Inherit,
            "kettu/{slug}",
            ".env\n",
            "pnpm install",
            true,
            false,
        );
        assert!(empty.is_empty());

        let diff = build_settings_changes(
            &opened,
            DefaultWorkspace::Worktree,
            "feat/{slug}",
            ".env\n.env.local\n.env",
            "   ",
            false,
            true,
        );
        assert_eq!(diff.get("defaultWorkspace"), Some(&json!("worktree")));
        assert_eq!(diff.get("branchTemplate"), Some(&json!("feat/{slug}")));
        assert_eq!(diff.get("copy"), Some(&json!([".env", ".env.local"])));
        assert_eq!(diff.get("setup"), Some(&Value::Null));
        assert_eq!(diff.get("waitForSetup"), Some(&json!(false)));
        assert_eq!(diff.get("botsOnCurrentBranch"), Some(&json!(true)));
    }
}
