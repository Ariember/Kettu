pub(crate) mod data;
mod draft;
mod market;
pub(crate) use market::rail::MarketLayout;
mod market_detail;
mod routines;
pub(crate) mod widgets;
mod workflows;

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Focusable, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use market::rail::RailMode;

use crate::catalog::data::{
    MarketItem, MarketKind, RoutineItem, WorkflowDoc, initial_market_items, initial_routines,
    initial_workflows,
};
use crate::catalog::routines::default_new_routine_draft;
use crate::ui::Theme;
use crate::{Page, Workbench};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarketSpace {
    Discover,
    Installed,
    Updates,
    Builtin,
    You,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MarketSort {
    #[default]
    Popular,
    Recent,
    Official,
    Az,
}

impl MarketSort {
    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Popular => t.tr("Popular", "热门"),
            Self::Recent => t.tr("Recently updated", "最近更新"),
            Self::Official => t.tr("Official first", "官方优先"),
            Self::Az => t.tr("A–Z", "按名称"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkillScenario {
    Docs,
    Frontend,
    Backend,
    Mobile,
    Dev,
    Security,
}

impl SkillScenario {
    pub(crate) const ALL: [Self; 6] = [
        Self::Docs,
        Self::Frontend,
        Self::Backend,
        Self::Mobile,
        Self::Dev,
        Self::Security,
    ];

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Docs => t.tr("Documents", "文档"),
            Self::Frontend => t.tr("Frontend", "前端"),
            Self::Backend => t.tr("Backend", "后端"),
            Self::Mobile => t.tr("Mobile", "移动"),
            Self::Dev => t.tr("Development", "开发"),
            Self::Security => t.tr("Security", "安全"),
        }
    }

    pub(crate) fn swatch_token(self) -> &'static str {
        match self {
            Self::Docs => "tile-sky",
            Self::Frontend => "tile-pink",
            Self::Backend => "tile-teal",
            Self::Mobile => "tile-cyan",
            Self::Dev => "tile-violet",
            Self::Security => "tile-amber",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum McpCategory {
    Development,
    Design,
    Data,
    Productivity,
    Bots,
}

impl McpCategory {
    pub(crate) const ALL: [Self; 5] = [
        Self::Development,
        Self::Design,
        Self::Data,
        Self::Productivity,
        Self::Bots,
    ];

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Development => t.tr("Development", "开发"),
            Self::Design => t.tr("Design", "设计"),
            Self::Data => t.tr("Data", "数据"),
            Self::Productivity => t.tr("Productivity", "效率"),
            Self::Bots => t.tr("Bots & alerts", "Bot 与提醒"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarketKindFilter {
    All,
    Plugins,
    Skills,
    Mcp,
    Workflows,
}

impl MarketKindFilter {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 5] = [
        Self::All,
        Self::Plugins,
        Self::Skills,
        Self::Mcp,
        Self::Workflows,
    ];

    pub(crate) fn matches(self, kind: MarketKind) -> bool {
        match self {
            Self::All => true,
            Self::Plugins => kind == MarketKind::Plugin,
            Self::Skills => kind == MarketKind::Skill,
            Self::Mcp => kind == MarketKind::Mcp,
            Self::Workflows => kind == MarketKind::Workflow,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("All", "全部"),
            Self::Plugins => t.tr("Plugins", "插件"),
            Self::Skills => t.tr("Skills", "技能"),
            Self::Mcp => t.tr("MCP servers", "MCP 服务器"),
            Self::Workflows => t.tr("Workflows", "工作流"),
        }
    }

    pub(crate) fn page_title(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("Discover", "发现"),
            _ => self.label(t),
        }
    }

    pub(crate) fn subtitle(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr(
                "Install once. Works in every agent on this computer.",
                "安装一次，这台电脑上的每个智能体都能使用。",
            ),
            Self::Plugins => t.tr(
                "Extensions that add messaging channels, tools, and integrations to every agent.",
                "为你的所有智能体增加消息频道、工具与集成能力的扩展。",
            ),
            Self::Skills => t.tr(
                "Reusable instructions and domain expertise your agents pick up automatically.",
                "你的智能体可以自动调用的可复用指令与领域经验。",
            ),
            Self::Mcp => t.tr(
                "Connect every agent to your repositories, issues, docs, and local tools.",
                "让每个智能体连接到你的代码库、问题追踪、文档和本机工具。",
            ),
            Self::Workflows => t.tr(
                "Repeatable multi-step routines with clear review and handoff checkpoints.",
                "包含清晰审批与交接节点的可复用多步骤工作流。",
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstalledFilter {
    All,
    Mcp,
    Skills,
    Workflows,
    Plugins,
    Themes,
    Cards,
    Builtin,
}

impl InstalledFilter {
    pub(crate) const CHIPS: [Self; 7] = [
        Self::Mcp,
        Self::Skills,
        Self::Workflows,
        Self::Plugins,
        Self::Themes,
        Self::Cards,
        Self::Builtin,
    ];

    #[cfg(test)]
    pub(crate) const ALL: [Self; 8] = [
        Self::All,
        Self::Mcp,
        Self::Skills,
        Self::Workflows,
        Self::Plugins,
        Self::Themes,
        Self::Cards,
        Self::Builtin,
    ];

    pub(crate) fn matches(self, kind: MarketKind) -> bool {
        match self {
            Self::All => true,
            Self::Plugins => kind == MarketKind::Plugin,
            Self::Skills => kind == MarketKind::Skill,
            Self::Mcp => kind == MarketKind::Mcp,
            Self::Workflows => kind == MarketKind::Workflow,
            Self::Themes | Self::Cards | Self::Builtin => false,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("All", "全部"),
            Self::Mcp => t.tr("MCP servers", "MCP 服务器"),
            Self::Skills => t.tr("Skills", "技能"),
            Self::Workflows => t.tr("Workflows", "工作流"),
            Self::Plugins => t.tr("Plugins", "插件"),
            Self::Themes => t.tr("Appearance", "外观"),
            Self::Cards => t.tr("Cards", "卡片"),
            Self::Builtin => t.tr("Built in", "Kettu 内置"),
        }
    }

    pub(crate) fn test_id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mcp => "mcp",
            Self::Skills => "skills",
            Self::Workflows => "workflows",
            Self::Plugins => "plugins",
            Self::Themes => "themes",
            Self::Cards => "cards",
            Self::Builtin => "builtin",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SmartAddKind {
    McpServer,
    GithubRepo,
    WorkflowDraft,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MarketSubView {
    Directory,
    #[allow(dead_code)]
    BuiltinKettu,
    ItemDetail(String),
    WorkflowEditor(String),
    WorkflowRunPreview(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorkflowEntryOrigin {
    MarketplaceDirectory,
    MarketplaceItem(String),
    Routines,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlowPreviewTab {
    Flowchart,
    Timeline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorViewMode {
    Visual,
    Split,
    Yaml,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InspectorTab {
    Step,
    Workflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoutineOwnerFilter {
    All,
    Standalone,
    Bot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RoutineSubView {
    List,
    Detail(String),
    NewDraft,
    WorkflowPreview(String),
}

#[derive(Default)]
pub(crate) struct CatalogInputs {
    pub(crate) initialized: bool,
    pub(crate) last_zh: Option<bool>,
    pub(crate) market_search: Option<Entity<InputState>>,
    pub(crate) smart_add_input: Option<Entity<InputState>>,
    pub(crate) flow_note_input: Option<Entity<InputState>>,
    pub(crate) wf_title_input: Option<Entity<InputState>>,
    pub(crate) wf_desc_input: Option<Entity<InputState>>,
    pub(crate) wf_ai_input: Option<Entity<InputState>>,
    pub(crate) wf_yaml_input: Option<Entity<TextareaState>>,
    pub(crate) step_name_input: Option<Entity<InputState>>,
    pub(crate) step_id_input: Option<Entity<InputState>>,
    pub(crate) step_prompt_input: Option<Entity<TextareaState>>,
    pub(crate) routine_search: Option<Entity<InputState>>,
    pub(crate) routine_name_input: Option<Entity<InputState>>,
    pub(crate) routine_time_input: Option<Entity<InputState>>,
    pub(crate) routine_cron_input: Option<Entity<InputState>>,
    pub(crate) routine_prompt_input: Option<Entity<TextareaState>>,
    pub(crate) subscriptions: Vec<Subscription>,
}

pub(crate) struct Catalog {
    pub(crate) market_space: MarketSpace,
    pub(crate) discover_kind: MarketKindFilter,
    pub(crate) installed_filter: InstalledFilter,
    pub(crate) market_view: MarketSubView,
    pub(crate) market_sort: MarketSort,
    pub(crate) sort_menu_open: bool,
    pub(crate) add_menu_open: bool,
    pub(crate) rail_overlay_open: bool,
    pub(crate) inbox_drawer_open: bool,
    pub(crate) skill_scenario: Option<SkillScenario>,
    pub(crate) mcp_category: Option<McpCategory>,
    pub(crate) expanded_section: Option<String>,
    pub(crate) smart_add_open: Option<SmartAddKind>,
    pub(crate) publish_callout_open: bool,
    pub(crate) expanded_dev: bool,
    pub(crate) market_items: Vec<MarketItem>,
    pub(crate) builtin_kettu_agents: [(&'static str, bool); 3],
    pub(crate) builtin_preset_menu_open: bool,
    pub(crate) builtin_expanded_groups: std::collections::BTreeSet<String>,
    pub(crate) builtin_disabled_groups: std::collections::BTreeSet<String>,
    pub(crate) builtin_external_enabled: bool,
    pub(crate) builtin_cli_enabled: bool,
    pub(crate) workflows: Vec<WorkflowDoc>,
    pub(crate) wf_origin: WorkflowEntryOrigin,
    pub(crate) active_wf_id: String,
    pub(crate) selected_step_id: String,
    pub(crate) flow_preview_tab: FlowPreviewTab,
    pub(crate) flow_zoom_pct: u32,
    pub(crate) wf_editor_mode: EditorViewMode,
    pub(crate) wf_inspector_open: bool,
    pub(crate) wf_inspector_narrow_open: bool,
    pub(crate) wf_inspector_tab: InspectorTab,
    pub(crate) routine_view: RoutineSubView,
    pub(crate) routine_filter: RoutineOwnerFilter,
    pub(crate) routines: Vec<RoutineItem>,
    pub(crate) new_routine_draft: RoutineItem,
    pub(crate) show_routine_examples: bool,
    pub(crate) editing_routine_prompt: bool,
    pub(crate) inputs: CatalogInputs,
    yaml_revisions: std::collections::HashMap<String, usize>,
    seq: usize,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            market_space: MarketSpace::Discover,
            discover_kind: MarketKindFilter::All,
            installed_filter: InstalledFilter::All,
            market_view: MarketSubView::Directory,
            market_sort: MarketSort::Popular,
            sort_menu_open: false,
            add_menu_open: false,
            rail_overlay_open: false,
            inbox_drawer_open: false,
            skill_scenario: None,
            mcp_category: None,
            expanded_section: None,
            smart_add_open: None,
            publish_callout_open: false,
            expanded_dev: false,
            market_items: initial_market_items(),
            builtin_kettu_agents: [
                ("ClaudeMark", true),
                ("CodexMark", true),
                ("OpenCodeMark", true),
            ],
            builtin_preset_menu_open: false,
            builtin_expanded_groups: std::collections::BTreeSet::new(),
            builtin_disabled_groups: std::collections::BTreeSet::from(["reports".to_owned()]),
            builtin_external_enabled: false,
            builtin_cli_enabled: false,
            workflows: initial_workflows(),
            wf_origin: WorkflowEntryOrigin::MarketplaceDirectory,
            active_wf_id: "wf-tdd".to_string(),
            selected_step_id: "spec".to_string(),
            flow_preview_tab: FlowPreviewTab::Flowchart,
            flow_zoom_pct: 100,
            wf_editor_mode: EditorViewMode::Visual,
            wf_inspector_open: true,
            wf_inspector_narrow_open: false,
            wf_inspector_tab: InspectorTab::Step,
            routine_view: RoutineSubView::List,
            routine_filter: RoutineOwnerFilter::All,
            routines: initial_routines(),
            new_routine_draft: default_new_routine_draft(),
            show_routine_examples: false,
            editing_routine_prompt: false,
            inputs: CatalogInputs::default(),
            yaml_revisions: Default::default(),
            seq: 1,
        }
    }
}

impl Catalog {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn invalid_yaml(&self) -> bool {
        self.workflows
            .iter()
            .find(|wf| wf.id == self.active_wf_id)
            .and_then(|wf| wf.yaml_issue)
            .is_some_and(|p| p != draft::Issue::Reading)
    }

    pub(crate) fn search_revision(&self, t: Theme) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut state = DefaultHasher::new();
        for wf in &self.workflows {
            (
                &wf.id,
                &wf.name_en,
                &wf.name_zh,
                wf.desc(t),
                wf.steps.len(),
                wf.dirty,
            )
                .hash(&mut state);
        }
        for item in &self.routines {
            (
                &item.id,
                &item.name_en,
                &item.name_zh,
                item.schedule.display(t),
                &item.project,
            )
                .hash(&mut state);
        }
        state.finish()
    }

    pub(crate) fn next_seq(&mut self) -> usize {
        self.seq += 1;
        self.seq
    }
}

impl Workbench {
    pub(crate) fn focus_marketplace_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_inputs(window, cx);
        self.catalog.add_menu_open = false;
        self.catalog.sort_menu_open = false;
        self.live_market.sort_menu_open = false;
        self.catalog.rail_overlay_open =
            RailMode::for_width(f32::from(window.viewport_size().width)) != RailMode::Wide;
        if let Some(inp) = self.catalog.inputs.market_search.clone() {
            inp.update(cx, |state, cx| {
                state.focus(window, cx);
                if !state.is_composing() {
                    state.select_all(window, cx);
                }
            });
        }
        cx.notify();
    }

    fn close_market_rail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A focused drawer row disappears as soon as it is selected. Keep
        // subsequent key events on the workbench focus path.
        if std::mem::take(&mut self.catalog.rail_overlay_open)
            || self
                .catalog
                .inputs
                .market_search
                .as_ref()
                .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
        {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn dismiss_marketplace_popups(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(input) = self.catalog.inputs.market_search.clone()
            && input.read(cx).focus_handle(cx).is_focused(window)
        {
            if !input.read(cx).is_composing() {
                if input.read(cx).value().is_empty() {
                    self.close_market_rail(window, cx);
                } else {
                    input.update(cx, |state, cx| state.clean(window, cx));
                }
            }
            return true;
        }
        if self.catalog.rail_overlay_open {
            self.close_market_rail(window, cx);
            return true;
        }
        let mut changed = false;
        for flag in [
            &mut self.catalog.add_menu_open,
            &mut self.catalog.sort_menu_open,
            &mut self.catalog.inbox_drawer_open,
            &mut self.catalog.publish_callout_open,
            &mut self.live_market.sort_menu_open,
            &mut self.live_market.inbox_drawer_open,
        ] {
            changed |= std::mem::take(flag);
        }
        changed
    }

    pub(crate) fn render_catalog(
        &mut self,
        page: Page,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if page == Page::Marketplace && self.live.is_some() && self.live_workflows.visible {
            return self.render_live_workflows(width, height, window, cx);
        }
        self.ensure_inputs(window, cx);
        match page {
            Page::Marketplace => self.render_marketplace_root(width, height, window, cx),
            Page::Routines => self.render_routines_root(width, height, window, cx),
            _ => unreachable!("not a catalog page"),
        }
    }

    pub(crate) fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        if !self.catalog.inputs.initialized {
            let market_search = cx.new(|cx| InputState::new(window, cx));
            let smart_add_input = cx.new(|cx| InputState::new(window, cx));
            let flow_note_input = cx.new(|cx| InputState::new(window, cx));
            let wf_title_input = cx.new(|cx| InputState::new(window, cx));
            let wf_desc_input = cx.new(|cx| InputState::new(window, cx));
            let wf_ai_input = cx.new(|cx| InputState::new(window, cx));
            let wf_yaml_input = cx.new(|cx| TextareaState::new(window, cx));
            let step_name_input = cx.new(|cx| InputState::new(window, cx));
            let step_id_input = cx.new(|cx| InputState::new(window, cx));
            let step_prompt_input = cx.new(|cx| TextareaState::new(window, cx));
            let routine_search = cx.new(|cx| InputState::new(window, cx));
            let routine_name_input = cx.new(|cx| InputState::new(window, cx));
            let routine_time_input = cx.new(|cx| InputState::new(window, cx));
            let routine_cron_input = cx.new(|cx| InputState::new(window, cx));
            let routine_prompt_input = cx.new(|cx| TextareaState::new(window, cx));

            let mut subs = Vec::with_capacity(12);
            subs.push(cx.subscribe_in(
                &market_search,
                window,
                |this, input, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let query = input.read(cx).value().to_string();
                        if this.page == Page::Marketplace && !query.trim().is_empty() {
                            if this.live.is_some() {
                                if this.live_market.active_detail.is_some() {
                                    this.close_market_controls(window, cx);
                                    this.close_live_market_detail(cx);
                                }
                            } else if matches!(
                                this.catalog.market_view,
                                MarketSubView::ItemDetail(_) | MarketSubView::BuiltinKettu
                            ) {
                                this.catalog.market_view = MarketSubView::Directory;
                            }
                        }
                        this.schedule_market_search(query, cx);
                        cx.notify();
                    }
                },
            ));
            subs.push(cx.subscribe(&routine_search, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }));
            subs.push(cx.subscribe_in(
                &wf_title_input,
                window,
                |this, entity, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let val = entity.read(cx).value().to_string();
                        let wid = this.catalog.active_wf_id.clone();
                        if let Some(wf) = this.catalog.workflows.iter_mut().find(|w| w.id == wid) {
                            wf.name_zh.clear();
                            wf.name_en = val;
                            wf.dirty = true;
                            wf.sync_yaml_from_steps();
                        }
                        this.refresh_yaml_editor(window, cx);
                        cx.notify();
                    }
                },
            ));
            subs.push(cx.subscribe_in(
                &wf_desc_input,
                window,
                |this, entity, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let val = entity.read(cx).value().to_string();
                        let wid = this.catalog.active_wf_id.clone();
                        if let Some(wf) = this.catalog.workflows.iter_mut().find(|w| w.id == wid) {
                            wf.desc_zh.clear();
                            wf.desc_en = val;
                            wf.dirty = true;
                            wf.sync_yaml_from_steps();
                        }
                        this.refresh_yaml_editor(window, cx);
                        cx.notify();
                    }
                },
            ));
            subs.push(cx.subscribe_in(
                &step_name_input,
                window,
                |this, entity, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let val = entity.read(cx).value().to_string();
                        let wid = this.catalog.active_wf_id.clone();
                        let sid = this.catalog.selected_step_id.clone();
                        if let Some(wf) = this.catalog.workflows.iter_mut().find(|w| w.id == wid)
                            && let Some(st) = wf.steps.iter_mut().find(|s| s.id == sid)
                        {
                            st.name_zh.clear();
                            st.name_en = val;
                            wf.dirty = true;
                            wf.sync_yaml_from_steps();
                        }
                        this.refresh_yaml_editor(window, cx);
                        cx.notify();
                    }
                },
            ));
            subs.push(
                cx.subscribe_in(&step_id_input, window, |this, entity, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let cand = entity.read(cx).value().trim().to_string();
                        if draft::valid_id(&cand) {
                            let wid = this.catalog.active_wf_id.clone();
                            let old_id = this.catalog.selected_step_id.clone();
                            if cand != old_id
                                && let Some(wf) =
                                    this.catalog.workflows.iter_mut().find(|w| w.id == wid)
                                && !wf.steps.iter().any(|s| s.id == cand)
                            {
                                for s in &mut wf.steps {
                                    if s.id == old_id {
                                        s.id = cand.clone();
                                    }
                                    for o in &mut s.outcomes {
                                        for target in &mut o.to {
                                            if *target == old_id {
                                                *target = cand.clone();
                                            }
                                        }
                                    }
                                }
                                wf.dirty = true;
                                wf.sync_yaml_from_steps();
                                this.catalog.selected_step_id = cand;
                                this.refresh_yaml_editor(window,cx);
                                cx.notify();
                                return;
                            } else if cand == old_id {return;}
                        }
                        this.notice(this.theme.tr("Choose a unique step ID using lowercase letters, numbers and single hyphens.","请使用唯一的步骤 ID，由小写字母、数字和单个连字符组成。"),cx);
                        let current = this.catalog.selected_step_id.clone();
                        entity.update(cx,|s,cx|s.set_value(current,window,cx));
                    }
                }),
            );
            subs.push(cx.subscribe_in(
                &step_prompt_input,
                window,
                |this, entity, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let val = entity.read(cx).value().to_string();
                        let wid = this.catalog.active_wf_id.clone();
                        let sid = this.catalog.selected_step_id.clone();
                        if let Some(wf) = this.catalog.workflows.iter_mut().find(|w| w.id == wid)
                            && let Some(st) = wf.steps.iter_mut().find(|s| s.id == sid)
                        {
                            st.prompt_zh.clear();
                            st.prompt_en = val;
                            wf.dirty = true;
                            wf.sync_yaml_from_steps();
                        }
                        this.refresh_yaml_editor(window, cx);
                        cx.notify();
                    }
                },
            ));
            subs.push(cx.subscribe_in(
                &wf_yaml_input,
                window,
                |this, entity, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::Change) {
                        this.read_yaml_draft(entity.read(cx).value().to_string(), window, cx);
                    }
                },
            ));
            subs.push(
                cx.subscribe(&routine_name_input, |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let val = entity.read(cx).value().to_string();
                        let zh = this.theme.zh;
                        let active_id = match &this.catalog.routine_view {
                            RoutineSubView::Detail(id) => Some(id.clone()),
                            _ => None,
                        };
                        this.mutate_active_routine(active_id.as_deref(), |item| {
                            if zh {
                                item.name_zh = val;
                            } else {
                                item.name_en = val;
                            }
                        });
                        cx.notify();
                    }
                }),
            );
            subs.push(
                cx.subscribe(&routine_time_input, |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let val = entity.read(cx).value().trim().to_string();
                        let active_id = match &this.catalog.routine_view {
                            RoutineSubView::Detail(id) => Some(id.clone()),
                            _ => None,
                        };
                        this.mutate_active_routine(active_id.as_deref(), |item| {
                            item.schedule.time = val;
                        });
                        cx.notify();
                    }
                }),
            );
            subs.push(
                cx.subscribe(&routine_cron_input, |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let val = entity.read(cx).value().to_string();
                        let active_id = match &this.catalog.routine_view {
                            RoutineSubView::Detail(id) => Some(id.clone()),
                            _ => None,
                        };
                        this.mutate_active_routine(active_id.as_deref(), |item| {
                            item.schedule.cron_expr = val;
                        });
                        cx.notify();
                    }
                }),
            );
            subs.push(cx.subscribe(
                &routine_prompt_input,
                |this, entity, ev: &InputEvent, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let val = entity.read(cx).value().to_string();
                        let zh = this.theme.zh;
                        let active_id = match &this.catalog.routine_view {
                            RoutineSubView::Detail(id) => Some(id.clone()),
                            _ => None,
                        };
                        this.mutate_active_routine(active_id.as_deref(), |item| {
                            if zh {
                                item.prompt_zh = val;
                            } else {
                                item.prompt_en = val;
                            }
                        });
                        cx.notify();
                    }
                },
            ));

            self.catalog.inputs.market_search = Some(market_search);
            self.catalog.inputs.smart_add_input = Some(smart_add_input);
            self.catalog.inputs.flow_note_input = Some(flow_note_input);
            self.catalog.inputs.wf_title_input = Some(wf_title_input);
            self.catalog.inputs.wf_desc_input = Some(wf_desc_input);
            self.catalog.inputs.wf_ai_input = Some(wf_ai_input);
            self.catalog.inputs.wf_yaml_input = Some(wf_yaml_input);
            self.catalog.inputs.step_name_input = Some(step_name_input);
            self.catalog.inputs.step_id_input = Some(step_id_input);
            self.catalog.inputs.step_prompt_input = Some(step_prompt_input);
            self.catalog.inputs.routine_search = Some(routine_search);
            self.catalog.inputs.routine_name_input = Some(routine_name_input);
            self.catalog.inputs.routine_time_input = Some(routine_time_input);
            self.catalog.inputs.routine_cron_input = Some(routine_cron_input);
            self.catalog.inputs.routine_prompt_input = Some(routine_prompt_input);
            self.catalog.inputs.subscriptions = subs;
            self.catalog.inputs.initialized = true;

            self.sync_workflow_inputs(window, cx);
            self.sync_routine_inputs(window, cx);
        }

        if self.catalog.inputs.last_zh != Some(t.zh) {
            self.catalog.inputs.last_zh = Some(t.zh);
            if let Some(inp) = &self.catalog.inputs.market_search {
                inp.update(cx, |s, cx| {
                    s.set_placeholder(t.tr("Search", "搜索"), window, cx);
                });
            }
            let add_kind = self
                .catalog
                .smart_add_open
                .unwrap_or(SmartAddKind::McpServer);
            self.sync_smart_add_placeholder(add_kind, window, cx);
            if let Some(inp) = &self.catalog.inputs.flow_note_input {
                inp.update(cx, |s, cx| {
                    s.set_placeholder(
                        t.tr(
                            "Add to the task for the running step and every step after it",
                            "给当前运行步骤及之后每一步补充说明",
                        ),
                        window,
                        cx,
                    );
                });
            }
            if let Some(inp) = &self.catalog.inputs.wf_ai_input {
                inp.update(cx, |s, cx| {
                    s.set_placeholder(
                        t.tr(
                            "Describe changes in natural language…",
                            "用自然语言描述修改意图…",
                        ),
                        window,
                        cx,
                    );
                });
            }
            if let Some(inp) = &self.catalog.inputs.routine_search {
                inp.update(cx, |s, cx| {
                    s.set_placeholder(t.tr("Search routines", "搜索定时任务"), window, cx);
                });
            }
            if let Some(inp) = &self.catalog.inputs.routine_name_input {
                inp.update(cx, |s, cx| {
                    s.set_placeholder(t.tr("Untitled routine", "未命名定时任务"), window, cx);
                });
            }
            if let Some(inp) = &self.catalog.inputs.routine_time_input {
                inp.update(cx, |s, cx| s.set_placeholder("09:00", window, cx));
            }
            if let Some(inp) = &self.catalog.inputs.routine_cron_input {
                inp.update(cx, |s, cx| s.set_placeholder("0 9 * * 1-5", window, cx));
            }
            if let Some(inp) = &self.catalog.inputs.routine_prompt_input {
                inp.update(cx, |s, cx| {
                    s.set_placeholder(
                        t.tr(
                            "What should the agent do each time?",
                            "每次运行时，智能体要做什么？",
                        ),
                        window,
                        cx,
                    );
                });
            }
            self.sync_workflow_inputs(window, cx);
            self.sync_routine_inputs(window, cx);
        }
    }

    pub(crate) fn sync_smart_add_placeholder(
        &mut self,
        kind: SmartAddKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let ph = match kind {
            SmartAddKind::McpServer => t.tr(
                "npx -y @org/mcp-server or https://…",
                "npx -y @org/mcp-server 或 https://…",
            ),
            SmartAddKind::GithubRepo => t.tr(
                "https://github.com/owner/repo",
                "https://github.com/owner/repo",
            ),
            SmartAddKind::WorkflowDraft => t.tr("Test-driven development", "测试先行开发"),
        };
        if let Some(inp) = &self.catalog.inputs.smart_add_input {
            inp.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
        }
    }

    pub(crate) fn sync_workflow_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_canvas_inputs(window, cx);
        self.refresh_yaml_editor(window, cx);
    }

    fn sync_canvas_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let Some(wf) = self
            .catalog
            .workflows
            .iter()
            .find(|w| w.id == self.catalog.active_wf_id)
            .cloned()
        else {
            return;
        };
        if let Some(inp) = &self.catalog.inputs.wf_title_input {
            let val = wf.name(t).to_string();
            inp.update(cx, |s, cx| s.set_value(val, window, cx));
        }
        if let Some(inp) = &self.catalog.inputs.wf_desc_input {
            let val = wf.desc(t).to_string();
            inp.update(cx, |s, cx| s.set_value(val, window, cx));
        }

        if let Some(st) = wf
            .steps
            .iter()
            .find(|s| s.id == self.catalog.selected_step_id)
            .or_else(|| wf.steps.first())
        {
            let st_name = st.name(t).to_string();
            let st_id = st.id.clone();
            let st_prompt = st.prompt(t).to_string();
            if let Some(inp) = &self.catalog.inputs.step_name_input {
                inp.update(cx, |s, cx| s.set_value(st_name, window, cx));
            }
            if let Some(inp) = &self.catalog.inputs.step_id_input {
                inp.update(cx, |s, cx| s.set_value(st_id, window, cx));
            }
            if let Some(inp) = &self.catalog.inputs.step_prompt_input {
                inp.update(cx, |s, cx| s.set_value(st_prompt, window, cx));
            }
        }
    }

    pub(crate) fn refresh_yaml_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(wf) = self
            .catalog
            .workflows
            .iter()
            .find(|w| w.id == self.catalog.active_wf_id)
        {
            let yaml = wf.yaml_draft.clone();
            if let Some(inp) = &self.catalog.inputs.wf_yaml_input {
                inp.update(cx, |s, cx| s.set_value(yaml, window, cx));
            }
        }
    }

    pub(crate) fn sync_routine_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let r = match &self.catalog.routine_view {
            RoutineSubView::Detail(id) => self
                .catalog
                .routines
                .iter()
                .find(|x| &x.id == id)
                .unwrap_or(&self.catalog.new_routine_draft),
            _ => &self.catalog.new_routine_draft,
        };
        let name = r.name(t).to_string();
        let prompt = r.prompt(t).to_string();
        let time = r.schedule.time.clone();
        let cron = r.schedule.cron_expr.clone();

        if let Some(inp) = &self.catalog.inputs.routine_name_input {
            inp.update(cx, |s, cx| s.set_value(name, window, cx));
        }
        if let Some(inp) = &self.catalog.inputs.routine_prompt_input {
            inp.update(cx, |s, cx| s.set_value(prompt, window, cx));
        }
        if let Some(inp) = &self.catalog.inputs.routine_time_input {
            inp.update(cx, |s, cx| s.set_value(time, window, cx));
        }
        if let Some(inp) = &self.catalog.inputs.routine_cron_input {
            inp.update(cx, |s, cx| s.set_value(cron, window, cx));
        }
    }
}
