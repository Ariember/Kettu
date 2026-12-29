use gpui::{
    Anchor, AnyElement, App, Context, Div, FontWeight, MouseButton, MouseDownEvent, SharedString,
    Window, div, prelude::*, px,
};
use gpui_component::{Sizable as _, input::Input};

use crate::{
    Page, Workbench,
    catalog::{
        MarketKindFilter, MarketSpace, MarketSubView, WorkflowEntryOrigin,
        data::{MarketItem, MarketKind, StepMode, WorkflowDoc},
    },
    layout::{GAP, HEADER},
    ui::{Theme, col, icon, row},
    workflows_live::{
        ComposerPendingStart, WireWorkflowItem, step_mode_label as live_step_mode_label,
    },
};

use super::{ComposerMenu, LaunchMode, agent_mark_color, inset_ring};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum WorkflowSelection {
    Library(String),
    Market {
        item_id: String,
        workflow_id: Option<String>,
    },
    AiDraft,
}

pub(super) fn step_chain_summary(wf: &WorkflowDoc, t: Theme) -> String {
    wf.steps
        .iter()
        .map(|step| step.name(t))
        .collect::<Vec<_>>()
        .join(" → ")
}

pub(super) fn pause_gate_count(wf: &WorkflowDoc) -> usize {
    wf.steps
        .iter()
        .filter(|step| step.you_see_it || matches!(step.mode, StepMode::Input | StepMode::Collab))
        .count()
}

pub(super) fn sort_workflow_indices(
    workflows: &[WorkflowDoc],
    recent_ids: &[String],
) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..workflows.len()).collect();
    indices.sort_by_key(|&idx| {
        let wf_id = &workflows[idx].id;
        let rank = recent_ids
            .iter()
            .position(|recent| recent == wf_id)
            .unwrap_or(usize::MAX);
        (rank, idx)
    });
    indices
}

fn live_step_chain_summary(wf: &WireWorkflowItem) -> String {
    if wf.steps.is_empty() {
        return wf.description.clone();
    }
    wf.steps
        .iter()
        .map(|step| step.name.as_str())
        .collect::<Vec<_>>()
        .join(" → ")
}

fn live_pause_gate_count(wf: &WireWorkflowItem) -> usize {
    wf.steps
        .iter()
        .filter(|step| step.you_review || step.mode == "input" || step.mode == "collab")
        .count()
}

fn sort_live_workflow_indices(
    workflows: &[&WireWorkflowItem],
    recent_ids: &[String],
) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..workflows.len()).collect();
    indices.sort_by_key(|&idx| {
        let wf_id = &workflows[idx].id;
        let rank = recent_ids
            .iter()
            .position(|recent| recent == wf_id)
            .unwrap_or(usize::MAX);
        (rank, idx)
    });
    indices
}

pub(super) fn workflow_below_budget(viewport_h: f32, has_cap: bool, has_attachments: bool) -> f32 {
    let sheet_h = (viewport_h - GAP - HEADER - 2.).max(260.);
    let stage_top = (viewport_h * 0.22 - 8.).max(56.);
    let greeting_and_gap = 64.;
    let composer_h =
        145.4 + if has_cap { 36. } else { 0. } + if has_attachments { 48. } else { 0. };
    (sheet_h - stage_top - greeting_and_gap - composer_h - 14.).max(92.)
}

impl Workbench {
    pub(super) fn activate_workflow_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_workflow_mode(cx);
        if self.composer.drafts.current.launch_mode == LaunchMode::Workflow {
            self.composer.focus(window, cx);
        }
    }

    pub(crate) fn select_workflow_mode(&mut self, cx: &mut Context<Self>) {
        if !self.offers_workflow_mode(self.active) {
            return;
        }
        let has_project = self
            .sessions
            .get(self.active)
            .is_some_and(|s| !s.project.is_empty());
        if !has_project {
            let msg = self.theme.tr(
                "A workflow runs in a project: choose one first",
                "工作流要在项目里运行，请先选一个项目",
            );
            self.composer.open_menu = Some(ComposerMenu::Project);
            self.composer.project_search_reset = true;
            self.composer.project_for_workflow = true;
            self.notice(msg, cx);
            return;
        }
        self.composer.open_menu = None;
        self.composer.drafts.current.launch_mode = LaunchMode::Workflow;
        if self.live.is_some() {
            self.ensure_live_workflows_loaded(cx);
            self.ensure_live_workflows_options_loaded(cx);
        }
        cx.notify();
    }

    pub(crate) fn choose_plugin_workflow(&mut self, workflow_id: String, cx: &mut Context<Self>) {
        if !self.settings.workflow.enabled || !self.is_new_session() {
            return;
        }
        self.select_workflow_mode(cx);
        if self.composer.drafts.current.launch_mode == LaunchMode::Workflow {
            if self.live_workflows.is_loaded()
                && self.live_workflows.workflow_by_id(&workflow_id).is_none()
            {
                self.request_live_workflows_list(cx);
            }
            self.set_workflow_selection(Some(WorkflowSelection::Library(workflow_id)));
        }
    }

    pub(super) fn active_workflow_selection(&self) -> Option<WorkflowSelection> {
        self.workflow_selection_for(self.active)
    }

    fn workflow_selection_for(&self, index: usize) -> Option<WorkflowSelection> {
        let project = self.sessions.get(index)?.project.as_str();
        if project.is_empty() {
            return None;
        }
        let stored = self
            .composer
            .wf_selections
            .iter()
            .find(|(proj, _)| proj == project)
            .and_then(|(_, sel)| sel.clone())?;
        if self.live.is_some() {
            return match &stored {
                WorkflowSelection::Library(wf_id) => {
                    if !self.live_workflows.is_loaded() {
                        Some(stored)
                    } else {
                        self.live_workflows
                            .workflow_by_id(wf_id)
                            .is_some_and(|w| w.usable)
                            .then_some(stored)
                    }
                }
                WorkflowSelection::AiDraft => Some(stored),
                WorkflowSelection::Market { .. } => None,
            };
        }
        match &stored {
            WorkflowSelection::Library(wf_id) => self
                .catalog
                .workflows
                .iter()
                .any(|w| &w.id == wf_id)
                .then_some(stored),
            WorkflowSelection::Market { item_id, .. } => self
                .catalog
                .market_items
                .iter()
                .any(|item| item.kind == MarketKind::Workflow && item.id == item_id)
                .then_some(stored),
            WorkflowSelection::AiDraft => Some(stored),
        }
    }

    fn set_workflow_selection(&mut self, next: Option<WorkflowSelection>) {
        let Some(project) = self
            .sessions
            .get(self.active)
            .map(|s| s.project.clone())
            .filter(|p| !p.is_empty())
        else {
            return;
        };
        if let Some(WorkflowSelection::Library(ref wf_id)) = next {
            self.composer.wf_recent_ids.retain(|id| id != wf_id);
            self.composer.wf_recent_ids.insert(0, wf_id.clone());
            self.composer.wf_recent_ids.truncate(12);
        }
        if let Some(slot) = self
            .composer
            .wf_selections
            .iter_mut()
            .find(|(proj, _)| *proj == project)
        {
            slot.1 = next;
        } else {
            self.composer.wf_selections.push((project, next));
        }
    }

    fn preserve_draft_for_navigation(&mut self, cx: &App) -> String {
        let raw = self.composer.value(cx);
        if let Some(session) = self.sessions.get_mut(self.active) {
            session.draft = raw.clone();
        }
        raw
    }

    fn open_existing_workflow_editor(
        &mut self,
        wf_id: &str,
        selected_step: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preserve_draft_for_navigation(cx);
        self.composer.open_menu = None;
        self.navigate(Page::Marketplace, window, cx);
        self.ensure_inputs(window, cx);
        if let Some(step_id) = selected_step {
            self.catalog.selected_step_id = step_id.to_owned();
        }
        self.open_workflow_studio(wf_id, WorkflowEntryOrigin::MarketplaceDirectory, window, cx);
    }

    fn open_existing_workflow_preview(
        &mut self,
        wf_id: &str,
        origin: WorkflowEntryOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self.preserve_draft_for_navigation(cx);
        let trimmed = raw.trim().to_owned();
        self.composer.open_menu = None;
        self.navigate(Page::Marketplace, window, cx);
        self.ensure_inputs(window, cx);
        if !trimmed.is_empty()
            && let Some(note_input) = self.catalog.inputs.flow_note_input.clone()
        {
            note_input.update(cx, |state, cx| {
                state.set_value(trimmed, window, cx);
            });
        }
        self.open_workflow_run_preview(wf_id, origin, window, cx);
        self.notice(
            self.theme.tr(
                "Local workflow preview. Isolated mode does not run live agents.",
                "本地工作流编排预览（隔离模式不启动真实智能体运行）。",
            ),
            cx,
        );
    }

    fn open_new_workflow_draft_from_composer(
        &mut self,
        require_brief: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self.preserve_draft_for_navigation(cx);
        let trimmed = raw.trim();
        if require_brief && trimmed.is_empty() {
            self.notice(
                self.theme.tr(
                    "Describe your workflow goal in the prompt box first.",
                    "请先在输入框中描述工作流目标。",
                ),
                cx,
            );
            self.composer.focus(window, cx);
            return;
        }
        self.composer.open_menu = None;
        if self.new_workflow_draft(trimmed, window, cx) {
            let created_id = self.catalog.active_wf_id.clone();
            if !created_id.is_empty() {
                self.set_workflow_selection(Some(WorkflowSelection::Library(created_id)));
            }
        }
    }

    fn open_marketplace_workflows(
        &mut self,
        item_detail: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preserve_draft_for_navigation(cx);
        self.composer.open_menu = None;
        self.catalog.market_space = MarketSpace::Discover;
        self.catalog.discover_kind = MarketKindFilter::Workflows;
        self.catalog.market_view = match item_detail {
            Some(id) => MarketSubView::ItemDetail(id.to_owned()),
            None => MarketSubView::Directory,
        };
        self.navigate(Page::Marketplace, window, cx);
        self.ensure_inputs(window, cx);
        cx.notify();
    }

    fn workflow_agent_id(&self) -> String {
        let selected = self.sessions[self.active].live.agent_id.trim();
        if selected.is_empty() {
            self.live_workflows.default_selectable_agent_id()
        } else {
            selected.to_owned()
        }
    }

    pub(crate) fn is_current_workflow_request(
        &self,
        request: &ComposerPendingStart,
        cx: &App,
    ) -> bool {
        self.page == Page::Chat
            && self.settings.workflow.enabled
            && self.is_workflow_text_only(self.active)
            && !self.composer.is_composing(cx)
            && self.sessions[self.active].project == request.project_path
            && self.live_session_id_for(self.active) == request.from_session_id
            && self.workflow_agent_id() == request.agent_id
            && matches!(self.active_workflow_selection(), Some(WorkflowSelection::Library(id)) if id == request.workflow_id)
            && self.composer.drafts.current.attachments.is_empty()
            && super::draft_quotes::compose_draft_with_quotes(
                &self.composer.value(cx),
                self.composer.drafts.current.quotes.items(),
            ) == request.text
    }

    pub(crate) fn clear_started_workflow_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer.drafts.current.quotes.clear();
        self.composer
            .set_value_with_selection(String::new(), 0..0, window, cx);
        self.sessions[self.active].draft.clear();
    }

    pub(super) fn submit_workflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        if !self.composer.drafts.current.attachments.is_empty() {
            self.notice(
                t.tr(
                    "A task takes text only: remove the attachments to send it.",
                    "需求只能是文字：去掉附件后再发出。",
                ),
                cx,
            );
            return;
        }
        let has_project = self
            .sessions
            .get(self.active)
            .is_some_and(|s| !s.project.is_empty());
        if !has_project {
            self.composer.open_menu = Some(ComposerMenu::Project);
            self.notice(
                t.tr(
                    "A workflow runs in a project: choose one first",
                    "工作流要在项目里运行，请先选一个项目",
                ),
                cx,
            );
            return;
        }
        if self
            .sessions
            .get(self.active)
            .is_some_and(|s| s.waiting || s.running)
        {
            return;
        }
        let raw = self.composer.value(cx);
        let composed = super::draft_quotes::compose_draft_with_quotes(
            &raw,
            self.composer.drafts.current.quotes.items(),
        );
        if composed.trim().is_empty() {
            return;
        }

        if self.live.is_some() {
            if !self.services_ready() {
                self.notice(
                    t.tr(
                        "Connect to the host to run a workflow.",
                        "请先连接主机再运行工作流。",
                    ),
                    cx,
                );
                return;
            }
            if self.live_workflows.composer_busy(self.active) {
                return;
            }
            let project_path = self.sessions[self.active].project.clone();
            let trimmed = composed.trim().to_owned();
            let agent_id = self.workflow_agent_id();
            match self.active_workflow_selection() {
                Some(WorkflowSelection::Library(wf_id)) => {
                    if agent_id.is_empty() {
                        self.open_live_workflows_from_session(project_path, trimmed, window, cx);
                        self.open_live_workflow_start(wf_id, window, cx);
                    } else {
                        self.submit_workflow_from_composer(
                            wf_id,
                            project_path,
                            agent_id,
                            composed,
                            cx,
                        );
                    }
                }
                None
                | Some(WorkflowSelection::AiDraft)
                | Some(WorkflowSelection::Market { .. }) => {
                    self.set_workflow_selection(Some(WorkflowSelection::AiDraft));
                    self.plan_workflow_from_composer(trimmed, project_path, cx);
                }
            }
            return;
        }

        match self.active_workflow_selection() {
            Some(WorkflowSelection::Library(wf_id)) => {
                self.open_existing_workflow_preview(
                    &wf_id,
                    WorkflowEntryOrigin::MarketplaceDirectory,
                    window,
                    cx,
                );
            }
            Some(WorkflowSelection::Market {
                item_id,
                workflow_id: Some(wf_id),
            }) => {
                self.open_existing_workflow_preview(
                    &wf_id,
                    WorkflowEntryOrigin::MarketplaceItem(item_id),
                    window,
                    cx,
                );
            }
            Some(WorkflowSelection::Market {
                item_id,
                workflow_id: None,
            }) => {
                self.open_marketplace_workflows(Some(&item_id), window, cx);
                self.notice(
                    t.tr(
                        "Opened Marketplace workflow template preview.",
                        "已打开市场工作流模板详情预览。",
                    ),
                    cx,
                );
            }
            None | Some(WorkflowSelection::AiDraft) => {
                self.open_new_workflow_draft_from_composer(true, window, cx);
            }
        }
    }

    pub(super) fn workflow_placeholder(&self, index: usize) -> SharedString {
        let t = self.theme;
        if self.live.is_some() {
            return match self.workflow_selection_for(index) {
                None | Some(WorkflowSelection::Market { .. }) => t
                    .tr(
                        "Describe your task to plan a workflow with AI, or pick a workflow below…",
                        "描述你的需求让 AI 规划工作流，或从下方选一条工作流快速启动…",
                    )
                    .into(),
                Some(WorkflowSelection::AiDraft) => t
                    .tr(
                        "Describe your goal and constraints for the AI workflow planner…",
                        "描述你的目标与约束，由 AI 为你生成可编辑的工作流 YAML…",
                    )
                    .into(),
                Some(WorkflowSelection::Library(wf_id)) => {
                    let name = self
                        .live_workflows
                        .workflow_by_id(&wf_id)
                        .map_or(wf_id.as_str(), |w| w.name.as_str());
                    if t.zh {
                        format!("描述你的需求，直接启动「{name}」任务…").into()
                    } else {
                        format!("Describe your task to start \"{name}\"…").into()
                    }
                }
            };
        }
        match self.workflow_selection_for(index) {
            None => t
                .tr(
                    "Describe your task to draft a local workflow, or pick a workflow below…",
                    "描述你的需求以生成本地草稿，或从下方选一条工作流快速开始…",
                )
                .into(),
            Some(WorkflowSelection::AiDraft) => t
                .tr(
                    "Describe your goal and constraints to open a local workflow draft preview…",
                    "描述你的目标与约束，将在本地编排器中打开流程图草稿供预览…",
                )
                .into(),
            Some(WorkflowSelection::Library(wf_id)) => {
                let name = self
                    .catalog
                    .workflows
                    .iter()
                    .find(|w| w.id == wf_id)
                    .map_or_else(|| wf_id.clone(), |w| w.name(t).to_owned());
                if t.zh {
                    format!("描述你的需求，将在「{name}」本地编排预览中查看…").into()
                } else {
                    format!("Describe your task to preview step by step with \"{name}\"…").into()
                }
            }
            Some(WorkflowSelection::Market { item_id, .. }) => {
                let name = self
                    .catalog
                    .market_items
                    .iter()
                    .find(|m| m.id == item_id)
                    .map_or(item_id.as_str(), |m| m.name(t));
                if t.zh {
                    format!("描述你的需求，将在「{name}」模板编排预览中查看…").into()
                } else {
                    format!("Describe your task to preview template \"{name}\"…").into()
                }
            }
        }
    }

    pub(super) fn render_workflow_send_slot(
        &self,
        width: f32,
        index: usize,
        can_submit: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let selection = self.workflow_selection_for(index);
        let draft_mode = matches!(selection, None | Some(WorkflowSelection::AiDraft));
        let compact = width < 380.;
        let live_checking_roles =
            self.live.is_some() && !draft_mode && self.live_workflows.is_checking_roles();
        let live_busy = self.live.is_some() && self.live_workflows.composer_busy(index);
        let can_submit = can_submit && !live_busy && (self.live.is_none() || self.services_ready());
        let (icon_name, label) = if self.live.is_some() {
            if draft_mode {
                (
                    "SparklesIcon",
                    if live_busy {
                        t.tr("Planning…", "规划中…")
                    } else if compact {
                        t.tr("Plan", "规划")
                    } else {
                        t.tr("Plan with AI", "AI 规划")
                    },
                )
            } else {
                (
                    "PlayIcon",
                    if live_checking_roles {
                        t.tr("Checking roles…", "检查角色中…")
                    } else if live_busy {
                        t.tr("Starting…", "启动中…")
                    } else if compact {
                        t.tr("Start", "启动")
                    } else {
                        t.tr("Start workflow", "启动工作流")
                    },
                )
            }
        } else if draft_mode {
            (
                "SparklesIcon",
                if compact {
                    t.tr("Draft", "草稿")
                } else {
                    t.tr("Open draft preview", "打开草稿预览")
                },
            )
        } else {
            (
                "PlayIcon",
                if compact {
                    t.tr("Preview", "预览")
                } else {
                    t.tr("Preview workflow", "预览工作流")
                },
            )
        };
        let fg = if can_submit {
            t.c("primary-foreground")
        } else {
            t.c("text-tertiary")
        };

        crate::ui::test_target(row(), "composer-workflow-send")
            .id("composer-workflow-send")
            .role(gpui::Role::Button)
            .aria_label(label)
            .h(px(28.))
            .px(px(if compact { 10. } else { 12. }))
            .ml(px(2.))
            .gap(px(5.))
            .rounded_full()
            .flex_shrink_0()
            .when(can_submit, |d| {
                d.bg(t.c("primary-from"))
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("primary-hover-from")))
                    .when(index == self.active, |d| {
                        d.focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.active == index {
                                    this.composer_submit(false, window, cx);
                                }
                            }))
                    })
            })
            .when(!can_submit, |d| {
                d.bg(t.c("bg-subtle"))
                    .text_color(fg)
                    .opacity(0.6)
                    .cursor_default()
            })
            .child(icon(icon_name, 12., fg))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(label),
            )
            .into_any_element()
    }

    pub(super) fn render_workflow_cap(
        &self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let selection = self.workflow_selection_for(index)?;
        let t = self.theme;
        let focused = index == self.active;
        let switcher_open = focused && self.composer.open_menu == Some(ComposerMenu::Workflow);
        let wash = t.c("composer-hover-fill").opacity(0.65);

        let (badge_bg, badge_fg, badge_icon, title, meta, edit_id) = if self.live.is_some() {
            match &selection {
                WorkflowSelection::AiDraft => (
                    t.c("agent-violet").opacity(0.14),
                    t.c("agent-violet"),
                    "SparklesIcon",
                    t.tr("Plan with AI", "AI 规划工作流").to_owned(),
                    if self.live_workflows.is_planning() {
                        t.tr("Planning…", "规划中…").to_owned()
                    } else {
                        t.tr("Live planner", "实时规划").to_owned()
                    },
                    None,
                ),
                WorkflowSelection::Library(wf_id) => {
                    let wf = self.live_workflows.workflow_by_id(wf_id)?;
                    let count = wf.steps.len().max(wf.step_count);
                    let meta = if t.zh {
                        format!("{count} 步")
                    } else {
                        format!("{count} steps")
                    };
                    (
                        t.c("control-on").opacity(0.12),
                        t.c("control-on"),
                        "FlowIcon",
                        wf.name.clone(),
                        meta,
                        (!wf.read_only).then(|| wf.id.clone()),
                    )
                }
                WorkflowSelection::Market { .. } => return None,
            }
        } else {
            match &selection {
                WorkflowSelection::AiDraft => (
                    t.c("agent-violet").opacity(0.14),
                    t.c("agent-violet"),
                    "SparklesIcon",
                    t.tr("Draft from prompt", "按需求生成草稿").to_owned(),
                    t.tr("Local preview", "本地草稿预览").to_owned(),
                    None,
                ),
                WorkflowSelection::Library(wf_id) => {
                    let wf = self.catalog.workflows.iter().find(|w| &w.id == wf_id)?;
                    let count = wf.steps.len();
                    let meta = if t.zh {
                        format!("{count} 步")
                    } else {
                        format!("{count} steps")
                    };
                    (
                        t.c("control-on").opacity(0.12),
                        t.c("control-on"),
                        "FlowIcon",
                        wf.name(t).to_owned(),
                        meta,
                        Some(wf.id.clone()),
                    )
                }
                WorkflowSelection::Market { item_id, .. } => {
                    let item = self.catalog.market_items.iter().find(|m| m.id == item_id)?;
                    (
                        t.c("control-on").opacity(0.12),
                        t.c("control-on"),
                        "Store01Icon",
                        item.name(t).to_owned(),
                        format!("@{}", item.publisher),
                        None,
                    )
                }
            }
        };

        Some(
            row()
                .w_full()
                .h(px(36.))
                .px(px(8.))
                .gap(px(8.))
                .justify_between()
                .child(
                    div()
                        .relative()
                        .min_w_0()
                        .flex_1()
                        .child(
                            row()
                                .id("composer-wf-cap-trigger")
                                .h(px(26.))
                                .px(px(6.))
                                .gap(px(6.))
                                .min_w_0()
                                .rounded(px(7.))
                                .cursor_pointer()
                                .when(switcher_open, |d| d.bg(wash))
                                .hover(move |s| s.bg(wash))
                                .when(focused, |d| {
                                    d.on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            let opening = this.composer.open_menu
                                                != Some(ComposerMenu::Workflow);
                                            this.toggle_composer_menu(
                                                ComposerMenu::Workflow,
                                                ev.position,
                                                cx,
                                            );
                                            if opening {
                                                this.composer.wf_search.update(cx, |state, cx| {
                                                    state.set_value(String::new(), window, cx);
                                                });
                                            }
                                        }),
                                    )
                                })
                                .child(
                                    row()
                                        .size(px(18.))
                                        .rounded(px(5.))
                                        .justify_center()
                                        .flex_shrink_0()
                                        .bg(badge_bg)
                                        .child(icon(badge_icon, 11., badge_fg)),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .truncate()
                                        .child(title),
                                )
                                .when(width >= 340. && !meta.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(12.))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("· {meta}")),
                                    )
                                })
                                .child(icon("ArrowDown01Icon", 12., t.c("text-tertiary"))),
                        )
                        .when(switcher_open, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .child(self.render_workflow_switcher_popover(width, cx)),
                            )
                        }),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .gap(px(2.))
                        .when_some(edit_id, |d, wf_id| {
                            d.child(
                                row()
                                    .id("composer-wf-cap-edit")
                                    .h(px(24.))
                                    .px(px(8.))
                                    .gap(px(4.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(wash))
                                    .when(focused, |d| {
                                        d.on_click(cx.listener(move |this, _, window, cx| {
                                            if this.live.is_some() {
                                                this.preserve_draft_for_navigation(cx);
                                                this.composer.open_menu = None;
                                                this.open_live_workflows(window, cx);
                                                this.open_live_workflow_edit(
                                                    wf_id.clone(),
                                                    window,
                                                    cx,
                                                );
                                            } else {
                                                this.open_existing_workflow_editor(
                                                    &wf_id, None, window, cx,
                                                );
                                            }
                                        }))
                                    })
                                    .child(icon("PencilEdit02Icon", 11.5, t.c("text-tertiary")))
                                    .when(width >= 360., |b| {
                                        b.child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-secondary"))
                                                .child(t.tr("Edit", "编排")),
                                        )
                                    }),
                            )
                        })
                        .child(
                            row()
                                .id("composer-wf-cap-clear")
                                .size(px(24.))
                                .justify_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .when(focused, |d| {
                                    d.role(gpui::Role::Button)
                                        .aria_label(t.tr("Clear workflow", "清空当前工作流"))
                                        .hover(move |s| s.bg(wash))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.composer.open_menu = None;
                                            this.set_workflow_selection(None);
                                            this.composer.focus(window, cx);
                                            cx.notify();
                                        }))
                                })
                                .child(icon("Cancel01Icon", 12., t.c("text-tertiary"))),
                        ),
                ),
        )
    }

    fn render_workflow_switcher_popover(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.live.is_some() {
            return self
                .render_live_workflow_switcher_popover(width, cx)
                .into_any_element();
        }
        let t = self.theme;
        let pop_w = (width - 12.).clamp(236., 412.);
        let current = self.active_workflow_selection();
        let query = self
            .composer
            .wf_search
            .read(cx)
            .value()
            .trim()
            .to_lowercase();

        let ordered = sort_workflow_indices(&self.catalog.workflows, &self.composer.wf_recent_ids);
        let filtered_library: Vec<usize> = ordered
            .into_iter()
            .filter(|&idx| {
                if query.is_empty() {
                    return true;
                }
                let wf = &self.catalog.workflows[idx];
                let chain = step_chain_summary(wf, t);
                wf.name(t).to_lowercase().contains(&query)
                    || wf.desc(t).to_lowercase().contains(&query)
                    || chain.to_lowercase().contains(&query)
            })
            .collect();

        let library_ids: Vec<&str> = self
            .catalog
            .workflows
            .iter()
            .map(|w| w.id.as_str())
            .collect();
        let filtered_market: Vec<(usize, &MarketItem)> = self
            .catalog
            .market_items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.kind == MarketKind::Workflow
                    && !item.installed
                    && item
                        .workflow_id
                        .is_none_or(|wid| !library_ids.contains(&wid))
                    && item.matches_query(&query)
            })
            .collect();

        let show_ai = query.is_empty()
            || ["ai", "draft", "auto", "plan", "草稿", "规划", "自动"]
                .iter()
                .any(|kw| kw.contains(query.as_str()) || query.contains(kw));

        let mut list = col().gap(px(2.)).p(px(2.));

        if !filtered_library.is_empty() {
            list = list.child(
                row()
                    .px(px(8.))
                    .py(px(4.))
                    .justify_between()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("My workflows", "我的工作流"))
                    .child(filtered_library.len().to_string()),
            );
            for (row_i, wf_idx) in filtered_library.iter().copied().enumerate() {
                let wf = &self.catalog.workflows[wf_idx];
                let wf_id = wf.id.clone();
                let wf_id_edit = wf.id.clone();
                let selected =
                    matches!(&current, Some(WorkflowSelection::Library(id)) if id == &wf.id);
                let step_count = wf.steps.len();
                let chain = step_chain_summary(wf, t);

                list = list.child(
                    row()
                        .id(("composer-wf-pick-row", row_i))
                        .px(px(6.))
                        .py(px(5.))
                        .gap(px(6.))
                        .rounded(px(8.))
                        .when(selected, |d| d.bg(t.c("control-on-tint")))
                        .when(!selected, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                        .child(
                            row()
                                .id(("composer-wf-pick", row_i))
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_workflow_selection(Some(WorkflowSelection::Library(
                                        wf_id.clone(),
                                    )));
                                    this.composer.open_menu = None;
                                    this.composer.focus(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    row()
                                        .size(px(26.))
                                        .rounded(px(7.))
                                        .justify_center()
                                        .flex_shrink_0()
                                        .bg(if selected {
                                            t.c("control-on").opacity(0.14)
                                        } else {
                                            t.c("bg-subtle")
                                        })
                                        .child(icon(
                                            "FlowIcon",
                                            13.,
                                            if selected {
                                                t.c("control-on")
                                            } else {
                                                t.c("text-secondary")
                                            },
                                        )),
                                )
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .truncate()
                                                .child(wf.name(t).to_owned()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .truncate()
                                                .child(chain),
                                        ),
                                )
                                .child(
                                    row()
                                        .flex_shrink_0()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(t.c("text-tertiary"))
                                                .child(if t.zh {
                                                    format!("{step_count} 步")
                                                } else {
                                                    format!("{step_count} steps")
                                                }),
                                        )
                                        .when(selected, |d| {
                                            d.child(icon("Tick02Icon", 13., t.c("control-on")))
                                        }),
                                ),
                        )
                        .child(
                            row()
                                .id(("composer-wf-edit", row_i))
                                .h(px(24.))
                                .px(px(7.))
                                .gap(px(3.))
                                .flex_shrink_0()
                                .rounded(px(6.))
                                .bg(t.c("bg-subtle"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-selected")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_existing_workflow_editor(
                                        &wf_id_edit,
                                        None,
                                        window,
                                        cx,
                                    );
                                }))
                                .child(icon("PencilEdit02Icon", 11., t.c("text-secondary")))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-secondary"))
                                        .child(t.tr("Edit", "编排")),
                                ),
                        ),
                );
            }
        }

        if show_ai {
            let ai_active = matches!(current, Some(WorkflowSelection::AiDraft));
            if !filtered_library.is_empty() {
                list = list.child(div().my(px(2.)).h(px(1.)).bg(t.c("border-subtle")));
            }
            list = list.child(
                row()
                    .id("composer-wf-pick-ai")
                    .px(px(6.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(ai_active, |d| d.bg(t.c("control-on-tint")))
                    .when(!ai_active, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_workflow_selection(Some(WorkflowSelection::AiDraft));
                        this.composer.open_menu = None;
                        this.composer.focus(window, cx);
                        cx.notify();
                    }))
                    .child(
                        row()
                            .size(px(26.))
                            .rounded(px(7.))
                            .justify_center()
                            .flex_shrink_0()
                            .bg(t.c("agent-violet").opacity(0.14))
                            .child(icon("SparklesIcon", 13., t.c("agent-violet"))),
                    )
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(t.tr("Draft from prompt", "按需求生成本地草稿")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .truncate()
                                    .child(t.tr(
                                        "Creates a local editable flowchart draft preview",
                                        "根据输入创建可编辑的本地流程图草稿预览",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(t.c("agent-violet").opacity(0.12))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("agent-violet"))
                            .child(t.tr("Draft", "本地草稿")),
                    )
                    .when(ai_active, |d| {
                        d.child(icon("Tick02Icon", 13., t.c("control-on")))
                    }),
            );
        }

        if !filtered_market.is_empty() {
            list = list
                .child(div().my(px(2.)).h(px(1.)).bg(t.c("border-subtle")))
                .child(
                    row()
                        .px(px(8.))
                        .py(px(4.))
                        .justify_between()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Marketplace templates", "市场工作流模板"))
                        .child(t.tr("Preview", "点击预览")),
                );
            for &(m_idx, item) in &filtered_market {
                let item_id = item.id.to_owned();
                let wf_id = item.workflow_id.map(str::to_owned);
                let selected = matches!(
                    &current,
                    Some(WorkflowSelection::Market { item_id: id, .. }) if id == item.id
                );
                list = list.child(
                    row()
                        .id(("composer-wf-market-item", m_idx))
                        .px(px(6.))
                        .py(px(5.))
                        .gap(px(8.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(t.c("control-on-tint")))
                        .when(!selected, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_workflow_selection(Some(WorkflowSelection::Market {
                                item_id: item_id.clone(),
                                workflow_id: wf_id.clone(),
                            }));
                            this.composer.open_menu = None;
                            this.composer.focus(window, cx);
                            cx.notify();
                        }))
                        .child(
                            row()
                                .size(px(26.))
                                .rounded(px(7.))
                                .justify_center()
                                .flex_shrink_0()
                                .bg(t.c("bg-subtle"))
                                .child(icon("Store01Icon", 13., t.c("text-secondary"))),
                        )
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .gap(px(1.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .min_w_0()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .truncate()
                                                .child(item.name(t)),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(11.))
                                                .text_color(t.c("text-tertiary"))
                                                .child(format!("@{}", item.publisher)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .truncate()
                                        .child(item.desc(t)),
                                ),
                        )
                        .when(selected, |d| {
                            d.child(icon("Tick02Icon", 13., t.c("control-on")))
                        }),
                );
            }
        }

        if filtered_library.is_empty() && !show_ai && filtered_market.is_empty() {
            list = list.child(
                div()
                    .px(px(8.))
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No matching workflows.", "没有匹配的工作流。")),
            );
        }

        let search_input = Input::new(&self.composer.wf_search)
            .xsmall()
            .appearance(false)
            .bordered(false)
            .w_full()
            .text_size(px(12.5))
            .text_color(t.c("text-primary"));

        let panel = col()
            .gap(px(2.))
            .child(
                row()
                    .h(px(32.))
                    .px(px(8.))
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("Search01Icon", 13.5, t.c("text-tertiary")))
                    .child(div().min_w_0().flex_1().child(search_input)),
            )
            .child(
                div()
                    .id("composer-wf-switcher-scroll")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .child(list),
            )
            .child(
                row()
                    .px(px(8.))
                    .pt(px(6.))
                    .pb(px(4.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_between()
                    .child(
                        row()
                            .id("composer-wf-new")
                            .h(px(24.))
                            .px(px(6.))
                            .gap(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_workflow_draft_from_composer(false, window, cx);
                            }))
                            .child(icon("Add01Icon", 12.5, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("New workflow", "新建工作流")),
                            ),
                    )
                    .child(
                        row()
                            .id("composer-wf-market")
                            .h(px(24.))
                            .px(px(6.))
                            .gap(px(3.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_marketplace_workflows(None, window, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .child(t.tr("Marketplace", "全部市场")),
                            )
                            .child(icon("ArrowRight01Icon", 12., t.c("control-on"))),
                    ),
            );

        self.render_popup_surface(
            ComposerMenu::Workflow,
            "composer-menu-workflow",
            Anchor::BottomLeft,
            pop_w,
            panel,
            cx,
        )
        .into_any_element()
    }

    fn render_live_workflow_switcher_popover(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let pop_w = (width - 12.).clamp(236., 412.);
        let current = self.active_workflow_selection();
        let query = self
            .composer
            .wf_search
            .read(cx)
            .value()
            .trim()
            .to_lowercase();

        let usable = self.live_workflows.usable_workflows();
        let ordered = sort_live_workflow_indices(&usable, &self.composer.wf_recent_ids);
        let filtered: Vec<usize> = ordered
            .into_iter()
            .filter(|&idx| {
                if query.is_empty() {
                    return true;
                }
                let wf = usable[idx];
                let chain = live_step_chain_summary(wf);
                wf.name.to_lowercase().contains(&query)
                    || wf.description.to_lowercase().contains(&query)
                    || chain.to_lowercase().contains(&query)
            })
            .collect();

        let show_ai = query.is_empty()
            || ["ai", "draft", "auto", "plan", "草稿", "规划", "自动"]
                .iter()
                .any(|kw| kw.contains(query.as_str()) || query.contains(kw));

        let mut list = col().gap(px(2.)).p(px(2.));

        if !self.live_workflows.is_loaded() {
            list = list.child(
                div()
                    .px(px(8.))
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Loading workflows…", "正在加载工作流…")),
            );
        } else if !filtered.is_empty() {
            list = list.child(
                row()
                    .px(px(8.))
                    .py(px(4.))
                    .justify_between()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("My workflows", "我的工作流"))
                    .child(filtered.len().to_string()),
            );
            for (row_i, wf_idx) in filtered.iter().copied().enumerate() {
                let wf = usable[wf_idx];
                let wf_id = wf.id.clone();
                let wf_id_edit = wf.id.clone();
                let wf_name = wf.name.clone();
                let read_only = wf.read_only;
                let selected =
                    matches!(&current, Some(WorkflowSelection::Library(id)) if id == &wf.id);
                let step_count = wf.steps.len().max(wf.step_count);
                let chain = live_step_chain_summary(wf);

                list = list.child(
                    row()
                        .id(("composer-wf-live-pick-row", row_i))
                        .px(px(6.))
                        .py(px(5.))
                        .gap(px(6.))
                        .rounded(px(8.))
                        .when(selected, |d| d.bg(t.c("control-on-tint")))
                        .when(!selected, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                        .child(
                            row()
                                .id(("composer-wf-live-pick", row_i))
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_workflow_selection(Some(WorkflowSelection::Library(
                                        wf_id.clone(),
                                    )));
                                    this.composer.open_menu = None;
                                    this.composer.focus(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    row()
                                        .size(px(26.))
                                        .rounded(px(7.))
                                        .justify_center()
                                        .flex_shrink_0()
                                        .bg(if selected {
                                            t.c("control-on").opacity(0.14)
                                        } else {
                                            t.c("bg-subtle")
                                        })
                                        .child(icon(
                                            "FlowIcon",
                                            13.,
                                            if selected {
                                                t.c("control-on")
                                            } else {
                                                t.c("text-secondary")
                                            },
                                        )),
                                )
                                .child(
                                    col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-primary"))
                                                .truncate()
                                                .child(wf_name),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .truncate()
                                                .child(chain),
                                        ),
                                )
                                .child(
                                    row()
                                        .flex_shrink_0()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(t.c("text-tertiary"))
                                                .child(if t.zh {
                                                    format!("{step_count} 步")
                                                } else {
                                                    format!("{step_count} steps")
                                                }),
                                        )
                                        .when(selected, |d| {
                                            d.child(icon("Tick02Icon", 13., t.c("control-on")))
                                        }),
                                ),
                        )
                        .when(!read_only, |d| {
                            d.child(
                                row()
                                    .id(("composer-wf-live-edit", row_i))
                                    .h(px(24.))
                                    .px(px(7.))
                                    .gap(px(3.))
                                    .flex_shrink_0()
                                    .rounded(px(6.))
                                    .bg(t.c("bg-subtle"))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-selected")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.preserve_draft_for_navigation(cx);
                                        this.composer.open_menu = None;
                                        this.open_live_workflows(window, cx);
                                        this.open_live_workflow_edit(
                                            wf_id_edit.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(icon("PencilEdit02Icon", 11., t.c("text-secondary")))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr("Edit", "编排")),
                                    ),
                            )
                        }),
                );
            }
        }

        if show_ai {
            let ai_active = matches!(current, Some(WorkflowSelection::AiDraft));
            if !filtered.is_empty() {
                list = list.child(div().my(px(2.)).h(px(1.)).bg(t.c("border-subtle")));
            }
            list = list.child(
                row()
                    .id("composer-wf-live-pick-ai")
                    .px(px(6.))
                    .py(px(6.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(ai_active, |d| d.bg(t.c("control-on-tint")))
                    .when(!ai_active, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_workflow_selection(Some(WorkflowSelection::AiDraft));
                        this.composer.open_menu = None;
                        this.composer.focus(window, cx);
                        cx.notify();
                    }))
                    .child(
                        row()
                            .size(px(26.))
                            .rounded(px(7.))
                            .justify_center()
                            .flex_shrink_0()
                            .bg(t.c("agent-violet").opacity(0.14))
                            .child(icon("SparklesIcon", 13., t.c("agent-violet"))),
                    )
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(t.tr("Plan with AI", "AI 规划工作流")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .truncate()
                                    .child(t.tr(
                                        "Generate an editable workflow YAML from your prompt",
                                        "根据输入需求通过主机 AI 生成可编辑工作流 YAML",
                                    )),
                            ),
                    )
                    .when(ai_active, |d| {
                        d.child(icon("Tick02Icon", 13., t.c("control-on")))
                    }),
            );
        }

        if self.live_workflows.is_loaded() && filtered.is_empty() && !show_ai {
            list = list.child(
                div()
                    .px(px(8.))
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No matching workflows.", "没有匹配的工作流。")),
            );
        }

        let search_input = Input::new(&self.composer.wf_search)
            .xsmall()
            .appearance(false)
            .bordered(false)
            .w_full()
            .text_size(px(12.5))
            .text_color(t.c("text-primary"));

        let panel = col()
            .gap(px(2.))
            .child(
                row()
                    .h(px(32.))
                    .px(px(8.))
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon("Search01Icon", 13.5, t.c("text-tertiary")))
                    .child(div().min_w_0().flex_1().child(search_input)),
            )
            .child(
                div()
                    .id("composer-wf-live-switcher-scroll")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .child(list),
            )
            .child(
                row()
                    .px(px(8.))
                    .pt(px(6.))
                    .pb(px(4.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .justify_between()
                    .child(
                        row()
                            .id("composer-wf-live-new")
                            .h(px(24.))
                            .px(px(6.))
                            .gap(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.preserve_draft_for_navigation(cx);
                                this.composer.open_menu = None;
                                this.open_live_workflow_new(window, cx);
                            }))
                            .child(icon("Add01Icon", 12.5, t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("New workflow", "新建工作流")),
                            ),
                    )
                    .child(
                        row()
                            .id("composer-wf-live-library")
                            .h(px(24.))
                            .px(px(6.))
                            .gap(px(3.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let raw = this.preserve_draft_for_navigation(cx);
                                let proj = this
                                    .sessions
                                    .get(this.active)
                                    .map(|s| s.project.trim().to_owned())
                                    .unwrap_or_default();
                                this.composer.open_menu = None;
                                this.open_live_workflows_from_session(proj, raw, window, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .child(t.tr("Workflow library", "工作流库")),
                            )
                            .child(icon("ArrowRight01Icon", 12., t.c("control-on"))),
                    ),
            );

        self.render_popup_surface(
            ComposerMenu::Workflow,
            "composer-menu-workflow",
            Anchor::BottomLeft,
            pop_w,
            panel,
            cx,
        )
    }

    pub(super) fn render_workflow_launch_area(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let selection = self.active_workflow_selection();
        let viewport_h = window.viewport_size().height.as_f32();
        let avail_h = workflow_below_budget(
            viewport_h,
            selection.is_some(),
            !self.composer.drafts.current.attachments.is_empty(),
        );
        let compact_v = avail_h < 185.;
        let two_cols = width >= 440.;

        let content: Div = if self.live.is_some() {
            match selection {
                None | Some(WorkflowSelection::Market { .. }) => {
                    self.render_live_workflow_gallery(width, two_cols, compact_v, cx)
                }
                Some(WorkflowSelection::AiDraft) => {
                    self.render_live_workflow_draft_card(compact_v, cx)
                }
                Some(WorkflowSelection::Library(wf_id)) => {
                    self.render_live_workflow_blueprint_card(&wf_id, compact_v, cx)?
                }
            }
        } else {
            match selection {
                None => self.render_workflow_gallery(width, two_cols, compact_v, cx),
                Some(WorkflowSelection::AiDraft) => self.render_workflow_draft_card(compact_v, cx),
                Some(WorkflowSelection::Library(wf_id)) => self.render_workflow_blueprint_card(
                    &wf_id,
                    None,
                    WorkflowEntryOrigin::MarketplaceDirectory,
                    compact_v,
                    cx,
                )?,
                Some(WorkflowSelection::Market {
                    item_id,
                    workflow_id,
                }) => {
                    if let Some(wf_id) = workflow_id {
                        self.render_workflow_blueprint_card(
                            &wf_id,
                            Some(&item_id),
                            WorkflowEntryOrigin::MarketplaceItem(item_id.clone()),
                            compact_v,
                            cx,
                        )?
                    } else {
                        let item = self.catalog.market_items.iter().find(|m| m.id == item_id)?;
                        let detail_id = item.id.to_owned();
                        col()
                            .w_full()
                            .p(px(12.))
                            .gap(px(8.))
                            .rounded(px(14.))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .truncate()
                                            .child(item.name(t)),
                                    )
                                    .child(
                                        row()
                                            .id("composer-wf-open-market-item")
                                            .h(px(24.))
                                            .px(px(8.))
                                            .rounded(px(6.))
                                            .bg(t.c("bg-subtle"))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_marketplace_workflows(
                                                    Some(&detail_id),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("control-on"))
                                                    .child(
                                                        t.tr("View in Marketplace", "在市场中查看"),
                                                    ),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .child(item.desc(t)),
                            )
                    }
                }
            }
        };

        Some(
            div()
                .id("composer-wf-launch-scroll")
                .w_full()
                .mt(px(if compact_v { 8. } else { 12. }))
                .max_h(px(avail_h))
                .overflow_y_scroll()
                .child(content)
                .into_any_element(),
        )
    }

    fn render_workflow_gallery(
        &self,
        width: f32,
        two_cols: bool,
        compact_v: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let ordered = sort_workflow_indices(&self.catalog.workflows, &self.composer.wf_recent_ids);
        let total = ordered.len();
        let switcher_open = self.composer.open_menu == Some(ComposerMenu::Workflow);
        let card_py = if compact_v { 8. } else { 10. };

        let header = row()
            .w_full()
            .px(px(2.))
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .truncate()
                    .child(if total > 0 {
                        t.tr("Start from a workflow", "从工作流开始")
                    } else {
                        t.tr("Get started with workflows", "开始使用工作流")
                    }),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .when(total > 0, |d| {
                        d.child(
                            div()
                                .relative()
                                .child(
                                    row()
                                        .id("composer-wf-all-btn")
                                        .h(px(22.))
                                        .px(px(6.))
                                        .gap(px(4.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .when(switcher_open, |b| b.bg(t.c("bg-hover")))
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                let opening = this.composer.open_menu
                                                    != Some(ComposerMenu::Workflow);
                                                this.toggle_composer_menu(
                                                    ComposerMenu::Workflow,
                                                    ev.position,
                                                    cx,
                                                );
                                                if opening {
                                                    this.composer.wf_search.update(
                                                        cx,
                                                        |state, cx| {
                                                            state.set_value(
                                                                String::new(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    );
                                                }
                                            }),
                                        )
                                        .child(icon("Search01Icon", 11.5, t.c("text-tertiary")))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(if t.zh {
                                                    format!("全部 {total} 条")
                                                } else {
                                                    format!("All {total}")
                                                }),
                                        ),
                                )
                                .when(switcher_open, |b| {
                                    b.child(
                                        div().absolute().top_0().right_0().child(
                                            self.render_workflow_switcher_popover(width, cx),
                                        ),
                                    )
                                }),
                        )
                    })
                    .child(
                        row()
                            .id("composer-wf-go-market")
                            .h(px(22.))
                            .px(px(6.))
                            .gap(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_marketplace_workflows(None, window, cx);
                            }))
                            .child(icon("Store01Icon", 11.5, t.c("text-tertiary")))
                            .when(width >= 360., |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("Marketplace", "市场")),
                                )
                            }),
                    )
                    .child(
                        row()
                            .id("composer-wf-go-new")
                            .h(px(22.))
                            .px(px(6.))
                            .gap(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_workflow_draft_from_composer(false, window, cx);
                            }))
                            .child(icon("Add01Icon", 11.5, t.c("text-tertiary")))
                            .when(width >= 340., |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("New", "新建")),
                                )
                            }),
                    ),
            );

        let ai_card = row()
            .id("composer-wf-card-ai")
            .flex_1()
            .min_w_0()
            .items_start()
            .px(px(12.))
            .py(px(card_py))
            .gap(px(10.))
            .rounded(px(13.))
            .bg(t.c("bg-surface"))
            .shadow(inset_ring(t.c("border-subtle")))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_workflow_selection(Some(WorkflowSelection::AiDraft));
                this.composer.focus(window, cx);
                cx.notify();
            }))
            .child(
                row()
                    .size(px(30.))
                    .mt(px(1.))
                    .rounded(px(8.))
                    .justify_center()
                    .flex_shrink_0()
                    .bg(t.c("agent-violet").opacity(0.12))
                    .child(icon("SparklesIcon", 14.5, t.c("agent-violet"))),
            )
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(2.))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(t.tr("Draft from prompt", "按需求生成草稿")),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(t.c("agent-violet").opacity(0.11))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("agent-violet"))
                                    .child(t.tr("Preview", "本地预览")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(t.c("text-secondary"))
                            .truncate()
                            .child(t.tr(
                                "Opens an editable local flowchart draft in Workflow Studio",
                                "在本地编排器中生成可编辑的流程图草稿供确认",
                            )),
                    ),
            )
            .into_any_element();

        let tones = [t.c("control-on"), t.c("usage-green"), t.c("send")];
        let mut cards: Vec<AnyElement> = Vec::with_capacity(4);
        cards.push(ai_card);

        for (slot, wf_idx) in ordered.into_iter().take(3).enumerate() {
            let wf = &self.catalog.workflows[wf_idx];
            let wf_id = wf.id.clone();
            let count = wf.steps.len();
            let chain = step_chain_summary(wf, t);
            let tone = tones[slot % tones.len()];

            cards.push(
                row()
                    .id(("composer-wf-card", slot))
                    .flex_1()
                    .min_w_0()
                    .items_start()
                    .px(px(12.))
                    .py(px(card_py))
                    .gap(px(10.))
                    .rounded(px(13.))
                    .bg(t.c("bg-surface"))
                    .shadow(inset_ring(t.c("border-subtle")))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_workflow_selection(Some(WorkflowSelection::Library(
                            wf_id.clone(),
                        )));
                        this.composer.focus(window, cx);
                        cx.notify();
                    }))
                    .child(
                        row()
                            .size(px(30.))
                            .mt(px(1.))
                            .rounded(px(8.))
                            .justify_center()
                            .flex_shrink_0()
                            .bg(tone.opacity(0.12))
                            .child(icon("FlowIcon", 14.5, tone)),
                    )
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(2.))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .truncate()
                                            .child(wf.name(t).to_owned()),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded_full()
                                            .flex_shrink_0()
                                            .bg(t.c("bg-subtle"))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-tertiary"))
                                            .child(if t.zh {
                                                format!("{count} 步")
                                            } else {
                                                format!("{count} steps")
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .line_height(px(16.))
                                    .text_color(t.c("text-secondary"))
                                    .truncate()
                                    .child(chain),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let grid = if two_cols {
            let mut rows = col().w_full().gap(px(8.));
            let mut iter = cards.into_iter();
            while let Some(first) = iter.next() {
                let mut pair = row().w_full().gap(px(8.)).child(first);
                if let Some(second) = iter.next() {
                    pair = pair.child(second);
                } else {
                    pair = pair.child(div().flex_1());
                }
                rows = rows.child(pair);
            }
            rows
        } else {
            col().w_full().gap(px(8.)).children(cards)
        };

        col().w_full().gap(px(8.)).child(header).child(grid)
    }

    fn render_workflow_draft_card(&self, compact_v: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let review_on = self.composer.wf_pref_review;
        let parallel_on = self.composer.wf_pref_parallel;
        let thumb_border = t
            .c("composer-border")
            .opacity(if t.dark { 0.85 } else { 0.65 });

        col()
            .w_full()
            .p(px(if compact_v { 10. } else { 14. }))
            .gap(px(if compact_v { 8. } else { 10. }))
            .rounded(px(14.))
            .bg(t.c("bg-surface"))
            .shadow(inset_ring(t.c("border-subtle")))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(6.))
                            .min_w_0()
                            .child(icon("SparklesIcon", 13.5, t.c("agent-violet")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(t.tr(
                                        "Draft a local workflow in Studio",
                                        "在本地编排器中起草工作流",
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(4.))
                            .flex_wrap()
                            .child(
                                row()
                                    .id("composer-wf-pref-review")
                                    .h(px(24.))
                                    .px(px(8.))
                                    .gap(px(4.))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .when(review_on, |d| {
                                        d.bg(t.c("bg-app"))
                                            .border_1()
                                            .border_color(thumb_border)
                                    })
                                    .when(!review_on, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.composer.wf_pref_review =
                                            !this.composer.wf_pref_review;
                                        cx.notify();
                                    }))
                                    .child(icon(
                                        "UserIcon",
                                        11.,
                                        if review_on {
                                            t.c("text-primary")
                                        } else {
                                            t.c("text-tertiary")
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(if review_on {
                                                t.c("text-primary")
                                            } else {
                                                t.c("text-tertiary")
                                            })
                                            .child(t.tr("Human review gate", "关键处人工确认")),
                                    ),
                            )
                            .child(
                                row()
                                    .id("composer-wf-pref-parallel")
                                    .h(px(24.))
                                    .px(px(8.))
                                    .gap(px(4.))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .when(parallel_on, |d| {
                                        d.bg(t.c("bg-app"))
                                            .border_1()
                                            .border_color(thumb_border)
                                    })
                                    .when(!parallel_on, |d| d.hover(|s| s.bg(t.c("bg-hover"))))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.composer.wf_pref_parallel =
                                            !this.composer.wf_pref_parallel;
                                        cx.notify();
                                    }))
                                    .child(icon(
                                        "FlowIcon",
                                        11.,
                                        if parallel_on {
                                            t.c("text-primary")
                                        } else {
                                            t.c("text-tertiary")
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(if parallel_on {
                                                t.c("text-primary")
                                            } else {
                                                t.c("text-tertiary")
                                            })
                                            .child(t.tr("Parallel steps", "允许并行拆步")),
                                    ),
                            ),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Local preview mode: turns your prompt above into an editable workflow draft in Workflow Studio without calling a live AI model or agent-host.",
                                "本地预览模式：根据上方输入的描述在编排器中创建可编辑的工作流草稿，不调用真实 AI 模型或连接主机。",
                            )),
                    )
                    .child(
                        row()
                            .id("composer-wf-draft-open")
                            .h(px(28.))
                            .px(px(10.))
                            .gap(px(5.))
                            .flex_shrink_0()
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle"))
                            .shadow(inset_ring(t.c("border-subtle")))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_workflow_draft_from_composer(false, window, cx);
                            }))
                            .child(icon("PencilEdit02Icon", 12., t.c("text-primary")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Open draft editor", "打开草稿编排器")),
                            ),
                    ),
            )
    }

    fn render_workflow_blueprint_card(
        &self,
        wf_id: &str,
        market_item_id: Option<&str>,
        preview_origin: WorkflowEntryOrigin,
        compact_v: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let wf = self.catalog.workflows.iter().find(|w| w.id == wf_id)?;
        let step_count = wf.steps.len();
        let pauses = pause_gate_count(wf);
        let wf_id_edit = wf.id.clone();
        let wf_id_preview = wf.id.clone();

        let mut steps_col = col().w_full().gap(px(6.));
        for (idx, step) in wf.steps.iter().enumerate() {
            let is_gate =
                step.you_see_it || matches!(step.mode, StepMode::Input | StepMode::Collab);
            let step_id = step.id.clone();
            let wf_for_step = wf.id.clone();

            steps_col = steps_col.child(
                row()
                    .id(("composer-wf-step", idx))
                    .w_full()
                    .px(px(10.))
                    .py(px(if compact_v { 6. } else { 8. }))
                    .gap(px(10.))
                    .rounded(px(10.))
                    .bg(if is_gate {
                        t.c("bg-subtle")
                    } else {
                        t.c("bg-app")
                    })
                    .shadow(inset_ring(if is_gate {
                        t.c("border-default")
                    } else {
                        t.c("border-subtle")
                    }))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_existing_workflow_editor(
                            &wf_for_step,
                            Some(&step_id),
                            window,
                            cx,
                        );
                    }))
                    .child(
                        row()
                            .size(px(22.))
                            .rounded_full()
                            .justify_center()
                            .flex_shrink_0()
                            .bg(if is_gate {
                                t.c("fill-ink")
                            } else {
                                t.c("bg-subtle")
                            })
                            .child(if is_gate {
                                icon("UserIcon", 11.5, t.c("shell-on-ink")).into_any_element()
                            } else {
                                icon(step.agent_mark, 12.5, agent_mark_color(step.agent_mark, t))
                                    .into_any_element()
                            }),
                    )
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(1.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .truncate()
                                            .child(format!("{}. {}", idx + 1, step.name(t))),
                                    )
                                    .child(
                                        div()
                                            .px(px(5.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .flex_shrink_0()
                                            .bg(t.c("bg-subtle"))
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(step.mode.label(t)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .truncate()
                                    .child(if is_gate {
                                        format!(
                                            "{} · {}",
                                            step.agent_label(t),
                                            t.tr("Pauses for your review", "暂停等你确认")
                                        )
                                    } else {
                                        step.agent_label(t).to_owned()
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(step.output.label(t)),
                    ),
            );
        }

        let summary_text = if t.zh {
            if pauses > 0 {
                format!("执行蓝图 · {step_count} 步 · {pauses} 处人工确认")
            } else {
                format!("执行蓝图 · {step_count} 步")
            }
        } else if pauses > 0 {
            format!("Execution blueprint · {step_count} steps · {pauses} pause")
        } else {
            format!("Execution blueprint · {step_count} steps")
        };

        Some(
            col()
                .w_full()
                .p(px(if compact_v { 10. } else { 12. }))
                .gap(px(8.))
                .rounded(px(14.))
                .bg(t.c("bg-surface"))
                .shadow(inset_ring(t.c("border-subtle")))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(6.))
                                .child(icon("FlowIcon", 13., t.c("control-on")))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-secondary"))
                                        .truncate()
                                        .child(summary_text),
                                )
                                .when(market_item_id.is_some(), |d| {
                                    d.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded_full()
                                            .flex_shrink_0()
                                            .bg(t.c("control-on-tint"))
                                            .text_size(px(10.5))
                                            .text_color(t.c("control-on"))
                                            .child(t.tr("Template", "市场模板")),
                                    )
                                }),
                        )
                        .child(
                            row()
                                .flex_shrink_0()
                                .gap(px(4.))
                                .child(
                                    row()
                                        .id("composer-wf-blueprint-edit")
                                        .h(px(24.))
                                        .px(px(8.))
                                        .gap(px(4.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_existing_workflow_editor(
                                                &wf_id_edit,
                                                None,
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(icon(
                                            "PencilEdit02Icon",
                                            11.5,
                                            t.c("text-secondary"),
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("text-secondary"))
                                                .child(t.tr("Edit", "编排")),
                                        ),
                                )
                                .child(
                                    row()
                                        .id("composer-wf-blueprint-preview")
                                        .h(px(24.))
                                        .px(px(8.))
                                        .gap(px(4.))
                                        .rounded(px(6.))
                                        .bg(t.c("bg-subtle"))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_existing_workflow_preview(
                                                &wf_id_preview,
                                                preview_origin.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(icon("PlayIcon", 11.5, t.c("control-on")))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("control-on"))
                                                .child(t.tr("Preview flow", "预览流程图")),
                                        ),
                                ),
                        ),
                )
                .child(steps_col),
        )
    }

    fn render_live_workflow_gallery(
        &self,
        width: f32,
        two_cols: bool,
        compact_v: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(error) = self.render_composer_workflow_load_error(cx) {
            return error;
        }
        let t = self.theme;
        let usable = self.live_workflows.usable_workflows();
        let ordered = sort_live_workflow_indices(&usable, &self.composer.wf_recent_ids);
        let total = ordered.len();
        let switcher_open = self.composer.open_menu == Some(ComposerMenu::Workflow);
        let card_py = if compact_v { 8. } else { 10. };

        let header = row()
            .w_full()
            .px(px(2.))
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-tertiary"))
                    .truncate()
                    .child(if !self.live_workflows.is_loaded() {
                        t.tr("Loading workflows…", "正在加载工作流…")
                    } else if total > 0 {
                        t.tr("Start from a workflow", "从工作流开始")
                    } else {
                        t.tr("Get started with workflows", "开始使用工作流")
                    }),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .when(total > 0, |d| {
                        d.child(
                            div()
                                .relative()
                                .child(
                                    row()
                                        .id("composer-wf-live-all-btn")
                                        .h(px(22.))
                                        .px(px(6.))
                                        .gap(px(4.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .when(switcher_open, |b| b.bg(t.c("bg-hover")))
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                                cx.stop_propagation();
                                                let opening = this.composer.open_menu
                                                    != Some(ComposerMenu::Workflow);
                                                this.toggle_composer_menu(
                                                    ComposerMenu::Workflow,
                                                    ev.position,
                                                    cx,
                                                );
                                                if opening {
                                                    this.composer.wf_search.update(
                                                        cx,
                                                        |state, cx| {
                                                            state.set_value(
                                                                String::new(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    );
                                                }
                                            }),
                                        )
                                        .child(icon("Search01Icon", 11.5, t.c("text-tertiary")))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(if t.zh {
                                                    format!("全部 {total} 条")
                                                } else {
                                                    format!("All {total}")
                                                }),
                                        ),
                                )
                                .when(switcher_open, |b| {
                                    b.child(div().absolute().top_0().right_0().child(
                                        self.render_live_workflow_switcher_popover(width, cx),
                                    ))
                                }),
                        )
                    })
                    .child(
                        row()
                            .id("composer-wf-live-go-library")
                            .h(px(22.))
                            .px(px(6.))
                            .gap(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let raw = this.preserve_draft_for_navigation(cx);
                                let proj = this
                                    .sessions
                                    .get(this.active)
                                    .map(|s| s.project.trim().to_owned())
                                    .unwrap_or_default();
                                this.composer.open_menu = None;
                                this.open_live_workflows_from_session(proj, raw, window, cx);
                            }))
                            .child(icon("FlowIcon", 11.5, t.c("text-tertiary")))
                            .when(width >= 360., |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("Library", "工作流库")),
                                )
                            }),
                    )
                    .child(
                        row()
                            .id("composer-wf-live-go-new")
                            .h(px(22.))
                            .px(px(6.))
                            .gap(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.preserve_draft_for_navigation(cx);
                                this.composer.open_menu = None;
                                this.open_live_workflow_new(window, cx);
                            }))
                            .child(icon("Add01Icon", 11.5, t.c("text-tertiary")))
                            .when(width >= 340., |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("New", "新建")),
                                )
                            }),
                    ),
            );

        let ai_card = row()
            .id("composer-wf-live-card-ai")
            .flex_1()
            .min_w_0()
            .items_start()
            .px(px(12.))
            .py(px(card_py))
            .gap(px(10.))
            .rounded(px(13.))
            .bg(t.c("bg-surface"))
            .shadow(inset_ring(t.c("border-subtle")))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_workflow_selection(Some(WorkflowSelection::AiDraft));
                this.composer.focus(window, cx);
                cx.notify();
            }))
            .child(
                row()
                    .size(px(30.))
                    .mt(px(1.))
                    .rounded(px(8.))
                    .justify_center()
                    .flex_shrink_0()
                    .bg(t.c("agent-violet").opacity(0.12))
                    .child(icon("SparklesIcon", 14.5, t.c("agent-violet"))),
            )
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(2.))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(t.tr("Plan with AI", "AI 规划工作流")),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(t.c("agent-violet").opacity(0.11))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("agent-violet"))
                                    .child(t.tr("AI", "AI 规划")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(t.c("text-secondary"))
                            .truncate()
                            .child(t.tr(
                                "Describe your task and generate an editable workflow YAML",
                                "输入目标，由主机 AI 生成可编辑的工作流 YAML",
                            )),
                    ),
            )
            .into_any_element();

        let tones = [t.c("control-on"), t.c("usage-green"), t.c("send")];
        let mut cards: Vec<AnyElement> = Vec::with_capacity(4);
        cards.push(ai_card);

        for (slot, wf_idx) in ordered.into_iter().take(3).enumerate() {
            let wf = usable[wf_idx];
            let wf_id = wf.id.clone();
            let wf_name = wf.name.clone();
            let count = wf.steps.len().max(wf.step_count);
            let chain = live_step_chain_summary(wf);
            let tone = tones[slot % tones.len()];

            cards.push(
                row()
                    .when(slot == 0, |d| {
                        crate::ui::test_target(d, "composer-workflow-first")
                    })
                    .id(("composer-wf-live-card", slot))
                    .role(gpui::Role::Button)
                    .aria_label(wf_name.clone())
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("control-on"))))
                    .flex_1()
                    .min_w_0()
                    .items_start()
                    .px(px(12.))
                    .py(px(card_py))
                    .gap(px(10.))
                    .rounded(px(13.))
                    .bg(t.c("bg-surface"))
                    .shadow(inset_ring(t.c("border-subtle")))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_workflow_selection(Some(WorkflowSelection::Library(
                            wf_id.clone(),
                        )));
                        this.composer.focus(window, cx);
                        cx.notify();
                    }))
                    .child(
                        row()
                            .size(px(30.))
                            .mt(px(1.))
                            .rounded(px(8.))
                            .justify_center()
                            .flex_shrink_0()
                            .bg(tone.opacity(0.12))
                            .child(icon("FlowIcon", 14.5, tone)),
                    )
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(2.))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .truncate()
                                            .child(wf_name),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded_full()
                                            .flex_shrink_0()
                                            .bg(t.c("bg-subtle"))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-tertiary"))
                                            .child(if t.zh {
                                                format!("{count} 步")
                                            } else {
                                                format!("{count} steps")
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .line_height(px(16.))
                                    .text_color(t.c("text-secondary"))
                                    .truncate()
                                    .child(chain),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let grid = if two_cols {
            let mut rows = col().w_full().gap(px(8.));
            let mut iter = cards.into_iter();
            while let Some(first) = iter.next() {
                let mut pair = row().w_full().gap(px(8.)).child(first);
                if let Some(second) = iter.next() {
                    pair = pair.child(second);
                } else {
                    pair = pair.child(div().flex_1());
                }
                rows = rows.child(pair);
            }
            rows
        } else {
            col().w_full().gap(px(8.)).children(cards)
        };

        col().w_full().gap(px(8.)).child(header).child(grid)
    }

    fn render_live_workflow_draft_card(&self, compact_v: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let project = &self.sessions[self.active].project;
        let planning = self
            .live_workflows
            .planning_for_composer(self.active, project);
        let has_plan_yaml = self.live_workflows.owns_composer_plan(self.active, project)
            && self.live_workflows.last_plan_yaml().is_some();
        let plan_summary = self
            .live_workflows
            .last_plan_summary()
            .filter(|_| has_plan_yaml)
            .map(str::to_owned);

        let mut card = col()
            .w_full()
            .p(px(if compact_v { 10. } else { 14. }))
            .gap(px(if compact_v { 8. } else { 10. }))
            .rounded(px(14.))
            .bg(t.c("bg-surface"))
            .shadow(inset_ring(t.c("border-subtle")))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(6.))
                            .min_w_0()
                            .child(icon("SparklesIcon", 13.5, t.c("agent-violet")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(if planning {
                                        t.tr("Planning workflow with AI…", "正在由 AI 规划工作流…")
                                    } else {
                                        t.tr("AI workflow planner", "AI 工作流规划")
                                    }),
                            ),
                    )
                    .when(planning, |d| {
                        d.child(
                            row()
                                .id("composer-wf-live-plan-cancel")
                                .h(px(24.))
                                .px(px(8.))
                                .gap(px(4.))
                                .rounded(px(6.))
                                .bg(t.c("bg-subtle"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_live_workflow_plan(cx);
                                }))
                                .child(icon("Cancel01Icon", 11.5, t.c("text-secondary")))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-secondary"))
                                        .child(t.tr("Cancel", "取消")),
                                ),
                        )
                    }),
            );

        if let Some(summary) = plan_summary {
            card = card.child(
                div()
                    .w_full()
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(11.5))
                    .text_color(t.c("text-primary"))
                    .child(summary),
            );
        }

        card.child(
            row()
                .w_full()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(t.c("text-secondary"))
                        .child(if has_plan_yaml {
                            t.tr(
                                "Draft YAML ready. Open it in the editor to review, tweak, and save/approve, or send another prompt to refine it.",
                                "已生成工作流草稿 YAML。可打开编辑器审核、修改并保存审批，或继续发送要求迭代优化。",
                            )
                        } else {
                            t.tr(
                                "Submit your goal above to ask the local host AI planner to generate a workflow YAML draft.",
                                "在上方输入目标并提交，由本机主机 AI 规划器生成工作流 YAML 草稿。",
                            )
                        }),
                )
                .child(
                    row()
                        .id("composer-wf-live-open-editor")
                        .h(px(28.))
                        .px(px(10.))
                        .gap(px(5.))
                        .flex_shrink_0()
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .shadow(inset_ring(t.c("border-subtle")))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.preserve_draft_for_navigation(cx);
                            this.composer.open_menu = None;
                            this.open_live_workflow_plan_in_editor(window, cx);
                        }))
                        .child(icon("PencilEdit02Icon", 12., t.c("text-primary")))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(if has_plan_yaml {
                                    t.tr("Open generated YAML", "打开生成的 YAML")
                                } else {
                                    t.tr("Open YAML editor", "打开 YAML 编辑器")
                                }),
                        ),
                ),
        )
    }

    fn render_live_workflow_blueprint_card(
        &self,
        wf_id: &str,
        compact_v: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let wf = self.live_workflows.workflow_by_id(wf_id)?;
        let step_count = wf.steps.len().max(wf.step_count);
        let pauses = live_pause_gate_count(wf);
        let read_only = wf.read_only;
        let wf_id_edit = wf.id.clone();
        let wf_id_opts = wf.id.clone();

        let mut steps_col = col().w_full().gap(px(6.));
        for (idx, step) in wf.steps.iter().enumerate() {
            let is_gate = step.you_review || step.mode == "input" || step.mode == "collab";
            let step_name = step.name.clone();
            let mode_label = live_step_mode_label(&step.mode, &step.by, t);
            let hand_in = step.hand_in.clone();

            steps_col = steps_col.child(
                row()
                    .id(("composer-wf-live-step", idx))
                    .w_full()
                    .px(px(10.))
                    .py(px(if compact_v { 6. } else { 8. }))
                    .gap(px(10.))
                    .rounded(px(10.))
                    .bg(if is_gate {
                        t.c("bg-subtle")
                    } else {
                        t.c("bg-app")
                    })
                    .shadow(inset_ring(if is_gate {
                        t.c("border-default")
                    } else {
                        t.c("border-subtle")
                    }))
                    .child(
                        row()
                            .size(px(22.))
                            .rounded_full()
                            .justify_center()
                            .flex_shrink_0()
                            .bg(if is_gate {
                                t.c("fill-ink")
                            } else {
                                t.c("bg-subtle")
                            })
                            .child(if is_gate {
                                icon("UserIcon", 11.5, t.c("shell-on-ink")).into_any_element()
                            } else {
                                icon("BotIcon", 12.5, t.c("control-on")).into_any_element()
                            }),
                    )
                    .child(
                        col()
                            .min_w_0()
                            .flex_1()
                            .gap(px(1.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .truncate()
                                            .child(format!("{}. {}", idx + 1, step_name)),
                                    )
                                    .child(
                                        div()
                                            .px(px(5.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .flex_shrink_0()
                                            .bg(t.c("bg-subtle"))
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(mode_label),
                                    ),
                            )
                            .when(is_gate, |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .truncate()
                                        .child(t.tr("Pauses for your review", "暂停等你确认")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(hand_in),
                    ),
            );
        }

        let summary_text = if t.zh {
            if pauses > 0 {
                format!("执行蓝图 · {step_count} 步 · {pauses} 处人工确认")
            } else {
                format!("执行蓝图 · {step_count} 步")
            }
        } else if pauses > 0 {
            format!("Execution blueprint · {step_count} steps · {pauses} pause")
        } else {
            format!("Execution blueprint · {step_count} steps")
        };

        let role_check_box = self.live_workflows.composer_role_check(wf_id).map(|rc| {
            let has_missing = !rc.missing.is_empty();
            let mut box_el = col()
                .w_full()
                .p(px(10.))
                .gap(px(4.))
                .rounded(px(9.))
                .bg(if has_missing {
                    t.c("tone-red-fill")
                } else {
                    t.c("tone-amber-fill")
                })
                .border_1()
                .border_color(if has_missing {
                    t.c("tone-red-edge")
                } else {
                    t.c("tone-amber-edge")
                });
            for m in &rc.missing {
                let step_ids: Vec<&str> = m.steps.iter().map(|s| s.id.as_str()).collect();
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
                box_el = box_el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("tone-red"))
                        .child(detail),
                );
            }
            for u in &rc.unchecked {
                let host = u.host.as_deref().unwrap_or("local");
                let count = u.steps.len();
                box_el = box_el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("tone-amber"))
                        .child(if t.zh {
                            format!(
                                "未能检查主机 {host} 上的 {count} 个步骤角色（{}），再次点击启动可继续。",
                                u.why
                            )
                        } else {
                            format!(
                                "Could not verify {count} step role(s) on {host} ({}); click Start again to continue.",
                                u.why
                            )
                        }),
                );
            }
            box_el
        });

        Some(
            col()
                .w_full()
                .p(px(if compact_v { 10. } else { 12. }))
                .gap(px(8.))
                .rounded(px(14.))
                .bg(t.c("bg-surface"))
                .shadow(inset_ring(t.c("border-subtle")))
                .when_some(role_check_box, |d, box_el| d.child(box_el))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(6.))
                                .child(icon("FlowIcon", 13., t.c("control-on")))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-secondary"))
                                        .truncate()
                                        .child(summary_text),
                                ),
                        )
                        .child(
                            row()
                                .flex_shrink_0()
                                .gap(px(4.))
                                .when(!read_only, |d| {
                                    d.child(
                                        row()
                                            .id("composer-wf-live-blueprint-edit")
                                            .h(px(24.))
                                            .px(px(8.))
                                            .gap(px(4.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(t.c("bg-hover")))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.preserve_draft_for_navigation(cx);
                                                this.composer.open_menu = None;
                                                this.open_live_workflows(window, cx);
                                                this.open_live_workflow_edit(
                                                    wf_id_edit.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(icon(
                                                "PencilEdit02Icon",
                                                11.5,
                                                t.c("text-secondary"),
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("text-secondary"))
                                                    .child(t.tr("Edit", "编排")),
                                            ),
                                    )
                                })
                                .child(
                                    row()
                                        .id("composer-wf-live-blueprint-options")
                                        .h(px(24.))
                                        .px(px(8.))
                                        .gap(px(4.))
                                        .rounded(px(6.))
                                        .bg(t.c("bg-subtle"))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let raw = this.preserve_draft_for_navigation(cx);
                                            let proj = this
                                                .sessions
                                                .get(this.active)
                                                .map(|s| s.project.trim().to_owned())
                                                .unwrap_or_default();
                                            this.composer.open_menu = None;
                                            this.open_live_workflows_from_session(
                                                proj, raw, window, cx,
                                            );
                                            this.open_live_workflow_start(
                                                wf_id_opts.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(icon("Settings01Icon", 11.5, t.c("control-on")))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.c("control-on"))
                                                .child(t.tr("Start options", "启动选项")),
                                        ),
                                ),
                        ),
                )
                .child(steps_col),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::data::initial_workflows;

    #[test]
    fn small_window_budget_stays_positive_and_bounded() {
        let small_gallery = workflow_below_budget(600., false, false);
        let small_cap = workflow_below_budget(600., true, true);
        let roomy = workflow_below_budget(820., false, false);
        assert!((92. ..220.).contains(&small_gallery));
        assert!((92. ..=small_gallery).contains(&small_cap));
        assert!(roomy > small_gallery);
    }

    #[test]
    fn recent_workflows_sort_ahead_of_unpicked_entries() {
        let wfs = initial_workflows();
        assert!(wfs.len() >= 2);
        let last_id = wfs.last().unwrap().id.clone();
        let sorted = sort_workflow_indices(&wfs, &[last_id]);
        assert_eq!(sorted[0], wfs.len() - 1);
    }

    #[test]
    fn live_workflows_sort_chain_and_pause_counts_accurately() {
        let a: WireWorkflowItem = serde_json::from_value(serde_json::json!({
            "id": "wf-a",
            "name": "Alpha",
            "shortName": null,
            "description": "First flow",
            "when": null,
            "format": 2,
            "source": "user",
            "readOnly": false,
            "removable": true,
            "pluginName": null,
            "approval": "approved",
            "enabled": true,
            "usable": true,
            "stepCount": 2,
            "sendBackLimit": null,
            "maxRounds": null,
            "maxDurationMinutes": null,
            "problems": [],
            "steps": [
                { "id": "s1", "name": "Plan", "mode": "review", "by": "agent", "handIn": "document", "youReview": true, "role": null, "hint": null, "outcomes": [], "pin": null },
                { "id": "s2", "name": "Build", "mode": "auto", "by": "agent", "handIn": "code", "youReview": false, "role": null, "hint": null, "outcomes": [], "pin": null }
            ]
        }))
        .unwrap();
        let b: WireWorkflowItem = serde_json::from_value(serde_json::json!({
            "id": "wf-b",
            "name": "Beta",
            "shortName": null,
            "description": "Second flow",
            "when": null,
            "format": 2,
            "source": "user",
            "readOnly": false,
            "removable": true,
            "pluginName": null,
            "approval": "approved",
            "enabled": true,
            "usable": true,
            "stepCount": 0,
            "sendBackLimit": null,
            "maxRounds": null,
            "maxDurationMinutes": null,
            "problems": [],
            "steps": []
        }))
        .unwrap();
        let refs = vec![&a, &b];
        assert_eq!(
            sort_live_workflow_indices(&refs, &["wf-b".to_string()]),
            vec![1, 0]
        );
        assert_eq!(live_step_chain_summary(&a), "Plan → Build");
        assert_eq!(live_step_chain_summary(&b), "Second flow");
        assert_eq!(live_pause_gate_count(&a), 1);
        assert_eq!(live_pause_gate_count(&b), 0);
    }
}
