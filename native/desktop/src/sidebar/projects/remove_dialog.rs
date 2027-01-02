//! Project removal is independent of the Git and worktree inspectors.
use gpui::{
    AnyElement, Context, FocusHandle, Focusable as _, FontWeight, KeyDownEvent, MouseButton, Role,
    Window, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use serde_json::{Value, json};

use super::{PendingOp, ProjectsMetaState};
use crate::{
    Workbench,
    catalog::widgets::{BtnSize, BtnVariant, button_base},
    keys::matches_binding,
    ui::{Theme, col, dialog_shadow, icon, row, test_target},
};

pub(super) struct RemoveProjectDialog {
    path: String,
    name: String,
    handle: String,
    window: gpui::AnyWindowHandle,
    cancel: FocusHandle,
    confirm: FocusHandle,
    previous: Option<FocusHandle>,
    error: Option<String>,
}

impl ProjectsMetaState {
    fn removing_project(&self) -> bool {
        self.pending_ops
            .values()
            .any(|op| matches!(op, PendingOp::RemoveProject { .. }))
    }
}

fn removal_error(code: &str, t: Theme) -> &'static str {
    match code {
        "session_busy" => t.tr(
            "Finish running work and resolve pending session requests before trying again.",
            "请先结束正在运行的任务并处理会话中的待办请求，再重试。",
        ),
        "operation_restricted" => t.tr(
            "Oinas can't safely remove some session data, such as drafts or attachments. You can archive the project to hide it from the sidebar.",
            "部分会话数据（如草稿或附件）暂时无法安全移除。如只需从侧边栏隐藏项目，可以选择「归档项目」。",
        ),
        "conflict" | "project_unavailable" => t.tr(
            "The project changed. Close this dialog and check the project before trying again.",
            "项目状态已变化，请关闭弹窗并核对项目后重试。",
        ),
        _ => t.tr(
            "Could not confirm project removal. Check the connection and project list before trying again.",
            "无法确认项目是否已移除，请检查连接和项目列表后重试。",
        ),
    }
}

impl Workbench {
    pub(crate) fn open_project_remove_confirm(
        &mut self,
        project_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar.projects.remove_dialog.is_some() {
            return;
        }
        let Some((project, handle)) = self.live.as_ref().and_then(|live| {
            let project = live.project(&project_path)?;
            Some((project, project.handle()?))
        }) else {
            self.notice(
                super::project_error_label("project_unavailable", self.theme),
                cx,
            );
            return;
        };
        let dialog = RemoveProjectDialog {
            path: project.path.clone(),
            name: project.name.clone(),
            handle: handle.to_owned(),
            window: window.window_handle(),
            cancel: cx.focus_handle().tab_stop(true),
            confirm: cx.focus_handle().tab_stop(true),
            previous: window.focused(cx),
            error: None,
        };
        dialog.cancel.focus(window, cx);
        self.sidebar.projects.confirm_archive = None;
        self.sidebar.projects.remove_dialog = Some(dialog);
        cx.notify();
    }

    fn dismiss_project_remove_dialog(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.projects.meta.removing_project() {
            return;
        }
        let Some(dialog) = self.sidebar.projects.remove_dialog.take() else {
            return;
        };
        let sidebar = self.layout.sidebar_focus.clone();
        let root = self.focus.clone();
        let editor = self
            .sidebar
            .projects
            .edit_dialog
            .as_ref()
            .map(|edit| edit.name_input.read(cx).focus_handle(cx));
        cx.defer(move |cx| {
            let _ = dialog.window.update(cx, |_, window, cx| {
                // A session removal can already have moved focus to a new chat.
                if dialog.cancel.is_focused(window)
                    || dialog.confirm.is_focused(window)
                    || window.focused(cx).is_none()
                {
                    editor
                        .or_else(|| dialog.previous.filter(|p| p.is_rendered(window)))
                        .or_else(|| sidebar.filter(|p| p.is_rendered(window)))
                        .unwrap_or(root)
                        .focus(window, cx);
                }
            });
        });
        cx.notify();
    }

    fn confirm_remove_project(&mut self, cx: &mut Context<Self>) {
        if self.sidebar.projects.meta.has_pending_write() {
            return;
        }
        let Some(dialog) = &self.sidebar.projects.remove_dialog else {
            return;
        };
        let path = dialog.path.clone();
        let request = json!({"action":"remove", "handle":dialog.handle});
        let error = if self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(&path))
            != Some(dialog.handle.as_str())
        {
            Some("project_unavailable".to_owned())
        } else if let Some(token) = self.send_service("projects", 0, request, cx) {
            self.sidebar
                .projects
                .meta
                .pending_ops
                .insert(token, PendingOp::RemoveProject { path });
            None
        } else {
            Some("request_failed".to_owned())
        };
        if let Some(dialog) = &mut self.sidebar.projects.remove_dialog {
            dialog.error = error;
        }
        cx.notify();
    }

    pub(crate) fn receive_project_removal(
        &mut self,
        path: &str,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = &mut self.sidebar.projects.remove_dialog else {
            return;
        };
        let Some(live) = &mut self.live else { return };
        // SSH returns just the action and path. Never apply a late reply to a reopened project.
        match result {
            Ok(reply)
                if reply["action"] == "remove"
                    && reply["removedPath"] == path
                    && dialog.path == path
                    && live.project_handle(path) == Some(dialog.handle.as_str()) =>
            {
                live.remove_project(path);
                self.sidebar.projects.meta.by_path.remove(path);
                self.sidebar.projects.prune_stale_ui();
                self.dismiss_project_remove_dialog(cx);
                self.close_removed_project_config(path, cx);
                // A session removal event may already have opened a draft in this project.
                for id in 0..self.sessions.len() {
                    if self.sessions[id].is_draft() && self.sessions[id].project == path {
                        self.set_live_draft_project(id, String::new(), cx);
                    }
                }
                self.notice(
                    self.theme
                        .tr("Removed project from Oinas.", "已从 Oinas 移除该项目。"),
                    cx,
                );
                self.load_live_projects_meta(cx);
            }
            Ok(_) => dialog.error = Some("conflict".into()),
            Err(code) => dialog.error = Some(code),
        }
        cx.notify();
    }

    pub(super) fn render_project_remove_dialog(
        &self,
        width: f32,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.sidebar.projects.remove_dialog.as_ref()?;
        let t = self.theme;
        let removing = self.sidebar.projects.meta.removing_project();
        let can_remove = self.services_ready() && !self.sidebar.projects.meta.has_pending_write();
        let title = if t.zh {
            format!("移除项目「{}」？", dialog.name)
        } else {
            format!("Remove “{}”?", dialog.name)
        };
        let path = dialog.path.clone();
        let cancel = button_base(
            "project-remove-cancel",
            t.tr("Cancel", "取消"),
            None,
            BtnVariant::Secondary,
            BtnSize::Md,
            t,
        )
        .track_focus(&dialog.cancel)
        .when(removing, |b| {
            b.opacity(0.5).tab_stop(false).cursor_default()
        })
        .when(!removing, |b| {
            b.on_click(cx.listener(|this, _, _, cx| {
                this.dismiss_project_remove_dialog(cx);
            }))
        });
        let confirm = button_base(
            "project-remove-confirm",
            if removing {
                t.tr("Removing…", "正在移除…")
            } else {
                t.tr("Remove project", "确认移除")
            },
            Some("Delete02Icon"),
            BtnVariant::Danger,
            BtnSize::Md,
            t,
        )
        .track_focus(&dialog.confirm)
        .when(!can_remove, |b| {
            b.opacity(0.5).tab_stop(false).cursor_default()
        })
        .when(can_remove, |b| {
            b.on_click(cx.listener(|this, _, _, cx| {
                this.confirm_remove_project(cx);
            }))
        });
        let heading = col()
            .gap(px(4.))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon("Delete02Icon", 16., t.c("danger")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(t.ui + 2.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(title.clone()),
                    ),
            )
            .child(
                div()
                    .id("project-remove-path")
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(path.clone())
                    .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx)),
            );
        let body = t.tr(
            "This permanently removes the project and its sessions from Oinas, including archived sessions. The folder and files on disk will stay intact.",
            "项目及其会话（包括已归档的会话）将从 Oinas 中永久移除。磁盘上的文件夹和文件会保留。",
        );
        let card = col()
            .id("project-remove-dialog")
            .role(Role::AlertDialog)
            .aria_label(title)
            .key_context("SettingsDialog")
            .w(px((width - 32.).min(440. * t.ui_scale())))
            .max_h_full()
            .overflow_y_scroll()
            .rounded(px(12.))
            .p(px(18.))
            .gap(px(12.))
            .bg(t.c("popover"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(dialog_shadow(t))
            .occlude()
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches_binding(&event.keystroke, "Esc") {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.dismiss_project_remove_dialog(cx);
                } else if event.keystroke.key == "tab" {
                    window.prevent_default();
                    cx.stop_propagation();
                    if can_remove && let Some(dialog) = &this.sidebar.projects.remove_dialog {
                        if dialog.cancel.is_focused(window) {
                            dialog.confirm.focus(window, cx);
                        } else {
                            dialog.cancel.focus(window, cx);
                        }
                    }
                }
            }))
            .child(heading)
            .child(
                div()
                    .text_size(px(t.ui))
                    .line_height(px(t.ui * 1.5))
                    .text_color(t.c("shell-ink"))
                    .child(body),
            )
            .when_some(dialog.error.as_deref(), |el, code| {
                el.child(
                    test_target(div(), "project-remove-error")
                        .text_size(px(t.ui - 1.))
                        .line_height(px(t.ui * 1.4))
                        .text_color(t.c("danger"))
                        .child(removal_error(code, t)),
                )
            })
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .child(test_target(row(), "project-remove-cancel").child(cancel))
                    .child(test_target(row(), "project-remove-confirm").child(confirm)),
            );

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(if t.dark { 0.55 } else { 0.25 }))
                .child(div().absolute().inset_0().occlude().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.dismiss_project_remove_dialog(cx);
                    }),
                ))
                .child(card)
                .into_any_element(),
        )
    }
}
