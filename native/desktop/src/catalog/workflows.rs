use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Div, FontWeight, Hsla, PathBuilder, Pixels, canvas, div, point, px,
};

use crate::Workbench;
use crate::catalog::data::{
    OutcomeEnd, RunStepStatus, StepMode, StepOutput, WorkflowDoc, WorkflowStep,
};
use crate::catalog::widgets::{
    BtnSize, BtnVariant, PillTone, button_base, card_shadow, card_surface, float_shadow,
    kettu_input, kettu_textarea, status_pill, text_medium, thumb_shadow, ui_medium,
};
use crate::catalog::{
    EditorViewMode, FlowPreviewTab, InspectorTab, MarketSubView, RoutineSubView,
    WorkflowEntryOrigin,
};
use crate::ui::{Theme, col, icon, row};

impl Workbench {
    pub(crate) fn open_workflow_studio(
        &mut self,
        wf_id: &str,
        origin: WorkflowEntryOrigin,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.catalog.wf_origin = origin;
        self.catalog.active_wf_id = wf_id.to_string();
        if let Some(wf) = self.catalog.workflows.iter().find(|w| w.id == wf_id)
            && !wf
                .steps
                .iter()
                .any(|s| s.id == self.catalog.selected_step_id)
            && let Some(first) = wf.steps.first()
        {
            self.catalog.selected_step_id = first.id.clone();
        }
        self.sync_workflow_inputs(window, cx);
        match self.catalog.wf_origin {
            WorkflowEntryOrigin::Routines => {
                self.catalog.routine_view = RoutineSubView::WorkflowPreview(wf_id.to_string());
            }
            _ => {
                self.catalog.market_view = MarketSubView::WorkflowEditor(wf_id.to_string());
            }
        }
        cx.notify();
    }

    pub(crate) fn open_workflow_run_preview(
        &mut self,
        wf_id: &str,
        origin: WorkflowEntryOrigin,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.catalog.wf_origin = origin;
        self.catalog.active_wf_id = wf_id.to_string();
        let has_live = self.demo;
        if let Some(issue) = self
            .catalog
            .workflows
            .iter()
            .find(|wf| wf.id == wf_id)
            .and_then(|wf| wf.yaml_issue)
        {
            self.notice(issue.label(self.theme), cx);
            return;
        }
        if let Some(wf) = self.catalog.workflows.iter().find(|w| w.id == wf_id) {
            let preferred = wf
                .steps
                .iter()
                .find(|s| has_live && s.run_status == RunStepStatus::Running)
                .or_else(|| wf.steps.first())
                .map(|s| s.id.clone());
            if let Some(sid) = preferred {
                self.catalog.selected_step_id = sid;
            }
        }
        self.sync_workflow_inputs(window, cx);
        match self.catalog.wf_origin {
            WorkflowEntryOrigin::Routines => {
                self.catalog.routine_view = RoutineSubView::WorkflowPreview(wf_id.to_string());
            }
            _ => {
                self.catalog.market_view = MarketSubView::WorkflowRunPreview(wf_id.to_string());
            }
        }
        cx.notify();
    }

    fn leave_workflow_view(&mut self, cx: &mut gpui::Context<Self>) {
        match &self.catalog.wf_origin {
            WorkflowEntryOrigin::MarketplaceDirectory => {
                self.catalog.market_view = MarketSubView::Directory;
            }
            WorkflowEntryOrigin::MarketplaceItem(item_id) => {
                self.catalog.market_view = MarketSubView::ItemDetail(item_id.clone());
            }
            WorkflowEntryOrigin::Routines => {
                self.catalog.routine_view = RoutineSubView::List;
            }
        }
        cx.notify();
    }

    pub(crate) fn render_workflow_run_preview(
        &mut self,
        wf_id: &str,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        self.ensure_inputs(window, cx);

        let Some(mut wf) = self
            .catalog
            .workflows
            .iter()
            .find(|w| w.id == wf_id)
            .cloned()
        else {
            return div().w(px(width)).h(px(height)).into_any_element();
        };

        let has_live = self.demo && !wf.dirty;
        if !has_live {
            for st in &mut wf.steps {
                st.run_status = RunStepStatus::NotStarted;
            }
        }

        let tab = self.catalog.flow_preview_tab;
        let zoom_pct = self.catalog.flow_zoom_pct;
        let wf_id_edit = wf.id.clone();

        let header_title = if has_live && wf.id == "wf-feature-dev" {
            t.tr(wf.run_title_en, wf.run_title_zh).to_string()
        } else {
            wf.name(t).to_string()
        };
        let progress_txt = if has_live && wf.id == "wf-feature-dev" {
            wf.run_progress.to_string()
        } else {
            format!("0/{}", wf.steps.len())
        };
        let branch_txt = if has_live && wf.id == "wf-feature-dev" {
            wf.run_branch
        } else {
            "main"
        };

        let switcher = row()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("segment-track"))
            .border_1()
            .border_color(t.c("segment-track-border"))
            .children(
                [
                    (FlowPreviewTab::Flowchart, t.tr("Flowchart", "流程图")),
                    (FlowPreviewTab::Timeline, t.tr("Timeline", "时间线")),
                ]
                .into_iter()
                .map(|(mode, label)| {
                    let active = tab == mode;
                    row()
                        .id(("flow-prev-tab", mode as usize))
                        .h(px(26.))
                        .px(px(12.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(active, |el| {
                            el.bg(t.c("segment-thumb"))
                                .border_1()
                                .border_color(t.c("segment-thumb-border"))
                                .shadow(thumb_shadow(t))
                        })
                        .when(!active, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if active {
                            t.c("segment-text-active")
                        } else {
                            t.c("segment-text")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.catalog.flow_preview_tab = mode;
                            cx.notify();
                        }))
                        .child(label)
                }),
            );

        let top_bar = row()
            .w_full()
            .min_h(px(52.))
            .py(px(6.))
            .px(px(18.))
            .flex_wrap()
            .gap(px(8.))
            .justify_between()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .min_w_0()
                    .gap(px(10.))
                    .child(
                        button_base(
                            "flow-prev-back",
                            t.tr("Back", "返回"),
                            Some("ArrowLeft01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.leave_workflow_view(cx);
                        })),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(text_medium(&header_title))
                            .text_color(t.c("shell-strong"))
                            .child(header_title),
                    )
                    .child(
                        row()
                            .h(px(24.))
                            .px(px(9.))
                            .gap(px(6.))
                            .rounded(px(7.))
                            .bg(t.c("bg-subtle"))
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(icon("FlowIcon", 13., t.c("text-secondary")))
                            .child(wf.name(t).to_string())
                            .child(div().text_color(t.c("text-tertiary")).child(progress_txt)),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "flow-prev-to-editor",
                            t.tr("Edit workflow", "编辑工作流"),
                            Some("PencilEdit02Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let origin = this.catalog.wf_origin.clone();
                                this.open_workflow_studio(&wf_id_edit, origin, window, cx);
                            },
                        )),
                    )
                    .child(switcher),
            );

        let started_caption = row()
            .w_full()
            .px(px(28.))
            .py(px(8.))
            .gap(px(6.))
            .text_size(px(12.5))
            .text_color(t.c("text-tertiary"))
            .child(icon("Message01Icon", 13., t.c("text-tertiary")))
            .child(if has_live && wf.id == "wf-feature-dev" {
                if t.zh {
                    format!("按 {} 开始 · {}", wf.name(t), wf.run_started_at)
                } else {
                    format!("Started with {} · {}", wf.name(t), wf.run_started_at)
                }
            } else {
                t.tr(
                    "Workflow graph preview · no active run in this session",
                    "工作流结构预览 · 当前会话尚未启动运行",
                )
                .to_string()
            });

        let stage_content = match tab {
            FlowPreviewTab::Flowchart => {
                self.render_flowchart_stage(&wf, width - 36., zoom_pct, cx)
            }
            FlowPreviewTab::Timeline => self.render_timeline_stage(&wf, cx),
        };

        let note_input = self
            .catalog
            .inputs
            .flow_note_input
            .as_ref()
            .map(|state| kettu_input(state, None, false, 34., t).flex_1());

        let composer = col()
            .w_full()
            .max_w(px(680.))
            .mx_auto()
            .mt(px(10.))
            .rounded(px(14.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(card_shadow(t))
            .overflow_hidden()
            .child(
                col().p(px(12.)).gap(px(10.)).child(
                    row()
                        .gap(px(8.))
                        .when_some(note_input, |el, inp| el.child(inp))
                        .child(
                            button_base(
                                "flow-note-send",
                                "",
                                Some("ArrowUp02Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice(
                                    this.theme.tr(
                                        "Isolation mode: no active agent session is running behind this preview.",
                                        "隔离模式限制：当前为静态流程图预览，未连接正在运行的智能体会话。",
                                    ),
                                    cx,
                                );
                            })),
                        ),
                ),
            )
            .child(
                row()
                    .w_full()
                    .h(px(30.))
                    .px(px(14.))
                    .justify_between()
                    .bg(t.c("bg-subtle"))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon("GitForkIcon", 13., t.c("text-tertiary")))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.5))
                                    .child(branch_txt),
                            ),
                    )
                    .child(
                        div()
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Adding doesn't advance the flow",
                                "补充说明不会推进流程",
                            )),
                    ),
            );

        col()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .child(top_bar)
            .child(
                div()
                    .id("flow-preview-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(24.))
                    .child(started_caption)
                    .child(div().px(px(18.)).child(stage_content))
                    .child(div().px(px(18.)).child(composer)),
            )
            .into_any_element()
    }

    fn render_flowchart_stage(
        &self,
        wf: &WorkflowDoc,
        stage_w: f32,
        zoom_pct: u32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = (zoom_pct as f32 / 100.).clamp(0.75, 1.25);
        let card_w = 248. * scale;
        let card_h = 84. * scale;
        let gap_y = 32. * scale;
        let top_pad = 24. * scale;
        let count = wf.steps.len();
        let end_y = top_pad + (count as f32) * (card_h + gap_y) + 8.;
        let canvas_h = (end_y + 62.).max(420.);
        let inner_w = stage_w.max(640.);
        let center_x = inner_w * 0.5;
        let card_left = center_x - card_w * 0.5;

        let has_drop = wf.steps.iter().any(|s| {
            s.outcomes
                .iter()
                .any(|o| o.end == Some(OutcomeEnd::Dropped))
        });
        let drop_x = (card_left - 92. * scale).max(56.);
        let done_x = if has_drop {
            center_x + 42. * scale
        } else {
            center_x
        };

        let mut back_loops: Vec<(usize, usize, String)> = Vec::new();
        for (src_idx, step) in wf.steps.iter().enumerate() {
            for o in &step.outcomes {
                if let Some(target_id) = o.to.first()
                    && let Some(dst_idx) = wf.steps.iter().position(|s| &s.id == target_id)
                    && dst_idx < src_idx
                {
                    let lbl = if let Some(lim) = o.limit {
                        if t.zh {
                            format!("{} · 最多 {}", o.label(t), lim)
                        } else {
                            format!("{} · up to {}", o.label(t), lim)
                        }
                    } else {
                        o.label(t).to_string()
                    };
                    back_loops.push((src_idx, dst_idx, lbl));
                }
            }
        }

        let step_statuses: Vec<RunStepStatus> = wf.steps.iter().map(|s| s.run_status).collect();
        let loops_paint = back_loops.clone();
        let blue_edge = t.c("control-on");
        let gray_edge = t.c("border-strong");

        let edges_canvas = canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let ox = bounds.origin.x.as_f32();
                let oy = bounds.origin.y.as_f32();

                for (i, &status) in step_statuses
                    .iter()
                    .take(count.saturating_sub(1))
                    .enumerate()
                {
                    let y1 = oy + top_pad + (i as f32) * (card_h + gap_y) + card_h;
                    let y2 = y1 + gap_y;
                    let active = status == RunStepStatus::Done;
                    let col_stroke: Hsla = if active { blue_edge } else { gray_edge };
                    paint_arrow_vertical(window, ox + center_x, y1, y2, col_stroke);
                }

                if count > 0 {
                    let last_bottom =
                        oy + top_pad + ((count - 1) as f32) * (card_h + gap_y) + card_h;
                    let mut pb = PathBuilder::stroke(px(1.35));
                    pb.move_to(point(px(ox + center_x), px(last_bottom)));
                    pb.line_to(point(px(ox + center_x), px(last_bottom + 14.)));
                    pb.line_to(point(px(ox + done_x), px(last_bottom + 14.)));
                    pb.line_to(point(px(ox + done_x), px(oy + end_y)));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, gray_edge);
                    }
                }

                if has_drop && count > 0 {
                    let y_start = oy + top_pad + card_h * 0.5;
                    let mut pb = PathBuilder::stroke(px(1.25)).dash_array(&[px(4.), px(3.)]);
                    pb.move_to(point(px(ox + card_left), px(y_start)));
                    pb.line_to(point(px(ox + drop_x), px(y_start)));
                    pb.line_to(point(px(ox + drop_x), px(oy + end_y)));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, gray_edge);
                    }
                }

                for (loop_i, (src_idx, dst_idx, _)) in loops_paint.iter().enumerate() {
                    let src_y = oy
                        + top_pad
                        + (*src_idx as f32) * (card_h + gap_y)
                        + card_h * (0.42 + (loop_i as f32) * 0.24);
                    let dst_y = oy
                        + top_pad
                        + (*dst_idx as f32) * (card_h + gap_y)
                        + card_h * (0.42 + (loop_i as f32) * 0.22);
                    let rail_x = ox + card_left + card_w + (68. + (loop_i as f32) * 28.) * scale;
                    let right_edge = ox + card_left + card_w;

                    let mut pb = PathBuilder::stroke(px(1.25)).dash_array(&[px(4.), px(3.)]);
                    pb.move_to(point(px(right_edge), px(src_y)));
                    pb.line_to(point(px(rail_x), px(src_y)));
                    pb.line_to(point(px(rail_x), px(dst_y)));
                    pb.line_to(point(px(right_edge + 2.), px(dst_y)));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, gray_edge);
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(inner_w))
        .h(px(canvas_h));

        let mut stage = div()
            .relative()
            .w_full()
            .h(px(canvas_h))
            .rounded(px(14.))
            .bg(t.c("bg-subtle").opacity(if t.dark { 0.45 } else { 0.65 }))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden()
            .child(edges_canvas);

        for (idx, step) in wf.steps.iter().enumerate() {
            let y = top_pad + (idx as f32) * (card_h + gap_y);
            let is_running = step.run_status == RunStepStatus::Running;
            let is_selected = self.catalog.selected_step_id == step.id;
            let sid = step.id.clone();

            let badge = match step.run_status {
                RunStepStatus::Done => {
                    status_pill(t, format!("✓ {}", step.run_duration), PillTone::Ok)
                }
                RunStepStatus::Running => {
                    status_pill(t, format!("⋯ {}", step.run_duration), PillTone::Neutral)
                }
                RunStepStatus::NotStarted => {
                    status_pill(t, t.tr("Not started", "没开始"), PillTone::Neutral)
                }
            };

            let card =
                col()
                    .id(("flow-run-node", idx))
                    .absolute()
                    .left(px(card_left))
                    .top(px(y))
                    .w(px(card_w))
                    .h(px(card_h))
                    .px(px(13.))
                    .py(px(10.))
                    .justify_between()
                    .rounded(px(12.))
                    .bg(t.c("bg-surface"))
                    .map(|el| {
                        if is_running || is_selected {
                            el.border_2().border_color(t.c("control-on"))
                        } else {
                            el.border_1().border_color(t.c("border-default"))
                        }
                    })
                    .shadow(card_shadow(t))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.catalog.selected_step_id = sid.clone();
                        cx.notify();
                    }))
                    .child(
                        row()
                            .gap(px(7.))
                            .child(icon(step.agent_mark, 14., t.c("shell-ink")))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-ink"))
                                    .child(step.name(t).to_string()),
                            ),
                    )
                    .child(
                        div()
                            .pl(px(21.))
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(step.agent_label(t)),
                    )
                    .child(row().pl(px(21.)).gap(px(8.)).child(badge).when(
                        step.you_see_it,
                        |el| {
                            el.child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("tone-amber"))
                                    .child(t.tr("You see it", "你可见")),
                            )
                        },
                    ));

            stage = stage.child(card);
        }

        if has_drop {
            stage = stage.child(
                div()
                    .absolute()
                    .left(px((drop_x - 36.).max(8.)))
                    .top(px(top_pad + (card_h + gap_y) * 1.9))
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Not worth doing", "不值得做")),
            );
            stage = stage.child(render_end_circle(
                drop_x,
                end_y,
                false,
                t.tr("Not worth doing", "不值得做"),
                t,
            ));
        }

        for (loop_i, (src_idx, dst_idx, lbl)) in back_loops.iter().enumerate() {
            let mid_y = top_pad
                + ((*src_idx + *dst_idx) as f32 * 0.5) * (card_h + gap_y)
                + (loop_i as f32) * 34.;
            let lx =
                (card_left + card_w + (24. + (loop_i as f32) * 20.) * scale).min(inner_w - 150.);
            stage = stage.child(
                div()
                    .absolute()
                    .left(px(lx))
                    .top(px(mid_y))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(999.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(10.5))
                    .text_color(t.c("text-secondary"))
                    .child(lbl.clone()),
            );
        }

        stage = stage.child(render_end_circle(
            done_x,
            end_y,
            true,
            t.tr("Done", "完成"),
            t,
        ));

        stage.child(
            row()
                .absolute()
                .left(px(14.))
                .bottom(px(14.))
                .p(px(3.))
                .gap(px(2.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .shadow(card_shadow(t))
                .child(
                    button_base(
                        "flow-zoom-out",
                        "",
                        Some("MinusSignIcon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.flow_zoom_pct =
                            this.catalog.flow_zoom_pct.saturating_sub(10).max(75);
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "flow-zoom-in",
                        "",
                        Some("Add01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.flow_zoom_pct = (this.catalog.flow_zoom_pct + 10).min(125);
                        cx.notify();
                    })),
                )
                .child(
                    button_base(
                        "flow-zoom-fit",
                        "",
                        Some("ArrowExpand01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.flow_zoom_pct = 100;
                        cx.notify();
                    })),
                ),
        )
    }

    fn render_timeline_stage(&self, wf: &WorkflowDoc, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        col()
            .w_full()
            .max_w(px(680.))
            .mx_auto()
            .py(px(12.))
            .gap(px(10.))
            .children(wf.steps.iter().enumerate().map(|(idx, step)| {
                let is_running = step.run_status == RunStepStatus::Running;
                let sid = step.id.clone();
                card_surface(t)
                    .id(("timeline-step-card", idx))
                    .p(px(14.))
                    .gap(px(6.))
                    .when(is_running, |el| {
                        el.border_2().border_color(t.c("control-on"))
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.catalog.selected_step_id = sid.clone();
                        cx.notify();
                    }))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(icon(step.agent_mark, 15., t.c("shell-ink")))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("shell-ink"))
                                            .child(format!("{:02} · {}", idx + 1, step.name(t))),
                                    )
                                    .when(step.you_see_it, |el| {
                                        el.child(status_pill(
                                            t,
                                            t.tr("You see it", "你可见"),
                                            PillTone::Warn,
                                        ))
                                    }),
                            )
                            .child(match step.run_status {
                                RunStepStatus::Done => {
                                    status_pill(t, format!("✓ {}", step.run_duration), PillTone::Ok)
                                }
                                RunStepStatus::Running => status_pill(
                                    t,
                                    format!(
                                        "{} · {}",
                                        t.tr("Running", "进行中"),
                                        step.run_duration
                                    ),
                                    PillTone::Accent,
                                ),
                                RunStepStatus::NotStarted => {
                                    status_pill(t, t.tr("Not started", "没开始"), PillTone::Neutral)
                                }
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(step.agent_label(t)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(t.c("text-primary"))
                            .child(step.prompt(t).to_string()),
                    )
            }))
    }

    pub(crate) fn render_workflow_editor(
        &mut self,
        wf_id: &str,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        self.ensure_inputs(window, cx);

        let Some(wf) = self
            .catalog
            .workflows
            .iter()
            .find(|w| w.id == wf_id)
            .cloned()
        else {
            return div().w(px(width)).h(px(height)).into_any_element();
        };

        let wide = width >= 820.;
        let show_docked_inspector =
            wf.yaml_issue.is_none() && wide && self.catalog.wf_inspector_open;
        let show_overlay_inspector =
            wf.yaml_issue.is_none() && !wide && self.catalog.wf_inspector_narrow_open;
        let inspector_w = if show_docked_inspector { 344. } else { 0. };
        let left_w = (width - inspector_w).max(320.);

        let top_bar = self.render_editor_top_bar(&wf, wide, cx);
        let mode =
            if wf.yaml_issue.is_some() && self.catalog.wf_editor_mode == EditorViewMode::Visual {
                EditorViewMode::Yaml
            } else {
                self.catalog.wf_editor_mode
            };
        let main_pane = match mode {
            EditorViewMode::Visual => self.render_editor_dag_pane(&wf, left_w, window, cx),
            EditorViewMode::Yaml => self.render_editor_yaml_pane(&wf, cx),
            EditorViewMode::Split => row()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_stretch()
                .child(
                    div()
                        .w(px(left_w * 0.52))
                        .h_full()
                        .border_r_1()
                        .border_color(t.c("border-subtle"))
                        .relative()
                        .child(self.render_editor_dag_pane(&wf, left_w * 0.52, window, cx))
                        .when(wf.yaml_issue.is_some(), |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .occlude()
                                    .bg(t.c("bg-app").opacity(0.35)),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .child(self.render_editor_yaml_pane(&wf, cx)),
                ),
        };
        let ai_bar = self.render_editor_ai_bar(cx);

        let left_sheet = col()
            .w(px(left_w))
            .h(px(height))
            .bg(t.c("bg-app"))
            .child(top_bar)
            .child(div().flex_1().min_h_0().w_full().child(main_pane))
            .child(ai_bar);

        if show_docked_inspector {
            let inspector = self.render_step_inspector(&wf, inspector_w, height, window, cx);
            row()
                .w(px(width))
                .h(px(height))
                .items_stretch()
                .child(left_sheet)
                .child(inspector)
                .into_any_element()
        } else if show_overlay_inspector {
            let drawer_w = (width - 48.).clamp(240., 336.);
            let inspector = self
                .render_step_inspector(&wf, drawer_w, height, window, cx)
                .shadow(float_shadow(t));
            div()
                .relative()
                .w(px(width))
                .h(px(height))
                .child(left_sheet)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .child(inspector),
                )
                .into_any_element()
        } else {
            left_sheet.into_any_element()
        }
    }

    fn render_editor_top_bar(
        &self,
        wf: &WorkflowDoc,
        wide: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let view_mode = self.catalog.wf_editor_mode;
        let wf_id_run = wf.id.clone();
        let wf_name_notice = wf.name(t).to_string();
        let insp_active = if wide {
            self.catalog.wf_inspector_open
        } else {
            self.catalog.wf_inspector_narrow_open
        };

        let title_inp = self
            .catalog
            .inputs
            .wf_title_input
            .as_ref()
            .filter(|_| wf.yaml_issue.is_none())
            .map(|state| kettu_input(state, None, false, 28., t).w(px(196.)));

        let mode_seg = row()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("segment-track"))
            .border_1()
            .border_color(t.c("segment-track-border"))
            .children(
                [
                    (EditorViewMode::Visual, t.tr("Canvas", "画布")),
                    (EditorViewMode::Split, t.tr("Split", "分屏")),
                    (EditorViewMode::Yaml, "YAML"),
                ]
                .into_iter()
                .map(|(m, label)| {
                    let active = view_mode == m;
                    row()
                        .id(("wf-mode-seg", m as usize))
                        .h(px(24.))
                        .px(px(10.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(active, |el| {
                            el.bg(t.c("segment-thumb"))
                                .border_1()
                                .border_color(t.c("segment-thumb-border"))
                                .shadow(thumb_shadow(t))
                        })
                        .when(!active, |el| el.hover(|s| s.bg(t.c("bg-hover"))))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if active {
                            t.c("segment-text-active")
                        } else {
                            t.c("segment-text")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if m == EditorViewMode::Visual
                                && let Some(problem) = this
                                    .catalog
                                    .workflows
                                    .iter()
                                    .find(|wf| wf.id == this.catalog.active_wf_id)
                                    .and_then(|wf| wf.yaml_issue)
                            {
                                this.notice(problem.label(this.theme), cx);
                                return;
                            }
                            this.catalog.wf_editor_mode = m;
                            this.catalog.wf_inspector_open = m == EditorViewMode::Visual;
                            cx.notify();
                        }))
                        .child(label)
                }),
            );

        row()
            .w_full()
            .min_h(px(52.))
            .py(px(6.))
            .px(px(14.))
            .flex_wrap()
            .gap(px(8.))
            .justify_between()
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "wf-ed-back",
                            "",
                            Some("ArrowLeft02Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.leave_workflow_view(cx);
                        })),
                    )
                    .child(icon("FlowIcon", 15., t.c("control-on")))
                    .when_some(title_inp, |el, inp| el.child(inp))
                    .when(wf.dirty, |el| {
                        el.child(
                            div()
                                .w(px(6.))
                                .h(px(6.))
                                .rounded(px(999.))
                                .bg(t.c("control-on")),
                        )
                    })
                    .child(status_pill(t, t.tr("format v2", "格式 v2"), PillTone::Ok)),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(mode_seg)
                    .child(
                        button_base(
                            "wf-ed-save",
                            t.tr("Save & Approve", "保存并批准"),
                            Some("Shield01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.report_host_unavailable(&wf_name_notice, cx);
                        })),
                    )
                    .child(
                        button_base(
                            "wf-ed-preview-run",
                            t.tr("Preview Flow", "预览流程图"),
                            Some("PlayIcon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let origin = this.catalog.wf_origin.clone();
                                this.open_workflow_run_preview(&wf_id_run, origin, window, cx);
                            },
                        )),
                    )
                    .child(
                        button_base(
                            "wf-ed-toggle-insp",
                            "",
                            Some("SidebarRightIcon"),
                            if insp_active {
                                BtnVariant::Secondary
                            } else {
                                BtnVariant::Ghost
                            },
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if wide {
                                this.catalog.wf_inspector_open = !this.catalog.wf_inspector_open;
                            } else {
                                this.catalog.wf_inspector_narrow_open =
                                    !this.catalog.wf_inspector_narrow_open;
                            }
                            cx.notify();
                        })),
                    ),
            )
    }

    fn render_editor_dag_pane(
        &self,
        wf: &WorkflowDoc,
        pane_w: f32,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let card_w = 252.;
        let card_h = 84.;
        let gap_y = 32.;
        let top_pad = 58.;
        let count = wf.steps.len();
        let end_y = top_pad + (count as f32) * (card_h + gap_y) + 8.;
        let canvas_h = (end_y + 56.).max(460.);
        let inner_w = (pane_w - 16.).max(340.);
        let center_x = inner_w * 0.5;
        let card_left = (center_x - card_w * 0.5).max(16.);
        let gray_edge = t.c("border-strong");
        let amber_edge = t.c("warning");

        let mut back_pairs: Vec<(usize, usize)> = Vec::new();
        for (si, s) in wf.steps.iter().enumerate() {
            for o in &s.outcomes {
                if let Some(tid) = o.to.first()
                    && let Some(di) = wf.steps.iter().position(|x| &x.id == tid)
                    && di < si
                {
                    back_pairs.push((si, di));
                }
            }
        }

        let edges_el = canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let ox = bounds.origin.x.as_f32();
                let oy = bounds.origin.y.as_f32();
                for i in 0..count.saturating_sub(1) {
                    let y1 = oy + top_pad + (i as f32) * (card_h + gap_y) + card_h;
                    let y2 = y1 + gap_y;
                    paint_arrow_vertical(window, ox + center_x, y1, y2, gray_edge);
                }
                if count > 0 {
                    let y1 = oy + top_pad + ((count - 1) as f32) * (card_h + gap_y) + card_h;
                    paint_arrow_vertical(window, ox + center_x, y1, oy + end_y, gray_edge);
                }
                for (li, (si, di)) in back_pairs.iter().enumerate() {
                    let sy = oy + top_pad + (*si as f32) * (card_h + gap_y) + card_h * 0.5;
                    let dy = oy + top_pad + (*di as f32) * (card_h + gap_y) + card_h * 0.5;
                    let rx =
                        (ox + card_left + card_w + 32. + (li as f32) * 18.).min(ox + inner_w - 12.);
                    let re = ox + card_left + card_w;
                    let mut pb = PathBuilder::stroke(px(1.3)).dash_array(&[px(4.), px(3.)]);
                    pb.move_to(point(px(re), px(sy)));
                    pb.line_to(point(px(rx), px(sy)));
                    pb.line_to(point(px(rx), px(dy)));
                    pb.line_to(point(px(re + 2.), px(dy)));
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, amber_edge);
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(inner_w))
        .h(px(canvas_h));

        let wf_id_add = wf.id.clone();
        let wf_id_human = wf.id.clone();

        let floating_tools = row()
            .p(px(4.))
            .gap(px(4.))
            .rounded(px(10.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow(card_shadow(t))
            .child(
                button_base(
                    "dag-add-step",
                    t.tr("Step", "步骤"),
                    Some("Add01Icon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.add_draft_workflow_step(&wf_id_add, StepMode::Auto, window, cx);
                })),
            )
            .child(
                button_base(
                    "dag-add-input",
                    t.tr("Input node", "输入节点"),
                    Some("UserIcon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.add_draft_workflow_step(&wf_id_human, StepMode::Input, window, cx);
                })),
            );

        let mut canvas_box = div()
            .relative()
            .w(px(inner_w))
            .h(px(canvas_h))
            .child(edges_el)
            .child(
                div()
                    .absolute()
                    .left(px(12.))
                    .top(px(10.))
                    .child(floating_tools),
            );

        let can_del = wf.steps.len() > 1;
        for (idx, step) in wf.steps.iter().enumerate() {
            let y = top_pad + (idx as f32) * (card_h + gap_y);
            let selected = self.catalog.selected_step_id == step.id;
            let sid_sel = step.id.clone();
            let sid_up = step.id.clone();
            let sid_dn = step.id.clone();
            let sid_rm = step.id.clone();
            let wid_up = wf.id.clone();
            let wid_dn = wf.id.clone();
            let wid_rm = wf.id.clone();

            let card = col()
                .id(("ed-dag-step", idx))
                .absolute()
                .left(px(card_left))
                .top(px(y))
                .w(px(card_w))
                .h(px(card_h))
                .px(px(12.))
                .py(px(9.))
                .justify_between()
                .rounded(px(12.))
                .bg(t.c("bg-surface"))
                .map(|el| {
                    if selected {
                        el.border_2().border_color(t.c("control-on"))
                    } else {
                        el.border_1().border_color(t.c("border-default"))
                    }
                })
                .shadow(card_shadow(t))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.catalog.selected_step_id = sid_sel.clone();
                    this.catalog.wf_inspector_tab = InspectorTab::Step;
                    this.sync_workflow_inputs(window, cx);
                    cx.notify();
                }))
                .child(
                    row()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(6.))
                                .child(
                                    row()
                                        .h(px(19.))
                                        .px(px(6.))
                                        .rounded(px(999.))
                                        .bg(if selected {
                                            t.c("control-on-tint")
                                        } else {
                                            t.c("bg-subtle")
                                        })
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if selected {
                                            t.c("control-on")
                                        } else {
                                            t.c("text-secondary")
                                        })
                                        .child(format!("{:02}", idx + 1)),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-ink"))
                                        .child(step.name(t).to_string()),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(3.))
                                .child(status_pill(t, step.mode.label(t), PillTone::Neutral))
                                .when(selected, |el| {
                                    el.when(idx > 0, |b| {
                                        b.child(
                                            button_base(
                                                ("step-up", idx),
                                                "",
                                                Some("ArrowUp01Icon"),
                                                BtnVariant::Ghost,
                                                BtnSize::Xs,
                                                t,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.move_draft_step(
                                                        &wid_up, &sid_up, -1, window, cx,
                                                    );
                                                }),
                                            ),
                                        )
                                    })
                                    .when(idx + 1 < count, |b| {
                                        b.child(
                                            button_base(
                                                ("step-dn", idx),
                                                "",
                                                Some("ArrowDown01Icon"),
                                                BtnVariant::Ghost,
                                                BtnSize::Xs,
                                                t,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.move_draft_step(
                                                        &wid_dn, &sid_dn, 1, window, cx,
                                                    );
                                                }),
                                            ),
                                        )
                                    })
                                    .when(can_del, |b| {
                                        b.child(
                                            button_base(
                                                ("step-del", idx),
                                                "",
                                                Some("Delete02Icon"),
                                                BtnVariant::Ghost,
                                                BtnSize::Xs,
                                                t,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.remove_draft_step(
                                                        &wid_rm, &sid_rm, window, cx,
                                                    );
                                                }),
                                            ),
                                        )
                                    })
                                }),
                        ),
                )
                .child(
                    row()
                        .pl(px(28.))
                        .gap(px(6.))
                        .text_size(px(11.))
                        .text_color(t.c("text-secondary"))
                        .child(step.output.label(t))
                        .child("·")
                        .child(step.agent_label(t)),
                )
                .child(
                    div()
                        .pl(px(28.))
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(step.prompt(t).to_string()),
                );

            canvas_box = canvas_box.child(card);
        }

        canvas_box = canvas_box.child(render_end_circle(
            center_x,
            end_y,
            true,
            t.tr("Done", "完成"),
            t,
        ));

        div().size_full().child(
            div()
                .id("wf-editor-dag-scroll")
                .size_full()
                .bg(t.c("bg-subtle").opacity(if t.dark { 0.4 } else { 0.6 }))
                .overflow_y_scroll()
                .p(px(8.))
                .child(canvas_box),
        )
    }

    fn render_editor_yaml_pane(&self, wf: &WorkflowDoc, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let yaml_copy = wf.yaml_draft.clone();
        let area = self
            .catalog
            .inputs
            .wf_yaml_input
            .as_ref()
            .map(|state| kettu_textarea(state, 380., true, t));

        col()
            .size_full()
            .p(px(14.))
            .gap(px(8.))
            .bg(t.c("bg-app"))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Workflow YAML · format: 2 (draft buffer)",
                                "工作流 YAML · format: 2（草稿视图）",
                            )),
                    )
                    .child(
                        button_base(
                            "wf-copy-yaml",
                            t.tr("Copy YAML", "复制 YAML"),
                            Some("Copy01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                yaml_copy.clone(),
                            ));
                            this.notice(this.theme.tr("Copied YAML", "已复制 YAML 源码"), cx);
                        })),
                    ),
            )
            .when_some(wf.yaml_issue, |el, issue| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(issue.label(t)),
                )
            })
            .child(
                div()
                    .id("wf-yaml-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when_some(area, |el, a| el.child(a)),
            )
    }

    fn render_editor_ai_bar(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let inp = self
            .catalog
            .inputs
            .wf_ai_input
            .as_ref()
            .map(|state| kettu_input(state, None, true, 30., t).flex_1());

        row()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .gap(px(8.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-app"))
            .child(icon("SparklesIcon", 14., t.c("agent-violet")))
            .when_some(inp, |el, i| el.child(i))
            .child(
                button_base(
                    "wf-ai-send",
                    t.tr("Rewrite", "改写"),
                    Some("ArrowUp02Icon"),
                    BtnVariant::Secondary,
                    BtnSize::Xs,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.notice(
                        this.theme.tr(
                            "Isolation mode: no agent is connected to run AI workflow rewrites.",
                            "隔离模式限制：当前未连接主机智能体，无法执行 AI 改写。",
                        ),
                        cx,
                    );
                })),
            )
    }

    fn render_step_inspector(
        &self,
        wf: &WorkflowDoc,
        width: f32,
        height: f32,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let tab = self.catalog.wf_inspector_tab;
        let step = wf
            .steps
            .iter()
            .find(|s| s.id == self.catalog.selected_step_id)
            .or_else(|| wf.steps.first());

        let tabs = row()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("segment-track"))
            .border_1()
            .border_color(t.c("segment-track-border"))
            .children(
                [
                    (InspectorTab::Step, t.tr("Step", "步骤属性")),
                    (InspectorTab::Workflow, t.tr("Workflow", "流程设置")),
                ]
                .into_iter()
                .map(|(m, label)| {
                    let active = tab == m;
                    row()
                        .id(("insp-tab", m as usize))
                        .h(px(24.))
                        .px(px(10.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(active, |el| {
                            el.bg(t.c("segment-thumb"))
                                .border_1()
                                .border_color(t.c("segment-thumb-border"))
                                .shadow(thumb_shadow(t))
                        })
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if active {
                            t.c("segment-text-active")
                        } else {
                            t.c("segment-text")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.catalog.wf_inspector_tab = m;
                            cx.notify();
                        }))
                        .child(label)
                }),
            );

        let body = if tab == InspectorTab::Step
            && let Some(st) = step
        {
            let wf_id = wf.id.clone();
            let wf_id_out = wf.id.clone();
            let sid_mode = st.id.clone();
            let sid_out = st.id.clone();
            let name_inp = self
                .catalog
                .inputs
                .step_name_input
                .as_ref()
                .map(|s| kettu_input(s, None, false, 30., t));
            let id_inp = self
                .catalog
                .inputs
                .step_id_input
                .as_ref()
                .map(|s| kettu_input(s, None, false, 30., t));
            let prompt_inp = self
                .catalog
                .inputs
                .step_prompt_input
                .as_ref()
                .map(|s| kettu_textarea(s, 96., false, t));

            col()
                .gap(px(14.))
                .child(
                    col()
                        .gap(px(5.))
                        .child(field_label(t.tr("Step name", "步骤名称"), t))
                        .when_some(name_inp, |el, i| el.child(i)),
                )
                .child(
                    col()
                        .gap(px(5.))
                        .child(field_label(t.tr("Step ID", "步骤标识 ID"), t))
                        .when_some(id_inp, |el, i| el.child(i))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Syntax: lowercase a-z, digits, hyphens (e.g. code-review)",
                                    "支持语法：小写字母开头，含小写字母、数字和连字符",
                                )),
                        ),
                )
                .child(
                    col()
                        .gap(px(5.))
                        .child(field_label(t.tr("Node mode", "节点模式"), t))
                        .child(row().flex_wrap().gap(px(5.)).children(
                            StepMode::ALL.into_iter().map(|m| {
                                let active = st.mode == m;
                                let wid = wf_id.clone();
                                let sid = sid_mode.clone();
                                button_base(
                                    ("insp-mode", m as usize),
                                    m.label(t),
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
                                    move |this, _, window, cx| {
                                        if let Some(w) =
                                            this.catalog.workflows.iter_mut().find(|w| w.id == wid)
                                            && let Some(s) =
                                                w.steps.iter_mut().find(|s| s.id == sid)
                                        {
                                            s.mode = m;
                                            w.dirty = true;
                                            w.sync_yaml_from_steps();
                                        }
                                        this.refresh_yaml_editor(window, cx);
                                        cx.notify();
                                    },
                                ))
                            }),
                        )),
                )
                .child(
                    col()
                        .gap(px(5.))
                        .child(field_label(t.tr("Deliverable", "交付产物"), t))
                        .child(
                            row().gap(px(6.)).children(
                                [StepOutput::Note, StepOutput::Document]
                                    .into_iter()
                                    .map(|o| {
                                        let active = st.output == o;
                                        let wid = wf_id_out.clone();
                                        let sid = sid_out.clone();
                                        button_base(
                                            ("insp-out", o as usize),
                                            o.label(t),
                                            None,
                                            if active {
                                                BtnVariant::SolidInk
                                            } else {
                                                BtnVariant::Secondary
                                            },
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                if let Some(w) = this
                                                    .catalog
                                                    .workflows
                                                    .iter_mut()
                                                    .find(|w| w.id == wid)
                                                    && let Some(s) =
                                                        w.steps.iter_mut().find(|s| s.id == sid)
                                                {
                                                    s.output = o;
                                                    w.dirty = true;
                                                    w.sync_yaml_from_steps();
                                                }
                                                this.refresh_yaml_editor(window, cx);
                                                cx.notify();
                                            }),
                                        )
                                    }),
                            ),
                        ),
                )
                .child(
                    col()
                        .gap(px(5.))
                        .child(field_label(t.tr("Step prompt", "步骤提示词"), t))
                        .when_some(prompt_inp, |el, i| el.child(i)),
                )
                .child(
                    col()
                        .gap(px(6.))
                        .child(field_label(t.tr("Outcomes & flow", "出口与流向"), t))
                        .children(st.outcomes.iter().map(|o| {
                            let dest = if let Some(end) = o.end {
                                match end {
                                    OutcomeEnd::Done => {
                                        t.tr("End · Done", "结束 · 完成").to_string()
                                    }
                                    OutcomeEnd::Dropped => {
                                        t.tr("End · Not worth doing", "结束 · 不值得做").to_string()
                                    }
                                }
                            } else {
                                format!("-> {}", o.to.join(", "))
                            };
                            row()
                                .px(px(10.))
                                .py(px(7.))
                                .justify_between()
                                .rounded(px(8.))
                                .bg(t.c("bg-subtle"))
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-ink"))
                                        .child(o.label(t).to_string()),
                                )
                                .child(div().text_color(t.c("text-secondary")).child(dest))
                        })),
                )
        } else {
            let wf_id = wf.id.clone();
            let desc_inp = self
                .catalog
                .inputs
                .wf_desc_input
                .as_ref()
                .map(|s| kettu_input(s, None, false, 30., t));

            col()
                .gap(px(14.))
                .child(
                    col()
                        .gap(px(5.))
                        .child(field_label(t.tr("Description", "简介说明"), t))
                        .when_some(desc_inp, |el, i| el.child(i)),
                )
                .child(
                    col()
                        .gap(px(6.))
                        .child(field_label(
                            t.tr("Global send-back limit", "全局退回上限"),
                            t,
                        ))
                        .child(row().gap(px(6.)).children((1u32..=5).map(|n| {
                            let active = wf.send_back_limit == n;
                            let wid = wf_id.clone();
                            button_base(
                                ("wf-lim", n as usize),
                                format!("{}x", n),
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
                                move |this, _, window, cx| {
                                    if let Some(w) =
                                        this.catalog.workflows.iter_mut().find(|w| w.id == wid)
                                    {
                                        w.send_back_limit = n;
                                        w.dirty = true;
                                        w.sync_yaml_from_steps();
                                    }
                                    this.refresh_yaml_editor(window, cx);
                                    cx.notify();
                                },
                            ))
                        }))),
                )
        };

        col()
            .w(px(width))
            .h(px(height))
            .bg(t.c("bg-app"))
            .border_l_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .h(px(52.))
                    .px(px(12.))
                    .justify_between()
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(tabs)
                    .child(
                        button_base(
                            "insp-close",
                            "",
                            Some("Cancel01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.wf_inspector_open = false;
                            this.catalog.wf_inspector_narrow_open = false;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .id("wf-inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(14.))
                    .child(body),
            )
    }

    fn add_draft_workflow_step(
        &mut self,
        wf_id: &str,
        mode: StepMode,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let mut seq = self.catalog.next_seq();
        let Some(wf) = self.catalog.workflows.iter_mut().find(|w| w.id == wf_id) else {
            return;
        };
        if wf.steps.len() >= super::draft::MAX_STEPS {
            self.notice(
                self.theme.tr(
                    "A workflow can have up to 30 steps.",
                    "工作流最多包含 30 个步骤。",
                ),
                cx,
            );
            return;
        }
        while wf.steps.iter().any(|step| step.id == format!("step-{seq}")) {
            seq += 1;
        }
        let new_id = format!("step-{seq}");
        let Some(end) = wf
            .steps
            .iter_mut()
            .rev()
            .flat_map(|s| &mut s.outcomes)
            .find(|o| o.end == Some(OutcomeEnd::Done))
        else {
            self.notice(
                self.theme.tr(
                    "Add a completion branch in YAML first.",
                    "请先在 YAML 中添加完成分支。",
                ),
                cx,
            );
            return;
        };
        end.end = None;
        end.to = vec![new_id.clone()];
        wf.steps.push(WorkflowStep::fresh(
            new_id.clone(),
            wf.steps.len() + 1,
            mode,
        ));
        wf.dirty = true;
        wf.sync_yaml_from_steps();
        self.catalog.selected_step_id = new_id;
        self.sync_workflow_inputs(window, cx);
        cx.notify();
    }

    fn move_draft_step(
        &mut self,
        wf_id: &str,
        step_id: &str,
        dir: isize,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(wf) = self.catalog.workflows.iter_mut().find(|w| w.id == wf_id)
            && let Some(pos) = wf.steps.iter().position(|s| s.id == step_id)
            && let Some(next) = pos.checked_add_signed(dir).filter(|&n| n < wf.steps.len())
        {
            if !wf.reorder(pos, next) {
                self.notice(
                    self.theme.tr(
                        "Use YAML to reorder a branched workflow.",
                        "请在 YAML 中调整带分支的工作流顺序。",
                    ),
                    cx,
                );
                return;
            }
            self.refresh_yaml_editor(window, cx);
            cx.notify();
        }
    }

    fn remove_draft_step(
        &mut self,
        wf_id: &str,
        step_id: &str,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let mut next_sel = None;
        if let Some(wf) = self.catalog.workflows.iter_mut().find(|w| w.id == wf_id)
            && wf.steps.len() > 1
        {
            if !wf.remove_step(step_id) {
                self.notice(
                    self.theme.tr(
                        "Edit this step’s branches in YAML before removing it.",
                        "请先在 YAML 中调整此步骤的分支，再删除步骤。",
                    ),
                    cx,
                );
                return;
            }
            next_sel = wf.steps.first().map(|s| s.id.clone());
            wf.dirty = true;
            wf.sync_yaml_from_steps();
        }
        if let Some(sid) = next_sel {
            self.catalog.selected_step_id = sid;
            self.sync_workflow_inputs(window, cx);
            cx.notify();
        }
    }
}

fn field_label(text: &'static str, t: Theme) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(ui_medium(t))
        .text_color(t.c("text-secondary"))
        .child(text)
}

fn render_end_circle(cx_x: f32, top_y: f32, is_done: bool, label: &'static str, t: Theme) -> Div {
    col()
        .absolute()
        .left(px(cx_x - 44.))
        .top(px(top_y))
        .w(px(88.))
        .items_center()
        .gap(px(4.))
        .child(
            row()
                .w(px(26.))
                .h(px(26.))
                .rounded(px(999.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .justify_center()
                .child(if is_done {
                    icon("Tick02Icon", 13., t.c("success")).into_any_element()
                } else {
                    div()
                        .w(px(7.))
                        .h(px(7.))
                        .rounded(px(2.))
                        .bg(t.c("text-tertiary"))
                        .into_any_element()
                }),
        )
        .child(
            div()
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .whitespace_nowrap()
                .child(label),
        )
}

fn paint_arrow_vertical(window: &mut gpui::Window, x: f32, y1: f32, y2: f32, color: Hsla) {
    let mut pb = PathBuilder::stroke(px(1.4));
    pb.move_to(point(px(x), px(y1)));
    pb.line_to(point(px(x), px(y2)));
    pb.move_to(point(px(x - 4.), px(y2 - 5.)));
    pb.line_to(point(px(x), px(y2)));
    pb.line_to(point(px(x + 4.), px(y2 - 5.)));
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}
