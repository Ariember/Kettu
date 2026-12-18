//! GPUI rendering for live workflows library, detail inspection, YAML editor, and task launch.
use gpui::prelude::*;
use gpui::{AnyElement, Div, SharedString, div, px};
use gpui_component::scroll::ScrollableElement as _;

use super::{
    ReviewSnapshot, StartProjectGuard, WireWorkflowItem, WireWorkflowStep, WorkflowFilter,
    WorkflowMode, approval_label, availability_label, review_blocked_label, risk_flag_label,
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
                    "Live workflows never fall back to demo items. Start Kettu in live mode to read your workflow library.",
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

        let header = self.render_workflows_header(pad_x, cx);
        let banners = self.render_workflows_banners(cx);

        let in_editor = matches!(
            self.live_workflows.mode,
            WorkflowMode::Create | WorkflowMode::Edit(_)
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
        let has_stashed = self.live_workflows.mode == WorkflowMode::Browse
            && self.live_workflows.stashed_draft.is_some();

        if refresh_err.is_none() && action_err.is_none() && notice.is_none() && !has_stashed {
            return None;
        }

        let mut stack = col().w_full().gap(px(8.0));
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
                row().pt(px(4.0)).child(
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
        let wf_id_dup = wf.id.clone();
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
                                .when(wf.read_only, |el| {
                                    el.child(status_pill(
                                        t,
                                        wf.plugin_name.clone().unwrap_or_else(|| {
                                            t.tr("Read-only", "只读").to_string()
                                        }),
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
                                        format!("确认移除自建工作流“{}”？", wf.name)
                                    } else {
                                        format!("Remove user workflow \"{}\"?", wf.name)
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

        // Approval review / usability guardrail card.
        let needs_approval = wf.approval == "pending" || wf.approval == "changed";
        if needs_approval {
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
                    row().gap(px(6.0)).child(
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_workflows.yaml_preview_open =
                                !this.live_workflows.yaml_preview_open;
                            if this.live_workflows.yaml_preview_open
                                && this.live_workflows.loaded_yaml_for.as_deref()
                                    != Some(wf_id_reload.as_str())
                            {
                                this.request_live_workflow_read(wf_id_reload.clone(), cx);
                            }
                            cx.notify();
                        })),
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
        let wf_id_review = wf.id.clone();
        let wf_id_confirm = wf.id.clone();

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

        if rev.confirm_open {
            box_col = box_col.child(
                col()
                    .w_full()
                    .p(px(10.0))
                    .gap(px(8.0))
                    .rounded(px(8.0))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(t.c("shell-strong"))
                            .child(if t.zh {
                                format!(
                                    "确认批准 {}（SHA-256: {}…）？批准后不会自动启动任务，但允许后续按此精确版本发起运行。",
                                    wf.id, short_hash
                                )
                            } else {
                                format!(
                                    "Confirm approval for {} (SHA-256: {}…)? Approving does not start any task automatically, and only authorizes this exact revision.",
                                    wf.id, short_hash
                                )
                            }),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                button_base(
                                    "wf-approve-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(r) = &mut this.live_workflows.review {
                                        r.confirm_open = false;
                                    }
                                    cx.notify();
                                })),
                            )
                            .child(
                                button_base(
                                    "wf-approve-confirm",
                                    if busy {
                                        t.tr("Approving…", "批准中…")
                                    } else {
                                        t.tr("Confirm approval", "确认批准")
                                    },
                                    Some("CheckmarkCircle02Icon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.confirm_live_workflow_approve(
                                            wf_id_confirm.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ),
            );
        } else {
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
                            "wf-approve-open-confirm",
                            t.tr("Review & approve…", "审阅并批准…"),
                            Some("UserCheck01Icon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.live_workflows.is_mutating() {
                                this.request_live_workflow_approve_confirm(
                                    wf_id_review.clone(),
                                    cx,
                                );
                            }
                        })),
                    ),
            );
        }

        box_col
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
                                "wf-editor-save",
                                if saving {
                                    t.tr("Saving…", "保存中…")
                                } else if is_create {
                                    t.tr("Create workflow", "保存新建")
                                } else {
                                    t.tr("Save changes", "保存修改")
                                },
                                Some("CheckmarkCircle02Icon"),
                                BtnVariant::Primary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_live_workflow_draft(cx);
                            })),
                        ),
                ),
        );

        card = card.child(
            row()
                .w_full()
                .px(px(11.0))
                .py(px(8.0))
                .gap(px(7.0))
                .rounded(px(8.0))
                .bg(t.c("bg-subtle"))
                .text_size(px(12.0))
                .text_color(t.c("text-secondary"))
                .child(icon("Shield01Icon", 14.0, t.c("shell-muted")))
                .child(t.tr(
                    "Saving validates YAML first and never auto-approves. If validation fails, your draft stays intact.",
                    "保存前会先校验 YAML 且绝不自动审批；若存在校验错误，编辑草稿将完整保留。",
                )),
        );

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
        } else if let Some(inputs) = &self.live_workflows.inputs {
            let editor_h = if narrow { 300.0 } else { 420.0 };
            card = card.child(kettu_textarea(&inputs.yaml, editor_h, true, t));
        }

        card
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
        let selected_project_name = self
            .live_workflows
            .projects
            .iter()
            .find(|p| !p.missing && p.path == draft.project_path)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| t.tr("None selected", "未选择").to_string());
        let selected_agent_name = if draft.agent_id.is_empty() {
            t.tr("None selected", "未选择").to_string()
        } else {
            self.live_workflows.agent_name(&draft.agent_id).to_string()
        };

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
                                            this.live_workflows.start_draft.confirm_open = false;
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

        // Host policy & limits guardrail notice.
        card = card.child(
            row()
                .w_full()
                .px(px(11.0))
                .py(px(8.0))
                .gap(px(7.0))
                .rounded(px(8.0))
                .bg(t.c("bg-subtle"))
                .text_size(px(12.0))
                .text_color(t.c("text-secondary"))
                .child(icon("Shield01Icon", 14.0, t.c("shell-muted")))
                .child(t.tr(
                    "Runs under host default permissions and plan limits. Explicit confirmation is required before starting.",
                    "任务将严格遵守主机默认权限策略与套餐限额预检，不会自动提权或跳过限额。",
                )),
        );

        // Explicit 2-step confirmation box.
        if draft.confirm_open && start_ready {
            let preview_req = truncate_chars(draft.text.trim(), 160);
            card = card.child(
                col()
                    .w_full()
                    .p(px(14.0))
                    .gap(px(8.0))
                    .rounded(px(10.0))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .gap(px(7.0))
                            .child(icon("Alert02Icon", 15.0, t.c("tone-amber")))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(ui_medium(t))
                                    .text_color(t.c("shell-strong"))
                                    .child(t.tr(
                                        "Confirm starting this workflow task",
                                        "请确认启动以下工作流任务",
                                    )),
                            ),
                    )
                    .child(
                        col()
                            .gap(px(3.0))
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(format!("{}: {}", t.tr("Workflow", "工作流"), wf.name))
                            .child(format!(
                                "{}: {}",
                                t.tr("Project", "项目"),
                                selected_project_name
                            ))
                            .child(format!(
                                "{}: {}",
                                t.tr("Agent", "智能体"),
                                selected_agent_name
                            ))
                            .child(format!("{}: {}", t.tr("Requirement", "需求"), preview_req)),
                    )
                    .child(
                        row()
                            .pt(px(4.0))
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                button_base(
                                    "wf-start-confirm-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    BtnVariant::Secondary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_workflows.start_draft.confirm_open = false;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button_base(
                                    "wf-start-confirm-submit",
                                    if busy {
                                        t.tr("Starting…", "启动中…")
                                    } else {
                                        t.tr("Confirm & start task", "确认并启动任务")
                                    },
                                    Some("PlayIcon"),
                                    BtnVariant::Primary,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.confirm_live_workflow_start(cx);
                                    },
                                )),
                            ),
                    ),
            );
        } else {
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
                    .child(if start_ready && !busy {
                        button_base(
                            "wf-start-review",
                            t.tr("Review & confirm start", "核对并确认启动"),
                            Some("PlayIcon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_live_workflow_start_confirm(cx);
                        }))
                    } else {
                        button_base(
                            "wf-start-review-disabled",
                            if options_loading {
                                t.tr("Loading options…", "正在加载选项…")
                            } else if project_guard.is_some() {
                                t.tr("Reselect project to start", "重选项目后可启动")
                            } else if options_loaded && !project_valid {
                                t.tr("Choose project to start", "选择项目后可启动")
                            } else {
                                t.tr("Review & confirm start", "核对并确认启动")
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
        }

        card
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
    let mut parts = Vec::new();
    if let Some(limit) = wf.send_back_limit {
        parts.push(if t.zh {
            format!("退回上限 {limit} 次")
        } else {
            format!("Send-back limit {limit}")
        });
    }
    if let Some(rounds) = wf.max_rounds {
        parts.push(if t.zh {
            format!("最多 {rounds} 轮")
        } else {
            format!("Max {rounds} rounds")
        });
    }
    if let Some(mins) = wf.max_duration_minutes {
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
