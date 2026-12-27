use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
};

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
    settings::{SectionId, SidebarPage},
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, motion, row, test_target},
    worktrees_live::icons::ProjectIcon,
};

use super::index::{
    IndexStore, SessionStamp, fold_str, long_enough, marked_text, matches_all_words, query_words,
    snippet_around,
};
use super::live::{Notice, listed_key};
use super::resources::{LiveResourcesStamp, ResourceBanner};

const RECENT_LIMIT: usize = 6;
const ALL_GROUP_LIMIT: usize = 3;
const SCOPE_EMPTY_LIMIT: usize = 20;
const SCOPE_QUERY_LIMIT: usize = 50;

const ALL_SETTINGS_SECTIONS: &[SectionId] = &[
    SectionId::General,
    SectionId::Appearance,
    SectionId::Layout,
    SectionId::Conversation,
    SectionId::Notifications,
    SectionId::Shortcuts,
    SectionId::Browser,
    SectionId::Account,
    SectionId::Hosts,
    SectionId::Agents,
    SectionId::Roles,
    SectionId::Harnesses,
    SectionId::Providers,
    SectionId::Memory,
    SectionId::Workflows,
    SectionId::Devtools,
    SectionId::Artifacts,
    SectionId::Remote,
    SectionId::SshServers,
    SectionId::Permissions,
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

    const REMOTE_WORKSPACE: [Self; 9] = [
        Self::All,
        Self::Sessions,
        Self::Bots,
        Self::Tasks,
        Self::Workflows,
        Self::Conversations,
        Self::Artifacts,
        Self::Routines,
        Self::Projects,
    ];

    pub(super) fn index(self) -> usize {
        Self::ALL.iter().position(|&s| s == self).unwrap_or(0)
    }

    fn bit(self) -> u16 {
        1u16 << self.index()
    }

    fn available_for(_live: bool, remote_workspace: bool) -> &'static [Self] {
        if remote_workspace {
            &Self::REMOTE_WORKSPACE
        } else {
            &Self::ALL
        }
    }

    fn tab_index_for(self, live: bool, remote_workspace: bool) -> usize {
        Self::available_for(live, remote_workspace)
            .iter()
            .position(|&s| s == self)
            .unwrap_or(0)
    }

    pub(super) fn step_for(self, delta: isize, live: bool, remote_workspace: bool) -> Self {
        let tabs = Self::available_for(live, remote_workspace);
        let next = (self.tab_index_for(live, remote_workspace) as isize + delta)
            .rem_euclid(tabs.len() as isize);
        tabs[next as usize]
    }

    #[cfg(test)]
    pub(super) fn step(self, delta: isize, live: bool) -> Self {
        self.step_for(delta, live, false)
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
    RestartSession,
    NewBot,
    NewWorkflow,
    ManageRoles,
    NewRole,
    OpenProject,
    ImportSessions,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrontRestartMode {
    Offered,
    Waiting,
}

impl GlobalAction {
    const ALL: [Self; 21] = [
        Self::NewSession,
        Self::RestartSession,
        Self::NewBot,
        Self::NewWorkflow,
        Self::ManageRoles,
        Self::NewRole,
        Self::OpenProject,
        Self::ImportSessions,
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

    fn page_gate(self) -> Option<Page> {
        match self {
            Self::NewBot | Self::OpenBots => Some(Page::Bots),
            Self::NewWorkflow | Self::OpenMarketplace | Self::OpenWorkflows => {
                Some(Page::Marketplace)
            }
            Self::ManageRoles | Self::NewRole | Self::ImportSessions | Self::OpenSettings => {
                Some(Page::Settings)
            }
            Self::OpenOverview | Self::OpenTasks => Some(Page::Overview),
            Self::OpenUsage => Some(Page::Usage),
            Self::OpenArtifacts => Some(Page::Artifacts),
            Self::OpenRoutines => Some(Page::Routines),
            Self::OpenRemoteDesktop => Some(Page::RemoteDesktop),
            Self::NewSession
            | Self::RestartSession
            | Self::OpenProject
            | Self::ShowShortcuts
            | Self::ToggleSidebar
            | Self::StarKettu => None,
        }
    }

    fn sidebar_page(self) -> Option<SidebarPage> {
        match self {
            Self::OpenOverview => Some(SidebarPage::Overview),
            Self::OpenArtifacts => Some(SidebarPage::Artifacts),
            Self::OpenRoutines => Some(SidebarPage::Routines),
            Self::OpenMarketplace => Some(SidebarPage::Marketplace),
            Self::OpenUsage => Some(SidebarPage::Usage),
            Self::OpenRemoteDesktop => Some(SidebarPage::RemoteDesktop),
            _ => None,
        }
    }

    #[cfg(test)]
    fn available_live(self) -> bool {
        self.available_in(true, false, false)
    }

    fn available_in(self, live: bool, demo: bool, remote_workspace: bool) -> bool {
        if remote_workspace {
            if !live || matches!(self, Self::StarKettu | Self::ImportSessions) {
                return false;
            }
            return self.page_gate().is_none_or(Page::available_on_host);
        }
        if live {
            return self.page_gate().is_none_or(Page::available_in_live);
        }
        if matches!(self, Self::ImportSessions | Self::RestartSession) {
            return false;
        }
        if !demo && matches!(self, Self::OpenRemoteDesktop) {
            return false;
        }
        true
    }

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::NewSession => t.tr("New session", "新建会话"),
            Self::RestartSession => t.tr("Restart session", "重启会话"),
            Self::NewBot => t.tr("New Bot", "新建 Bot"),
            Self::NewWorkflow => t.tr("New workflow", "新建工作流"),
            Self::ManageRoles => t.tr("Manage roles", "管理角色"),
            Self::NewRole => t.tr("New role", "新建角色"),
            Self::OpenProject => t.tr("Open project…", "打开项目…"),
            Self::ImportSessions => t.tr("Import sessions…", "导入会话…"),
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
            Self::RestartSession => "RefreshIcon",
            Self::NewBot | Self::NewRole => "Add01Icon",
            Self::NewWorkflow | Self::OpenWorkflows => "FlowIcon",
            Self::ManageRoles => "UserStar01Icon",
            Self::OpenProject => "FolderOpenIcon",
            Self::ImportSessions => "InboxDownloadIcon",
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
            Self::RestartSession => {
                "restart session reload refresh cancel scheduled 重启会话 重启 取消重启"
            }
            Self::NewBot => "new bot bots agent assistant automation 新建机器人 创建机器人",
            Self::NewWorkflow => {
                "new workflow workflows pipeline flow yaml 新建工作流 创建工作流 创建流程"
            }
            Self::ManageRoles => "manage roles role persona prompt system 管理角色 角色管理",
            Self::NewRole => "new role roles persona prompt create 新建角色 创建角色",
            Self::OpenProject => {
                "open project folder directory repo workspace 打开项目 打开文件夹 仓库"
            }
            Self::ImportSessions => {
                "import sessions migrate cli claude codex history 导入会话 迁移会话"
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
                "open marketplace market plugins skills mcp 打开市场 市场 插件 技能"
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SessionTarget {
    Demo(usize),
    Live(SharedString),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum GlobalTarget {
    Session {
        session: SessionTarget,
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
    PluginSetting {
        plugin_id: String,
        setting_key: String,
    },
    Action(GlobalAction),
    SwitchScope(GlobalScope),
    ExpandScope(GlobalScope),
    ExpandActions,
    ExpandPluginGroup(String),
    PluginSidebarPage(Box<crate::market_live::slots::Entry>),
    PluginDeclaredAction {
        plugin_id: String,
        action_id: String,
        title: String,
    },
    PluginHome(String),
    PluginSearchResult {
        entry: Box<crate::market_live::slots::Entry>,
        row_id: String,
        open: Option<super::plugins::PluginSearchOpen>,
        url: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(super) enum LeadingVisual {
    Glyph(&'static str),
    Agent(&'static str),
    Bot(usize),
    Folder,
    Project { path: String, is_git: bool },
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
    live_key: Option<SharedString>,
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
    workspace_includes_local: bool,
    active_host_filter: Option<String>,
    front_restart: Option<FrontRestartMode>,
    repo_starred: bool,
    live_projects_hash: u64,
    sidebar_pages: [bool; 7],
    history_token: Option<u32>,
    resources_stamp: LiveResourcesStamp,
    plugin_search_revision: u64,
    plugin_slots_stamp: u64,
    active_session: usize,
    catalog_revision: u64,
    query: String,
    scope: GlobalScope,
    include_archived: bool,
    expanded_scopes: u16,
    expanded_actions: bool,
    zh: bool,
}

#[derive(Default)]
pub(super) struct GlobalState {
    pub(super) scope: GlobalScope,
    remote_workspace: bool,
    pub(super) include_archived: bool,
    pub(super) has_remote_matches: bool,
    expanded_scopes: u16,
    expanded_actions: bool,
    pub(super) selected: usize,
    selection_lost: bool,
    pub(super) scopes_scroll: ScrollHandle,
    pub(super) list_scroll: ScrollHandle,
    cache_key: Option<GlobalCacheKey>,
    pub(super) words: Vec<String>,
    pub(super) counts: [usize; 10],
    pub(super) archived_hidden_matches: usize,
    blocks: Vec<FlatBlock>,
    pub(super) rows: Vec<GlobalRow>,
}

fn workspace_remote_query_for(
    scope: GlobalScope,
    trimmed: &str,
    include_local: bool,
) -> Option<(&'static str, &str)> {
    match scope {
        GlobalScope::All => {
            if !trimmed.is_empty() {
                Some(("search", trimmed))
            } else if !include_local {
                Some(("sessions", ""))
            } else {
                None
            }
        }
        GlobalScope::Sessions => Some(("sessions", trimmed)),
        GlobalScope::Bots => Some(("bots", trimmed)),
        GlobalScope::Tasks => Some(("tasks", trimmed)),
        GlobalScope::Workflows => Some(("workflows", trimmed)),
        GlobalScope::Conversations => {
            let words = query_words(trimmed);
            long_enough(&words).then_some(("conversations", trimmed))
        }
        GlobalScope::Artifacts => Some(("artifacts", trimmed)),
        GlobalScope::Routines => Some(("routines", trimmed)),
        GlobalScope::Projects => Some(("projects", trimmed)),
        GlobalScope::Settings => None,
    }
}

fn should_remote_replace_empty(
    has_remote_panel: bool,
    local_rows_empty: bool,
    include_local: bool,
    remote_active: bool,
) -> bool {
    has_remote_panel && local_rows_empty && (!include_local || remote_active)
}

fn coerce_remote_scope(current: GlobalScope, requested: GlobalScope) -> GlobalScope {
    if GlobalScope::REMOTE_WORKSPACE.contains(&requested) {
        return requested;
    }
    let prev = current.step_for(-1, true, false);
    let delta = if requested == prev { -1 } else { 1 };
    let mut probe = requested;
    for _ in 0..GlobalScope::ALL.len() {
        if GlobalScope::REMOTE_WORKSPACE.contains(&probe) {
            return probe;
        }
        probe = probe.step_for(delta, true, false);
    }
    GlobalScope::All
}

impl GlobalState {
    pub(super) fn reset_for_open(&mut self) {
        self.scope = GlobalScope::All;
        self.include_archived = false;
        self.clear_expanded();
        self.clear_results();
        self.scopes_scroll.scroll_to_item(0);
    }

    pub(super) fn clear_expanded(&mut self) {
        self.expanded_scopes = 0;
        self.expanded_actions = false;
    }

    pub(super) fn is_scope_expanded(&self, scope: GlobalScope) -> bool {
        (self.expanded_scopes & scope.bit()) != 0
    }

    pub(super) fn expand_scope(&mut self, scope: GlobalScope) {
        self.expanded_scopes |= scope.bit();
    }

    pub(super) fn invalidate(&mut self) {
        self.cache_key = None;
    }

    // Expanding a group replaces its "show all" row with the next result at that position.
    fn forget_rows(&mut self) {
        self.invalidate();
        self.blocks.clear();
        self.rows.clear();
        self.selection_lost = false;
    }

    pub(super) fn clear_results(&mut self) {
        self.forget_rows();
        self.has_remote_matches = false;
        self.selected = 0;
        self.list_scroll.scroll_to_item(0);
        self.words.clear();
        self.counts.fill(0);
        self.archived_hidden_matches = 0;
    }

    fn replace_rows(&mut self, rows: Vec<GlobalRow>) {
        if let Some(current) = self.rows.get(self.selected) {
            if let Some(index) = rows.iter().position(|row| row.target == current.target) {
                self.selected = index;
            } else {
                // A pending Enter may still be intended for the result that just disappeared.
                self.selection_lost = true;
                self.selected = 0;
                self.list_scroll.scroll_to_item(0);
            }
        } else {
            self.selected = self.selected.min(rows.len().saturating_sub(1));
        }
        self.rows = rows;
    }

    pub(super) fn set_scope(&mut self, scope: GlobalScope, live: bool) {
        self.set_scope_for(scope, live, self.remote_workspace);
    }

    pub(super) fn set_scope_for(&mut self, scope: GlobalScope, live: bool, remote_workspace: bool) {
        self.remote_workspace = remote_workspace;
        let scope = if remote_workspace {
            coerce_remote_scope(self.scope, scope)
        } else {
            scope
        };
        if self.scope != scope {
            self.scope = scope;
            self.clear_results();
            self.scopes_scroll
                .scroll_to_item(scope.tab_index_for(live, remote_workspace));
        }
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
        let len = self.rows.len();
        if len == 0 {
            return;
        }
        let next = (self.selected as isize + delta).rem_euclid(len as isize) as usize;
        self.selected = next;
        self.selection_lost = false;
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

fn project_parent_dir(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    let sep = trimmed.rfind(['/', '\\'])?;
    let parent = &trimmed[..sep];
    if parent.is_empty() {
        trimmed.starts_with('/').then(|| "/".to_owned())
    } else if parent.len() == 2 && parent.as_bytes()[1] == b':' {
        Some(format!("{parent}\\"))
    } else {
        Some(parent.to_owned())
    }
}

fn hash_project_icon(icon: &ProjectIcon, h: &mut DefaultHasher) {
    match icon {
        ProjectIcon::Icon { value, color } => {
            0u8.hash(h);
            value.hash(h);
            color.hash(h);
        }
        ProjectIcon::Emoji { value } => {
            1u8.hash(h);
            value.hash(h);
        }
        ProjectIcon::Image { value, data_url } => {
            2u8.hash(h);
            value.hash(h);
            data_url.hash(h);
        }
    }
}

fn section_description(sec: SectionId, t: Theme) -> &'static str {
    match sec {
        SectionId::General => t.setting("pages.general"),
        SectionId::Appearance => t.setting("pages.appearance"),
        SectionId::Layout => t.setting("pages.layout"),
        SectionId::Conversation => t.setting("pages.conversation"),
        SectionId::Notifications => t.setting("pages.notifications"),
        SectionId::Shortcuts => t.setting("pages.shortcuts"),
        SectionId::Browser => t.setting("pages.browser"),
        SectionId::Account => t.setting("pages.account"),
        SectionId::Hosts => t.setting("pages.hosts"),
        SectionId::Agents => t.setting("pages.agents"),
        SectionId::Roles => t.setting("pages.roles"),
        SectionId::Harnesses => t.setting("pages.harnesses"),
        SectionId::Providers => t.setting("pages.providers"),
        SectionId::Memory => t.setting("pages.memory"),
        SectionId::Workflows => t.setting("pages.workflows"),
        SectionId::Devtools => t.setting("pages.devtools"),
        SectionId::Artifacts => t.setting("pages.artifactsSection"),
        SectionId::Remote => t.setting("pages.remote"),
        SectionId::SshServers => t.setting("pages.ssh-servers"),
        SectionId::Permissions => t.setting("pages.permissions"),
        SectionId::Storage => t.setting("pages.storage"),
        SectionId::Advanced => t.setting("pages.advanced"),
        SectionId::Updates => t.setting("pages.updates"),
        SectionId::About => t.setting("pages.about"),
    }
}

fn section_keywords(sec: SectionId) -> &'static str {
    match sec {
        SectionId::General => "general language startup tray 通用 语言 启动 托盘",
        SectionId::Appearance => "appearance theme dark light font zoom 外观 主题 字体 缩放",
        SectionId::Layout => "layout sidebar toolbar 布局 侧边栏 工具栏",
        SectionId::Conversation => "conversation composer thinking code 对话 输入框 思考 代码",
        SectionId::Notifications => "notifications sound badge alerts 通知 提示音 角标",
        SectionId::Shortcuts => "shortcuts hotkeys keybindings 快捷键 热键",
        SectionId::Browser => "browser links cookies tabs 浏览器 链接 标签",
        SectionId::Account => "account cloud sync login 账号 账户 同步 登录",
        SectionId::Hosts => "hosts computers add host pair ssh 电脑 添加电脑 配对",
        SectionId::Agents => "agents claude codex model 智能体 模型",
        SectionId::Roles => "roles persona system prompt 角色 提示词",
        SectionId::Harnesses => "harnesses sdk acp cli 驱动器",
        SectionId::Providers => "model providers api key endpoint 模型 服务商 密钥",
        SectionId::Memory => "memory facts context 记忆 上下文",
        SectionId::Workflows => "workflows steps yaml bots automation 工作流 流程 机器人 自动化",
        SectionId::Devtools => "developer tools git terminal 开发工具 终端",
        SectionId::Artifacts => "artifacts preview slides canvas 产物 作品 预览",
        SectionId::Remote => "remote control access devices qr relay 远程控制 远程访问 设备 中继",
        SectionId::SshServers => "ssh servers credentials audit 服务器 凭据 审计",
        SectionId::Permissions => "permissions security sandbox 权限 安全",
        SectionId::Storage => {
            "storage archived cache usage tokens quota import migrate migration orca t3 paseo cli sessions bot zip 存储 归档 缓存 用量 额度 导入 迁移"
        }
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
    let scale = t.ui_scale();
    row()
        .justify_center()
        .min_w(px(18.))
        .h(px(20. * scale))
        .px(px(5.))
        .rounded(px(5.))
        .border(px(0.5))
        .border_color(t.c("border-default"))
        .text_size(px(11. * scale))
        .line_height(px(16. * scale))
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

    fn live_projects_stamp(&self) -> u64 {
        let Some(live) = self.live.as_ref() else {
            return 0;
        };
        let mut h = DefaultHasher::new();
        live.projects.len().hash(&mut h);
        for p in &live.projects {
            p.path.hash(&mut h);
            p.name.hash(&mut h);
            p.missing.hash(&mut h);
            p.git.hash(&mut h);
            p.pinned_at().hash(&mut h);
            p.folders.hash(&mut h);
            p.missing_folders.hash(&mut h);
            if let Some(meta) = self.sidebar.projects.meta.by_path.get(&p.path) {
                meta.name.hash(&mut h);
                meta.last_activity_at.hash(&mut h);
                if let Some(icon) = meta.icon.as_ref() {
                    hash_project_icon(icon, &mut h);
                }
            }
            self.sidebar
                .projects
                .meta
                .icon_images
                .contains_key(&p.path)
                .hash(&mut h);
        }
        h.finish()
    }

    fn front_session_restart(&self, include_local: bool) -> Option<(usize, FrontRestartMode)> {
        if self.live.is_none()
            || !self.services_ready()
            || self.page != Page::Chat
            || !include_local
        {
            return None;
        }
        let id = self.active;
        let sess = self.sessions.get(id)?;
        if sess.is_draft() || sess.archived || listed_key(sess).is_none() {
            return None;
        }
        match self.session_controls.row(id).and_then(|row| row.restart) {
            Some(crate::session_controls::RestartState::Running) => None,
            Some(crate::session_controls::RestartState::Waiting) => {
                Some((id, FrontRestartMode::Waiting))
            }
            None => Some((id, FrontRestartMode::Offered)),
        }
    }

    fn sync_global_results(&mut self, raw_query: &str) {
        let t = self.theme;
        let live = self.live.is_some();
        let remote_workspace = self.is_remote_workspace();
        let include_local = self.workspace_includes_local();
        let front_restart = self
            .front_session_restart(include_local)
            .map(|(_, mode)| mode);
        let repo_starred = live && self.is_repository_starred();
        let ready = self.services_ready();
        let trimmed = raw_query.trim().to_owned();
        let session_stamps: Vec<SessionMetaStamp> = if include_local {
            self.sessions
                .iter()
                .map(|s| SessionMetaStamp {
                    msg_stamp: if live {
                        SessionStamp::default()
                    } else {
                        SessionStamp::of(s)
                    },
                    live_key: if ready {
                        listed_key(s).map(SharedString::from)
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
                .collect()
        } else {
            Vec::new()
        };

        let key = GlobalCacheKey {
            sessions: session_stamps,
            live,
            remote_workspace,
            workspace_includes_local: include_local,
            active_host_filter: self.live_hosts.workspaces.active_filter.clone(),
            front_restart,
            repo_starred,
            live_projects_hash: if include_local {
                self.live_projects_stamp()
            } else {
                0
            },
            sidebar_pages: self.settings.sidebar_pages,
            history_token: if include_local {
                self.finder.history.hits().map(|(token, _)| token)
            } else {
                None
            },
            resources_stamp: if include_local {
                self.live_resources_stamp(t)
            } else {
                LiveResourcesStamp::default()
            },
            plugin_search_revision: if include_local {
                self.finder.plugins.revision
            } else {
                0
            },
            plugin_slots_stamp: if include_local {
                self.plugin_search_slots_stamp()
            } else {
                0
            },
            active_session: self.active,
            catalog_revision: if live || !include_local {
                0
            } else {
                self.catalog.search_revision(t)
            },
            query: trimmed.clone(),
            scope: self.finder.global.scope,
            include_archived: self.finder.global.include_archived,
            expanded_scopes: self.finder.global.expanded_scopes,
            expanded_actions: self.finder.global.expanded_actions,
            zh: t.zh,
        };
        if self.finder.global.cache_key.as_ref() == Some(&key) {
            return;
        }
        let words = query_words(&trimmed);
        let folded_query = words.join(" ");
        let include_archived = include_local && self.finder.global.include_archived;
        let scope = self.finder.global.scope;
        let workspace_populated = self.demo && has_live_workspace_data(&self.sessions);

        let mut candidates: Vec<SearchCandidate> = Vec::new();
        let mut archived_hidden_matches = 0usize;

        if include_local {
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
                    let owner = self
                        .live
                        .as_ref()
                        .and_then(|live_state| live_state.project_for_folder(&s.project))
                        .map(|p| p.path.as_str())
                        .unwrap_or(s.project.as_str());
                    if let Some(existing) = project_counts.iter_mut().find(|p| p.0 == owner) {
                        existing.1 += 1;
                        existing.2 = existing.2.max(rec);
                    } else {
                        project_counts.push((owner.to_owned(), 1, rec));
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
                        session: match &key.sessions[idx].live_key {
                            Some(id) => SessionTarget::Live(id.clone()),
                            None => SessionTarget::Demo(idx),
                        },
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

            if let Some(live_state) = self.live.as_ref() {
                let count_by_path: HashMap<&str, (usize, i64)> = project_counts
                    .iter()
                    .map(|(path, count, rec)| (path.as_str(), (*count, *rec)))
                    .collect();
                for (proj_ix, proj) in live_state.projects.iter().enumerate() {
                    if proj.missing {
                        continue;
                    }
                    let meta_entry = self.sidebar.projects.meta.by_path.get(&proj.path);
                    let title = meta_entry
                        .map(|m| m.name.trim())
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            let name = proj.name.trim();
                            (!name.is_empty()).then_some(name)
                        })
                        .unwrap_or(proj.path.as_str())
                        .to_owned();
                    let (count, sess_rec) = count_by_path
                        .get(proj.path.as_str())
                        .copied()
                        .unwrap_or((0, 0));
                    let trail = (count > 0).then(|| {
                        if t.zh {
                            format!("{count} 个会话")
                        } else if count == 1 {
                            "1 session".to_owned()
                        } else {
                            format!("{count} sessions")
                        }
                    });
                    let base_rec = if proj.pinned_at().is_some() {
                        15_000 - proj_ix as i64
                    } else {
                        8_000 - proj_ix as i64
                    };
                    let rec = sess_rec.max(base_rec);
                    let all_folders = proj.all_folders().join(" ");
                    let folded_primary = fold_str(&title);
                    let folded_haystack = fold_str(&format!("{title} {all_folders}"));
                    candidates.push(SearchCandidate {
                        kind: EntryKind::Project,
                        visual: LeadingVisual::Project {
                            path: proj.path.clone(),
                            is_git: proj.git,
                        },
                        title,
                        meta: project_parent_dir(&proj.path),
                        detail: None,
                        trailing: trail,
                        shortcut: None,
                        exact_terms: vec![folded_primary.clone()],
                        folded_primary,
                        folded_haystack,
                        recency: rec,
                        target: GlobalTarget::Project(proj.path.clone()),
                    });
                }
            } else {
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
        }
        self.finder.global.cache_key = Some(key);
        if live && include_local {
            self.collect_live_resource_candidates(t, &mut candidates);
            self.collect_plugin_setting_candidates(t, &mut candidates);
        }
        // In a fresh workspace the built-in templates belong to the marketplace.
        // User-created or edited drafts remain searchable before the first chat.
        for (wf_ix, wf) in self.catalog.workflows.iter().enumerate() {
            if live || !include_local || (!workspace_populated && !wf.dirty) {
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

        let routines: &[_] = if live || !include_local {
            &[]
        } else {
            &self.catalog.routines
        };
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
        if !live && include_local && long_enough(&words) {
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

        // 4. Settings sections (available only when Page::Settings is available)
        if !remote_workspace {
            for (sec_ix, &sec) in ALL_SETTINGS_SECTIONS.iter().enumerate() {
                if live && !sec.available_in_live() {
                    continue;
                }
                let title = sec.title(t).to_owned();
                let desc = section_description(sec, t);
                let hay = fold_str(&format!("{title} {desc} {}", section_keywords(sec)));
                candidates.push(SearchCandidate {
                    kind: EntryKind::Section,
                    visual: LeadingVisual::Glyph(sec.icon()),
                    title: title.clone(),
                    meta: Some(desc.to_owned()),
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

        // Actions available for the current workspace (aligned with Page::available_on_host()
        // on remote hosts and Page::available_in_live() on local live hosts).
        for (act_ix, act) in GlobalAction::ALL.into_iter().enumerate() {
            if !act.available_in(live, self.demo, remote_workspace) {
                continue;
            }
            if act == GlobalAction::RestartSession && front_restart.is_none() {
                continue;
            }
            if act == GlobalAction::StarKettu && repo_starred {
                continue;
            }
            let title = if act == GlobalAction::RestartSession
                && front_restart == Some(FrontRestartMode::Waiting)
            {
                t.tr("Cancel scheduled restart", "取消计划中的重启")
                    .to_owned()
            } else {
                act.label(t).to_owned()
            };
            let hidden_in_sidebar = act
                .sidebar_page()
                .is_some_and(|sp| !self.settings.sidebar_pages[sp.index()]);
            let hidden_meta =
                hidden_in_sidebar.then(|| t.tr("Hidden from sidebar", "已从侧边栏隐藏").to_owned());
            let hay = if hidden_in_sidebar {
                fold_str(&format!(
                    "{title} {} hidden from sidebar 已从侧边栏隐藏 隐藏",
                    act.keywords()
                ))
            } else {
                fold_str(&format!("{title} {}", act.keywords()))
            };
            candidates.push(SearchCandidate {
                kind: EntryKind::Action,
                visual: LeadingVisual::Glyph(act.icon()),
                title: title.clone(),
                meta: hidden_meta,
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

        enum MoreAction {
            Scope(GlobalScope),
            ExpandScope(GlobalScope),
            ExpandActions,
            ExpandPlugin(String),
        }

        let mut blocks = Vec::new();
        let mut rows = Vec::new();
        let mut child_cursor = 0usize;

        let mut push_group = |heading: String,
                              items: &[SearchCandidate],
                              total: usize,
                              more_action: Option<MoreAction>| {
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

            if total > items.len()
                && let Some(action) = more_action
            {
                let show_all_label = if t.zh {
                    format!("显示全部 {total} 条")
                } else {
                    format!("Show all {total}")
                };
                let target = match action {
                    MoreAction::Scope(target_scope) => GlobalTarget::SwitchScope(target_scope),
                    MoreAction::ExpandScope(target_scope) => {
                        GlobalTarget::ExpandScope(target_scope)
                    }
                    MoreAction::ExpandActions => GlobalTarget::ExpandActions,
                    MoreAction::ExpandPlugin(plugin_id) => {
                        GlobalTarget::ExpandPluginGroup(plugin_id)
                    }
                };
                let row_ix = rows.len();
                rows.push(GlobalRow {
                    visual: LeadingVisual::Glyph("ArrowRight01Icon"),
                    title: show_all_label,
                    meta: None,
                    detail: None,
                    trailing: None,
                    shortcut: None,
                    target,
                    scroll_child_ix: child_cursor,
                });
                blocks.push(FlatBlock::Item(row_ix));
                child_cursor += 1;
            }
        };

        let plugin_groups = if scope == GlobalScope::All && include_local {
            self.collect_plugin_groups(&trimmed, &words, t)
        } else {
            Vec::new()
        };
        for group in &plugin_groups {
            counts[GlobalScope::All.index()] += group.candidates.len();
        }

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
                    let expanded = self.finder.global.is_scope_expanded(scope);
                    let limit = if expanded {
                        list.len()
                    } else if words.is_empty() {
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
                    push_group(
                        heading,
                        slice,
                        list.len(),
                        (!expanded).then_some(MoreAction::ExpandScope(scope)),
                    );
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
            for group in plugin_groups {
                let total = group.candidates.len();
                if total == 0 {
                    continue;
                }
                let expanded = self
                    .finder
                    .plugins
                    .expanded_plugins
                    .contains(&group.plugin_id);
                let take = if expanded {
                    total
                } else {
                    total.min(ALL_GROUP_LIMIT)
                };
                push_group(
                    group.plugin_name,
                    &group.candidates[..take],
                    total,
                    (!expanded).then_some(MoreAction::ExpandPlugin(group.plugin_id)),
                );
            }
        } else {
            // Follow upstream `GLOBAL_GROUP_ORDER`:
            // session..project, action, plugin groups, then settings sections.
            for (slot, kind) in EntryKind::GROUP_ORDER.into_iter().enumerate() {
                if kind == EntryKind::Section {
                    for group in &plugin_groups {
                        let total = group.candidates.len();
                        if total == 0 {
                            continue;
                        }
                        let expanded = self
                            .finder
                            .plugins
                            .expanded_plugins
                            .contains(&group.plugin_id);
                        let take = if expanded {
                            total
                        } else {
                            total.min(ALL_GROUP_LIMIT)
                        };
                        push_group(
                            group.plugin_name.clone(),
                            &group.candidates[..take],
                            total,
                            (!expanded)
                                .then_some(MoreAction::ExpandPlugin(group.plugin_id.clone())),
                        );
                    }
                }
                let list = &by_kind[slot];
                if list.is_empty() {
                    continue;
                }
                let expanded_action =
                    kind == EntryKind::Action && self.finder.global.expanded_actions;
                let take = if expanded_action {
                    list.len()
                } else {
                    list.len().min(ALL_GROUP_LIMIT)
                };
                let more = if kind == EntryKind::Action {
                    (!expanded_action).then_some(MoreAction::ExpandActions)
                } else {
                    kind.scope().map(MoreAction::Scope)
                };
                push_group(
                    kind.group_heading(t).to_owned(),
                    &list[..take],
                    list.len(),
                    more,
                );
            }
        }

        self.finder.global.words = words;
        self.finder.global.counts = counts;
        self.finder.global.archived_hidden_matches = archived_hidden_matches;
        self.finder.global.blocks = blocks;
        self.finder.global.replace_rows(rows);
    }

    pub(super) fn accept_global(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let global = &mut self.finder.global;
        let Some(row) = global.rows.get(global.selected) else {
            return;
        };
        if std::mem::take(&mut global.selection_lost) {
            return;
        }
        let target = row.target.clone();
        self.execute_global_target(target, window, cx);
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
                key.active_host_filter != self.live_hosts.workspaces.active_filter
                    || key.workspace_includes_local != self.workspace_includes_local()
                    || self.finder.global_input.as_ref().is_none_or(|input| {
                        let input = input.read(cx);
                        input.is_composing() || input.value().trim() != key.query
                    })
            })
        {
            self.finder.global.invalidate();
            cx.notify();
            return;
        }
        match target {
            GlobalTarget::SwitchScope(scope) => {
                let remote = self.is_remote_workspace();
                self.finder.global.expand_scope(scope);
                self.finder.global.set_scope_for(scope, live, remote);
                if let Some(inp) = self.finder.global_input.clone() {
                    inp.update(cx, |s, cx| s.focus(window, cx));
                }
                cx.notify();
            }
            GlobalTarget::ExpandScope(scope) => {
                self.finder.global.expand_scope(scope);
                self.finder.global.forget_rows();
                if let Some(inp) = self.finder.global_input.clone() {
                    inp.update(cx, |s, cx| s.focus(window, cx));
                }
                cx.notify();
            }
            GlobalTarget::ExpandActions => {
                self.finder.global.expanded_actions = true;
                self.finder.global.forget_rows();
                if let Some(inp) = self.finder.global_input.clone() {
                    inp.update(cx, |s, cx| s.focus(window, cx));
                }
                cx.notify();
            }
            GlobalTarget::Session { session, archived } => {
                let index = match session {
                    SessionTarget::Demo(i) if !live && i < self.sessions.len() => Some(i),
                    SessionTarget::Live(id) if self.services_ready() => {
                        self.session_index_by_key(&id).filter(|&i| {
                            self.sessions.get(i).and_then(listed_key) == Some(id.as_str())
                        })
                    }
                    _ => None,
                };
                let Some(index) = index else {
                    self.finder.global.invalidate();
                    self.notice(crate::host::live::label("not_found", self.theme), cx);
                    return;
                };
                if archived || self.sessions[index].archived {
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
                if live {
                    let canonical = self
                        .services_ready()
                        .then(|| {
                            self.live
                                .as_ref()
                                .and_then(|live_state| live_state.project(&project))
                                .filter(|p| !p.missing)
                                .map(|p| p.path.clone())
                        })
                        .flatten();
                    if let Some(canonical) = canonical {
                        self.new_session(Some(canonical), window, cx);
                    } else {
                        self.finder.global.invalidate();
                        self.notice(crate::host::live::label("not_found", self.theme), cx);
                    }
                } else {
                    self.new_session(Some(project), window, cx);
                }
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
                if !self.page_available(Page::Settings) {
                    self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
                    return;
                }
                if live && section == SectionId::Hosts {
                    self.open_host_settings(window, cx);
                } else {
                    self.settings.open_section(section);
                    self.navigate(Page::Settings, window, cx);
                    if live && section == SectionId::Storage {
                        self.open_migration(window, cx);
                    }
                }
            }
            GlobalTarget::PluginSetting {
                plugin_id,
                setting_key,
            } => {
                self.dismiss(window, cx);
                self.open_market_plugin_setting(plugin_id, setting_key, window, cx);
            }
            GlobalTarget::Action(action) => self.run_global_action(action, window, cx),
            GlobalTarget::ExpandPluginGroup(plugin_id) => {
                self.finder.plugins.expand_plugin(plugin_id);
                self.finder.global.forget_rows();
                if let Some(inp) = self.finder.global_input.clone() {
                    inp.update(cx, |s, cx| s.focus(window, cx));
                }
                cx.notify();
            }
            GlobalTarget::PluginSidebarPage(entry) => {
                self.execute_plugin_sidebar_page(*entry, window, cx);
            }
            GlobalTarget::PluginDeclaredAction {
                plugin_id,
                action_id,
                title,
            } => {
                self.execute_plugin_declared_action(plugin_id, action_id, title, window, cx);
            }
            GlobalTarget::PluginHome(plugin_id) => {
                self.open_plugin_search_home(plugin_id, window, cx);
            }
            GlobalTarget::PluginSearchResult {
                entry,
                row_id,
                open,
                url,
            } => {
                self.execute_plugin_search_result(*entry, row_id, open, url, window, cx);
            }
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
                let proj = self.new_session_shortcut_project();
                self.new_session(proj, window, cx);
            }
            GlobalAction::RestartSession => {
                let include_local = self.workspace_includes_local();
                let Some((id, mode)) = self.front_session_restart(include_local) else {
                    return;
                };
                self.dismiss(window, cx);
                match mode {
                    FrontRestartMode::Offered => {
                        let _ = self.request_session_restart(id, cx);
                    }
                    FrontRestartMode::Waiting => {
                        let _ = self.cancel_session_restart(id, cx);
                    }
                }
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
            GlobalAction::ImportSessions => {
                self.dismiss(window, cx);
                if self.live.is_some() && !self.is_remote_workspace() {
                    self.open_migration_cli_sessions(None, false, window, cx);
                }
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
                if self.live.is_some() {
                    self.star_from_palette(window, cx);
                } else {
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
            self.finder
                .global
                .set_scope_for(GlobalScope::All, live, remote_workspace);
        }
        let query_raw = input.read(cx).value();
        let trimmed = query_raw.trim();
        let composing = input.read(cx).is_composing();
        let include_local = self.workspace_includes_local();
        let scope = self.finder.global.scope;
        let notice = if include_local {
            self.sync_history_query(trimmed, composing, cx)
        } else {
            self.finder.history = Default::default();
            None
        };
        if live && include_local {
            self.ensure_market_views_surfaces_loaded(cx);
        }
        let plugin_searching = if !include_local || notice.is_some_and(Notice::invalid_query) {
            if !include_local {
                self.finder.plugins.clear_all();
            }
            false
        } else {
            self.sync_plugin_search_query(trimmed, composing, scope, cx)
        };
        let resource_banner = if !include_local || notice.is_some_and(Notice::invalid_query) {
            None
        } else {
            self.sync_live_search_resources(scope, cx)
        };
        if notice.is_some_and(Notice::invalid_query) {
            self.finder.global.clear_results();
        } else {
            self.sync_global_results(trimmed);
        }

        let notice = notice
            .filter(|n| {
                n.invalid_query()
                    || matches!(scope, GlobalScope::All | GlobalScope::Conversations)
                    || (scope == GlobalScope::Sessions && self.finder.global.include_archived)
            })
            .or_else(|| {
                (plugin_searching && self.finder.global.rows.is_empty())
                    .then_some(Notice::Searching)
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
        let scale = t.ui_scale();
        let card_w = (w - 32.).max(0.).min(600. * scale);
        let compact = card_w < 480. * scale;
        let left = ((w - card_w) * 0.5).max(16.);
        let top = (h * 0.12).clamp(16., 96.);
        let notice_h = if notice.is_some() { 40. * scale } else { 0. }
            + if top_resource_banner.is_some() {
                40. * scale
            } else {
                0.
            };
        let include_archived = self.finder.global.include_archived;
        let show_archived_toggle = !remote_workspace && scope.supports_archived();
        let remote_include_archived = show_archived_toggle && include_archived;

        let remote_query_pair = (!composing && !notice.is_some_and(Notice::invalid_query))
            .then(|| workspace_remote_query_for(scope, trimmed, include_local))
            .flatten();
        let remote_matches = remote_query_pair.and_then(|(kind, remote_query)| {
            self.prepare_workspace_search(kind, remote_query, remote_include_archived, cx)
                .and_then(|_| {
                    self.render_workspace_search(kind, remote_query, remote_include_archived, cx)
                })
        });
        let remote_active = remote_query_pair
            .filter(|_| remote_matches.is_some())
            .is_some_and(|(kind, remote_query)| {
                self.workspace_search_has_results_or_loading(
                    kind,
                    remote_query,
                    remote_include_archived,
                )
            });
        self.finder.global.has_remote_matches = remote_matches.is_some();
        let remote_replaces_empty = should_remote_replace_empty(
            remote_matches.is_some(),
            self.finder.global.rows.is_empty(),
            include_local,
            remote_active,
        );
        let chrome_h = top + (74. + if compact { 0. } else { 40. }) * scale + 36.;
        let list_budget = (h - chrome_h.max(240.) - notice_h)
            .max(36. * scale)
            .min(420. * scale);
        let remote_h = if remote_replaces_empty {
            list_budget
        } else if remote_matches.is_some() {
            (h * 0.22).min(140. * scale).min(list_budget * 0.5)
        } else {
            0.
        };
        let max_list_h = list_budget - remote_h;

        // 1. Top search bar
        let field = Input::new(input)
            .appearance(false)
            .aria_label(t.tr("Search", "搜索"));
        let clear_input = input.clone();
        let search_bar = row()
            .w_full()
            .h(px(48. * scale))
            .flex_shrink_0()
            .pl(px(14.))
            .pr(px(12.))
            .gap(px(12.))
            .border_b(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(icon("Search01Icon", 16., muted(t)))
            .child(super::finder_field(field, cx))
            .when(!query_raw.is_empty(), |el| {
                let clear_tip = t.tr("Clear (Esc)", "清空（Esc）");
                el.child(
                    test_target(row(), "global-search-clear")
                        .id("global-search-clear")
                        .role(gpui::Role::Button)
                        .aria_label(clear_tip)
                        .size(px(22. * scale))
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
                            this.finder.global.clear_results();
                            this.finder.global.clear_expanded();
                            this.finder.history = Default::default();
                            this.finder.plugins.on_query_edited();
                            this.clear_workspace_search();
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
                        .h(px(20. * scale))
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
            .overflow_x_scroll()
            .track_scroll(&self.finder.global.scopes_scroll);

        let focus_for_scope = input.clone();
        for &sc in GlobalScope::available_for(live, remote_workspace) {
            let i = sc.index();
            let active_tab = sc == scope;
            let remote_count = if sc != GlobalScope::All
                && !composing
                && live
                && !remote_workspace
                && let Some((rk, rq)) = workspace_remote_query_for(sc, trimmed, include_local)
            {
                self.workspace_search_scope_count(
                    rk,
                    rq,
                    sc.supports_archived() && include_archived,
                )
            } else {
                0
            };
            let count = (sc != GlobalScope::All)
                .then(|| self.finder.global.counts[i].saturating_add(remote_count));
            let focus_inp = focus_for_scope.clone();
            let tab = row();
            #[cfg(feature = "visual-tests")]
            let tab = test_target(
                tab,
                &format!(
                    "global-scope-{}{i}",
                    if active_tab { "active-" } else { "" }
                ),
            );
            scopes_strip = scopes_strip.child(
                tab.id(("global-scope", i))
                    .role(gpui::Role::Button)
                    .aria_label(sc.label(t))
                    .aria_selected(active_tab)
                    .flex_shrink_0()
                    .h(px(26. * scale))
                    .px(px(6.))
                    .gap(px(4.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.5 * scale))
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
                                .text_size(px(11.5 * scale))
                                .text_color(tone(t, 0.27, 0.30))
                                .child(SharedString::from(c.to_string())),
                        )
                    }),
            );
        }

        let focus_for_arch = input.clone();
        let scopes_bar = row()
            .w_full()
            .h(px(26. * scale + 16.))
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
                            test_target(row(), "global-search-archived")
                                .id("global-archived-toggle")
                                .role(gpui::Role::Button)
                                .h(px(26. * scale))
                                .px(px(9.))
                                .gap(px(5.))
                                .rounded(px(7.))
                                .cursor_pointer()
                                .text_size(px(12. * scale))
                                .line_height(px(16. * scale))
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
                                    this.finder.global.clear_results();
                                    this.finder.global.clear_expanded();
                                    this.finder.plugins.expanded_plugins.clear();
                                    focus_for_arch.update(cx, |state, cx| state.focus(window, cx));
                                    cx.notify();
                                }))
                                .child(icon(
                                    "Archive03Icon",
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
        let list_body: AnyElement = if self.finder.global.rows.is_empty()
            && (notice.is_some() || remote_replaces_empty)
        {
            div().into_any_element()
        } else if let Some(ref banner) = empty_resource_banner {
            self.render_global_resource_empty(banner, scope, input, cx)
        } else if self.finder.global.rows.is_empty() {
            self.render_global_empty(trimmed, input, cx)
        } else {
            let fill = motion::GlideFill::default();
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
                                .text_size(px(10. * scale))
                                .line_height(px(16. * scale))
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
                            LeadingVisual::Bot(index) => self
                                .live_bots
                                .bots
                                .get(*index)
                                .map(|bot| {
                                    self.render_live_bot_avatar_quiet(bot, 20.)
                                        .into_any_element()
                                })
                                .unwrap_or_else(|| {
                                    icon("BotIcon", 17., muted(t)).into_any_element()
                                }),
                            LeadingVisual::Folder => {
                                icon("FolderMark", 17., t.c("project-folder-body"))
                                    .into_any_element()
                            }
                            LeadingVisual::Project { path, is_git } => {
                                let spec = self
                                    .sidebar
                                    .projects
                                    .meta
                                    .by_path
                                    .get(path.as_str())
                                    .and_then(|m| m.icon.as_ref());
                                let cached =
                                    self.sidebar.projects.meta.icon_images.get(path.as_str());
                                crate::worktrees_live::icons::render_project_icon_mark(
                                    spec,
                                    cached,
                                    *is_git,
                                    17.,
                                    t.c("project-folder-body"),
                                    t,
                                )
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
                                    s.flex_shrink_0().max_w(gpui::relative(0.70))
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
                                        .text_size(px(12. * scale))
                                        .line_height(px(16. * scale))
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
                            .when(is_selected, |r| test_target(r, "global-selected-item"))
                            .id(("global-item", row_ix))
                            .role(gpui::Role::Button)
                            .aria_label(item.title.clone())
                            .relative()
                            .w_full()
                            .flex_shrink_0()
                            .when(!has_detail, |s| s.h(px(36. * scale)))
                            .when(has_detail, |s| s.min_h(px(52. * scale)).py(px(8.)))
                            .px(px(8.))
                            .gap(px(10.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(is_selected, |s| s.child(fill.target()))
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default()
                            })
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                this.finder.global.selection_lost = false;
                                if this.finder.global.selected != row_ix {
                                    this.finder.global.selected = row_ix;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.finder.global.selection_lost = false;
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
                                    .text_size(px(12. * scale))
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
                .child(fill.layer(motion::Fill::Search, t))
                .child(list_col.pr(px(crate::ui::SCROLLBAR_WIDTH + 4.)))
                .child(crate::ui::scrollbar(
                    "global-search-bar",
                    &self.finder.global.list_scroll,
                    t,
                ))
                .into_any_element()
        };

        // 4. Footer hints bar
        let mut card = test_target(col(), "global-search-dialog")
            .id("finder-global-card")
            .relative()
            .w_full()
            .text_size(px(t.ui))
            .line_height(px(20. * scale))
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
                        .text_size(px(12.5 * scale))
                        .text_color(t.c("text-secondary"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(status.label_for(t, remote_workspace)),
                        )
                        .when(status.retryable(), |line| {
                            line.child(
                                row()
                                    .id("history-search-retry")
                                    .role(gpui::Role::Button)
                                    .aria_label(retry)
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .h(px(26. * scale))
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
                        .text_size(px(12.5 * scale))
                        .text_color(t.c("text-secondary"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(banner.label_for(t, remote_workspace)),
                        )
                        .when(banner.retryable(), |line| {
                            line.child(
                                row()
                                    .id("resource-search-retry")
                                    .role(gpui::Role::Button)
                                    .aria_label(retry)
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .h(px(26. * scale))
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
            .when_some(remote_matches, |card, results| {
                card.child(
                    div()
                        .id("workspace-search-results")
                        .w_full()
                        .max_h(px(remote_h))
                        .overflow_y_scroll()
                        .px(px(10.))
                        .child(results),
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
                .h(px(40. * scale))
                .flex_shrink_0()
                .px(px(12.))
                .justify_between()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(12. * scale))
                .line_height(px(16. * scale))
                .text_color(muted(t))
                .child(hints)
                .when(
                    plugin_searching && !self.finder.global.rows.is_empty() && notice.is_none(),
                    |f| {
                        f.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5 * scale))
                                .text_color(muted(t))
                                .child(t.tr("Searching plugins…", "正在搜索插件…")),
                        )
                    },
                )
                .when(include_archived && show_archived_toggle, |f| {
                    f.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5 * scale))
                            .text_color(t.c("control-on"))
                            .child(t.tr("Archived included", "已包含归档")),
                    )
                });
            card = card.child(footer);
        }

        div()
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(card_w))
            .child(motion::enter(
                card,
                "global-search-enter",
                (0., -6.),
                260,
                t,
            ))
            .into_any_element()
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
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-row"))
                    .text_center()
                    .child(banner.label_for(t, self.is_remote_workspace())),
            )
            .when(banner.retryable(), |el| {
                el.child(
                    row()
                        .id("empty-resource-retry")
                        .role(gpui::Role::Button)
                        .aria_label(retry)
                        .h(px(28. * t.ui_scale()))
                        .px(px(12.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .hover(|s| s.bg(t.c("bg-hover")).border_color(t.c("border-strong")))
                        .text_size(px(12. * t.ui_scale()))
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
                        "Searched sessions, Bots, tasks, workflows, conversations, artifacts, routines, projects and actions.",
                        "已搜索会话、Bot、需求、工作流、对话、产物、定时任务、项目和操作。",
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
            && (arch_matches > 0
                || !self.workspace_includes_local()
                || matches!(scope, GlobalScope::Conversations | GlobalScope::All));

        let focus_inp = input.clone();
        col()
            .w_full()
            .py(px(30.))
            .px(px(16.))
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-row"))
                    .text_center()
                    .child(headline),
            )
            .when_some(subline, |el, sub| {
                el.child(
                    div()
                        .max_w(px(460.))
                        .text_size(px(12.5 * t.ui_scale()))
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
                                    .text_size(px(12. * t.ui_scale()))
                                    .text_color(t.c("text-secondary"))
                                    .child(txt),
                            )
                        })
                        .child(
                            row()
                                .id("empty-try-archived")
                                .role(gpui::Role::Button)
                                .h(px(28. * t.ui_scale()))
                                .px(px(11.))
                                .gap(px(6.))
                                .rounded(px(7.))
                                .cursor_pointer()
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .hover(|s| s.bg(t.c("bg-hover")).border_color(t.c("border-strong")))
                                .text_size(px(12. * t.ui_scale()))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-row"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.finder.global.include_archived = true;
                                    this.finder.global.clear_results();
                                    this.finder.global.clear_expanded();
                                    this.finder.plugins.expanded_plugins.clear();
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
            GlobalAction::RestartSession,
            GlobalAction::NewBot,
            GlobalAction::NewWorkflow,
            GlobalAction::ManageRoles,
            GlobalAction::NewRole,
            GlobalAction::OpenProject,
            GlobalAction::ImportSessions,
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
            GlobalAction::StarKettu,
        ] {
            assert!(act.available_live(), "{act:?} should be available in live");
        }
        assert!(
            !GlobalAction::ImportSessions.available_in(false, true, false),
            "ImportSessions requires live host"
        );
        assert!(
            !GlobalAction::RestartSession.available_in(false, true, false),
            "RestartSession requires live host"
        );
        assert!(GlobalAction::OpenRemoteDesktop.available_in(true, false, false));
        assert!(GlobalAction::OpenRemoteDesktop.available_in(false, true, false));
        assert!(!GlobalAction::OpenRemoteDesktop.available_in(false, false, false));
        assert!(!GlobalAction::OpenRemoteDesktop.available_in(true, false, true));
        assert_eq!(GlobalAction::RestartSession.icon(), "RefreshIcon");
        assert_eq!(GlobalAction::OpenBots.icon(), "BotIcon");
        assert_eq!(GlobalAction::NewBot.icon(), "Add01Icon");
        assert_eq!(GlobalAction::ImportSessions.icon(), "InboxDownloadIcon");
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
                (GlobalAction::RestartSession, "restart session"),
                (GlobalAction::RestartSession, "重启会话"),
                (GlobalAction::RestartSession, "取消重启"),
                (GlobalAction::ImportSessions, "import sessions"),
                (GlobalAction::ImportSessions, "导入会话"),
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
                    SectionId::Hosts.title(t),
                    section_keywords(SectionId::Hosts)
                ));
                let words = query_words(query);
                assert!(
                    matches_all_words(&hay, &words),
                    "SectionId::Hosts should match {query:?} (zh={zh})"
                );
            }
            for query in ["remote", "远程控制"] {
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
    fn remote_workspace_global_search_matches_host_available_scopes_and_actions() {
        use GlobalScope::*;
        let expected_remote = [
            All,
            Sessions,
            Bots,
            Tasks,
            Workflows,
            Conversations,
            Artifacts,
            Routines,
            Projects,
        ];
        assert_eq!(GlobalScope::available_for(true, true), &expected_remote);
        for (i, &scope) in expected_remote.iter().enumerate() {
            let next = expected_remote[(i + 1) % expected_remote.len()];
            let prev = expected_remote[(i + expected_remote.len() - 1) % expected_remote.len()];
            assert_eq!(scope.step_for(1, true, true), next);
            assert_eq!(scope.step_for(-1, true, true), prev);
        }
        assert_eq!(coerce_remote_scope(Projects, Settings), All);
        assert_eq!(coerce_remote_scope(All, Settings), Projects);

        let remote_actions: Vec<GlobalAction> = GlobalAction::ALL
            .into_iter()
            .filter(|act| act.available_in(true, false, true))
            .collect();
        assert_eq!(
            remote_actions,
            vec![
                GlobalAction::NewSession,
                GlobalAction::RestartSession,
                GlobalAction::NewBot,
                GlobalAction::NewWorkflow,
                GlobalAction::OpenProject,
                GlobalAction::OpenOverview,
                GlobalAction::OpenTasks,
                GlobalAction::OpenArtifacts,
                GlobalAction::OpenRoutines,
                GlobalAction::OpenMarketplace,
                GlobalAction::OpenWorkflows,
                GlobalAction::OpenUsage,
                GlobalAction::OpenBots,
                GlobalAction::ShowShortcuts,
                GlobalAction::ToggleSidebar,
            ]
        );
        // Local-only actions that require desktop Settings, RD, migration, or local browser
        // must remain unavailable on remote workspaces.
        for local_only in [
            GlobalAction::ManageRoles,
            GlobalAction::NewRole,
            GlobalAction::ImportSessions,
            GlobalAction::OpenRemoteDesktop,
            GlobalAction::OpenSettings,
            GlobalAction::StarKettu,
        ] {
            assert!(
                !local_only.available_in(true, false, true),
                "{local_only:?} must stay disabled on remote workspaces"
            );
        }
    }

    #[test]
    fn project_parent_dir_handles_unix_and_windows_paths() {
        assert_eq!(
            project_parent_dir("/workspace/Orbit").as_deref(),
            Some("/workspace")
        );
        assert_eq!(
            project_parent_dir("/workspace/Orbit/").as_deref(),
            Some("/workspace")
        );
        assert_eq!(project_parent_dir("/Orbit").as_deref(), Some("/"));
        assert_eq!(
            project_parent_dir(r"E:\code\Kettu").as_deref(),
            Some(r"E:\code")
        );
        assert_eq!(project_parent_dir(r"C:\Kettu").as_deref(), Some(r"C:\"));
        assert_eq!(project_parent_dir("Orbit"), None);
    }

    #[test]
    fn global_state_tracks_and_resets_scope_and_action_expansions() {
        let mut state = GlobalState::default();
        assert!(!state.is_scope_expanded(GlobalScope::Sessions));
        state.expand_scope(GlobalScope::Sessions);
        state.expanded_actions = true;
        state.has_remote_matches = true;
        assert!(state.is_scope_expanded(GlobalScope::Sessions));
        assert!(!state.is_scope_expanded(GlobalScope::Bots));
        state.clear_expanded();
        assert!(!state.is_scope_expanded(GlobalScope::Sessions));
        assert!(!state.expanded_actions);
        state.reset_for_open();
        assert!(!state.has_remote_matches);
    }

    #[test]
    fn workspace_remote_query_maps_host_index_scopes() {
        use GlobalScope::*;
        assert_eq!(workspace_remote_query_for(All, "", true), None);
        assert_eq!(
            workspace_remote_query_for(All, "", false),
            Some(("sessions", ""))
        );
        assert_eq!(
            workspace_remote_query_for(All, "deploy", true),
            Some(("search", "deploy"))
        );
        assert_eq!(
            workspace_remote_query_for(All, "deploy", false),
            Some(("search", "deploy"))
        );
        assert_eq!(
            workspace_remote_query_for(Sessions, "", true),
            Some(("sessions", ""))
        );
        assert_eq!(
            workspace_remote_query_for(Sessions, "deploy", true),
            Some(("sessions", "deploy"))
        );
        assert_eq!(
            workspace_remote_query_for(Bots, "", true),
            Some(("bots", ""))
        );
        assert_eq!(
            workspace_remote_query_for(Bots, "captain", true),
            Some(("bots", "captain"))
        );
        assert_eq!(
            workspace_remote_query_for(Tasks, "", true),
            Some(("tasks", ""))
        );
        assert_eq!(
            workspace_remote_query_for(Tasks, "migrate", true),
            Some(("tasks", "migrate"))
        );
        assert_eq!(
            workspace_remote_query_for(Workflows, "", true),
            Some(("workflows", ""))
        );
        assert_eq!(
            workspace_remote_query_for(Workflows, "deploy", true),
            Some(("workflows", "deploy"))
        );
        assert_eq!(workspace_remote_query_for(Conversations, "", true), None);
        assert_eq!(workspace_remote_query_for(Conversations, "a", true), None);
        assert_eq!(
            workspace_remote_query_for(Conversations, "deploy", true),
            Some(("conversations", "deploy"))
        );
        assert_eq!(
            workspace_remote_query_for(Conversations, "部署", true),
            Some(("conversations", "部署"))
        );
        assert_eq!(
            workspace_remote_query_for(Artifacts, "", true),
            Some(("artifacts", ""))
        );
        assert_eq!(
            workspace_remote_query_for(Artifacts, "deck", true),
            Some(("artifacts", "deck"))
        );
        assert_eq!(
            workspace_remote_query_for(Routines, "", true),
            Some(("routines", ""))
        );
        assert_eq!(
            workspace_remote_query_for(Routines, "nightly", true),
            Some(("routines", "nightly"))
        );
        assert_eq!(
            workspace_remote_query_for(Projects, "", true),
            Some(("projects", ""))
        );
        assert_eq!(
            workspace_remote_query_for(Projects, "kettu", true),
            Some(("projects", "kettu"))
        );
        assert_eq!(workspace_remote_query_for(Settings, "deploy", true), None);

        assert!(should_remote_replace_empty(true, true, false, false));
        assert!(should_remote_replace_empty(true, true, true, true));
        assert!(!should_remote_replace_empty(true, true, true, false));
        assert!(!should_remote_replace_empty(true, false, true, true));
        assert!(!should_remote_replace_empty(false, true, false, true));
    }
}
