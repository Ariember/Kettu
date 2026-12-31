//! GPUI rendering for live workflows library, detail inspection, YAML editor, and task launch.
use gpui::prelude::*;
use gpui::{AnyElement, Div, SharedString, div, px};
use gpui_component::scroll::ScrollableElement as _;
use serde_json::json;

use super::{
    AstEditRequest, EditorInspectorTab, EditorViewMode, ReviewSnapshot, StartProjectGuard,
    WireAstMeta, WireAstStep, WireWorkflowItem, WireWorkflowStep, WireWorkflowSuggestion,
    WorkflowFilter, WorkflowMode, YamlDiffKind, approval_label, availability_label,
    compute_workflow_dag_stages, compute_yaml_diff_lines, review_blocked_label, risk_flag_label,
    source_label, step_mode_label, workflows_error_label,
};
use crate::Workbench;
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_surface, kettu_input, kettu_textarea,
    status_pill, text_medium, toggle_switch, ui_medium,
};
use crate::ui::{Theme, col, icon, row};

struct GateLayout {
    width: f32,
    height: f32,
    pad_x: f32,
}

impl Workbench {
    pub(crate) fn render_live_workflows(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let narrow = width < 820.0;
        let pad_x = if width < 640.0 { 16.0 } else { 24.0 };
        let gate_layout = GateLayout {
            width,
            height,
            pad_x,
        };

        if self.live.is_none() {
            return self.render_workflows_gate(
                gate_layout,
                "Shield01Icon",
                t.tr(
                    "Connect to the local host to manage workflows",
                    "连接本机服务后即可查看和管理工作流",
                ),
                t.tr(
                    "Live workflows never fall back to demo items. Start Oinas in live mode to read your workflow library.",
                    "真实工作流页面不会回退为演示数据。请在实时服务模式下连接本机主机后查看工作流库。",
                ),
                cx,
            );
        }

        if !self.services_ready() {
            return self.render_workflows_gate(
                gate_layout,
                "Clock01Icon",
                t.tr("Connecting to local services…", "正在连接本机服务…"),
                t.tr(
                    "Waiting for the agent host to finish connecting before loading your workflows.",
                    "正在等待本机智能体主机就绪，连接完成后将自动加载工作流库。",
                ),
                cx,
            );
        }

        self.ensure_live_workflows_inputs(window, cx);
        self.ensure_live_workflows_loaded(cx);

        let active_session_suggestions = if self.live_workflows.mode == WorkflowMode::Browse {
            self.render_live_session_workflow_suggestions(self.active, width, cx)
        } else {
            None
        };
        let other_session_suggestions = if self.live_workflows.mode == WorkflowMode::Browse {
            self.render_other_session_workflow_suggestions(narrow, cx)
        } else {
            None
        };

        let header = self.render_workflows_header(pad_x, cx);
        let banners = self.render_workflows_banners(cx);

        let in_editor = matches!(
            self.live_workflows.mode,
            WorkflowMode::Create
                | WorkflowMode::Edit(_)
                | WorkflowMode::Add
                | WorkflowMode::Community(_)
        );
        let body: Div =
            if !in_editor && !self.live_workflows.loaded && self.live_workflows.is_list_loading() {
                render_loading_skeleton(narrow, t)
            } else if !in_editor
                && !self.live_workflows.loaded
                && let Some(err) = self.live_workflows.load_error.clone()
            {
                self.render_load_error_card(&err, cx)
            } else {
                match self.live_workflows.mode.clone() {
                    WorkflowMode::Add => self.render_add_workflow_panel(narrow, cx),
                    WorkflowMode::Community(listing_id) => {
                        self.render_community_workflow_panel(&listing_id, narrow, cx)
                    }
                    WorkflowMode::Create => self.render_yaml_editor(None, narrow, cx),
                    WorkflowMode::Edit(wf_id) => self.render_yaml_editor(Some(wf_id), narrow, cx),
                    WorkflowMode::Start(wf_id) => self.render_start_task_panel(&wf_id, narrow, cx),
                    WorkflowMode::Browse => self.render_library_workspace(narrow, cx),
                }
            };

        let mut content = col()
            .w_full()
            .max_w(px(1160.0))
            .mx_auto()
            .px(px(pad_x))
            .py(px(18.0))
            .gap(px(14.0));
        if let Some(banner_col) = banners {
            content = content.child(banner_col);
        }
        if let Some(sugg_col) = active_session_suggestions {
            content = content.child(sugg_col);
        }
        if let Some(other_sugg_col) = other_session_suggestions {
            content = content.child(other_sugg_col);
        }
        content = content.child(body);

        col()
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .child(header)
            .child(
                div()
                    .id("live-workflows-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(content),
            )
            .into_any_element()
    }

    fn render_workflows_gate(
        &self,
        layout: GateLayout,
        icon_name: &'static str,
        title: &'static str,
        body: &'static str,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let card = card_surface(t)
            .w_full()
            .max_w(px(560.0))
            .mx_auto()
            .p(px(22.0))
            .gap(px(10.0))
            .child(
                row()
                    .gap(px(10.0))
                    .child(icon(icon_name, 18.0, t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(20.0))
                    .text_color(t.c("text-secondary"))
                    .child(body),
            )
            .child(
                row().pt(px(6.0)).gap(px(8.0)).child(
                    button_base(
                        "wf-gate-back",
                        t.tr("Back to Marketplace", "返回市场"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate(crate::Page::Marketplace, window, cx);
                    })),
                ),
            );

        col()
            .w(px(layout.width.max(0.0)))
            .h(px(layout.height.max(0.0)))
            .bg(t.c("bg-app"))
            .px(px(layout.pad_x))
            .pt(px(44.0))
            .child(card)
            .into_any_element()
    }

    fn render_workflows_header(&self, pad_x: f32, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let total = self.live_workflows.workflows.len();
        let loading = self.live_workflows.is_list_loading();
        let in_browse = self.live_workflows.mode == WorkflowMode::Browse;

        row()
            .w_full()
            .min_h(px(54.0))
            .px(px(pad_x))
            .py(px(8.0))
            .flex_wrap()
            .gap(px(10.0))
            .justify_between()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(10.0))
                    .child(
                        button_base(
                            "wf-back-market",
                            t.tr("Marketplace", "返回市场"),
                            Some("ArrowLeft01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate(crate::Page::Marketplace, window, cx);
                        })),
                    )
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("FlowIcon", 16.0, t.c("shell-strong")))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Workflows", "工作流库")),
                            ),
                    )
                    .when(self.live_workflows.loaded, |el| {
                        el.child(status_pill(
                            t,
                            if t.zh {
                                format!("{total} 个")
                            } else {
                                format!("{total}")
                            },
                            PillTone::Neutral,
                        ))
                    })
                    .when(
                        self.live_workflows.start_draft.project_guard.is_some(),
                        |el| {
                            el.child(status_pill(
                                t,
                                t.tr("Reselect project", "需重选项目"),
                                PillTone::Warn,
                            ))
                        },
                    )
                    .when(
                        self.live_workflows.start_draft.project_guard.is_none()
                            && !self.live_workflows.start_draft.project_path.is_empty(),
                        |el| {
                            let label = self
                                .live_workflows
                                .project_label(&self.live_workflows.start_draft.project_path);
                            el.child(
                                row()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .gap(px(5.0))
                                    .rounded_full()
                                    .bg(t.c("bg-subtle"))
                                    .border_1()
                                    .border_color(t.c("border-subtle"))
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(icon("Folder01Icon", 12.5, t.c("shell-muted")))
                                    .child(label),
                            )
                        },
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .when(!in_browse, |el| {
                        el.child(
                            button_base(
                                "wf-back-library",
                                t.tr("Back to library", "返回工作流列表"),
                                Some("ArrowLeft02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.leave_live_workflow_submode(cx);
                            })),
                        )
                    })
                    .when(in_browse, |el| {
                        el.child(
                            button_base(
                                "wf-add-btn",
                                t.tr("Import", "导入"),
                                Some("Upload04Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.open_live_workflow_add(window, cx);
                                },
                            )),
                        )
                        .child(
                            button_base(
                                "wf-new-btn",
                                t.tr("New YAML", "新建工作流"),
                                Some("Add01Icon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.open_live_workflow_create(window, cx);
                                },
                            )),
                        )
                    })
                    .child(
                        button_base(
                            "wf-refresh-btn",
                            if loading {
                                t.tr("Refreshing…", "刷新中…")
                            } else {
                                t.tr("Refresh", "刷新")
                            },
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_workflows_list(cx);
                        })),
                    ),
            )
    }

    fn render_workflows_banners(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let t = self.theme;
        let refresh_err = if self.live_workflows.loaded {
            self.live_workflows.load_error.clone()
        } else {
            None
        };
        let action_err = self.live_workflows.action_error.clone();
        let notice = self.live_workflows.action_notice.clone();
        let undo_approve = self.live_workflows.undo_approve.clone();
        let has_stashed = self.live_workflows.mode == WorkflowMode::Browse
            && self.live_workflows.stashed_draft.is_some();

        if refresh_err.is_none()
            && action_err.is_none()
            && notice.is_none()
            && undo_approve.is_none()
            && !has_stashed
        {
            return None;
        }

        let mut stack = col().w_full().gap(px(8.0));
        if let Some(undo) = undo_approve {
            let wf_id_u = undo.workflow_id.clone();
            let copy_id_u = undo.copy_id.clone();
            let busy = self.live_workflows.is_mutating();
            stack = stack.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .px(px(12.0))
                    .py(px(9.0))
                    .gap(px(10.0))
                    .justify_between()
                    .rounded(px(10.0))
                    .bg(t.c("success-tint"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon("CheckmarkCircle02Icon", 15.0, t.c("success")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-strong"))
                                    .child(if t.zh {
                                        format!(
                                            "已批准“{}”的新版本，你之前的本地版本已备份，可随时撤销。",
                                            undo.name
                                        )
                                    } else {
                                        format!(
                                            "Approved new version of \"{}\". A copy of your previous file was kept.",
                                            undo.name
                                        )
                                    }),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                button_base(
                                    "wf-undo-approve-btn",
                                    if busy {
                                        t.tr("Undoing…", "撤销中…")
                                    } else {
                                        t.tr("Undo approval", "撤销批准")
                                    },
                                    Some("RefreshIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.undo_live_workflow_approve(
                                        wf_id_u.clone(),
                                        copy_id_u.clone(),
                                        cx,
                                    );
                                })),
                            )
                            .child(
                                button_base(
                                    "wf-dismiss-undo-approve",
                                    "",
                                    Some("Cancel01Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_workflows.undo_approve = None;
                                    cx.notify();
                                })),
                            ),
                    ),
            );
        }
        if has_stashed {
            stack = stack.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .px(px(12.0))
                    .py(px(9.0))
                    .gap(px(10.0))
                    .justify_between()
                    .rounded(px(10.0))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon("Edit02Icon", 15.0, t.c("tone-amber")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr(
                                        "You have an unsaved workflow YAML draft.",
                                        "你有一份未保存的工作流 YAML 草稿。",
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                button_base(
                                    "wf-resume-stashed",
                                    t.tr("Resume draft", "恢复草稿"),
                                    Some("Edit02Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_live_workflow_create(window, cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "wf-discard-stashed",
                                    t.tr("Discard", "放弃"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.discard_live_workflow_draft(false, window, cx);
                                    },
                                )),
                            ),
                    ),
            );
        }
        if let Some(code) = refresh_err {
            stack = stack.child(
                row()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .gap(px(10.0))
                    .justify_between()
                    .rounded(px(10.0))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon("Alert02Icon", 15.0, t.c("tone-amber")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-strong"))
                                    .child(workflows_error_label(&code, t)),
                            ),
                    )
                    .child(
                        button_base(
                            "wf-refresh-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_workflows_list(cx);
                        })),
                    ),
            );
        }

        if let Some(code) = action_err {
            stack = stack.child(
                row()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .gap(px(10.0))
                    .justify_between()
                    .rounded(px(10.0))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon("AlertCircleIcon", 15.0, t.c("tone-red")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-strong"))
                                    .child(workflows_error_label(&code, t)),
                            ),
                    )
                    .child(
                        button_base(
                            "wf-dismiss-err",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_workflows.action_error = None;
                            cx.notify();
                        })),
                    ),
            );
        }

        if let Some(msg) = notice {
            stack = stack.child(
                row()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .gap(px(10.0))
                    .justify_between()
                    .rounded(px(10.0))
                    .bg(t.c("success-tint"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon("CheckmarkCircle02Icon", 15.0, t.c("success")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-strong"))
                                    .child(msg),
                            ),
                    )
                    .child(
                        button_base(
                            "wf-dismiss-notice",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_workflows.action_notice = None;
                            cx.notify();
                        })),
                    ),
            );
        }

        Some(stack)
    }

    pub(crate) fn render_composer_workflow_load_error(
        &self,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let state = &self.live_workflows;
        if state.bound_row != Some(self.active) || state.loaded {
            return None;
        }
        Some(self.render_load_error_card(state.load_error.as_deref()?, cx))
    }

    fn render_load_error_card(&self, code: &str, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        card_surface(t)
            .w_full()
            .max_w(px(560.0))
            .mx_auto()
            .p(px(22.0))
            .gap(px(10.0))
            .child(
                row()
                    .gap(px(8.0))
                    .child(icon("AlertCircleIcon", 17.0, t.c("tone-red")))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Could not load workflows", "无法加载工作流库")),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(19.0))
                    .text_color(t.c("text-secondary"))
                    .child(workflows_error_label(code, t)),
            )
            .child(
                crate::ui::test_target(row(), "wf-err-retry")
                    .pt(px(4.0))
                    .child(
                        button_base(
                            "wf-err-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_workflows_list(cx);
                        })),
                    ),
            )
    }

    fn render_library_workspace(&self, narrow: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        if self.live_workflows.workflows.is_empty() {
            return card_surface(t)
                .w_full()
                .max_w(px(560.0))
                .mx_auto()
                .p(px(24.0))
                .gap(px(10.0))
                .child(
                    row()
                        .gap(px(9.0))
                        .child(icon("WorkflowSquare03Icon", 18.0, t.c("shell-muted")))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("No workflows yet", "工作流库为空")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .line_height(px(20.0))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "Create a format: 2 YAML workflow or install one from Marketplace. Workflows must be approved on the host before starting tasks.",
                            "可以新建一份 format: 2 YAML 工作流，或从市场安装。所有工作流需先在主机侧审批后才能启动任务。",
                        )),
                )
                .child(
                    row().pt(px(6.0)).child(
                        button_base(
                            "wf-empty-create",
                            t.tr("Create workflow", "创建工作流"),
                            Some("Add01Icon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_live_workflow_create(window, cx);
                        })),
                    ),
                );
        }

        let list_pane = self.render_workflow_list_pane(narrow, cx);
        let detail_pane = self.render_workflow_detail_pane(narrow, cx);

        if narrow {
            if self.live_workflows.narrow_detail_open
                && self.live_workflows.selected_workflow().is_some()
            {
                return detail_pane;
            }
            return list_pane;
        }

        row()
            .w_full()
            .items_start()
            .gap(px(16.0))
            .child(list_pane.w(px(330.0)).flex_none())
            .child(detail_pane.flex_1().min_w_0())
    }

    fn render_workflow_list_pane(&self, narrow: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let query = self
            .live_workflows
            .inputs
            .as_ref()
            .map(|i| i.search.read(cx).value().trim().to_ascii_lowercase())
            .unwrap_or_default();
        let active_filter = self.live_workflows.filter;
        let selected_id = self.live_workflows.selected_id.as_deref();

        let filtered: Vec<&WireWorkflowItem> = self
            .live_workflows
            .workflows
            .iter()
            .filter(|wf| active_filter.matches(wf))
            .filter(|wf| {
                if query.is_empty() {
                    return true;
                }
                wf.name.to_ascii_lowercase().contains(&query)
                    || wf.id.to_ascii_lowercase().contains(&query)
                    || wf.description.to_ascii_lowercase().contains(&query)
                    || wf
                        .short_name
                        .as_deref()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(&query))
            })
            .collect();

        let mut panel = col().w_full().gap(px(10.0));
        if let Some(inputs) = &self.live_workflows.inputs {
            panel = panel.child(kettu_input(
                &inputs.search,
                Some("Search01Icon"),
                true,
                34.0,
                t,
            ));
        }

        let filter_row =
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.0))
                .children(WorkflowFilter::ALL.into_iter().map(|f| {
                    let active = f == active_filter;
                    row()
                        .id(("wf-filter", f as usize))
                        .h(px(25.0))
                        .px(px(9.0))
                        .rounded(px(999.0))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                        .border_1()
                        .border_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if active {
                            t.c("control-on-tint")
                        } else {
                            t.c("shell-card")
                        })
                        .text_size(px(11.5))
                        .font_weight(ui_medium(t))
                        .text_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("shell-muted")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_workflows.filter = f;
                            cx.notify();
                        }))
                        .child(f.label(t))
                }));
        panel = panel.child(filter_row);

        if filtered.is_empty() {
            panel = panel.child(
                card_surface(t).w_full().p(px(16.0)).gap(px(6.0)).child(
                    div()
                        .text_size(px(13.0))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "No workflows match the current filter.",
                            "没有匹配当前筛选条件的工作流。",
                        )),
                ),
            );
            return panel;
        }

        let mut list = col().w_full().gap(px(8.0));
        for (idx, wf) in filtered.into_iter().enumerate() {
            let is_selected = !narrow && selected_id == Some(wf.id.as_str());
            let wf_id = wf.id.clone();
            let (tone, badge_text) = workflow_status_badge(wf, t);
            let step_caption = if t.zh {
                format!("{} 步", wf.step_count)
            } else if wf.step_count == 1 {
                "1 step".to_string()
            } else {
                format!("{} steps", wf.step_count)
            };

            let card = col()
                .id(("wf-list-item", idx))
                .w_full()
                .p(px(12.0))
                .gap(px(6.0))
                .rounded(px(11.0))
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                .bg(if is_selected {
                    t.c("bg-selected")
                } else {
                    t.c("shell-card")
                })
                .border_1()
                .border_color(if is_selected {
                    t.c("border-default")
                } else {
                    t.c("border-subtle")
                })
                .hover(move |s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_live_workflow(wf_id.clone(), cx);
                }))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(13.5))
                                .font_weight(text_medium(&wf.name))
                                .text_color(t.c("shell-strong"))
                                .child(wf.name.clone()),
                        )
                        .child(status_pill(t, badge_text, tone)),
                )
                .when(!wf.description.is_empty(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .text_size(px(12.0))
                            .line_height(px(17.0))
                            .text_color(t.c("text-secondary"))
                            .child(truncate_chars(&wf.description, 110)),
                    )
                })
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(8.0))
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(source_label(&wf.source, t))
                        .child("·")
                        .child(step_caption)
                        .when(!wf.problems.is_empty(), |el| {
                            el.child("·")
                                .child(div().text_color(t.c("tone-red")).child(if t.zh {
                                    format!("{} 项问题", wf.problems.len())
                                } else {
                                    format!("{} issues", wf.problems.len())
                                }))
                        }),
                );
            list = list.child(card);
        }

        panel.child(list)
    }

    fn render_workflow_detail_pane(&self, narrow: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let Some(wf) = self.live_workflows.selected_workflow().cloned() else {
            return card_surface(t).w_full().p(px(22.0)).child(
                div()
                    .text_size(px(13.0))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Select a workflow from the list to inspect its steps, pins, and launch options.",
                        "在左侧选择一个工作流以查看步骤、指定智能体或启动任务。",
                    )),
            );
        };

        let busy = self.live_workflows.is_mutating();
        let (badge_tone, badge_label) = workflow_status_badge(&wf, t);
        let wf_id_toggle = wf.id.clone();
        let wf_id_edit = wf.id.clone();
        let wf_id_update = wf.id.clone();
        let wf_id_dup = wf.id.clone();
        let is_github_origin = wf.origin_kind.as_deref() == Some("github");
        let comm_listing_for_view = wf.community_listing_id.clone();
        let comm_listing_for_upgrade = wf.community_listing_id.clone();
        let wf_id_remove_req = wf.id.clone();
        let wf_id_remove_confirm = wf.id.clone();
        let wf_id_start = wf.id.clone();
        let next_enabled = !wf.enabled;
        let remove_confirm_open =
            self.live_workflows.confirm_remove_id.as_deref() == Some(wf.id.as_str());

        let mut detail = col().w_full().gap(px(12.0));

        if narrow {
            detail = detail.child(
                row().child(
                    button_base(
                        "wf-narrow-back",
                        t.tr("All workflows", "返回工作流列表"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_workflows.narrow_detail_open = false;
                        cx.notify();
                    })),
                ),
            );
        }

        // Top summary card.
        let mut summary = card_surface(t).w_full().p(px(18.0)).gap(px(12.0));
        summary = summary.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(10.0))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(4.0))
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .font_weight(text_medium(&wf.name))
                                        .text_color(t.c("shell-strong"))
                                        .child(wf.name.clone()),
                                )
                                .child(status_pill(t, badge_label, badge_tone))
                                .when(wf.edited, |el| {
                                    el.child(status_pill(
                                        t,
                                        t.tr("Locally edited", "本地已修改"),
                                        PillTone::Info,
                                    ))
                                })
                                .when(wf.kept, |el| {
                                    el.child(status_pill(
                                        t,
                                        t.tr("Kept mine", "已保留本地"),
                                        PillTone::Neutral,
                                    ))
                                })
                                .when(wf.read_only, |el| {
                                    el.child(status_pill(
                                        t,
                                        t.tr("Read-only", "只读"),
                                        PillTone::Neutral,
                                    ))
                                }),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.0))
                                .text_size(px(12.0))
                                .text_color(t.c("text-tertiary"))
                                .child(format!("ID: {}", wf.id))
                                .child("·")
                                .child(source_label(&wf.source, t))
                                .when_some(wf.community_handle.clone(), |el, handle| {
                                    let ver = wf
                                        .community_version
                                        .as_deref()
                                        .map(|v| format!(" · v{v}"))
                                        .unwrap_or_default();
                                    el.child("·").child(format!("@{handle}{ver}"))
                                })
                                .when_some(wf.github_url.clone(), |el, url| {
                                    el.child("·").child(truncate_chars(&url, 48))
                                })
                                .when_some(wf.file_name.clone(), |el, fname| {
                                    el.child("·").child(fname)
                                })
                                .when_some(wf.format, |el, fmt| {
                                    el.child("·").child(format!("format: {fmt}"))
                                }),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(if wf.enabled {
                                            t.tr("Enabled", "已启用")
                                        } else {
                                            t.tr("Disabled", "已停用")
                                        }),
                                )
                                .child(toggle_switch("wf-enable-toggle", wf.enabled, t).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        if !this.live_workflows.is_mutating() {
                                            this.toggle_live_workflow_enabled(
                                                wf_id_toggle.clone(),
                                                next_enabled,
                                                cx,
                                            );
                                        }
                                    }),
                                )),
                        )
                        .when(!wf.read_only, |el| {
                            el.child(
                                button_base(
                                    "wf-edit-yaml",
                                    t.tr("Edit YAML", "编辑 YAML"),
                                    Some("Edit02Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_live_workflow_edit(
                                            wf_id_edit.clone(),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .when(is_github_origin, |el| {
                            el.child(
                                button_base(
                                    "wf-check-update-btn",
                                    t.tr("Check update", "检查更新"),
                                    Some("RefreshIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.check_live_workflow_update(wf_id_update.clone(), cx);
                                    },
                                )),
                            )
                        })
                        .when_some(comm_listing_for_upgrade, |el, listing_id| {
                            el.child(
                                button_base(
                                    "wf-comm-upgrade-btn",
                                    t.tr("Check update", "检查更新"),
                                    Some("RefreshIcon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.upgrade_live_community_workflow(
                                            listing_id.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .when_some(comm_listing_for_view, |el, listing_id| {
                            el.child(
                                button_base(
                                    "wf-comm-view-btn",
                                    t.tr("Listing", "社区详情"),
                                    Some("Store01Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_live_community_workflow(
                                            listing_id.clone(),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .child(
                            button_base(
                                "wf-dup-btn",
                                t.tr("Duplicate", "复制"),
                                Some("Copy01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if !this.live_workflows.is_mutating() {
                                        this.duplicate_live_workflow(wf_id_dup.clone(), cx);
                                    }
                                },
                            )),
                        )
                        .when(wf.removable, |el| {
                            el.child(
                                button_base(
                                    "wf-remove-btn",
                                    t.tr("Remove", "移除"),
                                    Some("Delete02Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_workflow_remove_confirm(
                                            wf_id_remove_req.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .child(if wf.usable && !busy {
                            button_base(
                                "wf-start-btn",
                                t.tr("Start task", "启动任务"),
                                Some("PlayIcon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_live_workflow_start(wf_id_start.clone(), window, cx);
                                },
                            ))
                        } else {
                            button_base(
                                "wf-start-btn-disabled",
                                t.tr("Start task", "启动任务"),
                                Some("SquareLock02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .opacity(0.55)
                            .cursor_default()
                        }),
                ),
        );

        if !wf.description.is_empty() {
            summary = summary.child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(20.0))
                    .text_color(t.c("text-secondary"))
                    .child(wf.description.clone()),
            );
        }

        if let Some(when_text) = &wf.when {
            summary = summary.child(
                row()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("When to use:", "适用场景："))
                    .child(when_text.clone()),
            );
        }

        let limits = format_limits_summary(&wf, t);
        if !limits.is_empty() {
            summary = summary.child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(icon("Shield01Icon", 13.0, t.c("text-tertiary")))
                    .child(limits),
            );
        }

        if remove_confirm_open && wf.removable {
            summary = summary.child(
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(9.0))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("AlertCircleIcon", 14.0, t.c("tone-red")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(if t.zh {
                                        format!("确认移除工作流“{}”？", wf.name)
                                    } else {
                                        format!("Remove workflow \"{}\"?", wf.name)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "This removes the local YAML file and its saved step pins. Existing tasks keep their own snapshot.",
                                "将移除本地工作流 YAML 文件及步骤指派，已启动的任务快照不受影响。",
                            )),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(
                                button_base(
                                    "wf-remove-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live_workflows.confirm_remove_id = None;
                                    cx.notify();
                                })),
                            )
                            .child(
                                button_base(
                                    "wf-remove-confirm",
                                    if busy {
                                        t.tr("Removing…", "移除中…")
                                    } else {
                                        t.tr("Confirm remove", "确认移除")
                                    },
                                    Some("Delete02Icon"),
                                    BtnVariant::Danger,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.confirm_live_workflow_remove(
                                            wf_id_remove_confirm.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
            );
        }

        // Approval review / pending version / usability guardrail card.
        // Matches upstream workflow-listing.tsx: choosesVersion (pending.keepable) takes priority
        // even when approval is `changed` or `pending` so the user can pick new version vs Keep mine.
        let needs_approval = wf.approval == "pending" || wf.approval == "changed";
        let chooses_version = wf.pending.as_ref().is_some_and(|p| p.keepable);
        if chooses_version || (!needs_approval && wf.pending.is_some()) {
            summary = summary.child(self.render_pending_version_box(&wf, cx));
        } else if needs_approval {
            summary = summary.child(self.render_review_and_approve_box(&wf, cx));
        } else if !wf.usable {
            let reason = if !wf.enabled {
                t.tr(
                    "This workflow is disabled. Enable it before starting a task.",
                    "此工作流已停用，重新启用后才可启动任务。",
                )
            } else {
                t.tr(
                    "This workflow has validation problems and cannot start until they are fixed.",
                    "此工作流存在校验错误，修复前无法启动。",
                )
            };
            let mut notice_box = col()
                .w_full()
                .p(px(12.0))
                .gap(px(6.0))
                .rounded(px(9.0))
                .bg(t.c("tone-amber-fill"))
                .border_1()
                .border_color(t.c("tone-amber-edge"))
                .child(
                    row()
                        .gap(px(7.0))
                        .child(icon("Alert02Icon", 14.0, t.c("tone-amber")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(approval_label(&wf.approval, t)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(t.c("text-secondary"))
                        .child(reason),
                );
            for prob in wf.problems.iter().take(6) {
                notice_box = notice_box.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("tone-red"))
                        .child(format!("• [{}] {}", prob.at, prob.message)),
                );
            }
            summary = summary.child(notice_box);
        }

        detail = detail.child(summary);

        // Steps & step agent pinning card.
        let options_loading = self.live_workflows.is_options_loading();
        let options_loaded = self.live_workflows.options_loaded;
        let options_error = self.live_workflows.options_error.clone();
        let steps_header_right: AnyElement = if options_loading {
            row()
                .gap(px(5.0))
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(icon("Clock01Icon", 13.0, t.c("text-tertiary")))
                .child(t.tr("Loading agents…", "正在探测智能体…"))
                .into_any_element()
        } else if let Some(err) = options_error {
            row()
                .flex_wrap()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("tone-red"))
                        .child(workflows_error_label(&err, t)),
                )
                .child(
                    button_base(
                        "wf-steps-opts-retry",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_live_workflows_options(cx);
                    })),
                )
                .into_any_element()
        } else if !options_loaded {
            row()
                .flex_wrap()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "Load local agents to pin steps",
                            "加载本机智能体后可按步骤指定",
                        )),
                )
                .child(
                    button_base(
                        "wf-steps-opts-load",
                        t.tr("Load agents", "加载智能体"),
                        Some("RefreshIcon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_live_workflows_options(cx);
                    })),
                )
                .into_any_element()
        } else {
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Unpinned agent steps use Auto",
                    "未固定的智能体步骤将由自动策略分配",
                ))
                .into_any_element()
        };

        let mut steps_card = card_surface(t).w_full().p(px(16.0)).gap(px(10.0)).child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(ui_medium(t))
                        .text_color(t.c("shell-strong"))
                        .child(if t.zh {
                            format!("步骤与智能体指派（{}）", wf.steps.len())
                        } else {
                            format!("Steps & agent pins ({})", wf.steps.len())
                        }),
                )
                .child(steps_header_right),
        );

        if wf.steps.is_empty() {
            steps_card = steps_card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("No parsed steps available.", "暂无可解析的步骤。")),
            );
        } else {
            for (idx, step) in wf.steps.iter().enumerate() {
                steps_card = steps_card.child(self.render_step_row(&wf.id, idx, step, cx));
            }
        }
        detail = detail.child(steps_card);

        // YAML source preview card.
        let yaml_open = self.live_workflows.yaml_preview_open;
        let read_loading = self.live_workflows.is_read_loading();
        let read_err = self.live_workflows.read_error.clone();
        let wf_id_reload = wf.id.clone();
        let loaded_here = self.live_workflows.loaded_yaml_for.as_deref() == Some(wf.id.as_str());
        let yaml_text = if loaded_here {
            self.live_workflows.loaded_yaml.clone()
        } else {
            None
        };

        let mut yaml_card = card_surface(t).w_full().p(px(16.0)).gap(px(10.0)).child(
            row()
                .w_full()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(7.0))
                        .child(icon("CodeIcon", 15.0, t.c("shell-muted")))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Workflow YAML", "工作流 YAML")),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .when_some(yaml_text.clone(), |el, copy_txt| {
                            let export_txt = copy_txt.clone();
                            let export_name = wf.id.clone();
                            el.child(
                                button_base(
                                    "wf-detail-copy-yaml",
                                    t.tr("Copy YAML", "复制 YAML"),
                                    Some("Copy01Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_live_workflow_yaml(copy_txt.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "wf-detail-export-yaml",
                                    t.tr("Export .yaml", "导出 .yaml"),
                                    Some("Upload04Icon"),
                                    BtnVariant::Secondary,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.export_live_workflow_yaml(
                                            export_name.clone(),
                                            export_txt.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .child(
                            button_base(
                                "wf-toggle-yaml-preview",
                                if yaml_open {
                                    t.tr("Hide YAML", "收起 YAML")
                                } else {
                                    t.tr("Show YAML", "查看 YAML")
                                },
                                Some("ViewIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.live_workflows.yaml_preview_open =
                                        !this.live_workflows.yaml_preview_open;
                                    if this.live_workflows.yaml_preview_open
                                        && this.live_workflows.loaded_yaml_for.as_deref()
                                            != Some(wf_id_reload.as_str())
                                    {
                                        this.request_live_workflow_read(wf_id_reload.clone(), cx);
                                    }
                                    cx.notify();
                                },
                            )),
                        ),
                ),
        );

        if yaml_open {
            if read_loading {
                yaml_card = yaml_card.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Loading YAML…", "正在读取 YAML…")),
                );
            } else if let Some(err) = read_err {
                let wf_retry = wf.id.clone();
                yaml_card = yaml_card.child(
                    row()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("tone-red"))
                                .child(workflows_error_label(&err, t)),
                        )
                        .child(
                            button_base(
                                "wf-read-retry",
                                t.tr("Retry", "重试"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.request_live_workflow_read(wf_retry.clone(), cx);
                                },
                            )),
                        ),
                );
            } else if let Some(text) = yaml_text {
                yaml_card = yaml_card.child(
                    div()
                        .w_full()
                        .p(px(12.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-code-block"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .font_family("JetBrains Mono")
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(t.c("shell-ink"))
                        .child(text),
                );
            } else {
                yaml_card = yaml_card.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("YAML source is unavailable.", "无法获取 YAML 源码。")),
                );
            }
        }

        detail.child(yaml_card)
    }

    fn render_review_and_approve_box(
        &self,
        wf: &WireWorkflowItem,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_workflows.is_mutating();
        let reading = self.live_workflows.is_read_loading();
        let review: Option<&ReviewSnapshot> = self.live_workflows.review_for(&wf.id);
        let full_yaml = if self.live_workflows.loaded_yaml_for.as_deref() == Some(wf.id.as_str()) {
            self.live_workflows.loaded_yaml.clone()
        } else {
            None
        };
        let wf_id_reload = wf.id.clone();
        let wf_id_approve = wf.id.clone();

        let mut box_col = col()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(10.0))
            .bg(t.c("tone-amber-fill"))
            .border_1()
            .border_color(t.c("tone-amber-edge"))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("UserCheck01Icon", 15.0, t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(if wf.approval == "changed" {
                                        t.tr(
                                            "Workflow changed — review full YAML before re-approving",
                                            "工作流已修改 — 请先完整审阅 YAML 并重新批准",
                                        )
                                    } else {
                                        t.tr(
                                            "Approval required — review full YAML before enabling runs",
                                            "待审批 — 请完整审阅 YAML 与权限后再确认批准",
                                        )
                                    }),
                            ),
                    )
                    .child(
                        button_base(
                            "wf-review-reload",
                            t.tr("Reload YAML", "重新读取"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_workflow_read(wf_id_reload.clone(), cx);
                        })),
                    ),
            );

        for prob in wf.problems.iter().take(6) {
            box_col = box_col.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("tone-red"))
                    .child(format!("• [{}] {}", prob.at, prob.message)),
            );
        }

        if let Some(rev) = review {
            let s = &rev.summary;
            let mut perms_lines: Vec<String> = Vec::new();
            perms_lines.push(if t.zh {
                format!(
                    "步骤构成：{} 个智能体步骤 · {} 个人工审核/输入关卡",
                    s.agent_step_count, s.human_gate_count
                )
            } else {
                format!(
                    "Steps: {} agent steps · {} human review/input gates",
                    s.agent_step_count, s.human_gate_count
                )
            });
            if !s.mcp_tools.is_empty() {
                perms_lines.push(format!("MCP: {}", s.mcp_tools.join(", ")));
            }
            if !s.skills.is_empty() {
                perms_lines.push(format!(
                    "{}: {}",
                    t.tr("Skills", "技能"),
                    s.skills.join(", ")
                ));
            }
            if !s.remote_hosts.is_empty() {
                perms_lines.push(format!(
                    "{}: {}",
                    t.tr("Remote hosts", "远端主机"),
                    s.remote_hosts.join(", ")
                ));
            }
            let mut meta_box = col()
                .w_full()
                .p(px(10.0))
                .gap(px(4.0))
                .rounded(px(8.0))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(ui_medium(t))
                        .text_color(t.c("shell-strong"))
                        .child(t.tr("Permissions & execution scope", "权限与执行范围")),
                );
            for line in perms_lines {
                meta_box = meta_box.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(line),
                );
            }
            if s.changed {
                if !s.has_baseline {
                    meta_box = meta_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("tone-amber"))
                            .child(t.tr(
                                "Previous approved snapshot is unavailable; inspect the full YAML below carefully.",
                                "缺少上次已批准快照对照，请逐行审阅下方完整 YAML。",
                            )),
                    );
                } else {
                    for flag in &s.risk_flags {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("tone-red"))
                                .child(format!("• {}", risk_flag_label(flag, t))),
                        );
                    }
                    if !s.tools_added_mcp.is_empty() {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("tone-red"))
                                .child(format!("+ MCP: {}", s.tools_added_mcp.join(", "))),
                        );
                    }
                    if !s.tools_added_skills.is_empty() {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("tone-red"))
                                .child(format!(
                                    "+ {}: {}",
                                    t.tr("Skills", "技能"),
                                    s.tools_added_skills.join(", ")
                                )),
                        );
                    }
                    if !s.steps_added.is_empty() {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(format!(
                                    "{}: {}",
                                    t.tr("Added steps", "新增步骤"),
                                    s.steps_added.join(", ")
                                )),
                        );
                    }
                    if !s.steps_removed.is_empty() {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(format!(
                                    "{}: {}",
                                    t.tr("Removed steps", "移除步骤"),
                                    s.steps_removed.join(", ")
                                )),
                        );
                    }
                    if !s.steps_modified.is_empty() {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(format!(
                                    "{}: {}",
                                    t.tr("Modified steps", "变更步骤"),
                                    s.steps_modified.join(", ")
                                )),
                        );
                    }
                    if !s.meta_changed.is_empty() {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(format!(
                                    "{}: {}",
                                    t.tr("Metadata changed", "元信息变更"),
                                    s.meta_changed.join(", ")
                                )),
                        );
                    }
                    if !s.pins_kept.is_empty() {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("success"))
                                .child(if t.zh {
                                    format!("保留步骤 Pin：{}", s.pins_kept.join(", "))
                                } else {
                                    format!("Preserved step pins: {}", s.pins_kept.join(", "))
                                }),
                        );
                    }
                    if !s.pins_dropped.is_empty() {
                        meta_box = meta_box.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("tone-amber"))
                                .child(if t.zh {
                                    format!("已失效的步骤 Pin：{}", s.pins_dropped.join(", "))
                                } else {
                                    format!("Dropped step pins: {}", s.pins_dropped.join(", "))
                                }),
                        );
                    }
                }
            }
            box_col = box_col.child(meta_box);
        }

        if reading {
            box_col = box_col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Loading complete YAML and verifying hash…",
                        "正在读取完整 YAML 并校验签名…",
                    )),
            );
            return box_col;
        }

        let Some(rev) = review else {
            box_col = box_col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Click Reload YAML to read the full workflow file before approving.",
                        "请点击“重新读取”加载完整工作流 YAML 后再审批。",
                    )),
            );
            return box_col;
        };

        if !rev.reviewable || rev.review_hash.is_none() || full_yaml.is_none() {
            box_col = box_col.child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(t.c("tone-red"))
                    .child(review_blocked_label(rev.blocked_reason.as_deref(), t)),
            );
            return box_col;
        }

        let yaml_full = full_yaml.unwrap_or_default();
        let hash_full = rev.review_hash.clone().unwrap_or_default();
        let short_hash: String = hash_full.chars().take(12).collect();

        // When an approved baseline exists, show line-by-line YAML diff with a toggle to full YAML.
        if let Some(before_yaml) = rev.approved_text.as_deref() {
            box_col = box_col.child(self.render_yaml_diff_panel(
                "wf-approve-yaml",
                t.tr("Approved baseline", "已批准版本"),
                t.tr("Current YAML", "当前 YAML"),
                before_yaml,
                &yaml_full,
                cx,
            ));
        } else {
            // Full, un-truncated YAML inside a dedicated vertical scroll region so every line is reviewable.
            box_col = box_col.child(
                div()
                    .id("wf-approve-yaml-scroll")
                    .w_full()
                    .max_h(px(300.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-code-block"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .overflow_y_scrollbar()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.5))
                    .line_height(px(17.5))
                    .text_color(t.c("shell-ink"))
                    .child(yaml_full),
            );
        }

        box_col = box_col.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(format!("SHA-256: {short_hash}…")),
                )
                .child(
                    button_base(
                        "wf-approve-direct",
                        if busy {
                            t.tr("Approving…", "批准中…")
                        } else {
                            t.tr("Approve workflow", "批准工作流")
                        },
                        Some("CheckmarkCircle02Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.approve_live_workflow(
                            wf_id_approve.clone(),
                            Some(hash_full.clone()),
                            cx,
                        );
                    })),
                ),
        );

        box_col
    }

    fn render_pending_version_box(
        &self,
        wf: &WireWorkflowItem,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_workflows.is_mutating();
        let reading = self.live_workflows.is_read_loading();
        let wf_id_reload = wf.id.clone();
        let wf_id_approve = wf.id.clone();
        let wf_id_keep = wf.id.clone();
        let pending_meta = wf.pending.as_ref();
        let pending_read = self
            .live_workflows
            .review_for(&wf.id)
            .and_then(|r| r.pending.as_ref());
        let version_label = pending_meta
            .and_then(|p| p.version.as_deref())
            .or_else(|| pending_read.and_then(|r| r.version.as_deref()))
            .map(|v| format!("v{v}"))
            .unwrap_or_else(|| t.tr("New version", "新版本").to_string());
        let step_suffix = pending_read
            .filter(|r| r.step_count > 0)
            .map(|r| {
                if t.zh {
                    format!(" · {} 步", r.step_count)
                } else {
                    format!(" · {} steps", r.step_count)
                }
            })
            .unwrap_or_default();

        let mut box_col = col()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(10.0))
            .bg(t.c("tone-amber-fill"))
            .border_1()
            .border_color(t.c("tone-amber-edge"))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("UserCheck01Icon", 15.0, t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(if t.zh {
                                        format!(
                                            "有待审批的新版本（{version_label}{step_suffix}）— 当前已批准版本仍在生效"
                                        )
                                    } else {
                                        format!(
                                            "New version waiting for approval ({version_label}{step_suffix}) — approved version keeps running"
                                        )
                                    }),
                            ),
                    )
                    .child(
                        button_base(
                            "wf-pending-reload",
                            t.tr("Reload", "重新读取"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_workflow_read(wf_id_reload.clone(), cx);
                        })),
                    ),
            );

        if reading {
            return box_col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Loading pending version YAML…",
                        "正在读取待审批新版本 YAML…",
                    )),
            );
        }

        if let Some(p_read) = pending_read {
            for prob in p_read.problems.iter().take(6) {
                box_col = box_col.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("tone-red"))
                        .child(format!("• [{}] {}", prob.at, prob.message)),
                );
            }
            if p_read.edited || pending_meta.is_some_and(|m| m.edited) {
                box_col = box_col.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "Approving replaces your local edits (a backup copy is kept so you can Undo).",
                            "采用新版本将替换你的本地修改（系统会保留副本，批准后可一键撤销）。",
                        )),
                );
            }
            if let Some(diff) = &p_read.diff_summary {
                let mut diff_box = col()
                    .w_full()
                    .p(px(10.0))
                    .gap(px(4.0))
                    .rounded(px(8.0))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Version change summary", "版本变更摘要")),
                    );
                for flag in &diff.risk_flags {
                    diff_box = diff_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("tone-red"))
                            .child(format!("• {}", risk_flag_label(flag, t))),
                    );
                }
                if !diff.tools_added_mcp.is_empty() {
                    diff_box = diff_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("tone-red"))
                            .child(format!("+ MCP: {}", diff.tools_added_mcp.join(", "))),
                    );
                }
                if !diff.tools_added_skills.is_empty() {
                    diff_box = diff_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("tone-red"))
                            .child(format!(
                                "+ {}: {}",
                                t.tr("Skills", "技能"),
                                diff.tools_added_skills.join(", ")
                            )),
                    );
                }
                if !diff.steps_added.is_empty() {
                    diff_box = diff_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(format!(
                                "{}: {}",
                                t.tr("Added steps", "新增步骤"),
                                diff.steps_added.join(", ")
                            )),
                    );
                }
                if !diff.steps_removed.is_empty() {
                    diff_box = diff_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(format!(
                                "{}: {}",
                                t.tr("Removed steps", "移除步骤"),
                                diff.steps_removed.join(", ")
                            )),
                    );
                }
                if !diff.steps_modified.is_empty() {
                    diff_box = diff_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(format!(
                                "{}: {}",
                                t.tr("Modified steps", "变更步骤"),
                                diff.steps_modified.join(", ")
                            )),
                    );
                }
                if !diff.pins_kept.is_empty() {
                    diff_box =
                        diff_box.child(div().text_size(px(11.5)).text_color(t.c("success")).child(
                            if t.zh {
                                format!("保留步骤 Pin：{}", diff.pins_kept.join(", "))
                            } else {
                                format!("Preserved step pins: {}", diff.pins_kept.join(", "))
                            },
                        ));
                }
                if !diff.pins_dropped.is_empty() {
                    diff_box = diff_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("tone-amber"))
                            .child(if t.zh {
                                format!("已失效的步骤 Pin：{}", diff.pins_dropped.join(", "))
                            } else {
                                format!("Dropped step pins: {}", diff.pins_dropped.join(", "))
                            }),
                    );
                }
                box_col = box_col.child(diff_box);
            }
            if let Some(yaml) = p_read.text.clone() {
                let current_baseline =
                    if self.live_workflows.loaded_yaml_for.as_deref() == Some(wf.id.as_str()) {
                        self.live_workflows.loaded_yaml.as_deref()
                    } else {
                        None
                    };
                if let Some(before_yaml) = current_baseline {
                    box_col = box_col.child(self.render_yaml_diff_panel(
                        "wf-pending-yaml",
                        t.tr("Approved version", "当前已批准版本"),
                        t.tr("New version", "待批准新版本"),
                        before_yaml,
                        &yaml,
                        cx,
                    ));
                } else {
                    box_col = box_col.child(
                        div()
                            .id("wf-pending-yaml-scroll")
                            .w_full()
                            .max_h(px(260.0))
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .bg(t.c("bg-code-block"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .overflow_y_scrollbar()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .line_height(px(17.5))
                            .text_color(t.c("shell-ink"))
                            .child(yaml),
                    );
                }
            }
            if !p_read.reviewable
                && let Some(reason) = p_read.review_blocked_reason.as_deref()
            {
                box_col = box_col.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("tone-red"))
                        .child(review_blocked_label(Some(reason), t)),
                );
            }
            let p_hash = p_read.hash.clone();
            let p_hash_keep = p_read.hash.clone();
            let short_hash: String = p_hash.chars().take(12).collect();
            let can_keep = p_read.keepable || pending_meta.is_some_and(|m| m.keepable);
            box_col = box_col.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(format!("SHA-256: {short_hash}…")),
                    )
                    .child(
                        row()
                            .gap(px(8.0))
                            .when(can_keep, |el| {
                                el.child(
                                    button_base(
                                        "wf-pending-keep-mine",
                                        t.tr("Keep mine", "保留我的版本"),
                                        None,
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.keep_my_live_workflow(
                                                wf_id_keep.clone(),
                                                p_hash_keep.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(p_read.reviewable, |el| {
                                el.child(
                                    button_base(
                                        "wf-pending-approve",
                                        if busy {
                                            t.tr("Approving…", "批准中…")
                                        } else if can_keep {
                                            t.tr("Use new version", "使用新版本")
                                        } else {
                                            t.tr("Approve new version", "批准新版本")
                                        },
                                        Some("CheckmarkCircle02Icon"),
                                        BtnVariant::Primary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.approve_live_workflow(
                                                wf_id_approve.clone(),
                                                Some(p_hash.clone()),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            }),
                    ),
            );
        } else if let Some(meta) = pending_meta {
            let short_hash: String = meta.hash.chars().take(12).collect();
            box_col = box_col.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(format!("SHA-256: {short_hash}…")),
            );
        }

        box_col
    }

    fn render_community_workflow_panel(
        &self,
        listing_id: &str,
        _narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_workflows.is_mutating();
        let view = self
            .live_workflows
            .community
            .as_ref()
            .filter(|c| c.listing_id == listing_id);
        let lid_retry = listing_id.to_owned();
        let lid_install_approve = listing_id.to_owned();
        let lid_install_review = listing_id.to_owned();
        let lid_upgrade = listing_id.to_owned();

        let mut card = card_surface(t)
            .w_full()
            .max_w(px(860.0))
            .mx_auto()
            .p(px(20.0))
            .gap(px(14.0));

        let header_title = view
            .and_then(|v| v.workflow.as_ref())
            .map(|w| w.name.clone())
            .unwrap_or_else(|| {
                if t.zh {
                    format!("社区工作流 · {listing_id}")
                } else {
                    format!("Community workflow · {listing_id}")
                }
            });

        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(10.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(icon("Store01Icon", 16.0, t.c("shell-strong")))
                        .child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(header_title),
                        )
                        .when_some(
                            view.and_then(|v| v.version.clone())
                                .filter(|v| !v.is_empty()),
                            |el, ver| el.child(status_pill(t, format!("v{ver}"), PillTone::Info)),
                        ),
                )
                .child(
                    button_base(
                        "wf-comm-back",
                        t.tr("Back to library", "返回工作流库"),
                        Some("ArrowLeft01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.leave_live_workflow_submode(cx);
                    })),
                ),
        );

        let Some(comm) = view else {
            return card.child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Loading community workflow preview…",
                        "正在读取社区工作流详情…",
                    )),
            );
        };

        if comm.loading {
            return card.child(
                row()
                    .gap(px(8.0))
                    .text_size(px(12.5))
                    .text_color(t.c("text-secondary"))
                    .child(icon("Clock01Icon", 14.0, t.c("shell-muted")))
                    .child(t.tr(
                        "Reading current version workflow.yaml from host…",
                        "正在通过本机主机解析当前版本 workflow.yaml…",
                    )),
            );
        }

        if let Some(err) = &comm.error {
            return card
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("tone-red"))
                        .child(workflows_error_label(err, t)),
                )
                .child(
                    row().child(
                        button_base(
                            "wf-comm-retry",
                            t.tr("Retry", "重试"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_community_workflow(lid_retry.clone(), cx);
                        })),
                    ),
                );
        }

        if comm.taken_down {
            card = card.child(
                div()
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .text_size(px(12.0))
                    .text_color(t.c("tone-red"))
                    .child(t.tr(
                        "This listing was taken down from the Marketplace.",
                        "该社区工作流已从市场下架。",
                    )),
            );
        }

        if let Some(prob) = &comm.problem {
            card = card.child(
                div()
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .text_size(px(12.0))
                    .text_color(t.c("tone-amber"))
                    .child(if t.zh {
                        format!("未能解析社区工作流定义：{prob}")
                    } else {
                        format!("Could not parse community workflow: {prob}")
                    }),
            );
        }

        if let Some(wf) = &comm.workflow {
            if let Some(short) = wf
                .short_name
                .as_deref()
                .filter(|s| !s.is_empty() && *s != wf.name.as_str())
            {
                card = card.child(row().child(status_pill(t, short.to_owned(), PillTone::Neutral)));
            }
            if !wf.description.is_empty() {
                card = card.child(
                    div()
                        .text_size(px(13.0))
                        .line_height(px(20.0))
                        .text_color(t.c("text-secondary"))
                        .child(wf.description.clone()),
                );
            }
            if let Some(when_text) = &wf.when {
                card = card.child(
                    row()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("When to use:", "适用场景："))
                        .child(when_text.clone()),
                );
            }
            let total_steps = wf.step_count.max(wf.steps.len());
            let limits = format_limits_values(
                wf.send_back_limit,
                wf.max_rounds,
                wf.max_duration_minutes,
                t,
            );
            let mut scope_box = col()
                .w_full()
                .p(px(12.0))
                .gap(px(4.0))
                .rounded(px(9.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(ui_medium(t))
                        .text_color(t.c("shell-strong"))
                        .child(if t.zh {
                            format!(
                                "步骤与权限概览：共 {total_steps} 步（{} 个智能体步骤 · {} 个人工审核/输入关卡）",
                                wf.agent_step_count, wf.human_gate_count
                            )
                        } else {
                            format!(
                                "Execution scope: {total_steps} steps ({} agent steps · {} human gates)",
                                wf.agent_step_count, wf.human_gate_count
                            )
                        }),
                );
            if !limits.is_empty() {
                scope_box = scope_box.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(limits),
                );
            }
            if !wf.mcp_tools.is_empty() {
                scope_box = scope_box.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(format!("MCP: {}", wf.mcp_tools.join(", "))),
                );
            }
            if !wf.skills.is_empty() {
                scope_box = scope_box.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(format!(
                            "{}: {}",
                            t.tr("Skills", "技能"),
                            wf.skills.join(", ")
                        )),
                );
            }
            if !wf.remote_hosts.is_empty() {
                scope_box = scope_box.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(format!(
                            "{}: {}",
                            t.tr("Remote hosts", "远端主机"),
                            wf.remote_hosts.join(", ")
                        )),
                );
            }
            card = card.child(scope_box);

            let mut steps_col = col().w_full().gap(px(6.0));
            for (idx, step) in wf.steps.iter().enumerate() {
                let outcomes = format_outcomes(step, t);
                steps_col = steps_col.child(
                    col()
                        .w_full()
                        .p(px(10.0))
                        .gap(px(4.0))
                        .rounded(px(9.0))
                        .bg(t.c("shell-card"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    row()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(ui_medium(t))
                                                .text_color(t.c("shell-strong"))
                                                .child(format!("{}. {}", idx + 1, step.name)),
                                        )
                                        .child(status_pill(
                                            t,
                                            step_mode_label(&step.mode, &step.by, t),
                                            PillTone::Neutral,
                                        ))
                                        .when(step.you_review, |el| {
                                            el.child(status_pill(
                                                t,
                                                t.tr("Human review", "人工审核"),
                                                PillTone::Warn,
                                            ))
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(step.hand_in.clone()),
                                ),
                        )
                        .when(!outcomes.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(outcomes),
                            )
                        }),
                );
            }
            card = card.child(steps_col);
        }

        // Install / Upgrade / Open actions.
        let mut actions = row().w_full().flex_wrap().justify_end().gap(px(8.0));
        if let Some(installed_id) = comm.installed_workflow_id.clone() {
            let installed_ver = comm.installed_version.as_deref();
            let listed_ver = comm.version.as_deref();
            let has_newer = listed_ver.is_some() && installed_ver != listed_ver;
            if !comm.taken_down {
                actions = actions.child(
                    button_base(
                        "wf-comm-fetch-update",
                        if busy {
                            t.tr("Fetching…", "拉取中…")
                        } else if has_newer {
                            t.tr("Fetch update for review", "获取新版本审阅")
                        } else {
                            t.tr("Re-check & fetch update", "重新检查更新")
                        },
                        Some("RefreshIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!busy, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.upgrade_live_community_workflow(lid_upgrade.clone(), cx);
                        }))
                    }),
                );
            }
            actions = actions.child(
                button_base(
                    "wf-comm-open-installed",
                    t.tr("Open installed workflow", "打开已安装工作流"),
                    Some("FlowIcon"),
                    BtnVariant::Primary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.leave_live_workflow_submode(cx);
                    this.select_live_workflow(installed_id.clone(), cx);
                })),
            );
        } else if !comm.taken_down && comm.workflow.is_some() {
            actions = actions
                .child(
                    button_base(
                        "wf-comm-install-review",
                        if busy {
                            t.tr("Installing…", "安装中…")
                        } else {
                            t.tr("Install for review", "安装待审阅")
                        },
                        Some("Upload04Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!busy, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.install_live_community_workflow(
                                lid_install_review.clone(),
                                false,
                                cx,
                            );
                        }))
                    }),
                )
                .child(
                    button_base(
                        "wf-comm-install-approve",
                        if busy {
                            t.tr("Installing…", "安装中…")
                        } else {
                            t.tr("Install & approve", "安装并批准")
                        },
                        Some("CheckmarkCircle02Icon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(!busy, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.install_live_community_workflow(
                                lid_install_approve.clone(),
                                true,
                                cx,
                            );
                        }))
                    }),
                );
        }

        card.child(actions)
    }

    fn render_add_workflow_panel(&self, narrow: bool, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let busy = self.live_workflows.is_mutating();
        let tab_file = self.live_workflows.add_tab_file;

        let mut card = card_surface(t)
            .w_full()
            .max_w(px(760.0))
            .mx_auto()
            .p(px(20.0))
            .gap(px(14.0))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(icon("Upload04Icon", 16.0, t.c("shell-strong")))
                            .child(
                                div()
                                    .text_size(px(15.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Import workflow", "导入工作流")),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(
                                button_base(
                                    "wf-add-tab-url",
                                    t.tr("From URL", "从链接导入"),
                                    Some("LinkSquare02Icon"),
                                    if !tab_file {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_workflows.add_tab_file = false;
                                        this.live_workflows.action_error = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "wf-add-tab-file",
                                    t.tr("From YAML file", "从 YAML 内容导入"),
                                    Some("File01Icon"),
                                    if tab_file {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_workflows.add_tab_file = true;
                                        this.live_workflows.action_error = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );

        if let Some(inputs) = &self.live_workflows.inputs {
            if tab_file {
                card = card
                    .child(
                        col()
                            .w_full()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(
                                        t.tr("File name (.yaml / .yml)", "文件名（.yaml / .yml）"),
                                    ),
                            )
                            .child(kettu_input(&inputs.add_file_name, None, true, 34.0, t)),
                    )
                    .child(
                        col()
                            .w_full()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("YAML content", "YAML 内容")),
                            )
                            .child(kettu_textarea(
                                &inputs.add_file_yaml,
                                if narrow { 220.0 } else { 300.0 },
                                true,
                                t,
                            )),
                    );
            } else {
                card = card.child(
                    col()
                        .w_full()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Workflow URL", "工作流 URL")),
                        )
                        .child(kettu_input(&inputs.add_url, None, true, 34.0, t)),
                );
            }
        }

        card.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    button_base(
                        "wf-add-pick-file",
                        t.tr("Choose .yaml file…", "选择本地 .yaml 文件…"),
                        Some("File01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.pick_live_workflow_import_file(window, cx);
                    })),
                )
                .child(
                    row()
                        .gap(px(8.0))
                        .child(
                            button_base(
                                "wf-add-cancel",
                                t.tr("Cancel", "取消"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.leave_live_workflow_submode(cx);
                            })),
                        )
                        .child(
                            button_base(
                                "wf-add-submit",
                                if busy {
                                    t.tr("Importing…", "导入中…")
                                } else {
                                    t.tr("Import workflow", "导入工作流")
                                },
                                Some("Upload04Icon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.submit_live_workflow_add(cx);
                            })),
                        ),
                ),
        )
    }

    fn render_step_row(
        &self,
        workflow_id: &str,
        idx: usize,
        step: &WireWorkflowStep,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_agent = step.by == "agent";
        let outcomes_text = format_outcomes(step, t);

        let options_loaded = self.live_workflows.options_loaded;
        let options_loading = self.live_workflows.is_options_loading();
        let current_pin_agent = step.pin.as_ref().map(|p| p.agent_id.as_str());
        let next_agent = self
            .live_workflows
            .next_selectable_agent_after(current_pin_agent);
        let pin_label = match &step.pin {
            Some(pin) => {
                let mut label = self.live_workflows.agent_name(&pin.agent_id).to_string();
                if let Some(model) = &pin.model {
                    label.push_str(" · ");
                    label.push_str(model);
                }
                if let Some(effort) = &pin.effort {
                    label.push_str(" · ");
                    label.push_str(effort);
                }
                label
            }
            None if options_loading => t.tr("Loading…", "探测中…").to_string(),
            None if !options_loaded => t.tr("Pin agent", "指定智能体").to_string(),
            None => t.tr("Auto", "自动").to_string(),
        };

        let wf_id_cycle = workflow_id.to_string();
        let step_id_cycle = step.id.clone();
        let wf_id_clear = workflow_id.to_string();
        let step_id_clear = step.id.clone();

        col()
            .w_full()
            .p(px(11.0))
            .gap(px(6.0))
            .rounded(px(9.0))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .min_w_0()
                            .flex_wrap()
                            .gap(px(7.0))
                            .child(icon(
                                if is_agent { "BotIcon" } else { "UserIcon" },
                                14.0,
                                t.c("shell-muted"),
                            ))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(text_medium(&step.name))
                                    .text_color(t.c("shell-strong"))
                                    .child(format!("{}. {}", idx + 1, step.name)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(format!("({})", step.id)),
                            )
                            .child(status_pill(
                                t,
                                step_mode_label(&step.mode, &step.by, t),
                                if step.you_review || !is_agent {
                                    PillTone::Warn
                                } else {
                                    PillTone::Info
                                },
                            )),
                    )
                    .when(is_agent, |el| {
                        el.child(
                            row()
                                .flex_wrap()
                                .gap(px(6.0))
                                .child(
                                    button_base(
                                        ("wf-pin-cycle", idx),
                                        pin_label,
                                        Some("PinIcon"),
                                        if step.pin.is_some() {
                                            BtnVariant::Secondary
                                        } else {
                                            BtnVariant::Ghost
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if !this.live_workflows.options_loaded {
                                                this.request_live_workflows_options(cx);
                                            } else if !this.live_workflows.is_mutating() {
                                                this.pin_live_workflow_step(
                                                    wf_id_cycle.clone(),
                                                    step_id_cycle.clone(),
                                                    next_agent.clone(),
                                                    cx,
                                                );
                                            }
                                        },
                                    )),
                                )
                                .when(step.pin.is_some(), |row_el| {
                                    row_el.child(
                                        button_base(
                                            ("wf-pin-clear", idx),
                                            t.tr("Auto", "恢复自动"),
                                            None,
                                            BtnVariant::Ghost,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if !this.live_workflows.is_mutating() {
                                                    this.pin_live_workflow_step(
                                                        wf_id_clear.clone(),
                                                        step_id_clear.clone(),
                                                        None,
                                                        cx,
                                                    );
                                                }
                                            }),
                                        ),
                                    )
                                }),
                        )
                    }),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(format!("{}: {}", t.tr("Output", "交付"), step.hand_in))
                    .when(!outcomes_text.is_empty(), |el| {
                        el.child("·").child(outcomes_text)
                    })
                    .when_some(step.role.clone(), |el, role| {
                        el.child("·")
                            .child(format!("{}: {role}", t.tr("Role", "角色")))
                    }),
            )
            .when_some(step.hint.clone(), |el, hint| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-secondary"))
                        .child(hint),
                )
            })
    }

    fn render_yaml_editor(
        &self,
        editing_id: Option<String>,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_create = editing_id.is_none();
        let validating = self.live_workflows.is_validating();
        let saving = self.live_workflows.is_mutating();
        let reading = editing_id.is_some() && self.live_workflows.is_read_loading();
        let title_str = match &editing_id {
            None => t
                .tr("Create workflow (YAML)", "新建工作流（YAML）")
                .to_string(),
            Some(id) => {
                let name = self
                    .live_workflows
                    .workflow_by_id(id)
                    .map(|w| w.name.as_str())
                    .unwrap_or(id.as_str());
                if t.zh {
                    format!("编辑工作流：{name}")
                } else {
                    format!("Edit workflow: {name}")
                }
            }
        };

        let mut card = card_surface(t).w_full().p(px(18.0)).gap(px(12.0));
        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(10.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(icon("CodeIcon", 16.0, t.c("shell-strong")))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(text_medium(&title_str))
                                .text_color(t.c("shell-strong"))
                                .child(title_str),
                        )
                        .when(self.live_workflows.editor_dirty, |el| {
                            el.child(status_pill(
                                t,
                                t.tr("Unsaved draft", "草稿未保存"),
                                PillTone::Warn,
                            ))
                        }),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .when(
                            self.live_workflows.editor_dirty
                                || self.live_workflows.stashed_draft.is_some(),
                            |el| {
                                el.child(
                                    button_base(
                                        "wf-editor-discard",
                                        t.tr("Discard draft", "放弃草稿"),
                                        Some("Cancel01Icon"),
                                        BtnVariant::Ghost,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.discard_live_workflow_draft(is_create, window, cx);
                                        },
                                    )),
                                )
                            },
                        )
                        .child(
                            button_base(
                                "wf-editor-validate",
                                if validating {
                                    t.tr("Checking…", "校验中…")
                                } else {
                                    t.tr("Validate YAML", "校验 YAML")
                                },
                                Some("Tick02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.validate_live_workflow_draft(cx);
                            })),
                        )
                        .child(
                            button_base(
                                "wf-editor-save-draft",
                                t.tr("Save draft", "仅保存草稿"),
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_live_workflow_draft(false, cx);
                            })),
                        )
                        .child(
                            button_base(
                                "wf-editor-save",
                                if saving {
                                    t.tr("Saving…", "保存中…")
                                } else {
                                    t.tr("Save & approve", "保存并批准")
                                },
                                Some("CheckmarkCircle02Icon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_live_workflow_draft(true, cx);
                            })),
                        )
                        .child(
                            button_base(
                                "wf-editor-run-now",
                                t.tr("Run", "运行"),
                                Some("PlayIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .when(!saving && !reading, |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.run_live_workflow_from_editor(window, cx);
                                }))
                            }),
                        ),
                ),
        );

        // Secondary editor toolbar: view mode (Split / Visual / YAML), Undo / Redo, Copy / Export / Save as copy.
        let view_mode = self.live_workflows.editor_view_mode;
        let can_undo = !self.live_workflows.yaml_undo_stack.is_empty();
        let can_redo = !self.live_workflows.yaml_redo_stack.is_empty();
        let editor_copy_yaml = self.live_workflows.editor_yaml.clone();
        let editor_export_yaml = self.live_workflows.editor_yaml.clone();
        let editor_export_name = editing_id
            .clone()
            .unwrap_or_else(|| "new-workflow".to_owned());
        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row().flex_wrap().gap(px(4.0)).children(
                        [
                            (EditorViewMode::Split, "Split", "分屏"),
                            (EditorViewMode::Visual, "Visual", "可视化步骤"),
                            (EditorViewMode::Yaml, "YAML", "纯 YAML"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(mi, (mode_val, en, zh))| {
                            let active = view_mode == mode_val;
                            button_base(
                                ("wf-editor-view-mode", mi),
                                t.tr(en, zh),
                                None,
                                if active {
                                    BtnVariant::SolidInk
                                } else {
                                    BtnVariant::Secondary
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.live_workflows.editor_view_mode = mode_val;
                                    cx.notify();
                                },
                            ))
                        }),
                    ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            button_base(
                                "wf-editor-undo",
                                t.tr("Undo", "撤销"),
                                Some("ArrowTurnBackwardIcon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .when(can_undo, |b| {
                                b.on_click(cx.listener(|this, _, window, cx| {
                                    this.undo_live_workflow_edit(window, cx);
                                }))
                            })
                            .when(!can_undo, |b| b.opacity(0.45).cursor_default()),
                        )
                        .child(
                            button_base(
                                "wf-editor-redo",
                                t.tr("Redo", "重做"),
                                Some("RefreshIcon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .when(can_redo, |b| {
                                b.on_click(cx.listener(|this, _, window, cx| {
                                    this.redo_live_workflow_edit(window, cx);
                                }))
                            })
                            .when(!can_redo, |b| b.opacity(0.45).cursor_default()),
                        )
                        .when(!is_create, |el| {
                            el.child(
                                button_base(
                                    "wf-editor-save-copy",
                                    t.tr("Save as copy", "另存副本"),
                                    Some("Copy01Icon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(!saving, |b| {
                                    b.on_click(cx.listener(|this, _, _, cx| {
                                        this.save_live_workflow_as_copy(cx);
                                    }))
                                }),
                            )
                        })
                        .child(
                            button_base(
                                "wf-editor-copy-yaml",
                                t.tr("Copy YAML", "复制 YAML"),
                                Some("Copy01Icon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.copy_live_workflow_yaml(editor_copy_yaml.clone(), cx);
                                },
                            )),
                        )
                        .child(
                            button_base(
                                "wf-editor-export-yaml",
                                t.tr("Export .yaml", "导出 .yaml"),
                                Some("Upload04Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.export_live_workflow_yaml(
                                        editor_export_name.clone(),
                                        editor_export_yaml.clone(),
                                        cx,
                                    );
                                },
                            )),
                        ),
                ),
        );

        // AI workflow planner strip (`workflows.plan` / `workflows.cancelPlan`) + upstream quick presets.
        if let Some(inputs) = &self.live_workflows.inputs {
            let planning = self.live_workflows.is_planning();
            card = card.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w(px(200.0)).child(kettu_input(
                        &inputs.ai_plan_prompt,
                        Some("SparklesIcon"),
                        true,
                        32.0,
                        t,
                    )))
                    .when(!planning, |el| {
                        el.child(
                            button_base(
                                "wf-editor-ai-preset-review",
                                t.tr("+ Review", "+ 人工审核"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.plan_live_workflow_preset(
                                    "Add a human review step after implementation before finishing.",
                                    cx,
                                );
                            })),
                        )
                        .child(
                            button_base(
                                "wf-editor-ai-preset-cross",
                                t.tr("Cross-model", "交叉复核"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.plan_live_workflow_preset(
                                    "Add a separate review step using a different model to verify the implementation.",
                                    cx,
                                );
                            })),
                        )
                    })
                    .child(if planning {
                        button_base(
                            "wf-editor-ai-cancel",
                            t.tr("Cancel AI plan", "取消生成"),
                            Some("Cancel01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_live_workflow_plan(cx);
                        }))
                    } else {
                        button_base(
                            "wf-editor-ai-plan",
                            t.tr("AI plan / refine", "AI 生成 / 修改"),
                            Some("SparklesIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.plan_live_workflow_in_editor(cx);
                        }))
                    }),
            );
        }

        let val = &self.live_workflows.validation;
        if val.checked {
            if val.valid {
                card = card.child(
                    row()
                        .w_full()
                        .px(px(11.0))
                        .py(px(8.0))
                        .gap(px(7.0))
                        .rounded(px(8.0))
                        .bg(t.c("success-tint"))
                        .text_size(px(12.0))
                        .text_color(t.c("success"))
                        .child(icon("CheckmarkCircle02Icon", 14.0, t.c("success")))
                        .child(if t.zh {
                            format!("YAML 校验通过 · 共 {} 个步骤", val.step_count)
                        } else {
                            format!("YAML valid · {} steps", val.step_count)
                        }),
                );
            } else {
                let mut err_box = col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(5.0))
                    .rounded(px(8.0))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("AlertCircleIcon", 14.0, t.c("tone-red")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr("Validation issues", "校验问题")),
                            ),
                    );
                if let Some(syn) = &val.syntax_error {
                    err_box = err_box.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("tone-red"))
                            .child(format!("• [yaml] {syn}")),
                    );
                }
                for prob in val.problems.iter().take(10) {
                    err_box = err_box.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("tone-red"))
                            .child(format!("• [{}] {}", prob.at, prob.message)),
                    );
                }
                card = card.child(err_box);
            }
        }

        if reading {
            card = card.child(
                div()
                    .py(px(18.0))
                    .text_size(px(13.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading workflow YAML…", "正在加载工作流 YAML…")),
            );
        } else {
            let visual_pane = (view_mode != EditorViewMode::Yaml)
                .then(|| self.render_editor_visual_steps_pane(cx));
            let yaml_pane = (view_mode != EditorViewMode::Visual)
                .then(|| {
                    self.live_workflows.inputs.as_ref().map(|inputs| {
                        let editor_h = if narrow { 300.0 } else { 420.0 };
                        kettu_textarea(&inputs.yaml, editor_h, true, t)
                    })
                })
                .flatten();

            match (visual_pane, yaml_pane) {
                (Some(vis), Some(yml)) if !narrow => {
                    card = card.child(
                        row()
                            .w_full()
                            .items_start()
                            .gap(px(12.0))
                            .child(vis.flex_1().min_w(px(360.0)))
                            .child(div().flex_1().min_w(px(280.0)).child(yml)),
                    );
                }
                (Some(vis), Some(yml)) => {
                    card = card.child(vis).child(yml);
                }
                (Some(vis), None) => {
                    card = card.child(vis);
                }
                (None, Some(yml)) => {
                    card = card.child(yml);
                }
                (None, None) => {}
            }
        }

        card
    }

    fn render_yaml_diff_panel(
        &self,
        id_prefix: &'static str,
        before_label: &'static str,
        after_label: &'static str,
        before_yaml: &str,
        after_yaml: &str,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let show_full = self.live_workflows.review_show_full_yaml;
        let diff_lines = compute_yaml_diff_lines(before_yaml, after_yaml);
        let added_count = diff_lines
            .iter()
            .filter(|l| l.kind == YamlDiffKind::Added)
            .count();
        let removed_count = diff_lines
            .iter()
            .filter(|l| l.kind == YamlDiffKind::Removed)
            .count();

        let mut container = col().w_full().gap(px(6.0)).child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(6.0))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(format!("{before_label} → {after_label}")),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_family("JetBrains Mono")
                                .text_color(t.c("success"))
                                .child(format!("+{added_count}")),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_family("JetBrains Mono")
                                .text_color(t.c("tone-red"))
                                .child(format!("-{removed_count}")),
                        ),
                )
                .child(
                    row()
                        .gap(px(4.0))
                        .child(
                            button_base(
                                SharedString::from(format!("{id_prefix}-mode-diff")),
                                t.tr("YAML diff", "变更对照"),
                                None,
                                if !show_full {
                                    BtnVariant::Primary
                                } else {
                                    BtnVariant::Secondary
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_workflows.review_show_full_yaml = false;
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                SharedString::from(format!("{id_prefix}-mode-full")),
                                t.tr("Full YAML", "完整 YAML"),
                                None,
                                if show_full {
                                    BtnVariant::Primary
                                } else {
                                    BtnVariant::Secondary
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_workflows.review_show_full_yaml = true;
                                cx.notify();
                            })),
                        ),
                ),
        );

        if show_full {
            container = container.child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-full-scroll")))
                    .w_full()
                    .max_h(px(300.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-code-block"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .overflow_y_scrollbar()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.5))
                    .line_height(px(17.5))
                    .text_color(t.c("shell-ink"))
                    .child(after_yaml.to_owned()),
            );
        } else {
            let mut diff_list = col()
                .id(SharedString::from(format!("{id_prefix}-diff-scroll")))
                .w_full()
                .max_h(px(300.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(t.c("bg-code-block"))
                .border_1()
                .border_color(t.c("border-default"))
                .overflow_y_scrollbar()
                .font_family("JetBrains Mono")
                .text_size(px(11.0))
                .line_height(px(17.0));

            for line in diff_lines {
                let (bg, sign, sign_color, text_color) = match line.kind {
                    YamlDiffKind::Added => (
                        Some(t.c("diff-add")),
                        "+",
                        t.c("success"),
                        t.c("shell-strong"),
                    ),
                    YamlDiffKind::Removed => (
                        Some(t.c("diff-del")),
                        "-",
                        t.c("tone-red"),
                        t.c("shell-ink"),
                    ),
                    YamlDiffKind::Context => {
                        (None, " ", t.c("text-tertiary"), t.c("text-secondary"))
                    }
                };
                let old_no = line
                    .old_line
                    .map(|n| format!("{n:>3}"))
                    .unwrap_or_else(|| "   ".into());
                let new_no = line
                    .new_line
                    .map(|n| format!("{n:>3}"))
                    .unwrap_or_else(|| "   ".into());
                diff_list = diff_list.child(
                    row()
                        .w_full()
                        .px(px(8.0))
                        .gap(px(6.0))
                        .when_some(bg, |el, color| el.bg(color))
                        .child(
                            div()
                                .w(px(56.0))
                                .flex_none()
                                .text_color(t.c("text-tertiary"))
                                .child(format!("{old_no} {new_no}")),
                        )
                        .child(
                            div()
                                .w(px(10.0))
                                .flex_none()
                                .text_color(sign_color)
                                .child(sign),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(text_color)
                                .child(line.text),
                        ),
                );
            }
            container = container.child(diff_list);
        }

        container
    }

    fn render_editor_visual_steps_pane(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let val = &self.live_workflows.validation;
        let ast_busy = self.live_workflows.is_ast_editing() || self.live_workflows.is_mutating();
        let ast_steps = &val.ast_steps;
        let step_count = if !ast_steps.is_empty() {
            ast_steps.len()
        } else {
            val.steps.len()
        };
        let selected_id = self
            .live_workflows
            .editor_selected_step_id
            .as_deref()
            .or_else(|| ast_steps.first().map(|s| s.id.as_str()))
            .or_else(|| val.steps.first().map(|s| s.id.as_str()));
        let after_step = selected_id.map(str::to_owned);

        let mut panel = col()
            .w_full()
            .p(px(12.0))
            .gap(px(10.0))
            .rounded(px(10.0))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon("FlowIcon", 14.0, t.c("shell-strong")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(if t.zh {
                                        format!("工作流 DAG 画布（{step_count} 步）")
                                    } else {
                                        format!("Workflow DAG Canvas ({step_count})")
                                    }),
                            ),
                    )
                    .when(val.format == Some(1), |el| {
                        el.child(
                            button_base(
                                "wf-editor-upgrade-v2",
                                t.tr("Upgrade to v2", "升级至 v2"),
                                Some("SparklesIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(!ast_busy, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.request_live_workflow_ast_edit(
                                        AstEditRequest::upgrade_to_v2(),
                                        cx,
                                    );
                                }))
                            }),
                        )
                    }),
            );

        // Quick lossless step creation bar (+ Agent, + Collab, + Human input, + Parallel split).
        let after_agent = after_step.clone();
        let after_collab = after_step.clone();
        let after_input = after_step.clone();
        let split_anchor = after_step.clone();
        let next_idx = step_count + 1;
        panel = panel.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(5.0))
                .child(
                    button_base(
                        "wf-ast-add-auto",
                        t.tr("+ Agent step", "+ 智能体步骤"),
                        Some("Add01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(!ast_busy, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let label = if this.theme.zh {
                                format!("步骤 {next_idx}")
                            } else {
                                format!("Step {next_idx}")
                            };
                            this.request_live_workflow_ast_edit(
                                AstEditRequest::add_step(after_agent.clone(), "auto", label),
                                cx,
                            );
                        }))
                    }),
                )
                .child(
                    button_base(
                        "wf-ast-add-collab",
                        t.tr("+ Collab", "+ 协作步骤"),
                        Some("Add01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(!ast_busy, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let label = this.theme.tr("Collaborate", "人机协作").to_owned();
                            this.request_live_workflow_ast_edit(
                                AstEditRequest::add_step(after_collab.clone(), "collab", label),
                                cx,
                            );
                        }))
                    }),
                )
                .child(
                    button_base(
                        "wf-ast-add-input",
                        t.tr("+ Human", "+ 人工输入"),
                        Some("Add01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(!ast_busy, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let label = this.theme.tr("Human Input", "人工输入").to_owned();
                            this.request_live_workflow_ast_edit(
                                AstEditRequest::add_step(after_input.clone(), "input", label),
                                cx,
                            );
                        }))
                    }),
                )
                .when_some(split_anchor, |el, anchor| {
                    el.child(
                        button_base(
                            "wf-ast-add-parallel",
                            t.tr("+ Parallel", "+ 并行分支"),
                            Some("GitBranchIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!ast_busy, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_live_workflow_ast_edit(
                                    AstEditRequest::add_parallel_split(anchor.clone()),
                                    cx,
                                );
                            }))
                        }),
                    )
                }),
        );

        if ast_steps.is_empty() {
            return panel.child(
                div()
                    .py(px(10.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(if val.checked {
                        t.tr(
                            "No valid steps parsed. Fix YAML issues or click Validate YAML.",
                            "未能解析有效步骤，请修复 YAML 或点击「校验 YAML」。",
                        )
                    } else {
                        t.tr(
                            "Click Validate YAML to inspect and edit steps visually.",
                            "点击「校验 YAML」以可视化查看和编排步骤。",
                        )
                    }),
            );
        }

        // Visual DAG Flow Canvas: stages laid out top-to-bottom, parallel fan-outs side-by-side.
        let stages = compute_workflow_dag_stages(ast_steps);
        let default_limit = val
            .ast_meta
            .as_ref()
            .map(|m| m.send_back_limit)
            .filter(|&n| n > 0)
            .unwrap_or(3);
        let mut dag_col = col().w_full().gap(px(6.0));
        for (stage_idx, stage) in stages.iter().enumerate() {
            if stage_idx > 0 {
                dag_col = dag_col.child(row().w_full().justify_center().child(icon(
                    "ArrowDown01Icon",
                    13.0,
                    t.c("text-tertiary"),
                )));
            }
            let is_parallel = stage.step_indices.len() > 1;
            let mut stage_row = row().w_full().flex_wrap().items_stretch().gap(px(8.0));
            for &idx in &stage.step_indices {
                let step = &ast_steps[idx];
                let is_sel = selected_id == Some(step.id.as_str());
                let sid_sel = step.id.clone();
                let sid_up = step.id.clone();
                let sid_down = step.id.clone();
                let sid_rm = step.id.clone();
                let by_kind = if step.mode == "input" {
                    "person"
                } else {
                    "agent"
                };

                let mut edge_chips = row().w_full().flex_wrap().gap(px(4.0));
                for out in &step.outcomes {
                    if let Some(end) = &out.end {
                        let tone = if end == "done" {
                            PillTone::Ok
                        } else {
                            PillTone::Warn
                        };
                        let end_txt = if end == "done" {
                            t.tr("✓ Done", "✓ 完成")
                        } else {
                            t.tr("× Dropped", "× 终止")
                        };
                        edge_chips = edge_chips.child(status_pill(
                            t,
                            format!("{} → {end_txt}", out.name),
                            tone,
                        ));
                    } else if !out.to.is_empty() {
                        let is_back = out.to.iter().any(|tid| {
                            ast_steps
                                .iter()
                                .position(|s| &s.id == tid)
                                .is_some_and(|ti| ti <= idx)
                        });
                        if is_back {
                            let lim = out.limit.unwrap_or(default_limit);
                            edge_chips = edge_chips.child(status_pill(
                                t,
                                format!("↩ {} → {} · ≤{lim}", out.name, out.to.join(", ")),
                                PillTone::Warn,
                            ));
                        } else {
                            edge_chips = edge_chips.child(status_pill(
                                t,
                                format!("{} → {}", out.name, out.to.join(" + ")),
                                if out.to.len() > 1 {
                                    PillTone::Accent
                                } else {
                                    PillTone::Neutral
                                },
                            ));
                        }
                    }
                }

                stage_row = stage_row.child(
                    col()
                        .id(("wf-ast-step", idx))
                        .flex_1()
                        .min_w(px(if is_parallel { 160.0 } else { 220.0 }))
                        .p(px(9.0))
                        .gap(px(5.0))
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .bg(if is_sel {
                            t.c("bg-selected")
                        } else {
                            t.c("shell-card")
                        })
                        .border_1()
                        .border_color(if is_sel {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_live_workflow_editor_step(sid_sel.clone(), window, cx);
                        }))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .gap(px(4.0))
                                .child(
                                    row()
                                        .min_w_0()
                                        .flex_1()
                                        .flex_wrap()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.0))
                                                .font_weight(text_medium(&step.name))
                                                .text_color(t.c("shell-strong"))
                                                .child(format!("{}. {}", idx + 1, step.name)),
                                        )
                                        .child(status_pill(
                                            t,
                                            step_mode_label(&step.mode, by_kind, t),
                                            if step.you_review || by_kind != "agent" {
                                                PillTone::Warn
                                            } else {
                                                PillTone::Info
                                            },
                                        )),
                                )
                                .child(
                                    row()
                                        .flex_none()
                                        .gap(px(2.0))
                                        .when(idx > 0, |el| {
                                            el.child(
                                                button_base(
                                                    ("wf-ast-up", idx),
                                                    "",
                                                    Some("ArrowUp01Icon"),
                                                    BtnVariant::Ghost,
                                                    BtnSize::Xs,
                                                    t,
                                                )
                                                .when(!ast_busy, |b| {
                                                    b.on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.request_live_workflow_ast_edit(
                                                                AstEditRequest::move_step(
                                                                    sid_up.clone(),
                                                                    -1,
                                                                ),
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                }),
                                            )
                                        })
                                        .when(idx + 1 < step_count, |el| {
                                            el.child(
                                                button_base(
                                                    ("wf-ast-down", idx),
                                                    "",
                                                    Some("ArrowDown01Icon"),
                                                    BtnVariant::Ghost,
                                                    BtnSize::Xs,
                                                    t,
                                                )
                                                .when(!ast_busy, |b| {
                                                    b.on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.request_live_workflow_ast_edit(
                                                                AstEditRequest::move_step(
                                                                    sid_down.clone(),
                                                                    1,
                                                                ),
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                }),
                                            )
                                        })
                                        .when(step_count > 1, |el| {
                                            el.child(
                                                button_base(
                                                    ("wf-ast-rm", idx),
                                                    "",
                                                    Some("Delete02Icon"),
                                                    BtnVariant::Ghost,
                                                    BtnSize::Xs,
                                                    t,
                                                )
                                                .when(!ast_busy, |b| {
                                                    b.on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.request_live_workflow_ast_edit(
                                                                AstEditRequest::remove_step(
                                                                    sid_rm.clone(),
                                                                ),
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                }),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_family("JetBrains Mono")
                                .text_color(t.c("text-tertiary"))
                                .child(if step.host.is_empty() {
                                    format!("id: {} · {}", step.id, step.output)
                                } else {
                                    format!("id: {} · {} · @{}", step.id, step.output, step.host)
                                }),
                        )
                        .child(edge_chips),
                );
            }

            if is_parallel {
                dag_col = dag_col.child(
                    col()
                        .w_full()
                        .p(px(8.0))
                        .gap(px(6.0))
                        .rounded(px(9.0))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("text-tertiary"))
                                .child(if t.zh {
                                    format!("并行阶段（{} 分支）", stage.step_indices.len())
                                } else {
                                    format!(
                                        "Parallel stage ({} branches)",
                                        stage.step_indices.len()
                                    )
                                }),
                        )
                        .child(stage_row),
                );
            } else {
                dag_col = dag_col.child(stage_row);
            }
        }
        panel = panel.child(dag_col);

        // Dual-tab fine-grained inspector (Step properties | Workflow settings).
        let tab = self.live_workflows.editor_inspector_tab;
        let selected_step = selected_id
            .and_then(|sid| ast_steps.iter().find(|s| s.id == sid))
            .or_else(|| ast_steps.first());

        let mut inspector = col()
            .w_full()
            .p(px(10.0))
            .gap(px(8.0))
            .rounded(px(9.0))
            .bg(t.c("shell-card"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .gap(px(4.0))
                    .child(
                        button_base(
                            "wf-insp-tab-step",
                            t.tr("Step properties", "步骤属性"),
                            None,
                            if tab == EditorInspectorTab::Step {
                                BtnVariant::Primary
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_workflows.editor_inspector_tab = EditorInspectorTab::Step;
                            this.sync_live_workflow_inspector_inputs(window, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "wf-insp-tab-meta",
                            t.tr("Workflow settings", "流程设置"),
                            None,
                            if tab == EditorInspectorTab::Workflow {
                                BtnVariant::Primary
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_workflows.editor_inspector_tab = EditorInspectorTab::Workflow;
                            this.sync_live_workflow_inspector_inputs(window, cx);
                            cx.notify();
                        })),
                    ),
            );

        match tab {
            EditorInspectorTab::Step => {
                if let Some(step) = selected_step {
                    inspector = inspector
                        .child(self.render_editor_step_inspector(step, ast_steps, ast_busy, cx));
                }
            }
            EditorInspectorTab::Workflow => {
                if let Some(meta) = val.ast_meta.as_ref() {
                    inspector = inspector
                        .child(self.render_editor_meta_inspector(meta, val.format, ast_busy, cx));
                }
            }
        }

        panel.child(inspector)
    }

    fn render_editor_step_inspector(
        &self,
        step: &WireAstStep,
        all_steps: &[WireAstStep],
        ast_busy: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(inputs) = &self.live_workflows.inputs else {
            return col();
        };
        let step_id = step.id.clone();
        let step_idx = all_steps.iter().position(|s| s.id == step.id).unwrap_or(0);

        let mut form = col()
            .w_full()
            .gap(px(8.0))
            // Name & ID row
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(130.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Step name", "步骤名称")),
                            )
                            .child(kettu_input(&inputs.step_name, None, true, 28.0, t)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(120.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Step ID", "步骤 ID")),
                            )
                            .child(kettu_input(&inputs.step_id, None, true, 28.0, t)),
                    ),
            )
            // Mode & Deliverable pills
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(5.0))
                    .children(
                        [
                            ("auto", t.tr("Auto", "自动")),
                            ("collab", t.tr("Collab", "协作")),
                            ("input", t.tr("Human input", "人工输入")),
                            ("review", t.tr("Review", "审阅")),
                        ]
                        .into_iter()
                        .map(|(mode_key, label)| {
                            let active = step.mode == mode_key;
                            let sid = step_id.clone();
                            button_base(
                                SharedString::from(format!("wf-insp-mode-{mode_key}")),
                                label,
                                None,
                                if active {
                                    BtnVariant::Primary
                                } else {
                                    BtnVariant::Secondary
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .when(!ast_busy && !active, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_live_workflow_ast_edit(
                                        AstEditRequest::patch_step(
                                            sid.clone(),
                                            json!({ "mode": mode_key }),
                                        ),
                                        cx,
                                    );
                                }))
                            })
                        }),
                    )
                    .children(
                        [
                            ("note", t.tr("Note", "摘要")),
                            ("document", t.tr("Document", "文档")),
                        ]
                        .into_iter()
                        .map(|(out_key, label)| {
                            let active = step.output == out_key;
                            let sid = step_id.clone();
                            button_base(
                                SharedString::from(format!("wf-insp-out-{out_key}")),
                                label,
                                None,
                                if active {
                                    BtnVariant::Primary
                                } else {
                                    BtnVariant::Ghost
                                },
                                BtnSize::Xs,
                                t,
                            )
                            .when(!ast_busy && !active, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_live_workflow_ast_edit(
                                        AstEditRequest::patch_step(
                                            sid.clone(),
                                            json!({ "output": out_key }),
                                        ),
                                        cx,
                                    );
                                }))
                            })
                        }),
                    ),
            )
            // Require review switch
            .child({
                let sid = step_id.clone();
                let next_rev = !step.you_review;
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Require human review", "完成后需人工审核")),
                    )
                    .child(
                        toggle_switch("wf-insp-you-review", step.you_review, t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if !ast_busy {
                                    this.request_live_workflow_ast_edit(
                                        AstEditRequest::patch_step(
                                            sid.clone(),
                                            json!({ "youReview": next_rev }),
                                        ),
                                        cx,
                                    );
                                }
                            }),
                        ),
                    )
            })
            // Prompt textarea
            .child(
                col()
                    .w_full()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Step prompt", "步骤提示词")),
                    )
                    .child(kettu_textarea(&inputs.step_prompt, 84.0, true, t)),
            )
            // Role, Host, Project, Model hint
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(120.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Role", "角色")),
                            )
                            .child(kettu_input(&inputs.step_role, None, true, 26.0, t)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(120.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Host", "执行主机")),
                            )
                            .child(kettu_input(&inputs.step_host, None, true, 26.0, t)),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(120.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Project override", "项目覆盖")),
                            )
                            .child(kettu_input(&inputs.step_project, None, true, 26.0, t)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(120.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Model hint", "模型提示")),
                            )
                            .child(kettu_input(&inputs.step_hint, None, true, 26.0, t)),
                    ),
            )
            .child({
                let sid = step_id.clone();
                row().justify_end().child(
                    button_base(
                        "wf-insp-apply-step",
                        t.tr("Apply step fields", "应用步骤修改"),
                        Some("Tick02Icon"),
                        BtnVariant::Primary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(!ast_busy, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.apply_live_workflow_step_form(sid.clone(), cx);
                        }))
                    }),
                )
            });

        // Outcomes & DAG connections editor.
        let mut outcomes_col = col()
            .w_full()
            .pt(px(6.0))
            .gap(px(6.0))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Outcomes & connections", "出口与连线")),
                    )
                    .child({
                        let sid = step_id.clone();
                        let next_outcomes = step.outcomes.clone();
                        let fallback_target = all_steps
                            .get(step_idx + 1)
                            .or_else(|| all_steps.first())
                            .map(|s| s.id.clone());
                        button_base(
                            "wf-insp-add-outcome",
                            t.tr("+ Branch", "+ 添加分支"),
                            Some("Add01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!ast_busy, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                let mut list = next_outcomes.clone();
                                let bname = format!("Branch {}", list.len() + 1);
                                let new_out = match &fallback_target {
                                    Some(tid) if tid != &sid => super::WireAstOutcome {
                                        name: bname,
                                        to: vec![tid.clone()],
                                        end: None,
                                        limit: None,
                                    },
                                    _ => super::WireAstOutcome {
                                        name: bname,
                                        to: Vec::new(),
                                        end: Some("done".into()),
                                        limit: None,
                                    },
                                };
                                list.push(new_out);
                                let serialized: Vec<_> = list
                                    .iter()
                                    .map(|o| {
                                        json!({
                                            "name": o.name,
                                            "to": o.to,
                                            "end": o.end,
                                            "limit": o.limit,
                                        })
                                    })
                                    .collect();
                                this.request_live_workflow_ast_edit(
                                    AstEditRequest::patch_step(
                                        sid.clone(),
                                        json!({ "outcomes": serialized }),
                                    ),
                                    cx,
                                );
                            }))
                        })
                    }),
            );

        for (oi, out) in step.outcomes.iter().enumerate() {
            let sid_rm = step_id.clone();
            let all_outcomes = step.outcomes.clone();
            let mut target_row = row().w_full().flex_wrap().gap(px(4.0));
            for (ti, cand) in all_steps.iter().enumerate() {
                if cand.id == step.id {
                    continue;
                }
                let active = out.end.is_none() && out.to.contains(&cand.id);
                let is_back = ti < step_idx;
                let sid_t = step_id.clone();
                let cand_id = cand.id.clone();
                let outcomes_snap = all_outcomes.clone();
                let chip_label = if is_back {
                    format!("↩ {}", cand.name)
                } else {
                    cand.name.clone()
                };
                target_row = target_row.child(
                    button_base(
                        SharedString::from(format!("wf-out-{oi}-to-{ti}")),
                        chip_label,
                        None,
                        if active {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Secondary
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .when(!ast_busy, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let mut list = outcomes_snap.clone();
                            let Some(cur) = list.get_mut(oi) else {
                                return;
                            };
                            if active {
                                if cur.to.len() <= 1 {
                                    return;
                                }
                                cur.to.retain(|id| id != &cand_id);
                            } else if is_back {
                                cur.end = None;
                                cur.to = vec![cand_id.clone()];
                            } else {
                                cur.end = None;
                                cur.to.retain(|id| {
                                    this.live_workflows
                                        .validation
                                        .ast_steps
                                        .iter()
                                        .position(|s| &s.id == id)
                                        .is_some_and(|p| p > step_idx)
                                });
                                if !cur.to.contains(&cand_id) {
                                    cur.to.push(cand_id.clone());
                                }
                                cur.limit = None;
                            }
                            let serialized: Vec<_> = list
                                .iter()
                                .map(|o| {
                                    json!({
                                        "name": o.name,
                                        "to": o.to,
                                        "end": o.end,
                                        "limit": o.limit,
                                    })
                                })
                                .collect();
                            this.request_live_workflow_ast_edit(
                                AstEditRequest::patch_step(
                                    sid_t.clone(),
                                    json!({ "outcomes": serialized }),
                                ),
                                cx,
                            );
                        }))
                    }),
                );
            }
            for (end_key, end_label) in [
                ("done", t.tr("✓ Done", "✓ 完成")),
                ("dropped", t.tr("× Dropped", "× 终止")),
            ] {
                let active = out.end.as_deref() == Some(end_key);
                let sid_e = step_id.clone();
                let outcomes_snap = all_outcomes.clone();
                target_row = target_row.child(
                    button_base(
                        SharedString::from(format!("wf-out-{oi}-end-{end_key}")),
                        end_label,
                        None,
                        if active {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Ghost
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .when(!ast_busy && !active, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let mut list = outcomes_snap.clone();
                            let Some(cur) = list.get_mut(oi) else {
                                return;
                            };
                            cur.to.clear();
                            cur.end = Some(end_key.to_owned());
                            cur.limit = None;
                            let serialized: Vec<_> = list
                                .iter()
                                .map(|o| {
                                    json!({
                                        "name": o.name,
                                        "to": o.to,
                                        "end": o.end,
                                        "limit": o.limit,
                                    })
                                })
                                .collect();
                            this.request_live_workflow_ast_edit(
                                AstEditRequest::patch_step(
                                    sid_e.clone(),
                                    json!({ "outcomes": serialized }),
                                ),
                                cx,
                            );
                        }))
                    }),
                );
            }

            outcomes_col = outcomes_col.child(
                col()
                    .w_full()
                    .p(px(7.0))
                    .gap(px(5.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-ink"))
                                    .child(out.name.clone()),
                            )
                            .when(step.outcomes.len() > 1, |el| {
                                let outcomes_snap = all_outcomes.clone();
                                el.child(
                                    button_base(
                                        ("wf-out-rm", oi),
                                        "",
                                        Some("Delete02Icon"),
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(!ast_busy, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            let mut list = outcomes_snap.clone();
                                            if oi < list.len() && list.len() > 1 {
                                                list.remove(oi);
                                                let serialized: Vec<_> = list
                                                    .iter()
                                                    .map(|o| {
                                                        json!({
                                                            "name": o.name,
                                                            "to": o.to,
                                                            "end": o.end,
                                                            "limit": o.limit,
                                                        })
                                                    })
                                                    .collect();
                                                this.request_live_workflow_ast_edit(
                                                    AstEditRequest::patch_step(
                                                        sid_rm.clone(),
                                                        json!({ "outcomes": serialized }),
                                                    ),
                                                    cx,
                                                );
                                            }
                                        }))
                                    }),
                                )
                            }),
                    )
                    .child(target_row),
            );
        }

        // Quick DAG connect-to bar (uses lossless `connectSteps`).
        let mut quick_connect = row().w_full().flex_wrap().gap(px(4.0));
        for (ci, cand) in all_steps.iter().enumerate() {
            if cand.id == step.id {
                continue;
            }
            let sid_c = step_id.clone();
            let tid_c = cand.id.clone();
            quick_connect = quick_connect.child(
                button_base(
                    ("wf-dag-connect", ci),
                    format!("→ {}", cand.name),
                    None,
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .when(!ast_busy, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.request_live_workflow_ast_edit(
                            AstEditRequest::connect_steps(sid_c.clone(), tid_c.clone()),
                            cx,
                        );
                    }))
                }),
            );
        }
        outcomes_col = outcomes_col.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(5.0))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Quick connect:", "快速连线：")),
                )
                .child(quick_connect),
        );

        // Tools (MCP & Skills) tag editor.
        let tools_col = col()
            .w_full()
            .pt(px(6.0))
            .gap(px(5.0))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(ui_medium(t))
                    .text_color(t.c("shell-strong"))
                    .child(t.tr("Tools (MCP & Skills)", "工具权限（MCP / 技能）")),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(4.0))
                    .children(step.tools.mcp.iter().enumerate().map(|(mi, name)| {
                        let sid = step_id.clone();
                        let next_mcp = step.tools.mcp.clone();
                        let skills = step.tools.skills.clone();
                        button_base(
                            ("wf-tool-mcp-rm", mi),
                            format!("MCP: {name} ×"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!ast_busy, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                let mut updated_mcp = next_mcp.clone();
                                if mi < updated_mcp.len() {
                                    updated_mcp.remove(mi);
                                }
                                this.request_live_workflow_ast_edit(
                                    AstEditRequest::patch_step(
                                        sid.clone(),
                                        json!({ "tools": { "mcp": updated_mcp, "skills": skills } }),
                                    ),
                                    cx,
                                );
                            }))
                        })
                    }))
                    .children(step.tools.skills.iter().enumerate().map(|(si, name)| {
                        let sid = step_id.clone();
                        let mcp = step.tools.mcp.clone();
                        let next_skills = step.tools.skills.clone();
                        button_base(
                            ("wf-tool-skill-rm", si),
                            format!("Skill: {name} ×"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!ast_busy, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                let mut updated_skills = next_skills.clone();
                                if si < updated_skills.len() {
                                    updated_skills.remove(si);
                                }
                                this.request_live_workflow_ast_edit(
                                    AstEditRequest::patch_step(
                                        sid.clone(),
                                        json!({ "tools": { "mcp": mcp, "skills": updated_skills } }),
                                    ),
                                    cx,
                                );
                            }))
                        })
                    })),
            )
            .child({
                let sid_mcp = step_id.clone();
                let sid_sk = step_id.clone();
                row()
                    .w_full()
                    .gap(px(5.0))
                    .child(div().flex_1().min_w(px(120.0)).child(kettu_input(
                        &inputs.step_tool_tag,
                        None,
                        true,
                        26.0,
                        t,
                    )))
                    .child(
                        button_base(
                            "wf-tool-add-mcp",
                            "+ MCP",
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!ast_busy, |b| {
                            b.on_click(cx.listener(move |this, _, window, cx| {
                                this.add_live_workflow_step_tool(
                                    sid_mcp.clone(),
                                    "mcp",
                                    window,
                                    cx,
                                );
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "wf-tool-add-skill",
                            t.tr("+ Skill", "+ 技能"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!ast_busy, |b| {
                            b.on_click(cx.listener(move |this, _, window, cx| {
                                this.add_live_workflow_step_tool(
                                    sid_sk.clone(),
                                    "skills",
                                    window,
                                    cx,
                                );
                            }))
                        }),
                    )
            });

        form = form.child(outcomes_col).child(tools_col);
        form
    }

    fn render_editor_meta_inspector(
        &self,
        meta: &WireAstMeta,
        format: Option<u8>,
        ast_busy: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(inputs) = &self.live_workflows.inputs else {
            return col();
        };
        let mut status_badges = row().w_full().flex_wrap().gap(px(5.0));
        if let Some(fmt) = format {
            status_badges =
                status_badges.child(status_pill(t, format!("format v{fmt}"), PillTone::Info));
        }
        if meta.locales_count > 0 {
            status_badges = status_badges.child(status_pill(
                t,
                if t.zh {
                    format!("保留 {} 组多语言", meta.locales_count)
                } else {
                    format!("{} locale(s) preserved", meta.locales_count)
                },
                PillTone::Ok,
            ));
        }
        if meta.has_comments {
            status_badges = status_badges.child(status_pill(
                t,
                t.tr("YAML comments preserved", "保留 YAML 注释"),
                PillTone::Neutral,
            ));
        }

        col()
            .w_full()
            .gap(px(8.0))
            .child(status_badges)
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(140.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Workflow name", "工作流名称")),
                            )
                            .child(kettu_input(&inputs.meta_name, None, true, 28.0, t)),
                    )
                    .child(
                        col()
                            .w(px(120.0))
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Short name", "简称")),
                            )
                            .child(kettu_input(&inputs.meta_short_name, None, true, 28.0, t)),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Description", "描述")),
                    )
                    .child(kettu_input(&inputs.meta_description, None, true, 28.0, t)),
            )
            .child(
                col()
                    .w_full()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("When to use (when)", "适用场景（when）")),
                    )
                    .child(kettu_input(&inputs.meta_when, None, true, 28.0, t)),
            )
            .child(
                row().justify_end().child(
                    button_base(
                        "wf-insp-apply-meta",
                        t.tr("Apply metadata", "应用流程元信息"),
                        Some("Tick02Icon"),
                        BtnVariant::Primary,
                        BtnSize::Xs,
                        t,
                    )
                    .when(!ast_busy, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.apply_live_workflow_meta_form(cx);
                        }))
                    }),
                ),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Send-back limit:", "退回上限：")),
                    )
                    .children([1u32, 2, 3, 5].into_iter().map(|n| {
                        let active = meta.send_back_limit == n;
                        button_base(
                            SharedString::from(format!("wf-meta-sb-{n}")),
                            n.to_string(),
                            None,
                            if active {
                                BtnVariant::Primary
                            } else {
                                BtnVariant::Secondary
                            },
                            BtnSize::Xs,
                            t,
                        )
                        .when(!ast_busy && !active, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_live_workflow_ast_edit(
                                    AstEditRequest::patch_meta(json!({ "sendBackLimit": n })),
                                    cx,
                                );
                            }))
                        })
                    })),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Max rounds:", "最大轮次：")),
                    )
                    .children(
                        [None, Some(10u32), Some(20), Some(40)]
                            .into_iter()
                            .map(|val| {
                                let active = meta.max_rounds == val;
                                let label = val
                                    .map(|n| n.to_string())
                                    .unwrap_or_else(|| t.tr("Default", "默认").to_owned());
                                button_base(
                                    SharedString::from(format!("wf-meta-mr-{}", val.unwrap_or(0))),
                                    label,
                                    None,
                                    if active {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(!ast_busy && !active, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_live_workflow_ast_edit(
                                            AstEditRequest::patch_meta(json!({ "maxRounds": val })),
                                            cx,
                                        );
                                    }))
                                })
                            }),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Max duration:", "最大时长：")),
                    )
                    .children(
                        [None, Some(30u32), Some(60), Some(120)]
                            .into_iter()
                            .map(|val| {
                                let active = meta.max_duration_minutes == val;
                                let label = val
                                    .map(|m| format!("{m}m"))
                                    .unwrap_or_else(|| t.tr("Default", "默认").to_owned());
                                button_base(
                                    SharedString::from(format!("wf-meta-md-{}", val.unwrap_or(0))),
                                    label,
                                    None,
                                    if active {
                                        BtnVariant::Primary
                                    } else {
                                        BtnVariant::Secondary
                                    },
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(!ast_busy && !active, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_live_workflow_ast_edit(
                                            AstEditRequest::patch_meta(
                                                json!({ "maxDurationMinutes": val }),
                                            ),
                                            cx,
                                        );
                                    }))
                                })
                            }),
                    ),
            )
    }

    fn render_start_task_panel(
        &self,
        workflow_id: &str,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let Some(wf) = self.live_workflows.workflow_by_id(workflow_id).cloned() else {
            return card_surface(t).w_full().p(px(20.0)).child(
                div()
                    .text_size(px(13.0))
                    .text_color(t.c("tone-red"))
                    .child(workflows_error_label("not_found", t)),
            );
        };

        let busy = self.live_workflows.is_mutating();
        let options_loading = self.live_workflows.is_options_loading();
        let options_loaded = self.live_workflows.options_loaded;
        let options_error = self.live_workflows.options_error.clone();
        let project_guard = self.live_workflows.start_draft.project_guard.clone();
        let active_projects: Vec<_> = self
            .live_workflows
            .projects
            .iter()
            .filter(|p| !p.missing)
            .cloned()
            .collect();
        let project_valid = self.live_workflows.selected_project_valid();
        let start_ready = self.live_workflows.start_ready_to_confirm();
        let draft = &self.live_workflows.start_draft;

        let mut card = card_surface(t)
            .w_full()
            .max_w(px(780.0))
            .mx_auto()
            .p(px(20.0))
            .gap(px(14.0));

        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(icon("PlayIcon", 16.0, t.c("shell-strong")))
                        .child(
                            div()
                                .text_size(px(15.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(if t.zh {
                                    format!("启动工作流：{}", wf.name)
                                } else {
                                    format!("Start workflow: {}", wf.name)
                                }),
                        ),
                )
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            button_base(
                                "wf-start-refresh-opts",
                                if options_loading {
                                    t.tr("Loading…", "探测中…")
                                } else {
                                    t.tr("Refresh options", "刷新选项")
                                },
                                Some("RefreshIcon"),
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .when(!options_loading, |el| {
                                el.on_click(cx.listener(|this, _, _, cx| {
                                    this.request_live_workflows_options(cx);
                                }))
                            })
                            .when(options_loading, |el| el.opacity(0.55).cursor_default()),
                        )
                        .child(status_pill(
                            t,
                            approval_label(&wf.approval, t),
                            PillTone::Ok,
                        )),
                ),
        );

        // Surface invalid/missing project or cross-project switch conflict before launch.
        if let Some(guard) = &project_guard {
            match guard {
                StartProjectGuard::Unavailable { path } => {
                    let label = self.live_workflows.project_label(path);
                    card = card.child(
                        col()
                            .w_full()
                            .p(px(12.0))
                            .gap(px(6.0))
                            .rounded(px(9.0))
                            .bg(t.c("tone-red-fill"))
                            .border_1()
                            .border_color(t.c("tone-red-edge"))
                            .child(
                                row()
                                    .gap(px(7.0))
                                    .child(icon("AlertCircleIcon", 14.0, t.c("tone-red")))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(ui_medium(t))
                                            .text_color(t.c("shell-strong"))
                                            .child(t.tr(
                                                "Selected project is unavailable",
                                                "所选项目已失效或找不到",
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(if t.zh {
                                        format!(
                                            "项目“{label}”已缺失或不在本机可用项目列表中，已阻止启动。请在下方明确重选目标项目。"
                                        )
                                    } else {
                                        format!(
                                            "Project \"{label}\" is missing or no longer registered on this host. Starting is blocked until you choose an active project below."
                                        )
                                    }),
                            ),
                    );
                }
                StartProjectGuard::SwitchConflict {
                    existing_path,
                    incoming_path,
                    incoming_draft_text,
                } => {
                    let incoming_label = self.live_workflows.project_label(incoming_path);
                    let incoming_active =
                        options_loaded && self.live_workflows.is_project_active(incoming_path);
                    let detail_msg = if existing_path.is_empty() {
                        if t.zh {
                            format!(
                                "本次从项目“{incoming_label}”进入，但当前已有未指定项目的任务草稿。已保留原草稿并阻止启动，请在下方明确点选目标项目。"
                            )
                        } else {
                            format!(
                                "Entered from project \"{incoming_label}\" while an unsaved task draft has no project selected. Your draft was kept; choose the target project below to continue."
                            )
                        }
                    } else {
                        let existing_label = self.live_workflows.project_label(existing_path);
                        if t.zh {
                            format!(
                                "本次从项目“{incoming_label}”进入，但当前已有针对项目“{existing_label}”的未发送任务草稿。已保留原草稿并阻止启动，请在下方明确点选目标项目。"
                            )
                        } else {
                            format!(
                                "Entered from project \"{incoming_label}\" while an unsaved task draft exists for \"{existing_label}\". Your draft was kept; choose the target project below to continue."
                            )
                        }
                    };
                    let mut conflict_box = col()
                        .w_full()
                        .p(px(12.0))
                        .gap(px(8.0))
                        .rounded(px(9.0))
                        .bg(t.c("tone-amber-fill"))
                        .border_1()
                        .border_color(t.c("tone-amber-edge"))
                        .child(
                            row()
                                .gap(px(7.0))
                                .child(icon("Alert02Icon", 14.0, t.c("tone-amber")))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(ui_medium(t))
                                        .text_color(t.c("shell-strong"))
                                        .child(t.tr(
                                            "Project switch conflict — confirm target project",
                                            "项目切换冲突 — 请明确重选目标项目",
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(detail_msg),
                        );
                    if incoming_active && incoming_draft_text.is_some() {
                        conflict_box =
                            conflict_box.child(
                                row().child(
                                    button_base(
                                        "wf-start-conflict-use-incoming",
                                        if t.zh {
                                            format!("改用“{incoming_label}”并带入新会话草稿")
                                        } else {
                                            format!("Use \"{incoming_label}\" & session draft")
                                        },
                                        Some("Folder01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.resolve_live_workflow_project_conflict_with_incoming(
                                            window, cx,
                                        );
                                    })),
                                ),
                            );
                    }
                    card = card.child(conflict_box);
                }
            }
        }

        // Project & agent selection (loaded lazily when entering start flow).
        if options_loading {
            card = card.child(
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(6.0))
                    .rounded(px(9.0))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("Clock01Icon", 14.0, t.c("shell-muted")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr(
                                        "Probing local projects and agents…",
                                        "正在探测本机项目与智能体…",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "You can fill in the task title and goal below while options finish loading.",
                                "探测完成前无法启动，可先填写下方任务标题与需求说明。",
                            )),
                    ),
            );
        } else if let Some(err) = options_error {
            card = card.child(
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(9.0))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("AlertCircleIcon", 14.0, t.c("tone-red")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr(
                                        "Failed to load projects and agents",
                                        "加载项目与智能体选项失败",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(workflows_error_label(&err, t)),
                    )
                    .child(
                        row().child(
                            button_base(
                                "wf-start-opts-retry",
                                t.tr("Retry", "重试"),
                                Some("RefreshIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_live_workflows_options(cx);
                            })),
                        ),
                    ),
            );
        } else if !options_loaded {
            card = card.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(9.0))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Projects and agents have not been loaded yet.",
                                "尚未加载项目与智能体选项。",
                            )),
                    )
                    .child(
                        button_base(
                            "wf-start-opts-load",
                            t.tr("Load options", "加载选项"),
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_workflows_options(cx);
                        })),
                    ),
            );
        } else {
            let mut proj_section = col().w_full().gap(px(6.0)).child(
                row()
                    .gap(px(6.0))
                    .child(icon("Folder01Icon", 14.0, t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Project", "目标项目")),
                    ),
            );
            if active_projects.is_empty() {
                proj_section = proj_section.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("tone-amber"))
                        .child(t.tr(
                            "No active local projects available. Add a project first.",
                            "暂无可用的本地项目，请先添加项目文件夹。",
                        )),
                );
            } else {
                let duplicate_names: Vec<String> = active_projects
                    .iter()
                    .filter(|p| active_projects.iter().filter(|o| o.name == p.name).count() > 1)
                    .map(|p| p.name.clone())
                    .collect();
                proj_section =
                    proj_section.child(row().w_full().flex_wrap().gap(px(6.0)).children(
                        active_projects.into_iter().enumerate().map(|(idx, proj)| {
                            let active = project_valid && draft.project_path == proj.path;
                            let path_val = proj.path.clone();
                            let show_disambig = duplicate_names.iter().any(|n| n == &proj.name);
                            let short_hint = if show_disambig {
                                Some(truncate_chars(&proj.path, 32))
                            } else {
                                None
                            };
                            row()
                                .id(("wf-start-proj", idx))
                                .h(px(30.0))
                                .px(px(10.0))
                                .gap(px(6.0))
                                .rounded(px(8.0))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                                .border_1()
                                .border_color(if active {
                                    t.c("control-on")
                                } else {
                                    t.c("border-default")
                                })
                                .bg(if active {
                                    t.c("control-on-tint")
                                } else {
                                    t.c("shell-card")
                                })
                                .text_size(px(12.5))
                                .text_color(if active {
                                    t.c("control-on")
                                } else {
                                    t.c("shell-ink")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_live_workflow_start_project(path_val.clone(), cx);
                                }))
                                .when(active, |el| {
                                    el.child(icon("Tick02Icon", 13.0, t.c("control-on")))
                                })
                                .child(proj.name)
                                .when_some(short_hint, |el, hint| {
                                    el.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("· {hint}")),
                                    )
                                })
                        }),
                    ));
                if project_guard.is_none() && draft.project_path.is_empty() {
                    proj_section = proj_section.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("tone-amber"))
                            .child(t.tr(
                                "Choose a target project above before starting.",
                                "请先在上方选择一个目标项目后再启动。",
                            )),
                    );
                }
            }
            card = card.child(proj_section);

            let mut agent_section = col().w_full().gap(px(6.0)).child(
                row()
                    .gap(px(6.0))
                    .child(icon("BotIcon", 14.0, t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("First-step agent", "首个步骤智能体")),
                    ),
            );
            if self.live_workflows.agents.is_empty() {
                agent_section = agent_section.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("tone-amber"))
                        .child(t.tr(
                            "No workflow-capable agents found on this host.",
                            "本机未发现可用于工作流的智能体。",
                        )),
                );
            } else {
                agent_section = agent_section.child(
                    row().w_full().flex_wrap().gap(px(6.0)).children(
                        self.live_workflows
                            .agents
                            .iter()
                            .enumerate()
                            .map(|(idx, agent)| {
                                let selectable = agent.selectable();
                                let active = selectable && draft.agent_id == agent.id;
                                let agent_id = agent.id.clone();
                                let avail = availability_label(agent.state, t);
                                let mut chip = row()
                                    .id(("wf-start-agent", idx))
                                    .h(px(30.0))
                                    .px(px(10.0))
                                    .gap(px(6.0))
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(if active {
                                        t.c("control-on")
                                    } else {
                                        t.c("border-default")
                                    })
                                    .bg(if active {
                                        t.c("control-on-tint")
                                    } else {
                                        t.c("shell-card")
                                    })
                                    .text_size(px(12.5))
                                    .text_color(if active {
                                        t.c("control-on")
                                    } else if selectable {
                                        t.c("shell-ink")
                                    } else {
                                        t.c("text-tertiary")
                                    })
                                    .child(agent.name.clone())
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("· {avail}")),
                                    );
                                if selectable {
                                    chip = chip
                                        .cursor_pointer()
                                        .focusable()
                                        .tab_stop(true)
                                        .focus_visible(move |s| {
                                            s.border_1().border_color(t.c("focus"))
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.live_workflows.start_draft.agent_id =
                                                agent_id.clone();
                                            this.live_workflows.action_error = None;
                                            cx.notify();
                                        }));
                                } else {
                                    chip = chip.opacity(0.55);
                                }
                                chip
                            }),
                    ),
                );
            }
            card = card.child(agent_section);
        }

        // Title & Requirement inputs.
        if let Some(inputs) = &self.live_workflows.inputs {
            card = card
                .child(
                    col()
                        .w_full()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Task title (optional)", "任务标题（可选）")),
                        )
                        .child(kettu_input(&inputs.start_title, None, true, 34.0, t)),
                )
                .child(
                    col()
                        .w_full()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Requirement / Goal", "任务需求说明")),
                        )
                        .child(kettu_textarea(
                            &inputs.start_text,
                            if narrow { 130.0 } else { 160.0 },
                            false,
                            t,
                        )),
                );
        }

        // Permission mode & step model policy selectors.
        let perm_choices: [(Option<&'static str>, &'static str, &'static str); 5] = [
            (None, "Default", "默认"),
            (Some("ask"), "Ask", "询问确认"),
            (Some("accept-edits"), "Accept edits", "自动同意编辑"),
            (Some("auto"), "Auto", "自动执行"),
            (Some("full-access"), "Full access", "完全权限"),
        ];
        let cur_perm = draft.permission_mode.as_deref();
        card = card.child(
            col()
                .w_full()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(ui_medium(t))
                        .text_color(t.c("shell-strong"))
                        .child(t.tr("Permission mode", "权限模式")),
                )
                .child(
                    row().w_full().flex_wrap().gap(px(6.0)).children(
                        perm_choices
                            .into_iter()
                            .enumerate()
                            .map(|(idx, (val, en, zh))| {
                                let active = cur_perm == val;
                                let next_val = val.map(str::to_owned);
                                row()
                                    .id(("wf-start-perm", idx))
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded(px(8.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if active {
                                        t.c("control-on")
                                    } else {
                                        t.c("border-default")
                                    })
                                    .bg(if active {
                                        t.c("control-on-tint")
                                    } else {
                                        t.c("shell-card")
                                    })
                                    .text_size(px(12.0))
                                    .text_color(if active {
                                        t.c("control-on")
                                    } else {
                                        t.c("shell-ink")
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.live_workflows.start_draft.permission_mode =
                                            next_val.clone();
                                        cx.notify();
                                    }))
                                    .child(t.tr(en, zh))
                            }),
                    ),
                ),
        );

        // Step model policy, circuit breaker caps, worktree isolation, and plan-limit override.
        let cur_auto = draft.step_model_auto;
        let cur_max_rounds = draft.max_rounds;
        let cur_max_mins = draft.max_duration_minutes;
        let cur_wt = draft.worktree_enabled;
        let cur_ignore_limits = draft.ignore_plan_limits;
        card = card.child(
            col()
                .w_full()
                .p(px(12.0))
                .gap(px(10.0))
                .rounded(px(9.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Step model policy", "步骤模型策略")),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    button_base(
                                        "wf-start-model-default",
                                        t.tr("Workflow default", "遵循工作流默认"),
                                        None,
                                        if !cur_auto {
                                            BtnVariant::SolidInk
                                        } else {
                                            BtnVariant::Secondary
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_workflows.start_draft.step_model_auto = false;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        "wf-start-model-auto",
                                        t.tr("Auto", "自动分配模型"),
                                        Some("SparklesIcon"),
                                        if cur_auto {
                                            BtnVariant::SolidInk
                                        } else {
                                            BtnVariant::Secondary
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_workflows.start_draft.step_model_auto = true;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            row()
                                .gap(px(5.0))
                                .child(icon("Shield01Icon", 13.0, t.c("text-tertiary")))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(ui_medium(t))
                                        .text_color(t.c("shell-strong"))
                                        .child(t.tr("Max rounds cap", "全局最大轮次")),
                                ),
                        )
                        .child(
                            row().flex_wrap().gap(px(5.0)).children(
                                [
                                    (None, "Default", "默认"),
                                    (Some(10u32), "10", "10 轮"),
                                    (Some(20u32), "20", "20 轮"),
                                    (Some(40u32), "40", "40 轮"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(ri, (cap, en, zh))| {
                                    let active = cur_max_rounds == cap;
                                    button_base(
                                        ("wf-start-cap-r", ri),
                                        t.tr(en, zh),
                                        None,
                                        if active {
                                            BtnVariant::SolidInk
                                        } else {
                                            BtnVariant::Secondary
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.live_workflows.start_draft.max_rounds = cap;
                                            cx.notify();
                                        },
                                    ))
                                }),
                            ),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(t.tr("Max duration cap", "全局最大时长")),
                        )
                        .child(
                            row().flex_wrap().gap(px(5.0)).children(
                                [
                                    (None, "Default", "默认"),
                                    (Some(30u32), "30m", "30 分钟"),
                                    (Some(60u32), "60m", "60 分钟"),
                                    (Some(120u32), "120m", "120 分钟"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(di, (cap, en, zh))| {
                                    let active = cur_max_mins == cap;
                                    button_base(
                                        ("wf-start-cap-m", di),
                                        t.tr(en, zh),
                                        None,
                                        if active {
                                            BtnVariant::SolidInk
                                        } else {
                                            BtnVariant::Secondary
                                        },
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.live_workflows.start_draft.max_duration_minutes =
                                                cap;
                                            cx.notify();
                                        },
                                    ))
                                }),
                            ),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            row()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(t.tr(
                                            "Isolate in new Git worktree",
                                            "在新建 Git 工作树中隔离运行",
                                        )),
                                )
                                .child(toggle_switch("wf-start-wt", cur_wt, t).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.live_workflows.start_draft.worktree_enabled =
                                            !this.live_workflows.start_draft.worktree_enabled;
                                        cx.notify();
                                    }),
                                )),
                        )
                        .child(
                            row()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(t.tr("Ignore plan limits", "忽略套餐限额保护")),
                                )
                                .child(
                                    toggle_switch("wf-start-ignore-lim", cur_ignore_limits, t)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.live_workflows.start_draft.ignore_plan_limits =
                                                !this.live_workflows.start_draft.ignore_plan_limits;
                                            cx.notify();
                                        })),
                                ),
                        ),
                ),
        );

        // Role check report (missing / unchecked roles from `tasks.checkRoles`).
        if let Some(rc) = draft.role_check.as_ref().filter(|r| r.workflow_id == wf.id) {
            let mut rc_box = col()
                .w_full()
                .p(px(12.0))
                .gap(px(6.0))
                .rounded(px(9.0))
                .bg(if !rc.missing.is_empty() {
                    t.c("tone-red-fill")
                } else {
                    t.c("tone-amber-fill")
                })
                .border_1()
                .border_color(if !rc.missing.is_empty() {
                    t.c("tone-red-edge")
                } else {
                    t.c("tone-amber-edge")
                });
            for m in &rc.missing {
                let step_ids: Vec<String> = m
                    .steps
                    .iter()
                    .map(|s| match s.host.as_deref() {
                        Some(host) if !host.is_empty() => format!("{}@{host}", s.id),
                        _ => s.id.clone(),
                    })
                    .collect();
                let mut detail = if t.zh {
                    format!("缺少角色：{}", m.role)
                } else {
                    format!("Missing role: {}", m.role)
                };
                if !step_ids.is_empty() {
                    detail.push_str(&format!(" ({})", step_ids.join(", ")));
                }
                if let Some(agent) = m.same_name_agent.as_deref() {
                    if t.zh {
                        detail.push_str(&format!(" — 存在同名智能体 {agent}"));
                    } else {
                        detail.push_str(&format!(" — same-name agent {agent} exists"));
                    }
                }
                rc_box = rc_box.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("tone-red"))
                        .child(detail),
                );
            }
            for u in &rc.unchecked {
                let host = u.host.as_deref().unwrap_or("local");
                let count = u.steps.len();
                rc_box = rc_box.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("tone-amber"))
                        .child(if t.zh {
                            format!("未能检查主机 {host} 上的 {count} 个步骤角色（{}），再次点击启动可继续。", u.why)
                        } else {
                            format!("Could not verify {count} step role(s) on {host} ({}); click Start again to continue.", u.why)
                        }),
                );
            }
            card = card.child(rc_box);
        }

        let checking_roles = self.live_workflows.is_checking_roles();
        card = card.child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.0))
                .child(
                    button_base(
                        "wf-start-cancel",
                        t.tr("Cancel", "取消"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_workflows.mode = WorkflowMode::Browse;
                        this.live_workflows.action_error = None;
                        cx.notify();
                    })),
                )
                .child(if start_ready && !busy && !checking_roles {
                    button_base(
                        "wf-start-submit",
                        t.tr("Start task", "启动任务"),
                        Some("PlayIcon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_live_workflow_task(cx);
                    }))
                } else {
                    button_base(
                        "wf-start-submit-disabled",
                        if busy {
                            t.tr("Starting…", "启动中…")
                        } else if checking_roles {
                            t.tr("Checking roles…", "检查角色中…")
                        } else if options_loading {
                            t.tr("Loading options…", "正在加载选项…")
                        } else if project_guard.is_some() {
                            t.tr("Reselect project to start", "重选项目后可启动")
                        } else if options_loaded && !project_valid {
                            t.tr("Choose project to start", "选择项目后可启动")
                        } else {
                            t.tr("Start task", "启动任务")
                        },
                        Some("PlayIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .opacity(0.55)
                    .cursor_default()
                }),
        );

        card
    }

    /// Renders workflow suggestion cards (`workflows.suggestions` / `workflows.suggestion` push)
    /// for a live session. Called both from the Workflows page for the active session and
    /// ready for the main thread to mount directly in the live session stage (`shell.rs`).
    pub(crate) fn render_live_session_workflow_suggestions(
        &mut self,
        session_ix: usize,
        width: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        if self.live.is_none() || !self.services_ready() {
            return None;
        }
        let session_id = self.live_session_id_for(session_ix)?;
        // The native catalog counts waiting workflow cards as permission requests.
        // Defer background refreshes until the agent host owns the session.
        if !self.native_host() || self.sessions[session_ix].live.permissions > 0 {
            self.ensure_workflow_suggestions_loaded(&session_id, cx);
        }
        let cards: Vec<WireWorkflowSuggestion> = self
            .live_workflows
            .session_suggestions(&session_id)
            .to_vec();
        if cards.is_empty() {
            return None;
        }
        let t = self.theme;
        let narrow = width < 560.0;
        let mut stack = col().w_full().gap(px(8.0)).child(
            row().w_full().justify_between().gap(px(8.0)).child(
                row()
                    .gap(px(6.0))
                    .child(icon("SparklesIcon", 14.0, t.c("tone-amber")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(if t.zh {
                                format!("当前会话的工作流建议（{}）", cards.len())
                            } else {
                                format!("Workflow suggestions for this session ({})", cards.len())
                            }),
                    ),
            ),
        );
        for (idx, card) in cards.iter().enumerate() {
            stack = stack.child(self.render_workflow_suggestion_card(card, idx, false, narrow, cx));
        }
        Some(stack)
    }

    fn render_other_session_workflow_suggestions(
        &self,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let active_session_id = self.live_session_id_for(self.active);
        let cards: Vec<WireWorkflowSuggestion> = self
            .live_workflows
            .other_session_suggestions(active_session_id.as_deref())
            .into_iter()
            .cloned()
            .collect();
        if cards.is_empty() {
            return None;
        }
        let t = self.theme;
        let mut stack = col().w_full().gap(px(8.0)).child(
            row()
                .gap(px(6.0))
                .child(icon("SparklesIcon", 14.0, t.c("tone-amber")))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(ui_medium(t))
                        .text_color(t.c("shell-strong"))
                        .child(if t.zh {
                            format!("其他会话的工作流建议（{}）", cards.len())
                        } else {
                            format!("Workflow suggestions from other sessions ({})", cards.len())
                        }),
                ),
        );
        for (idx, card) in cards.iter().enumerate() {
            stack = stack.child(self.render_workflow_suggestion_card(
                card,
                10_000 + idx,
                true,
                narrow,
                cx,
            ));
        }
        Some(stack)
    }

    fn render_workflow_suggestion_card(
        &self,
        card: &WireWorkflowSuggestion,
        idx: usize,
        show_session_tag: bool,
        narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_save = card.purpose == "save";
        let is_waiting = matches!(card.answer_kind.as_str(), "waiting" | "pending" | "failed");
        let is_failed = card.answer_kind == "failed";
        let busy = self.live_workflows.is_mutating();
        let answering = self.live_workflows.is_answering_suggestion(&card.id);
        let file_loading = self.live_workflows.is_suggestion_file_loading(&card.id);
        let file_preview = self.live_workflows.suggestion_file_for(&card.id);
        let selected_perm = self.live_workflows.suggestion_permission_mode(&card.id);
        let agent_label = self.live_workflows.agent_name(&card.agent_id).to_owned();

        let (tone, state_label) = match card.answer_kind.as_str() {
            "starting" => (PillTone::Info, t.tr("Starting…", "启动中…")),
            "started" => (PillTone::Ok, t.tr("Started", "已启动")),
            "saved" => (PillTone::Ok, t.tr("Saved", "已保存")),
            "not_saved" => (PillTone::Neutral, t.tr("Not saved", "未保存")),
            "declined" => (PillTone::Neutral, t.tr("Dismissed", "已忽略")),
            "superseded" => (PillTone::Neutral, t.tr("Superseded", "已被替代")),
            "revoked" => (PillTone::Bad, t.tr("Revoked", "已撤销")),
            "failed" => (PillTone::Bad, t.tr("Start failed", "启动失败")),
            _ => (PillTone::Warn, t.tr("Waiting", "待确认")),
        };

        let mut box_el = card_surface(t)
            .w_full()
            .p(px(if narrow { 10.0 } else { 14.0 }))
            .gap(px(8.0));

        let id_yaml = card.id.clone();
        box_el = box_el.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(icon("FlowIcon", 14.5, t.c("shell-strong")))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(13.0))
                                .font_weight(ui_medium(t))
                                .text_color(t.c("shell-strong"))
                                .child(card.workflow_name.clone()),
                        )
                        .child(status_pill(
                            t,
                            if is_save {
                                t.tr("Save workflow", "保存工作流")
                            } else {
                                t.tr("Start task", "启动任务")
                            },
                            PillTone::Info,
                        ))
                        .child(status_pill(t, state_label, tone))
                        .when(card.approves && is_waiting, |el| {
                            el.child(status_pill(
                                t,
                                t.tr("Approves YAML", "同时批准工作流"),
                                PillTone::Warn,
                            ))
                        }),
                )
                .child(
                    button_base(
                        ("wf-sugg-yaml", idx),
                        if file_loading {
                            t.tr("Loading YAML…", "读取中…")
                        } else if file_preview.is_some() {
                            t.tr("Hide YAML", "收起 YAML")
                        } else {
                            t.tr("View YAML", "查看 YAML")
                        },
                        Some("CodeIcon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.live_workflows.suggestion_file_for(&id_yaml).is_some() {
                            this.close_workflow_suggestion_file_preview(cx);
                        } else {
                            this.request_workflow_suggestion_file(id_yaml.clone(), cx);
                        }
                    })),
                ),
        );

        let mut meta_parts = vec![
            if t.zh {
                format!("来源：{agent_label}")
            } else {
                format!("From: {agent_label}")
            },
            if t.zh {
                format!("{} 个步骤", card.step_count)
            } else {
                format!("{} steps", card.step_count)
            },
        ];
        if show_session_tag {
            let short_sid = truncate_chars(&card.session_id, 18);
            meta_parts.push(if t.zh {
                format!("会话 {short_sid}")
            } else {
                format!("Session {short_sid}")
            });
        }
        box_el = box_el.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(meta_parts.join(" · ")),
                )
                .when(show_session_tag && !card.session_id.is_empty(), |el| {
                    let open_sid = card.session_id.clone();
                    let btn_id = SharedString::from(format!("wf-sug-open-sess-{}", card.id));
                    el.child(
                        button_base(
                            btn_id,
                            t.tr("Open session", "打开会话"),
                            Some("ArrowUpRight01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_linked_session(&open_sid, window, cx);
                            },
                        )),
                    )
                }),
        );

        if !card.workflow_description.is_empty() {
            box_el = box_el.child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(t.c("text-secondary"))
                    .child(card.workflow_description.clone()),
            );
        }

        if !card.task.is_empty() {
            box_el = box_el.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(12.0))
                    .line_height(px(18.0))
                    .text_color(t.c("shell-ink"))
                    .child(truncate_chars(&card.task, 320)),
            );
        }

        if card.answer_kind == "revoked"
            && let Some(reason) = card.revoked_reason.as_deref().filter(|r| !r.is_empty())
        {
            box_el = box_el.child(div().text_size(px(11.5)).text_color(t.c("tone-red")).child(
                if t.zh {
                    format!("撤销原因：{reason}")
                } else {
                    format!("Revoked reason: {reason}")
                },
            ));
        }

        if let Some(yaml) = file_preview {
            box_el = box_el.child(
                div()
                    .id(("wf-sugg-yaml-scroll", idx))
                    .w_full()
                    .max_h(px(220.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-code-block"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .overflow_y_scrollbar()
                    .font_family("JetBrains Mono")
                    .text_size(px(11.5))
                    .line_height(px(17.5))
                    .text_color(t.c("shell-ink"))
                    .child(yaml.to_owned()),
            );
        }

        if is_waiting && !is_save {
            let modes: [(Option<&'static str>, &'static str, &'static str); 4] = [
                (None, "Session default", "跟随会话"),
                (Some("ask"), "Ask", "询问"),
                (Some("auto"), "Auto", "自动"),
                (Some("full"), "Full", "完全"),
            ];
            let mut mode_row = row().w_full().flex_wrap().gap(px(6.0)).child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Permission:", "权限模式：")),
            );
            for (m_idx, (mode_val, en, zh)) in modes.into_iter().enumerate() {
                let active = selected_perm == mode_val;
                let sugg_id = card.id.clone();
                mode_row = mode_row.child(
                    button_base(
                        ("wf-sugg-perm", idx * 8 + m_idx),
                        t.tr(en, zh),
                        None,
                        if active {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Ghost
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_workflow_suggestion_permission_mode(sugg_id.clone(), mode_val, cx);
                    })),
                );
            }
            box_el = box_el.child(mode_row);
        }

        let mut actions = row().w_full().flex_wrap().justify_end().gap(px(6.0));
        if is_waiting {
            let id_primary = card.id.clone();
            let id_decline = card.id.clone();
            let id_revoke = card.id.clone();
            if is_save {
                actions = actions
                    .child(
                        button_base(
                            ("wf-sugg-decline", idx),
                            t.tr("Don't save", "不保存"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_workflow_suggestion(
                                    id_decline.clone(),
                                    "decline",
                                    None,
                                    cx,
                                );
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            ("wf-sugg-save", idx),
                            if answering {
                                t.tr("Saving…", "保存中…")
                            } else if card.approves {
                                t.tr("Save & approve", "保存并批准")
                            } else {
                                t.tr("Save workflow", "保存工作流")
                            },
                            Some("CheckmarkCircle02Icon"),
                            BtnVariant::Primary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_workflow_suggestion(
                                    id_primary.clone(),
                                    "save",
                                    None,
                                    cx,
                                );
                            }))
                        }),
                    );
            } else {
                actions = actions
                    .child(
                        button_base(
                            ("wf-sugg-revoke", idx),
                            t.tr("Revoke", "撤销"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_workflow_suggestion(
                                    id_revoke.clone(),
                                    "revoke",
                                    None,
                                    cx,
                                );
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            ("wf-sugg-decline", idx),
                            t.tr("Dismiss", "暂不启动"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_workflow_suggestion(
                                    id_decline.clone(),
                                    "decline",
                                    None,
                                    cx,
                                );
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            ("wf-sugg-start", idx),
                            if answering {
                                t.tr("Starting…", "启动中…")
                            } else if is_failed {
                                t.tr("Retry start", "重试启动")
                            } else if card.approves {
                                t.tr("Approve & start", "批准并启动")
                            } else {
                                t.tr("Start task", "启动任务")
                            },
                            Some("PlayIcon"),
                            BtnVariant::Primary,
                            BtnSize::Xs,
                            t,
                        )
                        .when(!busy, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_workflow_suggestion(
                                    id_primary.clone(),
                                    "start",
                                    selected_perm,
                                    cx,
                                );
                            }))
                        }),
                    );
            }
        } else if card.answer_kind == "declined" {
            let id_reconsider = card.id.clone();
            actions = actions.child(
                button_base(
                    ("wf-sugg-reconsider", idx),
                    t.tr("Reconsider", "重新考虑"),
                    Some("RefreshIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .when(!busy, |el| {
                    el.on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_workflow_suggestion(
                            id_reconsider.clone(),
                            "reconsider",
                            None,
                            cx,
                        );
                    }))
                }),
            );
        } else if card.answer_kind == "started"
            && let Some(task_id) = card.started_task_id.clone()
        {
            actions = actions.child(
                button_base(
                    ("wf-sugg-open-task", idx),
                    t.tr("Open task", "查看任务"),
                    Some("ArrowRight01Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_live_tasks(Some(task_id.clone()), window, cx);
                })),
            );
        } else if card.answer_kind == "saved"
            && let Some(wf_id) = card.saved_workflow_id.clone()
        {
            actions = actions.child(
                button_base(
                    ("wf-sugg-open-wf", idx),
                    t.tr("View workflow", "查看工作流"),
                    Some("FlowIcon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_live_workflows(window, cx);
                    this.select_live_workflow(wf_id.clone(), cx);
                })),
            );
        }

        box_el.child(actions)
    }
}

fn render_loading_skeleton(narrow: bool, t: Theme) -> Div {
    let skeleton_bar = |w: f32, h: f32| {
        div()
            .w(px(w))
            .h(px(h))
            .rounded(px(6.0))
            .bg(t.c("bg-subtle"))
    };
    let list_col = col().w_full().gap(px(10.0)).children((0..3).map(|_| {
        card_surface(t)
            .w_full()
            .p(px(14.0))
            .gap(px(8.0))
            .child(skeleton_bar(160.0, 14.0))
            .child(skeleton_bar(240.0, 11.0))
    }));
    if narrow {
        return list_col;
    }
    row()
        .w_full()
        .items_start()
        .gap(px(16.0))
        .child(list_col.w(px(330.0)).flex_none())
        .child(
            card_surface(t)
                .flex_1()
                .min_w_0()
                .p(px(18.0))
                .gap(px(12.0))
                .child(skeleton_bar(220.0, 18.0))
                .child(skeleton_bar(360.0, 12.0))
                .child(skeleton_bar(300.0, 12.0))
                .child(skeleton_bar(420.0, 64.0)),
        )
}

fn workflow_status_badge(wf: &WireWorkflowItem, t: Theme) -> (PillTone, SharedString) {
    if !wf.enabled {
        return (PillTone::Neutral, t.tr("Disabled", "已停用").into());
    }
    if !wf.problems.is_empty() {
        return (PillTone::Bad, t.tr("Invalid", "有错误").into());
    }
    match wf.approval.as_str() {
        "approved" | "official" => (PillTone::Ok, approval_label(&wf.approval, t).into()),
        _ => (PillTone::Warn, approval_label(&wf.approval, t).into()),
    }
}

fn format_limits_summary(wf: &WireWorkflowItem, t: Theme) -> String {
    format_limits_values(
        wf.send_back_limit,
        wf.max_rounds,
        wf.max_duration_minutes,
        t,
    )
}

fn format_limits_values(
    send_back_limit: Option<u64>,
    max_rounds: Option<u64>,
    max_duration_minutes: Option<u64>,
    t: Theme,
) -> String {
    let mut parts = Vec::new();
    if let Some(limit) = send_back_limit {
        parts.push(if t.zh {
            format!("退回上限 {limit} 次")
        } else {
            format!("Send-back limit {limit}")
        });
    }
    if let Some(rounds) = max_rounds {
        parts.push(if t.zh {
            format!("最多 {rounds} 轮")
        } else {
            format!("Max {rounds} rounds")
        });
    }
    if let Some(mins) = max_duration_minutes {
        parts.push(if t.zh {
            format!("时长上限 {mins} 分钟")
        } else {
            format!("Max {mins} min")
        });
    }
    parts.join(" · ")
}

fn format_outcomes(step: &WireWorkflowStep, t: Theme) -> String {
    let parts: Vec<String> = step
        .outcomes
        .iter()
        .map(|o| {
            if let Some(end) = &o.end {
                format!("{} → {end}", o.name)
            } else if !o.to.is_empty() {
                format!("{} → {}", o.name, o.to.join(", "))
            } else {
                o.name.clone()
            }
        })
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("{}: {}", t.tr("Next", "流转"), parts.join(" | "))
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}
