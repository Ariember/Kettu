//! Compact GPUI remote directory picker for remote host workspace windows.
//! Uses only server-issued opaque handles from `projects` (`browseRoots`,
//! `browseDir`, `chooseFolder`); never touches local disk, `realpath`, or
//! the native OS file dialog.
use gpui::{
    AnyElement, Context, Entity, FontWeight, KeyDownEvent, MouseButton, Role, Subscription, Window,
    div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    host::live::{self, Project},
    ui::{col, icon, row},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerOp {
    Roots,
    Dir,
    Path,
    Choose,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct RemoteDirRoot {
    pub handle: String,
    pub label: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct RemoteDirHandle {
    pub handle: String,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct RemoteDirEntry {
    pub handle: String,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowseRootsReply {
    action: String,
    roots: Vec<RemoteDirRoot>,
    #[serde(default)]
    home_handle: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowseDirReply {
    action: String,
    current: RemoteDirHandle,
    #[serde(default)]
    parent: Option<RemoteDirHandle>,
    entries: Vec<RemoteDirEntry>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct ChooseFolderReply {
    action: String,
    project: Project,
}

#[derive(Default)]
pub(super) struct FolderPickerState {
    pub open: bool,
    loading: bool,
    submitting: bool,
    pending_token: Option<u32>,
    pending_op: Option<PickerOp>,
    error: Option<&'static str>,
    roots: Vec<RemoteDirRoot>,
    current: Option<RemoteDirHandle>,
    parent: Option<RemoteDirHandle>,
    entries: Vec<RemoteDirEntry>,
    truncated: bool,
    editing_path: bool,
    path_input: Option<Entity<InputState>>,
    path_input_sub: Option<Subscription>,
    path_error: Option<&'static str>,
}

pub(super) enum PickerTransition {
    None,
    AutoBrowse(String),
    Chosen(Project),
}

fn picker_error_code(code: &str) -> &'static str {
    match code {
        "invalid_request" => "invalid_request",
        "operation_restricted" => "operation_restricted",
        "project_unavailable" | "not_found" => "project_unavailable",
        "session_closed" => "session_closed",
        _ => "request_failed",
    }
}

fn picker_error_label(code: &str, zh: bool) -> &'static str {
    match (code, zh) {
        ("invalid_request", true) => "请输入有效的远端绝对路径。",
        ("invalid_request", false) => "Enter a valid absolute path on this remote host.",
        ("operation_restricted", true) => "远端主机未开放目录浏览。",
        ("operation_restricted", false) => "Folder browsing is restricted on this remote host.",
        ("project_unavailable", true) => "所选远端目录已不可用，请刷新重试。",
        ("project_unavailable", false) => {
            "That remote folder is no longer available. Refresh and try again."
        }
        ("session_closed", true) => "远端连接已断开，请先重新连接。",
        ("session_closed", false) => "Remote host disconnected. Reconnect first.",
        (_, true) => "无法读取远端目录，请重试。",
        (_, false) => "Could not load remote folders. Please retry.",
    }
}

impl FolderPickerState {
    fn begin_open(&mut self, token: Option<u32>) {
        self.open = true;
        self.loading = token.is_some();
        self.submitting = false;
        self.pending_token = token;
        self.pending_op = token.map(|_| PickerOp::Roots);
        self.error = token.is_none().then_some("session_closed");
        self.roots.clear();
        self.current = None;
        self.parent = None;
        self.entries.clear();
        self.truncated = false;
        self.editing_path = false;
        self.path_error = None;
    }

    fn begin_dir(&mut self, token: Option<u32>) {
        self.loading = token.is_some();
        self.submitting = false;
        self.pending_token = token;
        self.pending_op = token.map(|_| PickerOp::Dir);
        self.error = token.is_none().then_some("session_closed");
        self.editing_path = false;
        self.path_error = None;
    }

    fn begin_path(&mut self, token: Option<u32>) {
        self.loading = token.is_some();
        self.submitting = false;
        self.pending_token = token;
        self.pending_op = token.map(|_| PickerOp::Path);
        self.path_error = token.is_none().then_some("session_closed");
    }

    fn begin_choose(&mut self, token: Option<u32>) {
        self.submitting = token.is_some();
        self.pending_token = token;
        self.pending_op = token.map(|_| PickerOp::Choose);
        self.error = token.is_none().then_some("session_closed");
    }

    pub(super) fn owns_token(&self, token: u32) -> bool {
        self.open && token != 0 && self.pending_token == Some(token)
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.loading = false;
        self.submitting = false;
        self.pending_token = None;
        self.pending_op = None;
        self.error = None;
        self.editing_path = false;
        self.path_error = None;
    }

    pub(super) fn disconnect(&mut self) {
        self.close();
    }

    pub(super) fn receive(
        &mut self,
        token: u32,
        result: Result<Value, String>,
    ) -> PickerTransition {
        if !self.owns_token(token) {
            return PickerTransition::None;
        }
        let op = self.pending_op.take();
        self.pending_token = None;
        self.loading = false;
        self.submitting = false;

        let value = match result {
            Ok(value) => value,
            Err(code) => {
                if op == Some(PickerOp::Path) {
                    self.path_error = Some(picker_error_code(&code));
                } else {
                    self.error = Some(picker_error_code(&code));
                }
                return PickerTransition::None;
            }
        };

        match op {
            Some(PickerOp::Roots) => {
                let Ok(reply) = serde_json::from_value::<BrowseRootsReply>(value) else {
                    self.error = Some("request_failed");
                    return PickerTransition::None;
                };
                if reply.action != "browseRoots" {
                    self.error = Some("request_failed");
                    return PickerTransition::None;
                }
                self.error = None;
                self.roots = reply.roots;
                let auto = reply
                    .home_handle
                    .filter(|h| !h.is_empty())
                    .or_else(|| self.roots.first().map(|r| r.handle.clone()));
                match auto {
                    Some(handle) => PickerTransition::AutoBrowse(handle),
                    None => PickerTransition::None,
                }
            }
            Some(PickerOp::Dir | PickerOp::Path) => {
                let Ok(reply) = serde_json::from_value::<BrowseDirReply>(value) else {
                    if op == Some(PickerOp::Path) {
                        self.path_error = Some("request_failed");
                    } else {
                        self.error = Some("request_failed");
                    }
                    return PickerTransition::None;
                };
                if reply.action != "browseDir" || reply.current.handle.is_empty() {
                    if op == Some(PickerOp::Path) {
                        self.path_error = Some("request_failed");
                    } else {
                        self.error = Some("request_failed");
                    }
                    return PickerTransition::None;
                }
                self.error = None;
                self.path_error = None;
                self.editing_path = false;
                self.current = Some(reply.current);
                self.parent = reply.parent;
                self.entries = reply.entries;
                self.truncated = reply.truncated;
                PickerTransition::None
            }
            Some(PickerOp::Choose) => {
                let Ok(reply) = serde_json::from_value::<ChooseFolderReply>(value) else {
                    self.error = Some("request_failed");
                    return PickerTransition::None;
                };
                if reply.action != "chooseFolder" {
                    self.error = Some("request_failed");
                    return PickerTransition::None;
                }
                self.close();
                PickerTransition::Chosen(reply.project)
            }
            None => PickerTransition::None,
        }
    }
}

impl Workbench {
    pub(crate) fn open_remote_folder_picker(&mut self, cx: &mut Context<Self>) {
        if !self.is_remote_workspace() {
            return;
        }
        if !self.services_ready() {
            self.notice(
                self.theme.tr(
                    "Remote host is disconnected. Reconnect first.",
                    "远端主机已断开，请先重新连接。",
                ),
                cx,
            );
            return;
        }
        let token = self.send_service("projects", 0, json!({"action": "browseRoots"}), cx);
        if let Some(picker) = self.live_remote.folder_picker_mut() {
            picker.begin_open(token);
        }
        cx.notify();
    }

    pub(crate) fn remote_folder_picker_open(&self) -> bool {
        self.overlay.is_none()
            && self
                .live_remote
                .folder_picker()
                .is_some_and(|picker| picker.open)
    }

    pub(crate) fn close_remote_folder_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = self.live_remote.folder_picker_mut() {
            picker.close();
        }
        cx.notify();
    }

    pub(crate) fn remote_folder_picker_editing_path(&self) -> bool {
        self.remote_folder_picker_open()
            && self
                .live_remote
                .folder_picker()
                .is_some_and(|picker| picker.editing_path)
    }

    pub(crate) fn remote_folder_picker_is_composing(&self, cx: &Context<Self>) -> bool {
        self.live_remote
            .folder_picker()
            .and_then(|picker| picker.path_input.as_ref())
            .is_some_and(|input| input.read(cx).is_composing())
    }

    pub(crate) fn focus_remote_folder_path_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.remote_folder_picker_open() {
            return;
        }
        let placeholder = self
            .theme
            .tr("Enter remote folder path…", "输入远端目录路径…")
            .to_owned();
        let current_path = self
            .live_remote
            .folder_picker()
            .and_then(|picker| picker.current.as_ref().map(|c| c.path.clone()))
            .unwrap_or_default();
        let existing = self
            .live_remote
            .folder_picker()
            .and_then(|picker| picker.path_input.clone());
        let input = if let Some(existing) = existing {
            existing
        } else {
            let created = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .validate(|value, _| {
                        !value.contains('\0') && value.encode_utf16().count() <= 4096
                    })
            });
            let sub = cx.subscribe_in(
                &created,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(picker) = this.live_remote.folder_picker_mut()
                            && picker.path_error.take().is_some()
                        {
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.submit_remote_folder_path(window, cx);
                    }
                    _ => {}
                },
            );
            if let Some(picker) = self.live_remote.folder_picker_mut() {
                picker.path_input = Some(created.clone());
                picker.path_input_sub = Some(sub);
            }
            created
        };
        if let Some(picker) = self.live_remote.folder_picker_mut() {
            let was_editing = picker.editing_path;
            picker.editing_path = true;
            picker.path_error = None;
            if !was_editing {
                input.update(cx, |state, cx| {
                    state.set_value(current_path, window, cx);
                    state.focus(window, cx);
                    state.select_all(window, cx);
                });
            } else {
                input.update(cx, |state, cx| {
                    state.focus(window, cx);
                    state.select_all(window, cx);
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn cancel_remote_folder_path_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(picker) = self.live_remote.folder_picker_mut() else {
            return false;
        };
        if !picker.editing_path {
            return false;
        }
        picker.editing_path = false;
        picker.path_error = None;
        cx.notify();
        true
    }

    fn submit_remote_folder_path(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_remote_workspace() || !self.remote_folder_picker_open() {
            return;
        }
        let raw = self
            .live_remote
            .folder_picker()
            .and_then(|picker| picker.path_input.as_ref())
            .map(|input| input.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        if raw.is_empty() {
            if let Some(picker) = self.live_remote.folder_picker_mut() {
                picker.path_error = Some("invalid_request");
            }
            cx.notify();
            return;
        }
        let token = self.send_service(
            "projects",
            0,
            json!({"action": "browsePath", "path": raw}),
            cx,
        );
        if let Some(picker) = self.live_remote.folder_picker_mut() {
            picker.begin_path(token);
        }
        cx.notify();
    }

    fn browse_remote_folder(&mut self, handle: String, cx: &mut Context<Self>) {
        if !self.is_remote_workspace() {
            return;
        }
        let token = self.send_service(
            "projects",
            0,
            json!({"action": "browseDir", "handle": handle}),
            cx,
        );
        if let Some(picker) = self.live_remote.folder_picker_mut() {
            picker.begin_dir(token);
        }
        cx.notify();
    }

    fn choose_remote_folder(&mut self, handle: String, cx: &mut Context<Self>) {
        if !self.is_remote_workspace() {
            return;
        }
        let token = self.send_service(
            "projects",
            0,
            json!({"action": "chooseFolder", "handle": handle}),
            cx,
        );
        if let Some(picker) = self.live_remote.folder_picker_mut() {
            picker.begin_choose(token);
        }
        cx.notify();
    }

    pub(crate) fn owns_remote_folder_picker_token(&self, id: usize, token: u32) -> bool {
        id == 0
            && self
                .live_remote
                .folder_picker()
                .is_some_and(|picker| picker.owns_token(token))
    }

    pub(crate) fn receive_remote_folder_picker(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> Option<Project> {
        let transition = self.live_remote.folder_picker_mut()?.receive(token, result);
        match transition {
            PickerTransition::None => {
                cx.notify();
                None
            }
            PickerTransition::AutoBrowse(handle) => {
                self.browse_remote_folder(handle, cx);
                None
            }
            PickerTransition::Chosen(project) => Some(project),
        }
    }

    pub(crate) fn finish_remote_folder_chosen(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.get_mut(self.active)
            && session.is_draft()
        {
            self.page = Page::Chat;
            if session.project != path {
                session.project = path;
                session.live.disconnect();
                session.live.agent_id.clear();
                session.agent = live::mark("");
                self.composer.reset_launch_mode();
            }
            self.check_initial_agent(cx);
        }
        self.notice(
            self.theme.tr("Remote project added.", "已添加远端项目。"),
            cx,
        );
        cx.notify();
    }

    pub(crate) fn disconnect_remote_folder_picker(&mut self) {
        if let Some(picker) = self.live_remote.folder_picker_mut() {
            picker.disconnect();
        }
    }

    pub(crate) fn render_remote_folder_picker(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.onboarding.is_some() || self.overlay.is_some() || !self.services_ready() {
            return None;
        }
        let picker = self.live_remote.folder_picker().filter(|p| p.open)?;
        let t = self.theme;
        let dialog_w = (width - 32.).clamp(300., 520.);
        let dialog_h = (height - 64.).clamp(280., 500.);
        let busy = picker.loading || picker.submitting;
        let can_select = !busy && picker.current.is_some() && self.services_ready();
        let current_handle = picker.current.as_ref().map(|c| c.handle.clone());
        let parent_handle = picker.parent.as_ref().map(|p| p.handle.clone());
        let has_parent = parent_handle.is_some();

        let header = row()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .py(px(12.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(icon("Folder01Icon", 16., t.c("text-secondary")))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(t.ui + 1.))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("Add remote project folder", "添加远端项目文件夹")),
                    )
                    .child(
                        div()
                            .text_size(px((t.ui - 1.).max(11.)))
                            .text_color(t.c("text-tertiary"))
                            .truncate()
                            .child(self.sidebar.host_name.clone()),
                    ),
            )
            .child(
                row()
                    .id("remote-picker-close")
                    .role(Role::Button)
                    .aria_label(t.tr("Close", "关闭"))
                    .size(px(26.))
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| this.close_remote_folder_picker(cx)))
                    .child(icon("Cancel01Icon", 14., t.c("text-secondary"))),
            );

        let mut toolbar = col()
            .w_full()
            .gap(px(8.))
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(t.c("border-subtle"));

        if !picker.roots.is_empty() {
            let mut chips = row().w_full().flex_wrap().gap(px(6.));
            for (idx, root) in picker.roots.iter().enumerate() {
                let handle = root.handle.clone();
                let label = root.label.clone();
                chips = chips.child(
                    row()
                        .id(("remote-root", idx))
                        .role(Role::Button)
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .text_size(px(12.))
                        .text_color(t.c("text-primary"))
                        .when(!busy, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .active(|s| s.bg(t.c("bg-selected")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.browse_remote_folder(handle.clone(), cx);
                                }))
                        })
                        .when(busy, |el| el.opacity(0.6))
                        .child(label),
                );
            }
            toolbar = toolbar.child(chips);
        }

        let current_path_text = picker
            .current
            .as_ref()
            .map(|c| c.path.clone())
            .unwrap_or_else(|| t.tr("Select a root folder…", "请选择根目录…").to_owned());
        let path_slot: AnyElement = if picker.editing_path
            && let Some(input) = picker.path_input.as_ref()
        {
            row()
                .flex_1()
                .min_w_0()
                .gap(px(6.))
                .items_center()
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .h(px(26.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if picker.path_error.is_some() {
                            t.c("danger")
                        } else {
                            t.c("focus")
                        })
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .disabled(busy)
                                .px_0()
                                .py_0()
                                .w_full(),
                        ),
                )
                .child(
                    row()
                        .id("remote-picker-path-go")
                        .role(Role::Button)
                        .aria_label(t.tr("Open path", "前往路径"))
                        .h(px(26.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .text_size(px(12.))
                        .text_color(t.c("text-primary"))
                        .when(!busy, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_remote_folder_path(window, cx);
                                }))
                        })
                        .when(busy, |el| el.opacity(0.5))
                        .child(t.tr("Go", "前往")),
                )
                .into_any_element()
        } else {
            row()
                .id("remote-picker-path-bar")
                .role(Role::Button)
                .aria_label(t.tr("Edit remote folder path", "编辑远端目录路径"))
                .flex_1()
                .min_w_0()
                .h(px(26.))
                .px(px(8.))
                .gap(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-app"))
                .items_center()
                .when(!busy, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.focus_remote_folder_path_input(window, cx);
                        }))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(current_path_text),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(if cfg!(target_os = "macos") {
                            "⌘L"
                        } else {
                            "Ctrl+L"
                        }),
                )
                .into_any_element()
        };
        toolbar = toolbar.child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .items_center()
                .child(
                    row()
                        .id("remote-picker-up")
                        .role(Role::Button)
                        .aria_label(t.tr("Parent folder", "上一级目录"))
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .text_size(px(12.))
                        .text_color(t.c("text-primary"))
                        .when_some(parent_handle.filter(|_| !busy), |el, handle| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .active(|s| s.bg(t.c("bg-selected")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.browse_remote_folder(handle.clone(), cx);
                                }))
                        })
                        .when(!has_parent || busy, |el| el.opacity(0.45))
                        .child(icon("ArrowUp01Icon", 13., t.c("text-secondary")))
                        .child(t.tr("Up", "上级")),
                )
                .child(path_slot),
        );
        if let Some(err) = picker.path_error {
            toolbar = toolbar.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(picker_error_label(err, t.zh)),
            );
        }

        let body: AnyElement = if let Some(err) = picker.error {
            let msg = picker_error_label(err, t.zh);
            col()
                .flex_1()
                .min_h_0()
                .w_full()
                .justify_center()
                .items_center()
                .gap(px(10.))
                .px(px(20.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .text_color(t.c("danger"))
                        .child(msg),
                )
                .child(
                    row()
                        .id("remote-picker-retry")
                        .role(Role::Button)
                        .h(px(28.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(12.5))
                        .text_color(t.c("text-primary"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_remote_folder_picker(cx)))
                        .child(t.tr("Retry", "重试")),
                )
                .into_any_element()
        } else if picker.loading {
            col()
                .flex_1()
                .min_h_0()
                .w_full()
                .justify_center()
                .items_center()
                .child(
                    div()
                        .text_size(px(t.ui))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Loading remote folders…", "正在加载远端目录…")),
                )
                .into_any_element()
        } else if picker.entries.is_empty() {
            let empty_msg = if picker.current.is_some() {
                t.tr(
                    "No subfolders here. You can select this folder.",
                    "此目录下没有子文件夹，可直接选择当前文件夹。",
                )
            } else {
                t.tr(
                    "No browsable folders on this remote host.",
                    "此远端主机没有可浏览的目录。",
                )
            };
            col()
                .flex_1()
                .min_h_0()
                .w_full()
                .justify_center()
                .items_center()
                .px(px(20.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .text_color(t.c("text-tertiary"))
                        .child(empty_msg),
                )
                .into_any_element()
        } else {
            let mut list = col()
                .id("remote-picker-list")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .px(px(8.))
                .py(px(6.))
                .gap(px(2.));
            for (idx, entry) in picker.entries.iter().enumerate() {
                let handle = entry.handle.clone();
                let name = entry.name.clone();
                list = list.child(
                    row()
                        .id(("remote-dir", idx))
                        .role(Role::Button)
                        .w_full()
                        .min_w_0()
                        .h(px(30.))
                        .px(px(10.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .items_center()
                        .when(!busy, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .active(|s| s.bg(t.c("bg-selected")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.browse_remote_folder(handle.clone(), cx);
                                }))
                        })
                        .child(icon("Folder01Icon", 15., t.c("text-secondary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .text_color(t.c("text-primary"))
                                .child(name),
                        ),
                );
            }
            if picker.truncated {
                list = list.child(
                    div()
                        .px(px(10.))
                        .py(px(6.))
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Showing the first 200 folders.", "仅显示前 200 个文件夹。")),
                );
            }
            list.into_any_element()
        };

        let select_label = if picker.submitting {
            t.tr("Adding…", "正在添加…")
        } else {
            t.tr("Select this folder", "选择此文件夹")
        };

        let footer = row()
            .w_full()
            .justify_end()
            .gap(px(8.))
            .px(px(16.))
            .py(px(12.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .id("remote-picker-cancel")
                    .role(Role::Button)
                    .h(px(30.))
                    .px(px(12.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-app"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(12.5))
                    .text_color(t.c("text-primary"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_remote_folder_picker(cx)))
                    .child(t.tr("Cancel", "取消")),
            )
            .child(
                row()
                    .id("remote-picker-confirm")
                    .role(Role::Button)
                    .h(px(30.))
                    .px(px(14.))
                    .rounded(px(7.))
                    .bg(t.c("fill-ink"))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-on-ink"))
                    .when_some(current_handle.filter(|_| can_select), |el, handle| {
                        el.cursor_pointer()
                            .hover(|s| s.opacity(0.92))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.choose_remote_folder(handle.clone(), cx);
                            }))
                    })
                    .when(!can_select, |el| el.opacity(0.45))
                    .child(select_label),
            );

        let card = col()
            .id("remote-folder-picker-card")
            .w(px(dialog_w))
            .h(px(dialog_h))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow_lg()
            .overflow_hidden()
            .focusable()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(toolbar)
            .child(body)
            .child(footer);

        Some(
            div()
                .id("remote-folder-picker-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.c("shell-scrim"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_remote_folder_picker(cx);
                    }),
                )
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape"
                        && !this.remote_folder_picker_is_composing(cx)
                    {
                        cx.stop_propagation();
                        if !this.cancel_remote_folder_path_edit(cx) {
                            this.close_remote_folder_picker(cx);
                        }
                    }
                }))
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_transitions_through_roots_dir_and_choose_with_token_fencing() {
        let mut picker = FolderPickerState::default();
        picker.begin_open(Some(10));
        assert!(picker.open && picker.loading);
        assert!(picker.owns_token(10));
        assert!(!picker.owns_token(9));

        // Stale token is ignored.
        assert!(matches!(
            picker.receive(9, Ok(json!({"action":"browseRoots","roots":[]}))),
            PickerTransition::None
        ));
        assert!(picker.loading);

        // browseRoots auto-browses homeHandle.
        let next = picker.receive(
            10,
            Ok(json!({
                "action": "browseRoots",
                "roots": [{"handle": "h-root", "label": "Home", "path": "/home/alice", "kind": "home"}],
                "homeHandle": "h-root"
            })),
        );
        assert!(matches!(next, PickerTransition::AutoBrowse(ref h) if h == "h-root"));
        assert_eq!(picker.roots.len(), 1);

        // browseDir populates current/parent/entries.
        picker.begin_dir(Some(11));
        assert!(matches!(
            picker.receive(
                11,
                Ok(json!({
                    "action": "browseDir",
                    "current": {"handle": "h-cur", "path": "/home/alice"},
                    "parent": {"handle": "h-up", "path": "/home"},
                    "entries": [{"handle": "h-app", "name": "app", "path": "/home/alice/app"}],
                    "truncated": false
                }))
            ),
            PickerTransition::None
        ));
        assert_eq!(picker.current.as_ref().unwrap().path, "/home/alice");
        assert_eq!(picker.parent.as_ref().unwrap().path, "/home");
        assert_eq!(picker.entries.len(), 1);

        // chooseFolder closes picker and returns Project.
        picker.begin_choose(Some(12));
        let chosen = picker.receive(
            12,
            Ok(json!({
                "action": "chooseFolder",
                "project": {"path": "/home/alice", "name": "alice", "missing": false, "pinnedAt": null, "handle": "p1"}
            })),
        );
        assert!(matches!(chosen, PickerTransition::Chosen(ref p) if p.path == "/home/alice"));
        assert!(!picker.open);
    }

    #[test]
    fn picker_disconnect_and_close_auto_close_and_fence_late_replies() {
        let mut picker = FolderPickerState::default();
        picker.begin_open(Some(5));
        picker.disconnect();
        assert!(!picker.open);
        assert!(!picker.owns_token(5));

        picker.begin_open(Some(6));
        picker.close();
        assert!(!picker.open);
        assert!(!picker.owns_token(6));
    }

    #[test]
    fn picker_browse_path_updates_directory_and_surfaces_inline_path_errors() {
        let mut picker = FolderPickerState::default();
        picker.begin_open(Some(20));
        picker.editing_path = true;

        // Invalid path keeps path editor open and sets inline path_error without wiping main state.
        picker.begin_path(Some(21));
        assert!(matches!(
            picker.receive(21, Err("invalid_request".to_owned())),
            PickerTransition::None
        ));
        assert!(picker.editing_path);
        assert_eq!(picker.path_error, Some("invalid_request"));
        assert!(picker.error.is_none());

        // Valid browsePath reply updates current dir and closes path editor.
        picker.begin_path(Some(22));
        assert!(matches!(
            picker.receive(
                22,
                Ok(json!({
                    "action": "browseDir",
                    "current": {"handle": "h-sub", "path": "/home/alice/projects"},
                    "parent": {"handle": "h-home", "path": "/home/alice"},
                    "entries": [{"handle": "h-kettu", "name": "kettu"}],
                    "truncated": false
                }))
            ),
            PickerTransition::None
        ));
        assert!(!picker.editing_path);
        assert!(picker.path_error.is_none());
        assert_eq!(
            picker.current.as_ref().unwrap().path,
            "/home/alice/projects"
        );
        assert_eq!(picker.entries.len(), 1);
    }
}
