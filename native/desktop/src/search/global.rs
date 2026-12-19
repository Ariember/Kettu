use std::collections::HashMap;

use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, FontWeight, MouseButton, ScrollHandle,
    SharedString, Window, div, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputState},
    tooltip::Tooltip,
};

use crate::{
    Page, Pane, Workbench,
    catalog::{MarketKindFilter, MarketSpace, MarketSubView, WorkflowEntryOrigin},
    session::{ExampleArtifact, Session},
    settings::SectionId,
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};

use super::index::{
    IndexStore, SessionStamp, fold_str, long_enough, marked_text, matches_all_words, query_words,
    snippet_around,
};
use super::live::{Notice, listed_key};
use super::resources::{LiveResourcesStamp, ResourceBanner};

const RECENT_LIMIT: usize = 6;
const ALL_GROUP_LIMIT: usize = 3;
const SCOPE_EMPTY_LIMIT: usize = 25;
const SCOPE_QUERY_LIMIT: usize = 50;

const ALL_SETTINGS_SECTIONS: &[SectionId] = &[
    SectionId::General,
    SectionId::Appearance,
    SectionId::Conversation,
    SectionId::Notifications,
    SectionId::Shortcuts,
    SectionId::Account,
    SectionId::Browser,
    SectionId::Remote,
    SectionId::Agents,
    SectionId::Roles,
    SectionId::Harnesses,
    SectionId::Providers,
    SectionId::Memory,
    SectionId::Workflows,
    SectionId::Bots,
    SectionId::Devtools,
    SectionId::Permissions,
    SectionId::Artifacts,
    SectionId::Usage,
    SectionId::Storage,
    SectionId::Advanced,
    SectionId::Updates,
    SectionId::About,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GlobalScope {
    #[default]
    All,
    Sessions,
    Bots,
    Tasks,
    Workflows,
    Conversations,
    Artifacts,
    Routines,
    Projects,
    Settings,
}

impl GlobalScope {
    pub(super) const ALL: [Self; 10] = [
        Self::All,
        Self::Sessions,
        Self::Bots,
        Self::Tasks,
        Self::Workflows,
        Self::Conversations,
        Self::Artifacts,
        Self::Routines,
        Self::Projects,
        Self::Settings,
    ];

    const REMOTE_WORKSPACE: [Self; 4] = [
        Self::All,
        Self::Sessions,
        Self::Conversations,
        Self::Projects,
    ];

    pub(super) fn index(self) -> usize {
        Self::ALL.iter().position(|&s| s == self).unwrap_or(0)
    }

    fn available(_live: bool) -> &'static [Self] {
        &Self::ALL
    }

    fn available_for(_live: bool, remote_workspace: bool) -> &'static [Self] {
        if remote_workspace {
            &Self::REMOTE_WORKSPACE
        } else {
            &Self::ALL
        }
    }

    fn tab_index(self, live: bool) -> usize {
        Self::available(live)
            .iter()
            .position(|&s| s == self)
            .unwrap_or(0)
    }

    fn tab_index_for(self, live: bool, remote_workspace: bool) -> usize {
        Self::available_for(live, remote_workspace)
            .iter()
            .position(|&s| s == self)
            .unwrap_or(0)
    }

    pub(super) fn step(self, delta: isize, live: bool) -> Self {
        let tabs = Self::available(live);
        let next = (self.tab_index(live) as isize + delta).rem_euclid(tabs.len() as isize);
        tabs[next as usize]
    }

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("All", "全部"),
            Self::Sessions => t.tr("Sessions", "会话"),
            Self::Bots => t.tr("Bots", "Bot"),
            Self::Tasks => t.tr("Tasks", "需求"),
            Self::Workflows => t.tr("Workflows", "工作流"),
            Self::Conversations => t.tr("Conversations", "对话"),
            Self::Artifacts => t.tr("Artifacts", "产物"),
            Self::Routines => t.tr("Routines", "定时任务"),
            Self::Projects => t.tr("Projects", "项目"),
            Self::Settings => t.tr("Settings", "设置"),
        }
    }

    pub(super) fn supports_archived(self) -> bool {
        matches!(self, Self::All | Self::Sessions | Self::Conversations)
    }

    fn latest_heading(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("Recent", "最近"),
            Self::Sessions => t.tr("Latest sessions", "最近的会话"),
            Self::Bots => t.tr("Bots", "全部 Bot"),
            Self::Tasks => t.tr("Latest tasks", "最近的需求"),
            Self::Workflows => t.tr("Workflows", "工作流"),
            Self::Conversations => t.tr("Conversations", "对话"),
            Self::Artifacts => t.tr("Latest artifacts", "最近的产物"),
            Self::Routines => t.tr("Latest routines", "最近的定时任务"),
            Self::Projects => t.tr("Latest projects", "最近的项目"),
            Self::Settings => t.tr("All settings", "全部设置"),
        }
    }

    fn empty_label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("Nothing here yet.", "这里还没有内容。"),
            Self::Sessions => t.tr("No sessions yet.", "还没有会话。"),
            Self::Bots => t.tr("No Bots yet.", "还没有 Bot。"),
            Self::Tasks => t.tr("No tasks yet.", "还没有需求。"),
            Self::Workflows => t.tr("No workflows yet.", "还没有工作流。"),
            Self::Conversations => t.tr(
                "Search what was said in your sessions.",
                "搜索会话里说过的话。",
            ),
            Self::Artifacts => t.tr("No artifacts yet.", "还没有产物。"),
            Self::Routines => t.tr("No routines yet.", "还没有定时任务。"),
            Self::Projects => t.tr("No projects yet.", "还没有项目。"),
            Self::Settings => t.tr("Nothing here.", "这里没有内容。"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EntryKind {
    Session,
    Bot,
    Task,
    Workflow,
    Conversation,
    Artifact,
    Routine,
    Project,
    Action,
    Section,
}

impl EntryKind {
    const GROUP_ORDER: [Self; 10] = [
        Self::Session,
        Self::Bot,
        Self::Task,
        Self::Workflow,
        Self::Conversation,
        Self::Artifact,
        Self::Routine,
        Self::Project,
        Self::Action,
        Self::Section,
    ];

    fn group_heading(self, t: Theme) -> &'static str {
        match self {
            Self::Session => t.tr("Sessions", "会话"),
            Self::Bot => t.tr("Bots", "Bot"),
            Self::Task => t.tr("Tasks", "需求"),
            Self::Workflow => t.tr("Workflows", "工作流"),
            Self::Conversation => t.tr("In conversations", "在对话中"),
            Self::Artifact => t.tr("Artifacts", "产物"),
            Self::Routine => t.tr("Routines", "定时任务"),
            Self::Project => t.tr("Projects", "项目"),
            Self::Action => t.tr("Actions", "操作"),
            Self::Section => t.tr("Settings", "设置"),
        }
    }

    fn scope(self) -> Option<GlobalScope> {
        match self {
            Self::Session => Some(GlobalScope::Sessions),
            Self::Bot => Some(GlobalScope::Bots),
            Self::Task => Some(GlobalScope::Tasks),
            Self::Workflow => Some(GlobalScope::Workflows),
            Self::Conversation => Some(GlobalScope::Conversations),
            Self::Artifact => Some(GlobalScope::Artifacts),
            Self::Routine => Some(GlobalScope::Routines),
            Self::Project => Some(GlobalScope::Projects),
            Self::Section => Some(GlobalScope::Settings),
            Self::Action => None,
        }
    }

    fn is_recent_eligible(self) -> bool {
        matches!(
            self,
            Self::Session | Self::Bot | Self::Task | Self::Artifact | Self::Routine
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GlobalAction {
    NewSession,
    NewBot,
    NewWorkflow,
    ManageRoles,
    NewRole,
    OpenProject,
    OpenOverview,
    OpenTasks,
    OpenUsage,
    OpenArtifacts,
    OpenRoutines,
    OpenMarketplace,
    OpenWorkflows,
    OpenBots,
    OpenRemoteDesktop,
    OpenSettings,
    ShowShortcuts,
    ToggleSidebar,
    StarKettu,
}

impl GlobalAction {
    const ALL: [Self; 19] = [
        Self::NewSession,
        Self::NewBot,
        Self::NewWorkflow,
        Self::ManageRoles,
        Self::NewRole,
        Self::OpenProject,
        Self::OpenOverview,
        Self::OpenTasks,
        Self::OpenArtifacts,
        Self::OpenRoutines,
        Self::OpenMarketplace,
        Self::OpenWorkflows,
        Self::OpenUsage,
        Self::OpenBots,
        Self::OpenRemoteDesktop,
        Self::OpenSettings,
        Self::ShowShortcuts,
        Self::ToggleSidebar,
        Self::StarKettu,
    ];

    fn available_live(self) -> bool {
        matches!(
            self,
            Self::NewSession
                | Self::NewBot
                | Self::NewWorkflow
                | Self::ManageRoles
                | Self::NewRole
                | Self::OpenProject
                | Self::OpenOverview
                | Self::OpenTasks
                | Self::OpenArtifacts
                | Self::OpenRoutines
                | Self::OpenMarketplace
                | Self::OpenWorkflows
                | Self::OpenUsage
                | Self::OpenBots
                | Self::OpenRemoteDesktop
                | Self::OpenSettings
                | Self::ShowShortcuts
                | Self::ToggleSidebar
        )
    }

    fn available_in(self, live: bool, demo: bool, remote_workspace: bool) -> bool {
        if remote_workspace {
            return matches!(
                self,
                Self::NewSession | Self::ShowShortcuts | Self::ToggleSidebar
            );
        }
        if live {
            return self.available_live();
        }
        if !demo && matches!(self, Self::OpenRemoteDesktop) {
            return false;
        }
        true
    }

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::NewSession => t.tr("New session", "新建会话"),
            Self::NewBot => t.tr("New Bot", "新建 Bot"),
            Self::NewWorkflow => t.tr("New workflow", "新建工作流"),
            Self::ManageRoles => t.tr("Manage roles", "管理角色"),
            Self::NewRole => t.tr("New role", "新建角色"),
            Self::OpenProject => t.tr("Open project…", "打开项目…"),
            Self::OpenOverview => t.tr("Open Overview", "打开总览"),
            Self::OpenTasks => t.tr("Open Tasks", "打开任务"),
            Self::OpenUsage => t.tr("Open Usage", "打开用量"),
            Self::OpenArtifacts => t.tr("Open Artifacts", "打开产物"),
            Self::OpenRoutines => t.tr("Open Routines", "打开定时任务"),
            Self::OpenMarketplace => t.tr("Open Marketplace", "打开市场"),
            Self::OpenWorkflows => t.tr("Open Workflows", "打开工作流"),
            Self::OpenBots => t.tr("Open Bots", "打开 Bots"),
            Self::OpenRemoteDesktop => t.tr("Open Remote Desktop", "打开远程桌面"),
            Self::OpenSettings => t.tr("Open Settings", "打开设置"),
            Self::ShowShortcuts => t.tr("Show keyboard shortcuts", "显示快捷键"),
            Self::ToggleSidebar => t.tr("Toggle sidebar", "显示或隐藏侧边栏"),
            Self::StarKettu => t.tr("Star Kettu on GitHub", "在 GitHub 上 Star Kettu"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::NewSession => "PencilEdit02Icon",
            Self::NewBot | Self::NewRole => "Add01Icon",
            Self::NewWorkflow | Self::OpenWorkflows => "FlowIcon",
            Self::ManageRoles => "UserStar01Icon",
            Self::OpenProject => "FolderOpenIcon",
            Self::OpenOverview => "KanbanIcon",
            Self::OpenTasks => "Layers01Icon",
            Self::OpenUsage => "PieChartIcon",
            Self::OpenArtifacts => "StackStarIcon",
            Self::OpenRoutines => "TimeScheduleIcon",
            Self::OpenMarketplace => "Store01Icon",
            Self::OpenBots => "BotIcon",
            Self::OpenRemoteDesktop => "ComputerIcon",
            Self::OpenSettings => "Settings02Icon",
            Self::ShowShortcuts => "KeyboardIcon",
            Self::ToggleSidebar => "SidebarLeftIcon",
            Self::StarKettu => "StarIcon",
        }
    }

    fn keywords(self) -> &'static str {
        match self {
            Self::NewSession => "new session chat thread start create 新建会话 新建对话",
            Self::NewBot => "new bot bots agent assistant automation 新建机器人 创建机器人",
            Self::NewWorkflow => {
                "new workflow workflows pipeline flow yaml 新建工作流 创建工作流 创建流程"
            }
            Self::ManageRoles => "manage roles role persona prompt system 管理角色 角色管理",
            Self::NewRole => "new role roles persona prompt create 新建角色 创建角色",
            Self::OpenProject => {
                "open project folder directory repo workspace 打开项目 打开文件夹 仓库"
            }
            Self::OpenOverview => {
                "open overview kanban review inbox board 打开总览 总览 看板 审批 收件箱"
            }
            Self::OpenTasks => "open tasks task workflow run review 打开任务 任务 多步骤 编排",
            Self::OpenUsage => "open usage tokens cost quota chart 打开用量 用量 额度 统计",
            Self::OpenArtifacts => {
                "open artifacts slides deck doc canvas sheet 打开产物 产物 幻灯片 文档 画布"
            }
            Self::OpenRoutines => {
                "open routines schedule cron timer 打开定时任务 定时任务 计划 定时"
            }
            Self::OpenMarketplace => {
                "open marketplace market plugins skills mcp themes 打开市场 市场 插件 技能 主题"
            }
            Self::OpenWorkflows => {
                "open workflows workflow library pipeline flow yaml 打开工作流 工作流 工作流库 编排"
            }
            Self::OpenBots => "open bots bot agent assistant automation 打开机器人 机器人 助手",
            Self::OpenRemoteDesktop => {
                "open remote desktop computer ssh screen rd 打开远程桌面 远程桌面 远程控制"
            }
            Self::OpenSettings => {
                "open settings preferences config options 打开设置 设置 偏好 配置"
            }
            Self::ShowShortcuts => "hotkeys keybindings 热键 按键",
            Self::ToggleSidebar => "collapse panel 折叠 侧栏",
            Self::StarKettu => "github open source repository 点赞",
        }
    }

    fn shortcut_action(self) -> Option<&'static str> {
        match self {
            Self::NewSession => Some("newSession"),
            Self::OpenProject => Some("openProject"),
            Self::OpenSettings => Some("settings"),
            Self::ShowShortcuts => Some("showShortcuts"),
            Self::ToggleSidebar => Some("toggleSidebar"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum GlobalTarget {
    Session {
        index: usize,
        archived: bool,
    },
    Conversation {
        session_ix: usize,
        msg_ix: usize,
        archived: bool,
    },
    History {
        token: u32,
        rank: usize,
    },
    ArchiveHistory {
        token: u32,
        rank: usize,
    },
    Project(String),
    Artifact {
        session_ix: usize,
        open_deck: bool,
    },
    Workflow(String),
    Routine(String),
    LiveBot(String),
    LiveTask(String),
    LiveWorkflow(String),
    LiveArtifact(String),
    LiveRoutine(String),
    Section(SectionId),
    Action(GlobalAction),
    SwitchScope(GlobalScope),
}

#[derive(Clone, Debug)]
pub(super) enum LeadingVisual {
    Glyph(&'static str),
    Agent(&'static str),
    Bot {
        palette: crate::pages::kit::BotPalette,
        label: String,
    },
    Folder,
}

#[derive(Clone, Debug)]
pub(super) struct SearchCandidate {
    pub(super) kind: EntryKind,
    pub(super) visual: LeadingVisual,
    pub(super) title: String,
    pub(super) meta: Option<String>,
    pub(super) detail: Option<String>,
    pub(super) trailing: Option<String>,
    pub(super) shortcut: Option<&'static str>,
    pub(super) exact_terms: Vec<String>,
    pub(super) folded_primary: String,
    pub(super) folded_haystack: String,
    pub(super) recency: i64,
    pub(super) target: GlobalTarget,
}

#[derive(Clone, Debug)]
pub(super) struct GlobalRow {
    visual: LeadingVisual,
    title: String,
    meta: Option<String>,
    detail: Option<String>,
    trailing: Option<String>,
    shortcut: Option<&'static str>,
    target: GlobalTarget,
    pub(super) scroll_child_ix: usize,
}

#[derive(Clone, Debug)]
enum FlatBlock {
    Heading(String),
    Item(usize),
}

#[derive(Clone, PartialEq, Eq)]
struct SessionMetaStamp {
    msg_stamp: SessionStamp,
    live_key: Option<String>,
    artifact: Option<ExampleArtifact>,
    archived: bool,
    pinned: bool,
    running: bool,
    waiting: bool,
    title: String,
    project: String,
}

#[derive(Clone, PartialEq, Eq)]
struct GlobalCacheKey {
    sessions: Vec<SessionMetaStamp>,
    live: bool,
    remote_workspace: bool,
    history_token: Option<u32>,
    resources_stamp: LiveResourcesStamp,
    active_session: usize,
    catalog_revision: u64,
    query: String,
    scope: GlobalScope,
    include_archived: bool,
    zh: bool,
}

#[derive(Default)]
pub(super) struct GlobalState {
    pub(super) scope: GlobalScope,
    remote_workspace: bool,
    pub(super) include_archived: bool,
    pub(super) selected: usize,
    pub(super) scopes_scroll: ScrollHandle,
    pub(super) list_scroll: ScrollHandle,
    cache_key: Option<GlobalCacheKey>,
    pub(super) words: Vec<String>,
    pub(super) counts: [usize; 10],
    pub(super) archived_hidden_matches: usize,
    blocks: Vec<FlatBlock>,
    pub(super) rows: Vec<GlobalRow>,
}

fn coerce_remote_scope(current: GlobalScope, requested: GlobalScope) -> GlobalScope {
    if GlobalScope::REMOTE_WORKSPACE.contains(&requested) {
        return requested;
    }
    let prev = current.step(-1, true);
    let delta = if requested == prev { -1 } else { 1 };
    let mut probe = requested;
    for _ in 0..GlobalScope::ALL.len() {
        if GlobalScope::REMOTE_WORKSPACE.contains(&probe) {
            return probe;
        }
        probe = probe.step(delta, true);
    }
    GlobalScope::All
}

impl GlobalState {
    pub(super) fn reset_for_open(&mut self) {
        self.scope = GlobalScope::All;
        self.include_archived = false;
        self.selected = 0;
        self.cache_key = None;
        self.scopes_scroll.scroll_to_item(0);
        self.list_scroll.scroll_to_item(0);
    }

    pub(super) fn invalidate(&mut self) {
        self.cache_key = None;
    }

    pub(super) fn clear_results(&mut self) {
        self.invalidate();
        self.selected = 0;
        self.words.clear();
        self.counts.fill(0);
        self.blocks.clear();
        self.rows.clear();
        self.archived_hidden_matches = 0;
    }

    pub(super) fn set_scope(&mut self, scope: GlobalScope, live: bool) {
        let scope = if self.remote_workspace {
            coerce_remote_scope(self.scope, scope)
        } else {
            scope
        };
        if self.scope != scope {
            self.scope = scope;
            self.selected = 0;
            self.cache_key = None;
            self.scopes_scroll
                .scroll_to_item(scope.tab_index_for(live, self.remote_workspace));
            self.list_scroll.scroll_to_item(0);
        }
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
        let len = self.rows.len();
        if len == 0 {
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
        self.selected = next;
        let scroll_ix = if next == 0 {
            0
        } else {
            self.rows[next].scroll_child_ix
        };
        self.list_scroll.scroll_to_item(scroll_ix);
    }
}

fn match_tier(candidate: &SearchCandidate, folded_query: &str, words: &[String]) -> u8 {
    if words.is_empty() || candidate.kind == EntryKind::Conversation {
        return 0;
    }
    if !folded_query.is_empty()
        && (candidate.folded_primary == folded_query
            || candidate
                .exact_terms
                .iter()
                .any(|term| term == folded_query))
    {
        return 3;
    }
    if words
        .iter()
        .all(|w| candidate.folded_primary.contains(w.as_str()))
    {
        return 2;
    }
    1
}

fn has_live_workspace_data(sessions: &[Session]) -> bool {
    sessions
        .iter()
        .any(|s| !s.messages.is_empty() || !s.project.trim().is_empty())
}

fn section_keywords(sec: SectionId) -> &'static str {
    match sec {
        SectionId::General => "general language startup tray 通用 语言 启动 托盘",
        SectionId::Appearance => "appearance theme dark light font zoom 外观 主题 字体 缩放",
        SectionId::Conversation => "conversation composer thinking code 对话 输入框 思考 代码",
        SectionId::Notifications => "notifications sound badge alerts 通知 提示音 角标",
        SectionId::Shortcuts => "shortcuts hotkeys keybindings 快捷键 热键",
        SectionId::Account => "account cloud sync login 账号 账户 同步 登录",
        SectionId::Browser => "browser links cookies tabs 浏览器 链接 标签",
        SectionId::Remote => {
            "hosts add host pair ssh remote control access devices qr 电脑 添加电脑 配对 远程控制 远程访问 设备"
        }
        SectionId::Agents => "agents claude codex model 智能体 模型",
        SectionId::Roles => "roles persona system prompt 角色 提示词",
        SectionId::Harnesses => "harnesses sdk acp cli 驱动器",
        SectionId::Providers => "model providers api key endpoint 模型 服务商 密钥",
        SectionId::Memory => "memory facts context 记忆 上下文",
        SectionId::Workflows => "workflows steps yaml 工作流 流程",
        SectionId::Bots => "bots automation handles 机器人 自动化",
        SectionId::Devtools => "developer tools git terminal ssh 开发工具 终端",
        SectionId::Permissions => "permissions security sandbox 权限 安全",
        SectionId::Artifacts => "artifacts preview slides canvas 产物 作品 预览",
        SectionId::Usage => "usage tokens quota cost 用量 额度",
        SectionId::Storage => "storage archived cache 存储 归档 缓存",
        SectionId::Advanced => "advanced proxy diagnostics debug 高级 代理 调试",
        SectionId::Updates => "updates version channel 更新 版本",
        SectionId::About => "about license kettu 关于 许可证",
    }
}

// The command menu uses translucent text so dividers and the selected
// row remain visible through its muted labels in both palettes.
fn tone(t: Theme, light: f32, dark: f32) -> gpui::Hsla {
    if t.dark {
        gpui::white().opacity(dark)
    } else {
        gpui::black().opacity(light)
    }
}

fn muted(t: Theme) -> gpui::Hsla {
    tone(t, 0.45, 0.46)
}

fn global_shadow(t: Theme) -> Vec<BoxShadow> {
    let mut shadows = Vec::with_capacity(3);
    if !t.dark {
        shadows.push(
            BoxShadow::new(px(0.), px(12.), gpui::black().opacity(0.16))
                .blur_radius(px(14.))
                .spread_radius(px(-10.)),
        );
    }
    shadows.push(
        BoxShadow::new(
            px(0.),
            px(1.),
            gpui::black().opacity(if t.dark { 0.4 } else { 0.05 }),
        )
        .blur_radius(px(1.)),
    );
    shadows.push(BoxShadow::new(px(0.), px(0.), tone(t, 0.08, 0.10)).spread_radius(px(0.5)));
    shadows
}

fn kbd_chip(label: impl Into<SharedString>, t: Theme) -> Div {
    row()
        .justify_center()
        .min_w(px(20.))
        .h(px(20.))
        .px(px(5.))
        .rounded(px(5.))
        .border(px(0.5))
        .border_color(t.c("border-default"))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(muted(t))
        .child(label.into())
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn workflow_search_count(&self) -> usize {
        self.finder.global.counts[GlobalScope::Workflows.index()]
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn show_workflow_results(&mut self, cx: &mut Context<Self>) {
        self.finder.global.set_scope(GlobalScope::Workflows, false);
        cx.notify();
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn workflow_result_ids(&self) -> Vec<&str> {
        self.finder
            .global
            .rows
            .iter()
            .filter_map(|row| match &row.target {
                GlobalTarget::Workflow(id) | GlobalTarget::LiveWorkflow(id) => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    fn sync_global_results(&mut self, raw_query: &str) {
        let t = self.theme;
        let live = self.live.is_some();
        let remote_workspace = self.is_remote_workspace();
        self.finder.global.remote_workspace = remote_workspace;
        if remote_workspace && !GlobalScope::REMOTE_WORKSPACE.contains(&self.finder.global.scope) {
            self.finder.global.scope = GlobalScope::All;
        }
        let ready = self.services_ready();
        let trimmed = raw_query.trim().to_owned();
        let session_stamps: Vec<SessionMetaStamp> = self
            .sessions
            .iter()
            .map(|s| SessionMetaStamp {
                msg_stamp: if live {
                    SessionStamp::default()
                } else {
                    SessionStamp::of(s)
                },
                live_key: if ready {
                    listed_key(s).map(str::to_owned)
                } else {
                    None
                },
                artifact: if live {
                    None
                } else {
                    self.live_example_artifact(s)
                },
                archived: s.archived,
                pinned: s.pinned,
                running: s.running,
                waiting: s.waiting,
                title: s.title.clone(),
                project: s.project.clone(),
            })
            .collect();

        let key = GlobalCacheKey {
            sessions: session_stamps,
            live,
            remote_workspace,
            history_token: self.finder.history.hits().map(|(token, _)| token),
            resources_stamp: self.live_resources_stamp(t),
            active_session: self.active,
            catalog_revision: if live {
                0
            } else {
                self.catalog.search_revision(t)
            },
            query: trimmed.clone(),
            scope: self.finder.global.scope,
            include_archived: self.finder.global.include_archived,
            zh: t.zh,
        };
        if self.finder.global.cache_key.as_ref() == Some(&key) {
            return;
        }
        let words = query_words(&trimmed);
        let folded_query = words.join(" ");
        let include_archived = self.finder.global.include_archived;
        let scope = self.finder.global.scope;
        let workspace_populated = self.demo && has_live_workspace_data(&self.sessions);

        let mut candidates: Vec<SearchCandidate> = Vec::new();
        let mut archived_hidden_matches = 0usize;

        // Keep host ranking, but take titles, projects and visibility from the
        // current catalog even when the session has never had a local replica.
        let mut history = HashMap::new();
        if let Some((token, hits)) = self.finder.history.hits() {
            for (rank, hit) in hits.iter().enumerate() {
                history.insert(hit.session_id.as_str(), (token, rank, hit));
            }
        }

        // 1. Sessions & unique Projects
        let mut project_counts: Vec<(String, usize, i64)> = Vec::new();
        for (idx, s) in self.sessions.iter().enumerate() {
            if s.is_draft() || (live && key.sessions[idx].live_key.is_none()) {
                continue;
            }
            let project_label = if let Some(live) = &self.live {
                live.project_name(&s.project).to_owned()
            } else if s.project.trim().is_empty() {
                t.tr("No project", "无项目").to_owned()
            } else {
                s.project.clone()
            };
            let title_folded = fold_str(&s.title);
            let hay = fold_str(&format!("{} {}", s.title, project_label));

            if let Some(id) = key.sessions[idx].live_key.as_deref()
                && let Some(&(token, rank, hit)) = history.get(id)
            {
                candidates.push(SearchCandidate {
                    kind: EntryKind::Conversation,
                    visual: LeadingVisual::Agent(s.agent),
                    title: s.title.clone(),
                    meta: Some(project_label.clone()),
                    detail: Some(hit.snippet.clone()),
                    trailing: hit.matches.map(|count| message_badge(count as usize, t)),
                    shortcut: None,
                    exact_terms: Vec::new(),
                    folded_primary: String::new(),
                    folded_haystack: String::new(),
                    recency: -(rank as i64),
                    target: GlobalTarget::History { token, rank },
                });
            }

            if s.archived && !include_archived {
                if !words.is_empty() && matches_all_words(&hay, &words) {
                    archived_hidden_matches += 1;
                }
                continue;
            }

            if !s.archived && !s.project.trim().is_empty() {
                let rec = if idx == self.active {
                    20_000
                } else {
                    10_000 - idx as i64
                };
                if let Some(existing) = project_counts.iter_mut().find(|p| p.0 == s.project) {
                    existing.1 += 1;
                    existing.2 = existing.2.max(rec);
                } else {
                    project_counts.push((s.project.clone(), 1, rec));
                }
            }

            let mut trailing_parts = Vec::new();
            if s.archived {
                trailing_parts.push(t.tr("Archived", "已归档").to_owned());
            } else if s.waiting {
                trailing_parts.push(t.tr("Needs approval", "待审批").to_owned());
            } else if s.running {
                trailing_parts.push(t.tr("Running", "运行中").to_owned());
            }
            // Unopened or partially paged replicas have no reliable total.
            if !live {
                let msg_count = s.messages.len();
                trailing_parts.push(if t.zh {
                    format!("{msg_count} 条")
                } else if msg_count == 1 {
                    "1 msg".to_owned()
                } else {
                    format!("{msg_count} msgs")
                });
            }

            let recency = if idx == self.active {
                50_000
            } else if s.pinned {
                40_000 - idx as i64
            } else {
                30_000 - idx as i64
            };

            candidates.push(SearchCandidate {
                kind: EntryKind::Session,
                visual: LeadingVisual::Agent(s.agent),
                title: s.title.clone(),
                meta: Some(project_label),
                detail: None,
                trailing: (!trailing_parts.is_empty()).then(|| trailing_parts.join(" · ")),
                shortcut: None,
                exact_terms: Vec::new(),
                folded_primary: title_folded,
                folded_haystack: hay,
                recency,
                target: GlobalTarget::Session {
                    index: idx,
                    archived: s.archived,
                },
            });
        }

        if include_archived
            && !remote_workspace
            && scope.supports_archived()
            && let Some((token, _, hits)) = self.finder.history.archived_hits()
        {
            for (rank, hit) in hits.iter().enumerate() {
                let title = if hit.title.trim().is_empty() {
                    t.tr("Untitled session", "未命名会话").to_owned()
                } else {
                    hit.title.clone()
                };
                let project = if hit.project_name.trim().is_empty() {
                    t.tr("No project", "无项目").to_owned()
                } else {
                    hit.project_name.clone()
                };
                let archived = t.tr("Archived", "已归档");
                let trailing = match hit.matches {
                    Some(count) => format!("{archived} · {}", message_badge(count as usize, t)),
                    None => archived.to_owned(),
                };
                let kind = if hit.snippet.is_some() {
                    EntryKind::Conversation
                } else {
                    EntryKind::Session
                };
                let folded_primary = fold_str(&title);
                let folded_haystack = fold_str(&format!("{title} {project}"));
                candidates.push(SearchCandidate {
                    kind,
                    visual: LeadingVisual::Agent(crate::host::live::mark(&hit.agent)),
                    title,
                    meta: Some(project),
                    detail: hit.snippet.clone(),
                    trailing: Some(trailing),
                    shortcut: None,
                    exact_terms: Vec::new(),
                    folded_primary,
                    folded_haystack,
                    recency: -(rank as i64),
                    target: GlobalTarget::ArchiveHistory { token, rank },
                });
            }
        }

        for (proj, count, rec) in project_counts {
            let trail = if t.zh {
                format!("{count} 个会话")
            } else if count == 1 {
                "1 session".to_owned()
            } else {
                format!("{count} sessions")
            };
            let folded = fold_str(&proj);
            candidates.push(SearchCandidate {
                kind: EntryKind::Project,
                visual: LeadingVisual::Folder,
                title: proj.clone(),
                meta: None,
                detail: None,
                trailing: Some(trail),
                shortcut: None,
                exact_terms: Vec::new(),
                folded_primary: folded.clone(),
                folded_haystack: folded,
                recency: rec,
                target: GlobalTarget::Project(proj),
            });
        }

        // Search the same live examples as the artifacts page. Session titles
        // can be renamed or shared by unrelated chats.
        for (idx, stamp) in key.sessions.iter().enumerate() {
            let Some(artifact) = stamp.artifact else {
                continue;
            };
            let s = &self.sessions[idx];
            let title = artifact.title(t);
            let meta = format!("{} · {}", s.project, artifact.label(t));
            let hay = fold_str(&format!("{title} {meta} {}", s.title));
            candidates.push(SearchCandidate {
                kind: EntryKind::Artifact,
                visual: LeadingVisual::Glyph(artifact.icon()),
                title: title.to_owned(),
                meta: Some(meta),
                detail: None,
                trailing: Some(artifact.version().to_owned()),
                shortcut: None,
                exact_terms: Vec::new(),
                folded_primary: fold_str(title),
                folded_haystack: hay,
                recency: 35_000 - artifact as i64 * 1_000 - idx as i64,
                target: GlobalTarget::Artifact {
                    session_ix: idx,
                    open_deck: artifact == ExampleArtifact::RetentionDeck,
                },
            });
        }
        self.finder.global.cache_key = Some(key);
        if live && !remote_workspace {
            self.collect_live_resource_candidates(t, &mut candidates);
        }
        // In a fresh workspace the built-in templates belong to the marketplace.
        // User-created or edited drafts remain searchable before the first chat.
        for (wf_ix, wf) in self.catalog.workflows.iter().enumerate() {
            if live || (!workspace_populated && !wf.dirty) {
                continue;
            }
            let name = wf.name(t).to_owned();
            let desc = wf.desc(t).to_owned();
            let steps = wf.steps.len();
            let trail = if t.zh {
                format!("{steps} 步")
            } else if steps == 1 {
                "1 step".to_owned()
            } else {
                format!("{steps} steps")
            };
            let hay = fold_str(&format!("{name} {desc} {} {}", wf.name_en, wf.name_zh));
            candidates.push(SearchCandidate {
                kind: EntryKind::Workflow,
                visual: LeadingVisual::Glyph("FlowIcon"),
                title: name.clone(),
                meta: Some(desc),
                detail: None,
                trailing: Some(trail),
                shortcut: None,
                exact_terms: Vec::new(),
                folded_primary: fold_str(&name),
                folded_haystack: hay,
                recency: 20_000 - wf_ix as i64,
                target: GlobalTarget::Workflow(wf.id.clone()),
            });
        }

        let routines: &[_] = if live { &[] } else { &self.catalog.routines };
        for (r_ix, routine) in routines.iter().enumerate() {
            let name = routine.name(t).to_owned();
            let sched = routine.schedule.display(t);
            let meta = routine.project.clone();
            let hay = fold_str(&format!(
                "{name} {sched} {} {} {}",
                routine.name_en,
                routine.name_zh,
                meta.as_deref().unwrap_or("")
            ));
            candidates.push(SearchCandidate {
                kind: EntryKind::Routine,
                visual: LeadingVisual::Glyph("Clock01Icon"),
                title: name.clone(),
                meta,
                detail: None,
                trailing: Some(sched),
                shortcut: None,
                exact_terms: Vec::new(),
                folded_primary: fold_str(&name),
                folded_haystack: hay,
                recency: 24_000 - r_ix as i64,
                target: GlobalTarget::Routine(routine.id.clone()),
            });
        }

        // 3. The sample and test-host scenes search their in-memory threads.
        if !live && long_enough(&words) {
            let conv_hits = collect_conversation_hits(
                &self.sessions,
                &words,
                include_archived,
                t,
                &mut self.finder.index,
            );
            archived_hidden_matches += conv_hits.archived_skipped;
            candidates.extend(conv_hits.entries);
        }

        // 4. Settings sections (23 sections)
        if !remote_workspace {
            for (sec_ix, &sec) in ALL_SETTINGS_SECTIONS.iter().enumerate() {
                if live && !sec.available_in_live() {
                    continue;
                }
                let title = sec.title(t).to_owned();
                let hay = fold_str(&format!("{title} {}", section_keywords(sec)));
                candidates.push(SearchCandidate {
                    kind: EntryKind::Section,
                    visual: LeadingVisual::Glyph(sec.icon()),
                    title: title.clone(),
                    meta: Some(t.tr("Settings", "设置").to_owned()),
                    detail: None,
                    trailing: None,
                    shortcut: None,
                    exact_terms: Vec::new(),
                    folded_primary: fold_str(&title),
                    folded_haystack: hay,
                    recency: 5_000 - sec_ix as i64,
                    target: GlobalTarget::Section(sec),
                });
            }
        }

        // The isolated host has no installed remote desktop provider, and remote
        // workspace child windows stay scoped to chat sessions.
        for (act_ix, act) in GlobalAction::ALL.into_iter().enumerate() {
            if !act.available_in(live, self.demo, remote_workspace) {
                continue;
            }
            let title = act.label(t).to_owned();
            let hay = fold_str(&format!("{title} {}", act.keywords()));
            candidates.push(SearchCandidate {
                kind: EntryKind::Action,
                visual: LeadingVisual::Glyph(act.icon()),
                title: title.clone(),
                meta: None,
                detail: None,
                trailing: None,
                shortcut: act.shortcut_action(),
                exact_terms: Vec::new(),
                folded_primary: fold_str(&title),
                folded_haystack: hay,
                recency: 1_000 - act_ix as i64,
                target: GlobalTarget::Action(act),
            });
        }

        // Filter & bucket by kind
        let filtered: Vec<SearchCandidate> = if words.is_empty() {
            candidates
        } else {
            candidates
                .into_iter()
                .filter(|c| {
                    c.kind == EntryKind::Conversation
                        || matches_all_words(&c.folded_haystack, &words)
                })
                .collect()
        };

        let mut counts = [0usize; 10];
        counts[GlobalScope::All.index()] = filtered.len();

        let mut by_kind: [Vec<SearchCandidate>; 10] = Default::default();
        for item in filtered {
            if let Some(sc) = item.kind.scope() {
                counts[sc.index()] += 1;
            }
            let slot = EntryKind::GROUP_ORDER
                .iter()
                .position(|&k| k == item.kind)
                .unwrap_or(0);
            by_kind[slot].push(item);
        }

        if !words.is_empty() {
            for bucket in &mut by_kind {
                bucket.sort_by(|a, b| {
                    let ta = match_tier(a, &folded_query, &words);
                    let tb = match_tier(b, &folded_query, &words);
                    tb.cmp(&ta).then_with(|| b.recency.cmp(&a.recency))
                });
            }
        }

        let mut blocks = Vec::new();
        let mut rows = Vec::new();
        let mut child_cursor = 0usize;

        let mut push_group = |heading: String,
                              items: &[SearchCandidate],
                              total: usize,
                              more_scope: Option<GlobalScope>| {
            if items.is_empty() {
                return;
            }
            blocks.push(FlatBlock::Heading(heading));
            child_cursor += 1;

            for c in items {
                let row_ix = rows.len();
                rows.push(GlobalRow {
                    visual: c.visual.clone(),
                    title: c.title.clone(),
                    meta: c.meta.clone(),
                    detail: c.detail.clone(),
                    trailing: c.trailing.clone(),
                    shortcut: c.shortcut,
                    target: c.target.clone(),
                    scroll_child_ix: child_cursor,
                });
                blocks.push(FlatBlock::Item(row_ix));
                child_cursor += 1;
            }

            if scope == GlobalScope::All
                && total > items.len()
                && let Some(target_scope) = more_scope
            {
                let show_all_label = if t.zh {
                    format!("显示全部 {total} 条")
                } else {
                    format!("Show all {total}")
                };
                let row_ix = rows.len();
                rows.push(GlobalRow {
                    visual: LeadingVisual::Glyph("ArrowRight01Icon"),
                    title: show_all_label,
                    meta: None,
                    detail: None,
                    trailing: None,
                    shortcut: None,
                    target: GlobalTarget::SwitchScope(target_scope),
                    scroll_child_ix: child_cursor,
                });
                blocks.push(FlatBlock::Item(row_ix));
                child_cursor += 1;
            }
        };

        if scope != GlobalScope::All {
            let target_kind = EntryKind::GROUP_ORDER
                .into_iter()
                .find(|k| k.scope() == Some(scope));
            if let Some(kind) = target_kind {
                let slot = EntryKind::GROUP_ORDER
                    .iter()
                    .position(|&k| k == kind)
                    .unwrap_or(0);
                let list = &by_kind[slot];
                if !list.is_empty() {
                    let limit = if words.is_empty() {
                        SCOPE_EMPTY_LIMIT
                    } else {
                        SCOPE_QUERY_LIMIT
                    };
                    let slice = &list[..list.len().min(limit)];
                    let heading = if !words.is_empty() {
                        let total = list.len();
                        if t.zh {
                            format!("{total} 个结果")
                        } else if total == 1 {
                            "1 result".to_owned()
                        } else {
                            format!("{total} results")
                        }
                    } else {
                        scope.latest_heading(t).to_owned()
                    };
                    push_group(heading, slice, list.len(), None);
                }
            }
        } else if words.is_empty() {
            let mut recent: Vec<SearchCandidate> = by_kind
                .iter()
                .flatten()
                .filter(|c| c.kind.is_recent_eligible())
                .cloned()
                .collect();
            recent.sort_by_key(|item| std::cmp::Reverse(item.recency));
            if !recent.is_empty() {
                let take = recent.len().min(RECENT_LIMIT);
                push_group(
                    t.tr("Recent", "最近").to_owned(),
                    &recent[..take],
                    take,
                    None,
                );
            }
            let action_slot = EntryKind::GROUP_ORDER
                .iter()
                .position(|&k| k == EntryKind::Action)
                .unwrap();
            let actions = &by_kind[action_slot];
            push_group(
                t.tr("Actions", "操作").to_owned(),
                actions,
                actions.len(),
                None,
            );
        } else {
            for (slot, kind) in EntryKind::GROUP_ORDER.into_iter().enumerate() {
                let list = &by_kind[slot];
                if list.is_empty() {
                    continue;
                }
                let take = list.len().min(ALL_GROUP_LIMIT);
                push_group(
                    kind.group_heading(t).to_owned(),
                    &list[..take],
                    list.len(),
                    kind.scope(),
                );
            }
        }

        self.finder.global.words = words;
        self.finder.global.counts = counts;
        self.finder.global.archived_hidden_matches = archived_hidden_matches;
        self.finder.global.blocks = blocks;
        self.finder.global.rows = rows;
        if self.finder.global.selected >= self.finder.global.rows.len() {
            self.finder.global.selected = 0;
        }
    }

    pub(super) fn accept_global(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.finder.global.selected;
        let Some(row_item) = self.finder.global.rows.get(sel).cloned() else {
            return;
        };
        self.execute_global_target(row_item.target, window, cx);
    }

    fn execute_global_target(
        &mut self,
        target: GlobalTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = self.live.is_some();
        if live
            && self.finder.global.cache_key.as_ref().is_none_or(|key| {
                self.finder.global_input.as_ref().is_none_or(|input| {
                    let input = input.read(cx);
                    input.is_composing() || input.value().trim() != key.query
                })
            })
        {
            return;
        }
        match target {
            GlobalTarget::SwitchScope(scope) => {
                self.finder.global.set_scope(scope, live);
                if let Some(inp) = self.finder.global_input.clone() {
                    inp.update(cx, |s, cx| s.focus(window, cx));
                }
                cx.notify();
            }
            GlobalTarget::Session { index, archived } => {
                if live
                    && (!self.services_ready()
                        || self.sessions.get(index).and_then(listed_key).is_none())
                {
                    self.finder.global.invalidate();
                    self.notice(crate::host::live::label("not_found", self.theme), cx);
                } else if archived {
                    self.dismiss(window, cx);
                    self.notice(
                        self.theme.tr(
                            "Restore this session before opening it.",
                            "请先恢复此归档会话。",
                        ),
                        cx,
                    );
                } else {
                    self.open_session(index, window, cx);
                }
            }
            GlobalTarget::History { token, rank } => self.open_history_hit(token, rank, window, cx),
            GlobalTarget::ArchiveHistory { token, rank } => {
                self.open_archive_hit(token, rank, window, cx)
            }
            GlobalTarget::Conversation {
                session_ix,
                msg_ix,
                archived,
            } => {
                if archived {
                    self.dismiss(window, cx);
                    self.notice(
                        self.theme.tr(
                            "Restore this session before opening it.",
                            "请先恢复此归档会话。",
                        ),
                        cx,
                    );
                } else {
                    self.jump_to_message(session_ix, msg_ix, window, cx);
                }
            }
            GlobalTarget::Project(project) => {
                self.new_session(Some(project), window, cx);
            }
            GlobalTarget::Artifact {
                session_ix,
                open_deck,
            } => {
                self.open_session(session_ix, window, cx);
                if open_deck {
                    self.show_pane(Some(Pane::Deck), cx);
                }
            }
            GlobalTarget::Workflow(wf_id) => {
                self.navigate(Page::Marketplace, window, cx);
                self.ensure_inputs(window, cx);
                self.open_workflow_studio(
                    &wf_id,
                    WorkflowEntryOrigin::MarketplaceDirectory,
                    window,
                    cx,
                );
            }
            GlobalTarget::Routine(routine_id) => {
                self.navigate(Page::Routines, window, cx);
                self.ensure_inputs(window, cx);
                self.open_routine_detail(&routine_id, window, cx);
            }
            GlobalTarget::LiveBot(bot_id) => {
                self.open_live_search_bot(bot_id, window, cx);
            }
            GlobalTarget::LiveTask(task_id) => {
                self.open_live_search_task(task_id, window, cx);
            }
            GlobalTarget::LiveWorkflow(workflow_id) => {
                self.open_live_search_workflow(workflow_id, window, cx);
            }
            GlobalTarget::LiveArtifact(artifact_id) => {
                self.open_live_search_artifact(artifact_id, window, cx);
            }
            GlobalTarget::LiveRoutine(routine_id) => {
                self.open_live_search_routine(routine_id, window, cx);
            }
            GlobalTarget::Section(section) => {
                if self.is_remote_workspace() {
                    self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
                    return;
                }
                if live && section == SectionId::Remote {
                    self.open_host_settings(window, cx);
                } else {
                    self.settings.open_section(section);
                    self.navigate(Page::Settings, window, cx);
                }
            }
            GlobalTarget::Action(action) => self.run_global_action(action, window, cx),
        }
    }

    fn run_global_action(
        &mut self,
        action: GlobalAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !action.available_in(self.live.is_some(), self.demo, self.is_remote_workspace()) {
            self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
            return;
        }
        match action {
            GlobalAction::NewSession => {
                let proj = self
                    .sessions
                    .get(self.active)
                    .map(|s| s.project.clone())
                    .filter(|p| !p.trim().is_empty());
                self.new_session(proj, window, cx);
            }
            GlobalAction::NewBot => {
                self.navigate(Page::Bots, window, cx);
                if self.live.is_some() && self.services_ready() {
                    self.ensure_live_bots_loaded(cx);
                    if self.live_bots.mode == crate::bots_live::LiveBotMode::Browse {
                        self.open_live_bot_create(window, cx);
                    }
                }
            }
            GlobalAction::NewWorkflow => {
                if self.live.is_some() {
                    self.open_live_workflow_new(window, cx);
                } else {
                    self.new_workflow_draft("", window, cx);
                }
            }
            GlobalAction::ManageRoles => {
                self.settings.open_section(SectionId::Roles);
                self.navigate(Page::Settings, window, cx);
            }
            GlobalAction::NewRole => {
                self.settings.open_section(SectionId::Roles);
                self.navigate(Page::Settings, window, cx);
                if self.live.is_some() && self.services_ready() {
                    self.ensure_live_roles_loaded(cx);
                    if matches!(self.live_roles.mode, crate::roles_live::RolesViewMode::List) {
                        self.open_live_role_create(window, cx);
                    }
                }
            }
            GlobalAction::OpenProject => {
                self.dismiss(window, cx);
                self.prompt_open_project(window, cx);
            }
            GlobalAction::OpenOverview => self.navigate(Page::Overview, window, cx),
            GlobalAction::OpenTasks => {
                if self.live.is_some() {
                    self.open_live_tasks(None, window, cx);
                } else {
                    self.navigate(Page::Overview, window, cx);
                }
            }
            GlobalAction::OpenUsage => self.navigate(Page::Usage, window, cx),
            GlobalAction::OpenArtifacts => self.navigate(Page::Artifacts, window, cx),
            GlobalAction::OpenRoutines => self.navigate(Page::Routines, window, cx),
            GlobalAction::OpenMarketplace => {
                if self.live.is_none() {
                    self.catalog.market_view = MarketSubView::Directory;
                }
                self.navigate(Page::Marketplace, window, cx);
            }
            GlobalAction::OpenWorkflows => {
                if self.live.is_some() {
                    self.open_live_workflows(window, cx);
                } else {
                    self.catalog.market_space = MarketSpace::Discover;
                    self.catalog.discover_kind = MarketKindFilter::Workflows;
                    self.catalog.market_view = MarketSubView::Directory;
                    self.navigate(Page::Marketplace, window, cx);
                }
            }
            GlobalAction::OpenBots => self.navigate(Page::Bots, window, cx),
            GlobalAction::OpenRemoteDesktop => self.navigate(Page::RemoteDesktop, window, cx),
            GlobalAction::OpenSettings => self.navigate(Page::Settings, window, cx),
            GlobalAction::ShowShortcuts => self.open_shortcuts(window, cx),
            GlobalAction::ToggleSidebar => {
                self.dismiss(window, cx);
                self.toggle_sidebar(cx);
            }
            GlobalAction::StarKettu => {
                self.dismiss(window, cx);
                self.notice(
                    self.theme.tr(
                        "External browser actions are disabled in isolated preview mode.",
                        "隔离预览模式下未连接外部浏览器打开 GitHub。",
                    ),
                    cx,
                );
            }
        }
    }

    pub(super) fn render_global_panel(
        &mut self,
        w: f32,
        h: f32,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let live = self.live.is_some();
        let remote_workspace = self.is_remote_workspace();
        self.finder.global.remote_workspace = remote_workspace;
        if remote_workspace && !GlobalScope::REMOTE_WORKSPACE.contains(&self.finder.global.scope) {
            self.finder.global.scope = GlobalScope::All;
        }
        let query_raw = input.read(cx).value();
        let trimmed = query_raw.trim();
        let composing = input.read(cx).is_composing();
        let notice = self.sync_history_query(trimmed, composing, cx);
        let scope = self.finder.global.scope;
        let resource_banner = if remote_workspace || notice.is_some_and(Notice::invalid_query) {
            None
        } else {
            self.sync_live_search_resources(scope, cx)
        };
        if notice.is_some_and(Notice::invalid_query) {
            self.finder.global.clear_results();
        } else {
            self.sync_global_results(trimmed);
        }

        let notice = notice.filter(|n| {
            n.invalid_query()
                || matches!(scope, GlobalScope::All | GlobalScope::Conversations)
                || (scope == GlobalScope::Sessions && self.finder.global.include_archived)
        });
        let resource_banner = resource_banner.filter(|banner| {
            !(matches!(banner, ResourceBanner::LoadingMore) && notice == Some(Notice::Searching))
        });
        let empty_resource_banner = if self.finder.global.rows.is_empty()
            && notice.is_none()
            && resource_banner
                .as_ref()
                .is_some_and(ResourceBanner::replaces_empty)
        {
            resource_banner.clone()
        } else {
            None
        };
        let top_resource_banner = if empty_resource_banner.is_some() {
            None
        } else {
            resource_banner
        };
        let card_w = (w - 32.).clamp(320., 600.);
        let compact = card_w < 480.;
        let left = ((w - card_w) * 0.5).max(16.);
        let top = (h * 0.12).clamp(16., 96.);
        let notice_h = if notice.is_some() { 40. } else { 0. }
            + if top_resource_banner.is_some() {
                40.
            } else {
                0.
            };
        let max_list_h = (h - 240. - notice_h).clamp(160., 420.);

        let include_archived = self.finder.global.include_archived;
        let show_archived_toggle = !remote_workspace && scope.supports_archived();

        // 1. Top search bar
        let field = Input::new(input)
            .appearance(false)
            .aria_label(t.tr("Search", "搜索"));
        let clear_input = input.clone();
        let search_bar = row()
            .w_full()
            .h(px(48.))
            .flex_shrink_0()
            .pl(px(14.))
            .pr(px(12.))
            .gap(px(12.))
            .border_b(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(icon("Search01Icon", 16., muted(t)))
            .child(div().flex_1().min_w_0().child(field))
            .when(!query_raw.is_empty(), |el| {
                let clear_tip = t.tr("Clear (Esc)", "清空（Esc）");
                el.child(
                    row()
                        .id("global-search-clear")
                        .role(gpui::Role::Button)
                        .aria_label(clear_tip)
                        .size(px(22.))
                        .flex_shrink_0()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .tooltip(move |window, cx| Tooltip::new(clear_tip).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            clear_input.update(cx, |state, cx| {
                                state.set_value(String::new(), window, cx);
                                state.focus(window, cx);
                            });
                            this.finder.global.selected = 0;
                            this.finder.global.invalidate();
                            this.finder.history = Default::default();
                            cx.notify();
                        }))
                        .child(icon("CancelCircleIcon", 14., tone(t, 0.27, 0.30))),
                )
            })
            .when(!compact, |el| {
                el.child(
                    row()
                        .justify_center()
                        .min_w(px(22.))
                        .h(px(20.))
                        .px(px(5.))
                        .flex_shrink_0()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(icon("ArrowTurnBackwardIcon", 11., muted(t))),
                )
            });

        // 2. Scopes tab bar + optional archived filter toggle
        let mut scopes_strip = row()
            .id("global-search-scopes")
            .flex_1()
            .min_w_0()
            .p(px(8.))
            .gap(px(2.))
            .overflow_x_scroll()
            .track_scroll(&self.finder.global.scopes_scroll);

        let focus_for_scope = input.clone();
        for &sc in GlobalScope::available_for(live, remote_workspace) {
            let i = sc.index();
            let active_tab = sc == scope;
            let count = (sc != GlobalScope::All).then(|| self.finder.global.counts[i]);
            let focus_inp = focus_for_scope.clone();
            scopes_strip = scopes_strip.child(
                row()
                    .id(("global-scope", i))
                    .role(gpui::Role::Button)
                    .flex_shrink_0()
                    .h(px(26.))
                    .px(px(9.))
                    .gap(px(5.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(if active_tab {
                        t.c("shell-row")
                    } else {
                        muted(t)
                    })
                    .when(active_tab, |s| s.bg(tone(t, 0.05, 0.08)))
                    .when(!active_tab, |s| {
                        s.hover(|h| h.text_color(t.c("shell-row")).bg(t.c("bg-hover")))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.finder.global.set_scope(sc, live);
                        focus_inp.update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    }))
                    .child(sc.label(t))
                    .when_some(count, |el, c| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(tone(t, 0.27, 0.30))
                                .child(SharedString::from(c.to_string())),
                        )
                    }),
            );
        }

        let focus_for_arch = input.clone();
        let scopes_bar = row()
            .w_full()
            .h(px(52.))
            .flex_shrink_0()
            .border_b(px(0.5))
            .border_color(t.c("border-subtle"))
            .mb(px(4.))
            .child(
                div()
                    .relative()
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .flex()
                    .child(scopes_strip)
                    .child(crate::ui::horizontal_scrollbar(
                        "scope-bar",
                        &self.finder.global.scopes_scroll,
                        t,
                    )),
            )
            .when(show_archived_toggle, |bar| {
                bar.child(
                    row()
                        .flex_shrink_0()
                        .px(px(8.))
                        .border_l_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .id("global-archived-toggle")
                                .role(gpui::Role::Button)
                                .h(px(26.))
                                .px(px(9.))
                                .gap(px(5.))
                                .rounded(px(7.))
                                .cursor_pointer()
                                .text_size(px(12.))
                                .when(include_archived, |s| {
                                    s.bg(t.c("control-on-tint"))
                                        .border_1()
                                        .border_color(t.c("control-on").opacity(0.28))
                                        .text_color(t.c("control-on"))
                                })
                                .when(!include_archived, |s| {
                                    s.text_color(muted(t)).hover(|h| {
                                        h.bg(t.c("bg-hover")).text_color(t.c("shell-row"))
                                    })
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.finder.global.include_archived =
                                        !this.finder.global.include_archived;
                                    this.finder.global.selected = 0;
                                    this.finder.global.invalidate();
                                    focus_for_arch.update(cx, |state, cx| state.focus(window, cx));
                                    cx.notify();
                                }))
                                .child(icon(
                                    "Archive01Icon",
                                    13.,
                                    if include_archived {
                                        t.c("control-on")
                                    } else {
                                        muted(t)
                                    },
                                ))
                                .child(t.tr("Include archived", "包含已归档")),
                        ),
                )
            });

        // 3. Results list or empty state
        let list_body: AnyElement = if self.finder.global.rows.is_empty() && notice.is_some() {
            div().into_any_element()
        } else if let Some(ref banner) = empty_resource_banner {
            self.render_global_resource_empty(banner, scope, input, cx)
        } else if self.finder.global.rows.is_empty() {
            self.render_global_empty(trimmed, input, cx)
        } else {
            let mut list_col = col()
                .id("global-search-list")
                .w_full()
                .max_h(px(max_list_h))
                .px(px(4.))
                .pb(px(4.))
                .overflow_y_scroll()
                .track_scroll(&self.finder.global.list_scroll);

            let selected = self
                .finder
                .global
                .selected
                .min(self.finder.global.rows.len() - 1);
            let words = self.finder.global.words.clone();
            let mark_bg = t.c("comment-mark");
            let blocks = self.finder.global.blocks.clone();

            for block in blocks {
                match block {
                    FlatBlock::Heading(label) => {
                        let text = if t.zh { label } else { label.to_uppercase() };
                        list_col = list_col.child(
                            div()
                                .w_full()
                                .flex_shrink_0()
                                .pt(px(10.))
                                .pb(px(4.))
                                .px(px(8.))
                                .text_size(px(10.))
                                .line_height(px(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(muted(t))
                                .child(text),
                        );
                    }
                    FlatBlock::Item(row_ix) => {
                        let item = self.finder.global.rows[row_ix].clone();
                        let is_selected = row_ix == selected;
                        let has_detail = item.detail.is_some();

                        let leading = match &item.visual {
                            LeadingVisual::Agent(agent) => {
                                icon(agent, 16., agent_mark_color(agent, t)).into_any_element()
                            }
                            LeadingVisual::Bot { palette, label } => {
                                crate::pages::kit::bot_avatar_box(*palette, label, 20., t)
                                    .into_any_element()
                            }
                            LeadingVisual::Folder => {
                                icon("FolderMark", 17., t.c("project-folder-body"))
                                    .into_any_element()
                            }
                            LeadingVisual::Glyph(glyph) => icon(
                                glyph,
                                16.,
                                if is_selected {
                                    t.c("shell-row")
                                } else {
                                    muted(t)
                                },
                            )
                            .into_any_element(),
                        };

                        let title_el = marked_text(&item.title, &words, mark_bg, None, None);
                        let mut first_line = row().w_full().min_w_0().gap(px(8.)).child(
                            div()
                                .min_w_0()
                                .when(item.meta.is_some() && !compact, |s| {
                                    s.max_w(px(card_w * 0.58))
                                })
                                .truncate()
                                .text_color(t.c("shell-row"))
                                .child(title_el),
                        );
                        if !compact && let Some(ref meta) = item.meta {
                            let meta_el = marked_text(meta, &words, mark_bg, None, None);
                            first_line = first_line.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(muted(t))
                                    .child(meta_el),
                            );
                        }

                        let middle = if let Some(ref detail) = item.detail {
                            let detail_el = marked_text(detail, &words, mark_bg, None, None);
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(first_line)
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(muted(t))
                                        .child(detail_el),
                                )
                                .into_any_element()
                        } else {
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(first_line)
                                .into_any_element()
                        };

                        let target = item.target.clone();
                        let mut item_el = row()
                            .id(("global-item", row_ix))
                            .w_full()
                            .flex_shrink_0()
                            .when(!has_detail, |s| s.h(px(36.)))
                            .when(has_detail, |s| s.min_h(px(52.)).py(px(7.)))
                            .px(px(8.))
                            .gap(px(10.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(is_selected, |s| s.bg(t.c("bg-selected")))
                            .when(!is_selected, |s| s.hover(|h| h.bg(t.c("bg-hover"))))
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                if this.finder.global.selected != row_ix {
                                    this.finder.global.selected = row_ix;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.finder.global.selected = row_ix;
                                this.execute_global_target(target.clone(), window, cx);
                            }))
                            .child(
                                row()
                                    .size(px(20.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .child(leading),
                            )
                            .child(middle);

                        if let Some(ref trail) = item.trailing {
                            item_el = item_el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(12.))
                                    .text_color(muted(t))
                                    .child(SharedString::from(trail.clone())),
                            );
                        }

                        if !compact && let Some(action) = item.shortcut {
                            let caps = crate::settings::combo_to_caps(
                                self.settings.shortcuts.binding(action),
                            );
                            item_el = item_el.child(row().flex_shrink_0().gap(px(2.)).children(
                                caps.into_iter().map(|cap| {
                                    kbd_chip(cap, t)
                                        .when(is_selected, |s| s.text_color(tone(t, 0.61, 0.62)))
                                }),
                            ));
                        }

                        list_col = list_col.child(item_el);
                    }
                }
            }

            div()
                .relative()
                .max_h(px(max_list_h))
                .child(list_col.pr(px(crate::ui::SCROLLBAR_WIDTH + 4.)))
                .child(crate::ui::scrollbar(
                    "global-search-bar",
                    &self.finder.global.list_scroll,
                    t,
                ))
                .into_any_element()
        };

        // 4. Footer hints bar
        let mut card = col()
            .id("finder-global-card")
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(card_w))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .shadow(global_shadow(t))
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(search_bar)
            .child(scopes_bar)
            .when_some(notice, |card, status| {
                let focus = input.clone();
                let retry = if status == Notice::Indexing {
                    t.tr("Refresh", "刷新")
                } else {
                    t.tr("Retry", "重试")
                };
                card.child(
                    row()
                        .w_full()
                        .min_h(px(40.))
                        .px(px(14.))
                        .gap(px(8.))
                        .text_size(px(12.5))
                        .text_color(t.c("text-secondary"))
                        .child(div().flex_1().min_w_0().child(status.label(t)))
                        .when(status.retryable(), |line| {
                            line.child(
                                row()
                                    .id("history-search-retry")
                                    .role(gpui::Role::Button)
                                    .aria_label(retry)
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .h(px(26.))
                                    .px(px(8.))
                                    .rounded(px(6.))
                                    .text_color(t.c("shell-row"))
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.finder.history = Default::default();
                                        this.finder.global.clear_results();
                                        focus.update(cx, |input, cx| input.focus(window, cx));
                                        cx.notify();
                                    }))
                                    .child(retry),
                            )
                        }),
                )
            })
            .when_some(top_resource_banner, |card, banner| {
                let focus = input.clone();
                let retry = t.tr("Retry", "重试");
                card.child(
                    row()
                        .w_full()
                        .min_h(px(40.))
                        .px(px(14.))
                        .gap(px(8.))
                        .text_size(px(12.5))
                        .text_color(t.c("text-secondary"))
                        .child(div().flex_1().min_w_0().child(banner.label(t)))
                        .when(banner.retryable(), |line| {
                            line.child(
                                row()
                                    .id("resource-search-retry")
                                    .role(gpui::Role::Button)
                                    .aria_label(retry)
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .h(px(26.))
                                    .px(px(8.))
                                    .rounded(px(6.))
                                    .text_color(t.c("shell-row"))
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.retry_live_search_resources(scope, cx);
                                        focus.update(cx, |input, cx| input.focus(window, cx));
                                    }))
                                    .child(retry),
                            )
                        }),
                )
            })
            .child(list_body);

        if !compact {
            let hints = row()
                .gap(px(14.))
                .child(
                    row()
                        .gap(px(4.))
                        .child(
                            row()
                                .gap(px(2.))
                                .child(kbd_chip("↑", t))
                                .child(kbd_chip("↓", t)),
                        )
                        .child(t.tr("Navigate", "选择")),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .child(kbd_chip("↵", t))
                        .child(t.tr("Open", "打开")),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .child(kbd_chip("⇥", t))
                        .child(t.tr("Next scope", "下一个范围")),
                );

            let footer = row()
                .w_full()
                .h(px(40.))
                .flex_shrink_0()
                .px(px(12.))
                .justify_between()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(12.))
                .text_color(muted(t))
                .child(hints)
                .when(include_archived && show_archived_toggle, |f| {
                    f.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("control-on"))
                            .child(t.tr("Archived included", "已包含归档")),
                    )
                });
            card = card.child(footer);
        }

        card.into_any_element()
    }

    fn render_global_resource_empty(
        &self,
        banner: &ResourceBanner,
        scope: GlobalScope,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let focus_inp = input.clone();
        let retry = t.tr("Retry", "重试");
        col()
            .w_full()
            .py(px(30.))
            .px(px(16.))
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .max_w(px(460.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-row"))
                    .text_center()
                    .child(banner.label(t)),
            )
            .when(banner.retryable(), |el| {
                el.child(
                    row()
                        .id("empty-resource-retry")
                        .role(gpui::Role::Button)
                        .aria_label(retry)
                        .h(px(28.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .hover(|s| s.bg(t.c("bg-hover")).border_color(t.c("border-strong")))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-row"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.retry_live_search_resources(scope, cx);
                            focus_inp.update(cx, |state, cx| state.focus(window, cx));
                        }))
                        .child(retry),
                )
            })
            .into_any_element()
    }

    fn render_global_empty(
        &self,
        trimmed: &str,
        input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let scope = self.finder.global.scope;
        let short_conv = scope == GlobalScope::Conversations
            && !trimmed.is_empty()
            && !long_enough(&self.finder.global.words);

        let headline: String = if scope == GlobalScope::Conversations && trimmed.is_empty() {
            scope.empty_label(t).to_owned()
        } else if short_conv {
            t.tr(
                "Type at least 2 characters to search conversations.",
                "至少输入 2 个字才搜对话。",
            )
            .to_owned()
        } else if !trimmed.is_empty() {
            if scope == GlobalScope::Conversations {
                if t.zh {
                    format!("没有对话提到“{trimmed}”")
                } else {
                    format!("No conversation mentions “{trimmed}”")
                }
            } else if t.zh {
                format!("没有结果匹配“{trimmed}”")
            } else {
                format!("No results for “{trimmed}”")
            }
        } else {
            scope.empty_label(t).to_owned()
        };

        let subline: Option<String> = if !trimmed.is_empty() && !short_conv {
            Some(if scope == GlobalScope::All {
                if self.is_remote_workspace() {
                    t.tr(
                        "Searched sessions, conversations, projects and actions.",
                        "已搜索会话、对话、项目和操作。",
                    )
                    .to_owned()
                } else {
                    t.tr(
                        "Searched sessions, Bots, tasks, workflows, conversations, artifacts, routines, projects, settings and actions.",
                        "已搜索会话、Bot、需求、工作流、对话、产物、定时任务、项目、设置和操作。",
                    )
                    .to_owned()
                }
            } else if t.zh {
                format!("只搜了{}，按 Tab 搜更多。", scope.label(t))
            } else {
                format!(
                    "Searched {} only. Press Tab to search more.",
                    scope.label(t)
                )
            })
        } else {
            None
        };

        let arch_matches = self.finder.global.archived_hidden_matches;
        let offer_archived = !self.is_remote_workspace()
            && !self.finder.global.include_archived
            && scope.supports_archived()
            && !trimmed.is_empty()
            && !short_conv
            && (arch_matches > 0 || matches!(scope, GlobalScope::Conversations | GlobalScope::All));

        let focus_inp = input.clone();
        col()
            .w_full()
            .py(px(30.))
            .px(px(16.))
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-row"))
                    .text_center()
                    .child(headline),
            )
            .when_some(subline, |el, sub| {
                el.child(
                    div()
                        .max_w(px(460.))
                        .text_size(px(12.5))
                        .text_color(muted(t))
                        .text_center()
                        .child(sub),
                )
            })
            .when(offer_archived, |el| {
                let count_note = (arch_matches > 0).then(|| {
                    if t.zh {
                        format!("已归档会话中有 {arch_matches} 条匹配")
                    } else if arch_matches == 1 {
                        "1 match in archived sessions".to_owned()
                    } else {
                        format!("{arch_matches} matches in archived sessions")
                    }
                });
                el.child(
                    col()
                        .mt(px(8.))
                        .items_center()
                        .gap(px(6.))
                        .when_some(count_note, |c, txt| {
                            c.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .child(txt),
                            )
                        })
                        .child(
                            row()
                                .id("empty-try-archived")
                                .role(gpui::Role::Button)
                                .h(px(28.))
                                .px(px(11.))
                                .gap(px(6.))
                                .rounded(px(7.))
                                .cursor_pointer()
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .hover(|s| s.bg(t.c("bg-hover")).border_color(t.c("border-strong")))
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-row"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.finder.global.include_archived = true;
                                    this.finder.global.selected = 0;
                                    this.finder.global.invalidate();
                                    focus_inp.update(cx, |state, cx| state.focus(window, cx));
                                    cx.notify();
                                }))
                                .child(icon("Archive01Icon", 13., t.c("text-secondary")))
                                .child(t.tr("Search archived sessions", "搜索已归档会话")),
                        ),
                )
            })
            .into_any_element()
    }
}

struct ConversationHitsResult {
    entries: Vec<SearchCandidate>,
    archived_skipped: usize,
}

fn message_badge(count: usize, t: Theme) -> String {
    if t.zh {
        format!("{count} 条消息")
    } else if count == 1 {
        "1 message".to_owned()
    } else {
        format!("{count} messages")
    }
}

fn collect_conversation_hits(
    sessions: &[Session],
    words: &[String],
    include_archived: bool,
    t: Theme,
    store: &mut IndexStore,
) -> ConversationHitsResult {
    let mut entries = Vec::new();
    let mut archived_skipped = 0usize;

    for (s_ix, session) in sessions.iter().enumerate() {
        if session.messages.is_empty() {
            continue;
        }
        let indexed = store.session(s_ix, session);
        let mut matched_msgs = 0usize;
        let mut newest_entry = None;

        for entry in &indexed.entries {
            if matches_all_words(&entry.folded, words) {
                matched_msgs += 1;
                newest_entry = Some(entry);
            }
        }

        let Some(best) = newest_entry else {
            continue;
        };

        if session.archived && !include_archived {
            archived_skipped += 1;
            continue;
        }

        let (snippet, _) = snippet_around(&best.plain, words, 0, 82);
        let msg_badge = message_badge(matched_msgs, t);
        let trailing = if session.archived {
            format!("{} · {msg_badge}", t.tr("Archived", "已归档"))
        } else {
            msg_badge
        };
        let project_label = if session.project.trim().is_empty() {
            t.tr("No project", "无项目").to_owned()
        } else {
            session.project.clone()
        };

        entries.push(SearchCandidate {
            kind: EntryKind::Conversation,
            visual: LeadingVisual::Agent(session.agent),
            title: session.title.clone(),
            meta: Some(project_label),
            detail: Some(snippet),
            trailing: Some(trailing),
            shortcut: None,
            exact_terms: Vec::new(),
            folded_primary: fold_str(&session.title),
            folded_haystack: String::new(),
            recency: 28_000 - s_ix as i64 + (matched_msgs.min(999) as i64),
            target: GlobalTarget::Conversation {
                session_ix: s_ix,
                msg_ix: best.msg_ix,
                archived: session.archived,
            },
        });
    }

    ConversationHitsResult {
        entries,
        archived_skipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_tabs_cover_all_ten_scopes_in_both_directions() {
        use GlobalScope::*;
        let order = [
            All,
            Sessions,
            Bots,
            Tasks,
            Workflows,
            Conversations,
            Artifacts,
            Routines,
            Projects,
            Settings,
        ];
        for (i, &scope) in order.iter().enumerate() {
            let next = order[(i + 1) % order.len()];
            let prev = order[(i + order.len() - 1) % order.len()];
            assert_eq!(scope.step(1, true), next);
            assert_eq!(scope.step(-1, true), prev);
            assert_eq!(scope.step(1, false), next);
            assert_eq!(scope.step(-1, false), prev);
        }
    }

    #[test]
    fn exact_terms_rank_bot_handles_and_workflow_ids_highest() {
        let bot = SearchCandidate {
            kind: EntryKind::Bot,
            visual: LeadingVisual::Glyph("BotIcon"),
            title: "Release Helper".into(),
            meta: Some("@ops".into()),
            detail: None,
            trailing: None,
            shortcut: None,
            exact_terms: vec!["release helper".into(), "@ops".into(), "ops".into()],
            folded_primary: "release helper @ops ops".into(),
            folded_haystack: "release helper @ops ops deploy".into(),
            recency: 100,
            target: GlobalTarget::LiveBot("bot-1".into()),
        };
        let words_handle = query_words("@ops");
        assert_eq!(match_tier(&bot, "@ops", &words_handle), 3);
        let words_raw = query_words("ops");
        assert_eq!(match_tier(&bot, "ops", &words_raw), 3);
        let words_meta = query_words("deploy");
        assert_eq!(match_tier(&bot, "deploy", &words_meta), 1);
    }

    #[test]
    fn live_actions_open_enabled_pages_and_distinguish_open_bots_from_new_bot() {
        for act in [
            GlobalAction::NewBot,
            GlobalAction::NewWorkflow,
            GlobalAction::ManageRoles,
            GlobalAction::NewRole,
            GlobalAction::OpenOverview,
            GlobalAction::OpenTasks,
            GlobalAction::OpenArtifacts,
            GlobalAction::OpenRoutines,
            GlobalAction::OpenMarketplace,
            GlobalAction::OpenWorkflows,
            GlobalAction::OpenUsage,
            GlobalAction::OpenBots,
            GlobalAction::OpenRemoteDesktop,
            GlobalAction::OpenSettings,
        ] {
            assert!(act.available_live(), "{act:?} should be available in live");
        }
        assert!(
            !GlobalAction::StarKettu.available_live(),
            "StarKettu should stay disabled in live"
        );
        assert!(GlobalAction::OpenRemoteDesktop.available_in(true, false, false));
        assert!(GlobalAction::OpenRemoteDesktop.available_in(false, true, false));
        assert!(!GlobalAction::OpenRemoteDesktop.available_in(false, false, false));
        assert!(!GlobalAction::OpenRemoteDesktop.available_in(true, false, true));
        assert_eq!(GlobalAction::OpenBots.icon(), "BotIcon");
        assert_eq!(GlobalAction::NewBot.icon(), "Add01Icon");
        assert_eq!(GlobalAction::OpenRemoteDesktop.icon(), "ComputerIcon");

        for zh in [false, true] {
            let t = Theme {
                dark: false,
                zh,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            };
            assert_ne!(
                GlobalAction::OpenBots.label(t),
                GlobalAction::NewBot.label(t)
            );
            assert_ne!(
                GlobalAction::OpenWorkflows.label(t),
                GlobalAction::NewWorkflow.label(t)
            );
            for (act, query) in [
                (GlobalAction::OpenOverview, "overview"),
                (GlobalAction::OpenOverview, "总览"),
                (GlobalAction::OpenTasks, "tasks"),
                (GlobalAction::OpenTasks, "任务"),
                (GlobalAction::OpenArtifacts, "artifacts"),
                (GlobalAction::OpenArtifacts, "产物"),
                (GlobalAction::OpenRoutines, "routines"),
                (GlobalAction::OpenRoutines, "定时任务"),
                (GlobalAction::OpenMarketplace, "marketplace"),
                (GlobalAction::OpenMarketplace, "市场"),
                (GlobalAction::OpenWorkflows, "workflows"),
                (GlobalAction::OpenWorkflows, "工作流"),
                (GlobalAction::NewWorkflow, "new workflow"),
                (GlobalAction::NewWorkflow, "新建工作流"),
                (GlobalAction::NewWorkflow, "创建工作流"),
                (GlobalAction::ManageRoles, "roles"),
                (GlobalAction::ManageRoles, "角色"),
                (GlobalAction::NewRole, "new role"),
                (GlobalAction::NewRole, "新建角色"),
                (GlobalAction::OpenBots, "open bots"),
                (GlobalAction::OpenBots, "机器人"),
                (GlobalAction::NewBot, "new bot"),
                (GlobalAction::NewBot, "新建 bot"),
                (GlobalAction::NewBot, "创建机器人"),
                (GlobalAction::OpenRemoteDesktop, "remote desktop"),
                (GlobalAction::OpenRemoteDesktop, "远程桌面"),
                (GlobalAction::OpenRemoteDesktop, "远程控制"),
            ] {
                let hay = fold_str(&format!("{} {}", act.label(t), act.keywords()));
                let words = query_words(query);
                assert!(
                    matches_all_words(&hay, &words),
                    "{act:?} should match {query:?} (zh={zh})"
                );
            }
            for query in ["hosts", "add host", "添加电脑", "电脑"] {
                let hay = fold_str(&format!(
                    "{} {}",
                    SectionId::Remote.title(t),
                    section_keywords(SectionId::Remote)
                ));
                let words = query_words(query);
                assert!(
                    matches_all_words(&hay, &words),
                    "SectionId::Remote should match {query:?} (zh={zh})"
                );
            }
        }
    }

    #[test]
    fn remote_workspace_global_search_limits_scopes_and_actions_to_chat() {
        use GlobalScope::*;
        assert_eq!(
            GlobalScope::available_for(true, true),
            &[All, Sessions, Conversations, Projects]
        );
        assert_eq!(coerce_remote_scope(All, All.step(1, true)), Sessions);
        assert_eq!(
            coerce_remote_scope(Sessions, Sessions.step(1, true)),
            Conversations
        );
        assert_eq!(
            coerce_remote_scope(Conversations, Conversations.step(1, true)),
            Projects
        );
        assert_eq!(coerce_remote_scope(Projects, Projects.step(1, true)), All);
        assert_eq!(coerce_remote_scope(All, All.step(-1, true)), Projects);
        assert_eq!(
            coerce_remote_scope(Projects, Projects.step(-1, true)),
            Conversations
        );
        assert_eq!(
            coerce_remote_scope(Conversations, Conversations.step(-1, true)),
            Sessions
        );
        assert_eq!(coerce_remote_scope(Sessions, Sessions.step(-1, true)), All);

        let remote_actions: Vec<GlobalAction> = GlobalAction::ALL
            .into_iter()
            .filter(|act| act.available_in(true, false, true))
            .collect();
        assert_eq!(
            remote_actions,
            vec![
                GlobalAction::NewSession,
                GlobalAction::ShowShortcuts,
                GlobalAction::ToggleSidebar,
            ]
        );
    }
}
