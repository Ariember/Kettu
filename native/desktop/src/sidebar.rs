pub(crate) mod activity_bar;
pub(crate) mod activity_time;
mod archives;
mod bots;
mod children;
pub(crate) mod completed_archive;
mod folder_reorder;
mod navigation;
mod peek;
mod pin;
pub(crate) mod plan_ring;
pub(crate) mod plugins;
pub(crate) mod projects;
mod projects_menu;
pub(crate) mod reorder;
mod reveal;
mod row_focus;
pub(crate) mod rows;
pub(crate) mod selection;
mod session_card;
mod subagents;
pub(crate) mod tasks;
mod toolbar;
pub(crate) use navigation::step_in_order;
use row_focus::Kind as FocusRow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Anchor, AnyElement, BoxShadow, ClickEvent, Context, Div, ElementId, FontWeight, Hsla,
    InteractiveElement, IntoElement, LineCap, MouseButton, MouseDownEvent, ParentElement,
    PathBuilder, PathStyle, Pixels, Point, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, StrokeOptions, Styled, Window, WindowControlArea, anchored, canvas,
    deferred, div, point, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Page, Pane, Session, Workbench,
    actions::Overlay,
    ui::{Theme, col, icon, row},
};

const IS_MAC: bool = cfg!(target_os = "macos");
const TOP_BAR_H: f32 = crate::layout::TITLE_ROW;
const ROW_H: f32 = 30.0;
const ROW_RADIUS: f32 = 8.0;
const ROW_PAD: f32 = 6.0;
const INDENT_PAD: f32 = 30.0;
const NESTED_STEP: f32 = 14.0;
const SHORT_WINDOW_HEIGHT: f32 = 560.;
const COMPACT_TOOLS_WIDTH: f32 = 720.;
// The next row can slide under a double click after the first archive.
const QUICK_ARCHIVE_QUIET: Duration = Duration::from_millis(350);
const HOST_MARK: &str = if cfg!(target_os = "macos") {
    "AppleMark"
} else if cfg!(target_os = "linux") {
    "LinuxMark"
} else {
    "WindowsMark"
};

// Keep these indices stable: the same order is persisted by the appearance settings.
pub(crate) const SIDEBAR_PAGES: [Page; 7] = [
    Page::Overview,
    Page::Artifacts,
    Page::Routines,
    Page::Marketplace,
    Page::Usage,
    Page::RemoteDesktop,
    Page::Bots,
];

fn dp(logical: f32, scale: f32) -> Pixels {
    px((logical * scale).round() / scale)
}

#[derive(Clone, Copy)]
struct Metrics {
    scale: f32,
    ui_scale: f32,
    compact_tools: bool,
    row_h: Pixels,
    line_h: Pixels,
    nav_gap: Pixels,
    sec_h: Pixels,
    row_pad: Pixels,
    indent_pad: Pixels,
    side_pl: Pixels,
    side_pr: Pixels,
}

impl Metrics {
    fn new(scale: f32, ui_scale: f32, viewport_width: f32) -> Self {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        // CSS rounds the scaled row first. Snap the pitch as a unit so that
        // the 2px gutter never accumulates a pixel of drift at fractional DPI.
        let row = (ROW_H * ui_scale).round().max(22.);
        let row_dp = (row * scale).round();
        let nav_pitch_dp = ((row + 2.0) * scale).round();
        Self {
            scale,
            ui_scale,
            compact_tools: viewport_width < COMPACT_TOOLS_WIDTH,
            row_h: px(row_dp / scale),
            line_h: dp((20. * ui_scale).max(16.), scale),
            nav_gap: px((nav_pitch_dp - row_dp).max(0.0) / scale),
            sec_h: dp((24. * ui_scale).max(20.), scale),
            row_pad: dp(ROW_PAD, scale),
            indent_pad: dp(INDENT_PAD, scale),
            side_pl: dp(10.0, scale),
            side_pr: dp(8.0, scale),
        }
    }

    fn snap(self, logical: f32) -> Pixels {
        dp(logical, self.scale)
    }

    fn text(self, design_size: f32) -> Pixels {
        px(design_size * self.ui_scale)
    }

    fn tool_size(self) -> (f32, f32) {
        let edge = self.sec_h.as_f32();
        (edge, edge)
    }
}

pub(crate) fn session_is_running(s: &Session) -> bool {
    s.running
        || s.progress
            .is_some_and(|(done, total)| total > 0 && done < total)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProjectSortMode {
    #[default]
    Manual,
    Activity,
}

impl ProjectSortMode {
    #[cfg(test)]
    pub(crate) fn from_wire(value: &str) -> Self {
        if value == "activity" {
            Self::Activity
        } else {
            Self::Manual
        }
    }

    #[cfg(test)]
    pub(crate) const fn as_wire(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Activity => "activity",
        }
    }

    pub(crate) const fn toggle(self) -> Self {
        match self {
            Self::Manual => Self::Activity,
            Self::Activity => Self::Manual,
        }
    }

    /// Mirrors `reconcileProjectSortPreference` in `src/shared/project-sort.ts`.
    /// Returns `(resolved_mode, migrate_to_settings)`.
    pub(crate) fn reconcile_preference(
        settings_sort: Self,
        local_sort: Option<Self>,
        synced: bool,
    ) -> (Self, bool) {
        if !synced && settings_sort == Self::Manual && local_sort == Some(Self::Activity) {
            return (Self::Activity, true);
        }
        (settings_sort, false)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SessionSortMode {
    #[default]
    Activity,
    Created,
    Title,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HoveredItem {
    Nav((&'static str, usize)),
    PluginPage(String),
    More(String),
    Task(String, &'static str),
    BotsHead,
    PinnedHead,
    ActivityProjectsHead,
    ProjectGroup(String),
    Project(String),
    Session { index: usize, scope: &'static str },
}

#[derive(Clone, Debug, PartialEq)]
enum SidebarPopup {
    Toolbar {
        pos: Point<Pixels>,
    },
    Host,
    Account,
    PlanLimits,
    ActivityBarMenu {
        target: activity_bar::ActivityBarMenuTarget,
        pos: Point<Pixels>,
    },
    ActivityMore {
        pos: Point<Pixels>,
    },
    PluginPageMenu {
        key: String,
        pos: Point<Pixels>,
    },
    Projects(projects_menu::Menu),
    Pin(pin::Menu),
    PinnedSort {
        pos: Point<Pixels>,
    },
    ProjectGroup {
        group_id: String,
        pos: Point<Pixels>,
    },
    Project {
        project: String,
        pos: Point<Pixels>,
    },
    Reminder {
        session_index: usize,
        pos: Point<Pixels>,
    },
}

#[derive(Clone, Copy, Default)]
struct FolderStats {
    waiting: usize,
    running: usize,
    unread: usize,
    failed: bool,
    starting: bool,
    interrupted: bool,
    has_draft: bool,
}

impl FolderStats {
    fn is_empty(self) -> bool {
        !self.has_draft && self.signal().is_none()
    }

    fn signal(self) -> Option<RowSignal> {
        if self.waiting > 0 {
            Some(RowSignal::Waiting)
        } else if self.failed {
            Some(RowSignal::Failed)
        } else if self.running > 0 {
            Some(RowSignal::Running)
        } else if self.starting {
            Some(RowSignal::Starting)
        } else if self.interrupted {
            Some(RowSignal::Interrupted)
        } else {
            (self.unread > 0).then_some(RowSignal::Unread)
        }
    }

    fn record(&mut self, s: &Session) {
        use crate::host::live::Status;
        // A host reports an approval pause as an unfinished turn. It does
        // not imply a second session is still working in the same folder.
        self.waiting += usize::from(s.waiting);
        self.running += usize::from(!s.waiting && session_is_running(s));
        self.unread += usize::from(s.unread);
        self.failed |= s.host_info.status == Some(Status::Failed);
        self.starting |= !s.waiting && s.host_info.status == Some(Status::Starting);
        self.interrupted |= s.host_info.interruption.is_some();
        self.has_draft |= !s.draft.trim().is_empty();
    }

    fn record_tree(&mut self, root: &Session, descendants: children::DescendantStats) {
        self.record(root);
        self.waiting += descendants.waiting;
        self.running += descendants.running;
        self.unread += descendants.unread;
        self.failed |= descendants.failed;
        self.starting |= descendants.starting;
        self.interrupted |= descendants.interrupted;
        self.has_draft |= descendants.has_draft;
    }

    fn record_task(&mut self, task: &crate::tasks_live::SidebarTask<'_>) {
        let needs_attention = task.active && (task.needs_you || task.error);
        self.waiting += usize::from(needs_attention);
        self.running += usize::from(task.active && !needs_attention);
        self.unread += usize::from(task.unread);
    }

    fn merge(&mut self, other: Self) {
        self.waiting += other.waiting;
        self.running += other.running;
        self.unread += other.unread;
        self.failed |= other.failed;
        self.starting |= other.starting;
        self.interrupted |= other.interrupted;
        self.has_draft |= other.has_draft;
    }
}

pub(super) struct SidebarData<'a> {
    pub(super) real_indices: &'a [usize],
    pub(super) active_real_chat_idx: Option<usize>,
    pub(super) live_tasks: &'a [crate::tasks_live::SidebarTask<'a>],
    total_stats: FolderStats,
    m: Metrics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TreeBranch {
    Middle,
    Last,
}

#[derive(Clone, Copy, Default)]
struct RowTree {
    depth: usize,
    branch: Option<TreeBranch>,
    child_count: usize,
    expanded: bool,
    rolled_up: Option<children::DescendantStats>,
    completed_pick: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowSignal {
    Waiting,
    Failed,
    Running,
    Interrupted,
    Starting,
    Cache(i64, bool),
    Unread,
}

impl RowSignal {
    fn for_session(
        session: &Session,
        rolled: children::DescendantStats,
        cache: Option<(i64, bool)>,
    ) -> Option<Self> {
        use crate::host::live::Status;
        if session.waiting || rolled.waiting > 0 {
            Some(Self::Waiting)
        } else if session.host_info.status == Some(Status::Failed) || rolled.failed {
            Some(Self::Failed)
        } else if session_is_running(session) || rolled.running > 0 {
            Some(Self::Running)
        } else if session.host_info.interruption.is_some() || rolled.interrupted {
            Some(Self::Interrupted)
        } else if session.host_info.status == Some(Status::Starting) || rolled.starting {
            Some(Self::Starting)
        } else if let Some((expiry, estimate)) = cache {
            Some(Self::Cache(expiry, estimate))
        } else {
            (session.unread || rolled.unread > 0).then_some(Self::Unread)
        }
    }

    fn label(self, t: Theme) -> Option<&'static str> {
        Some(match self {
            Self::Waiting => t.tr("Waiting for you", "等待你处理"),
            Self::Failed => t.tr("Session failed", "会话失败"),
            Self::Running => t.tr("Running", "运行中"),
            Self::Interrupted => t.tr("Interrupted", "已中断"),
            Self::Starting => t.tr("Starting", "启动中"),
            Self::Unread => t.tr("Unread", "未读"),
            Self::Cache(..) => return None,
        })
    }

    fn render(self, id: impl Into<ElementId>, t: Theme) -> AnyElement {
        let slot = row().size(px(16.)).justify_center().flex_shrink_0();
        match self {
            Self::Waiting => slot.child(render_waiting_dot(t)).into_any_element(),
            Self::Failed => slot
                .child(icon("Alert02Icon", 14., t.c("danger")))
                .into_any_element(),
            Self::Running => render_turn_dots(id, t),
            Self::Interrupted => slot
                .child(icon("AlertCircleIcon", 14., t.c("warning")))
                .into_any_element(),
            Self::Starting => slot
                .child(crate::thread::render_thinking_dots(
                    id,
                    t,
                    12.,
                    t.c("thread-fox"),
                ))
                .into_any_element(),
            Self::Cache(expiry, estimate) => {
                render_cache_ring(id, expiry, estimate, plan_ring::now_ms(), t).into_any_element()
            }
            Self::Unread => render_unread_dot(t).into_any_element(),
        }
    }
}

pub(crate) struct SidebarState {
    pub(crate) peek: peek::Peek,
    pub(crate) scroll_handle: ScrollHandle,
    pub(crate) bots_scroll_handle: ScrollHandle,
    pub(crate) activity_view: bool,
    pub(crate) activity_projects_collapsed: bool,
    pub(crate) activity_bots_height: Option<f32>,
    activity_sash_grab: Option<(f32, f32)>,
    activity_panel_height: Rc<Cell<f32>>,
    activity_bots_measured_h: Rc<Cell<f32>>,
    pub(crate) classic_sidebar_width: f32,
    pub(crate) activity_sidebar_width: f32,
    last_activity_sidebar: Cell<bool>,
    last_viewed_target: RefCell<Option<activity_bar::LastViewedTarget>>,
    pub(crate) pinned_collapsed: bool,
    bots_collapsed: bool,
    compact_bots: bool,
    pub(crate) window_pinned: bool,
    pub(crate) project_sort: ProjectSortMode,
    project_sort_synced: bool,
    project_filters: Vec<rows::StatusFilter>,
    pub(crate) plugins: plugins::State,
    pub(crate) pinned_sort: SessionSortMode,
    pub(crate) collapsed_projects: HashSet<String>,
    pub(crate) pinned_projects: Vec<String>,
    pub(crate) expanded_all_rows: HashSet<String>,
    collapsed_over: Option<usize>,
    expanded_parents: RefCell<HashMap<String, bool>>,
    pub(crate) title_sorted_projects: HashSet<String>,
    pub(crate) projects: projects::SidebarProjectsState,
    pub(crate) host_name: String,
    pub(crate) selection: selection::Selection,
    pub(crate) completed_selection: RefCell<completed_archive::CompletedSelectionState>,
    pub(crate) reorder: reorder::State,
    folder_press: Point<Pixels>,
    folder_drag: std::rc::Weak<folder_reorder::FolderDrag>,
    hovered: Option<HoveredItem>,
    session_card: session_card::State,
    pin: pin::State,
    subagents: RefCell<HashMap<usize, subagents::Group>>,
    show_finished_subagents: bool,
    panel_was_visible: bool,
    last_quick_archive: Option<Instant>,
    nav_fill: crate::ui::motion::GlideFill,
    hover_fill: crate::ui::motion::GlideFill,
    popup: Option<SidebarPopup>,
    pending_scroll_active: Cell<bool>,
    reveal: reveal::Reveal,
    row_focus: row_focus::RowFocus,
    toolbar_fold_count: Cell<Option<usize>>,
    hierarchy: RefCell<children::SessionHierarchy>,
    visible_split: RefCell<Vec<usize>>,
    cache_wakeup: RefCell<Option<(i64, gpui::Task<()>)>>,
    pub(super) kept_plan_card: RefCell<Option<plan_ring::RingCardRef>>,
    pub(super) plan_ring_hovered: bool,
    plan_hover: crate::ui::motion::HoverPair,
}

impl Default for SidebarState {
    fn default() -> Self {
        let host_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "DESKTOP-LOCAL".to_string());

        Self {
            peek: peek::Peek::default(),
            scroll_handle: ScrollHandle::new(),
            bots_scroll_handle: ScrollHandle::new(),
            activity_view: false,
            activity_projects_collapsed: false,
            activity_bots_height: None,
            activity_sash_grab: None,
            activity_panel_height: Rc::new(Cell::new(0.0)),
            activity_bots_measured_h: Rc::new(Cell::new(0.0)),
            classic_sidebar_width: activity_bar::CLASSIC_SIDEBAR_WIDTH_DEFAULT,
            activity_sidebar_width: activity_bar::ACTIVITY_SIDEBAR_WIDTH_DEFAULT,
            last_activity_sidebar: Cell::new(false),
            last_viewed_target: RefCell::new(None),
            pinned_collapsed: false,
            bots_collapsed: false,
            compact_bots: false,
            window_pinned: false,
            project_sort: ProjectSortMode::Manual,
            project_sort_synced: false,
            project_filters: Vec::new(),
            plugins: plugins::State::default(),
            pinned_sort: SessionSortMode::Activity,
            collapsed_projects: HashSet::new(),
            pinned_projects: Vec::new(),
            expanded_all_rows: HashSet::new(),
            collapsed_over: None,
            expanded_parents: RefCell::default(),
            title_sorted_projects: HashSet::new(),
            projects: projects::SidebarProjectsState::default(),
            host_name,
            selection: Default::default(),
            completed_selection: RefCell::new(Default::default()),
            reorder: Default::default(),
            folder_press: Default::default(),
            folder_drag: Default::default(),
            hovered: None,
            session_card: Default::default(),
            pin: Default::default(),
            subagents: Default::default(),
            show_finished_subagents: false,
            panel_was_visible: false,
            last_quick_archive: None,
            nav_fill: Default::default(),
            hover_fill: Default::default(),
            popup: None,
            pending_scroll_active: Cell::new(false),
            reveal: Default::default(),
            row_focus: Default::default(),
            toolbar_fold_count: Cell::new(None),
            hierarchy: RefCell::new(children::SessionHierarchy::default()),
            visible_split: Default::default(),
            cache_wakeup: RefCell::new(None),
            kept_plan_card: RefCell::new(None),
            plan_ring_hovered: false,
            plan_hover: Default::default(),
        }
    }
}

impl SidebarState {
    fn reserve_quick_archive(&mut self, now: Instant) -> bool {
        // The row underneath moves into the same hit target after the first click.
        if self
            .last_quick_archive
            .is_some_and(|last| now.saturating_duration_since(last) < QUICK_ARCHIVE_QUIET)
        {
            return false;
        }
        self.last_quick_archive = Some(now);
        true
    }

    pub(crate) fn has_popup(&self) -> bool {
        self.popup.is_some()
    }

    pub(crate) fn has_session_preview(&self) -> bool {
        self.session_card.rendered.get()
    }

    pub(crate) fn is_host_popup_open(&self) -> bool {
        matches!(self.popup, Some(SidebarPopup::Host))
    }

    pub(crate) fn close_popups(&mut self) -> bool {
        let closed_preview = self.session_card.dismiss();
        self.pin = Default::default();
        self.plan_hover = Default::default();
        self.plan_ring_hovered = false;
        self.plugins.project_menu_expanded = false;
        self.popup.take().is_some() || closed_preview
    }

    pub(crate) fn disconnect_projects(&mut self) {
        self.session_card.dismiss();
        self.pin = Default::default();
        self.projects.disconnect();
        self.project_filters.clear();
        self.cache_wakeup.borrow_mut().take();
        if matches!(
            self.popup,
            Some(
                SidebarPopup::Projects(_)
                    | SidebarPopup::Pin(_)
                    | SidebarPopup::Project { .. }
                    | SidebarPopup::ProjectGroup { .. }
                    | SidebarPopup::PinnedSort { .. }
                    | SidebarPopup::Reminder { .. }
            )
        ) {
            self.popup = None;
        }
    }

    fn schedule_cache_wakeup(&self, deadline: i64, now: i64, cx: &mut Context<Workbench>) {
        if deadline <= now {
            return;
        }
        let mut slot = self.cache_wakeup.borrow_mut();
        if slot.as_ref().is_some_and(|(at, _)| *at <= now) {
            *slot = None;
        }
        if slot.as_ref().is_some_and(|(at, _)| *at <= deadline) {
            return;
        }
        let delay = Duration::from_millis((deadline - now) as u64);
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.sidebar.cache_wakeup.borrow_mut().take();
                cx.notify();
            });
        });
        *slot = Some((deadline, timer));
    }

    fn toggle_project_collapsed(&mut self, project: &str) {
        if !self.collapsed_projects.remove(project) {
            self.collapsed_projects.insert(project.to_string());
            self.expanded_all_rows.remove(project);
        }
    }

    fn toggle_parent_expanded(&mut self, session_key: &str, currently_expanded: bool) {
        self.expanded_parents
            .get_mut()
            .insert(session_key.to_owned(), !currently_expanded);
    }

    fn is_project_pinned(&self, project: &str) -> bool {
        self.pinned_projects.iter().any(|p| p == project)
    }

    fn toggle_project_pinned(&mut self, project: &str) {
        if project.trim().is_empty() {
            return;
        }
        if let Some(pos) = self.pinned_projects.iter().position(|p| p == project) {
            self.pinned_projects.remove(pos);
        } else {
            self.pinned_projects.push(project.to_string());
            self.pinned_collapsed = false;
        }
    }
}

pub(crate) fn page_label(page: Page, t: Theme) -> &'static str {
    match page {
        Page::Chat => t.tr("New session", "新建会话"),
        Page::Overview => t.tr("Overview", "总览"),
        Page::Artifacts => t.tr("Artifacts", "产物"),
        Page::Routines => t.tr("Routines", "定时任务"),
        Page::Marketplace => t.tr("Marketplace", "市场"),
        Page::Usage => t.tr("Usage", "用量"),
        Page::Settings => t.tr("Settings", "设置"),
        Page::RemoteDesktop => t.tr("Remote Desktop", "远程桌面"),
        Page::Bots => t.tr("Bots", "Bot"),
        Page::PluginView => t.tr("Plugin view", "插件页面"),
    }
}

pub(crate) fn agent_mark_color(agent: &str, t: Theme) -> Hsla {
    match agent {
        "ClaudeMark" => t.c("brand-claude"),
        "CodexMark" => t.c("brand-codex-2"),
        "AntigravityMark" => t.c("brand-antigravity-blue"),
        _ => t.c("shell-ink"),
    }
}

const CACHE_MINUTE_MS: i64 = 60_000;
const CACHE_HOUR_MS: i64 = 60 * CACHE_MINUTE_MS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarCacheState {
    Unknown,
    None,
    Warm {
        expires_at: i64,
        ttl: i64,
        estimate: bool,
    },
    Ending {
        expires_at: i64,
        estimate: bool,
    },
    Expired {
        estimate: bool,
    },
}

fn cache_ending_window(ttl: i64) -> i64 {
    if ttl >= CACHE_HOUR_MS {
        5 * CACHE_MINUTE_MS
    } else {
        CACHE_MINUTE_MS
    }
}

impl SidebarCacheState {
    fn is_gone(self) -> bool {
        matches!(self, Self::None | Self::Expired { .. })
    }

    fn next_wakeup_at(self, now: i64) -> Option<i64> {
        match self {
            Self::Warm {
                expires_at, ttl, ..
            } => {
                let ending_at = expires_at.saturating_sub(cache_ending_window(ttl));
                Some(if ending_at > now {
                    ending_at
                } else {
                    expires_at
                })
            }
            Self::Ending { expires_at, .. } => {
                let left = expires_at - now;
                if left <= 0 {
                    return None;
                }
                let minutes = left / CACHE_MINUTE_MS;
                if minutes <= 0 {
                    Some(expires_at)
                } else {
                    let tick = expires_at - minutes * CACHE_MINUTE_MS + 1;
                    Some(tick.min(expires_at))
                }
            }
            Self::Unknown | Self::None | Self::Expired { .. } => None,
        }
    }

    fn gone_label(self, t: Theme) -> Option<&'static str> {
        match self {
            Self::None => Some(t.tr("No prompt cache", "没有提示词缓存")),
            Self::Expired { estimate: true } => {
                Some(t.tr("Prompt cache probably expired", "提示词缓存可能已过期"))
            }
            Self::Expired { estimate: false } => {
                Some(t.tr("Prompt cache expired", "提示词缓存已过期"))
            }
            Self::Unknown | Self::Warm { .. } | Self::Ending { .. } => None,
        }
    }
}

fn sidebar_cache_state(session: &Session, now: i64) -> SidebarCacheState {
    if session.waiting || session_is_running(session) {
        return SidebarCacheState::Unknown;
    }
    let host_known = session.host_info.cache_expiry.and_then(|cache| {
        let ttl = cache.expires_at.saturating_sub(cache.last_request_at);
        (cache.last_request_at > 0 && ttl > 0).then_some((
            cache.last_request_at,
            ttl,
            cache.expires_at,
            cache.estimate,
        ))
    });
    let resolved = match (session.live.summary_cache(), host_known) {
        (
            crate::session::SummaryCache::Known {
                last_request_at,
                ttl,
                expires_at,
                estimate,
            },
            host,
        ) if last_request_at > 0 && ttl > 0 && expires_at > last_request_at => {
            let summary = (last_request_at, ttl, expires_at, estimate);
            Some(match host {
                Some(h) if h.0 > summary.0 => h,
                _ => summary,
            })
        }
        (crate::session::SummaryCache::None, None) => return SidebarCacheState::None,
        (_, Some(h)) => Some(h),
        _ => None,
    };
    let Some((_, ttl, expires_at, estimate)) = resolved else {
        return SidebarCacheState::Unknown;
    };
    if now >= expires_at {
        SidebarCacheState::Expired { estimate }
    } else if expires_at - now <= cache_ending_window(ttl) {
        SidebarCacheState::Ending {
            expires_at,
            estimate,
        }
    } else {
        SidebarCacheState::Warm {
            expires_at,
            ttl,
            estimate,
        }
    }
}

#[cfg(test)]
fn dim_agent_mark(session: &Session, now: i64) -> bool {
    sidebar_cache_state(session, now).is_gone()
}

fn cache_ring_label(expires_at: i64, estimate: bool, now: i64, t: Theme) -> String {
    let minutes = (expires_at - now).max(0) / CACHE_MINUTE_MS;
    if minutes == 0 {
        if estimate {
            t.tr(
                "Prompt cache probably expires in under a minute",
                "提示词缓存可能在一分钟内过期",
            )
            .to_owned()
        } else {
            t.tr(
                "Prompt cache expires in under a minute",
                "提示词缓存将在一分钟内过期",
            )
            .to_owned()
        }
    } else if t.zh {
        if estimate {
            format!("提示词缓存约 {minutes} 分钟后过期")
        } else {
            format!("提示词缓存 {minutes} 分钟后过期")
        }
    } else {
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        if estimate {
            format!("Prompt cache expires in about {minutes} {unit}")
        } else {
            format!("Prompt cache expires in {minutes} {unit}")
        }
    }
}

pub(crate) fn page_icon(page: Page) -> &'static str {
    match page {
        Page::Chat => "PencilEdit02Icon",
        Page::Overview => "KanbanIcon",
        Page::Artifacts => "StackStarIcon",
        Page::Routines => "TimeScheduleIcon",
        Page::Marketplace => "Store01Icon",
        Page::Usage => "PieChartIcon",
        Page::Settings => "Settings01Icon",
        Page::RemoteDesktop => "ComputerIcon",
        Page::Bots => "BotIcon",
        Page::PluginView => "PuzzleIcon",
    }
}

fn show_top_nav_page(
    page: Page,
    enabled: bool,
    live: bool,
    demo: bool,
    remote_workspace: bool,
    current_page: Page,
) -> bool {
    if !enabled
        || (remote_workspace && !page.available_on_host())
        || matches!(page, Page::Bots | Page::PluginView)
    {
        return false;
    }
    if live {
        return page.available_in_live();
    }
    match page {
        Page::RemoteDesktop => demo && current_page == Page::RemoteDesktop,
        _ => true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AccountMenuEntries {
    add_host: bool,
    remote_desktop: bool,
    settings: bool,
    shortcuts: bool,
    auth: bool,
}

fn account_menu_entries(live: bool, demo: bool, remote_workspace: bool) -> AccountMenuEntries {
    if remote_workspace {
        return AccountMenuEntries {
            add_host: false,
            remote_desktop: false,
            settings: false,
            shortcuts: true,
            auth: false,
        };
    }
    AccountMenuEntries {
        add_host: live || demo,
        remote_desktop: live || demo,
        settings: true,
        shortcuts: true,
        auth: true,
    }
}

fn show_host_menu_add(live: bool, demo: bool, remote_workspace: bool) -> bool {
    !remote_workspace && (live || demo)
}

fn overview_badge_count(
    live: bool,
    approvals: usize,
    unread_open_inbox: usize,
    uncovered_attention_tasks: usize,
) -> usize {
    if live {
        approvals
            .saturating_add(unread_open_inbox)
            .saturating_add(uncovered_attention_tasks)
    } else {
        approvals
    }
}

fn project_display_name(project: &str, t: Theme) -> &str {
    let trimmed = project.trim();
    if trimmed.is_empty() {
        return t.tr("No project", "无项目");
    }
    trimmed
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
}

#[allow(clippy::too_many_arguments)]
fn icon_btn(
    id: impl Into<ElementId>,
    size: (f32, f32),
    radius: f32,
    glyph: &'static str,
    glyph_size: f32,
    label: impl Into<SharedString>,
    fg: Hsla,
    hover_bg: Hsla,
    t: Theme,
) -> Stateful<Div> {
    let label = label.into();
    let focus_bg = t.c("control-on-tint");
    row()
        .id(id)
        .relative()
        .group("sidebar-tool")
        .role(Role::Button)
        .aria_label(label.clone())
        .w(px(size.0))
        .h(px(size.1))
        .rounded(px(radius))
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.bg(focus_bg))
        .hover(move |s| s.bg(hover_bg).text_color(t.c("shell-ink")))
        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        .child(
            icon(glyph, glyph_size, fg)
                .group_hover("sidebar-tool", |s| s.text_color(t.c("shell-ink"))),
        )
}

fn host_tile(t: Theme, tile_size: Pixels, remote: bool) -> Div {
    let shadow_alpha = if t.dark { 0.28 } else { 0.06 };
    row()
        .size(tile_size)
        .rounded(px(6.))
        .bg(t.c("shell-logo-bg"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .shadow(vec![BoxShadow {
            color: Hsla {
                h: 0.,
                s: 0.,
                l: 0.,
                a: shadow_alpha,
            },
            offset: point(px(0.), px(1.)),
            blur_radius: px(2.),
            spread_radius: px(0.),
            inset: false,
        }])
        .justify_center()
        .flex_shrink_0()
        .child(icon(
            if remote { "ComputerIcon" } else { HOST_MARK },
            11.,
            t.c("shell-ink"),
        ))
}

fn render_project_folder_mark(t: Theme) -> Div {
    row().size(px(16.)).justify_center().flex_shrink_0().child(
        div()
            .relative()
            .size(px(18.))
            .flex_shrink_0()
            .child(icon("FolderMark", 18., t.c("project-folder-tab")))
            .child(
                div()
                    .absolute()
                    .left(px(1.5))
                    .top(px(6.75))
                    .w(px(15.))
                    .h(px(8.25))
                    .rounded_t(px(1.95))
                    .rounded_b(px(2.7))
                    .bg(t.c("project-folder-body")),
            ),
    )
}

fn account_initials(label: &str) -> String {
    label
        .split_whitespace()
        .filter_map(|s| s.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

fn popup_card(id: &'static str, width: f32, t: Theme) -> Stateful<Div> {
    col()
        .id(id)
        .w(px(width))
        .p(px(5.))
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(popover_shadows(t))
        .text_size(px(t.ui))
        .text_color(t.c("shell-ink"))
        .occlude()
}

fn popup_row(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    label: &'static str,
    enabled: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label)
        .relative()
        .w_full()
        .h(px((30. * t.ui_scale()).round().max(24.)))
        .px(px(8.))
        .gap(px(8.))
        .rounded(px(7.))
        .when(!enabled, |el| el.opacity(0.42))
        .when(enabled, |el| {
            el.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("shell-select")))
                .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
        })
        .child(
            row()
                .size(px(16.))
                .justify_center()
                .flex_shrink_0()
                .when_some(glyph, |el, name| {
                    el.child(icon(name, 15., t.c("shell-muted")))
                }),
        )
        .child(div().flex_1().min_w_0().truncate().child(label))
}

fn menu_divider(t: Theme) -> Div {
    div().w_full().h(px(1.)).my(px(4.)).bg(t.c("border-subtle"))
}

pub(super) fn popover_shadows(t: Theme) -> Vec<BoxShadow> {
    let (a1, a2) = if t.dark { (0.42, 0.24) } else { (0.16, 0.06) };
    let shadow = |y: f32, blur: f32, spread: f32, a: f32| BoxShadow {
        color: Hsla {
            h: 0.,
            s: 0.,
            l: 0.,
            a,
        },
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    };
    vec![shadow(12., 28., -10., a1), shadow(1., 2., 0., a2)]
}

fn render_waiting_dot(t: Theme) -> Div {
    row()
        .size(px(14.))
        .rounded_full()
        .bg(t.c("attention-halo"))
        .justify_center()
        .flex_shrink_0()
        .child(div().size(px(8.)).rounded_full().bg(t.c("attention-dot")))
}

fn render_unread_dot(t: Theme) -> Div {
    row()
        .size(px(16.))
        .justify_center()
        .flex_shrink_0()
        .child(div().size(px(6.)).rounded_full().bg(t.c("shell-accent")))
}

fn draft_tag(t: Theme, active: bool, compact: bool) -> Div {
    let scale = t.ui_scale();
    let label = t.tr("Draft", "草稿");
    row()
        .h(px(17. * scale))
        .px(px(if compact { 3. } else { 5. }))
        .rounded(px(5.))
        .bg(t.c(if active { "bg-surface" } else { "bg-subtle" }))
        .text_size(px(11. * scale))
        .line_height(px(11. * scale))
        .text_color(t.c("text-secondary"))
        .when(!compact, |el| el.child(label))
        .when(compact, |el| {
            el.child(
                row()
                    .id("draft-tag")
                    .role(Role::Status)
                    .aria_label(label)
                    .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                    .child(icon("PencilEdit02Icon", 11., t.c("text-secondary"))),
            )
        })
}

fn render_cache_ring(
    id: impl Into<ElementId>,
    expires_at: i64,
    estimate: bool,
    now: i64,
    t: Theme,
) -> Stateful<Div> {
    let label = SharedString::from(cache_ring_label(expires_at, estimate, now, t));
    let tip = label.clone();
    row()
        .id(id)
        .role(Role::Status)
        .aria_label(label)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .size(px(16.))
        .justify_center()
        .flex_shrink_0()
        .child(
            div()
                .size(px(8.))
                .rounded_full()
                .border(px(1.5))
                .border_color(t.c("warning")),
        )
}

pub(crate) fn render_turn_dots(id: impl Into<ElementId>, t: Theme) -> AnyElement {
    row()
        .size(px(16.))
        .justify_center()
        .flex_shrink_0()
        .child(crate::thread::render_working_dots(
            id,
            t,
            12.,
            t.c("thread-fox"),
        ))
        .into_any_element()
}

pub(crate) fn paint_ring_arc(
    window: &mut Window,
    center: Point<Pixels>,
    radius: f32,
    line_width: f32,
    start: f32,
    sweep: f32,
    color: Hsla,
) {
    let steps = ((28. * sweep.abs() / std::f32::consts::TAU).ceil() as usize).max(4);
    let stroke = StrokeOptions {
        line_width,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    let mut pb = PathBuilder::stroke(px(line_width)).with_style(PathStyle::Stroke(stroke));
    for s in 0..=steps {
        let ang = start + (s as f32 / steps as f32) * sweep;
        let pt = point(
            center.x + px(radius * ang.cos()),
            center.y + px(radius * ang.sin()),
        );
        if s == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn render_task_progress_ring(
    done: usize,
    total: usize,
    waiting: bool,
    running: bool,
    t: Theme,
) -> impl IntoElement {
    let track = t.c("shell-line-strong");
    let share = if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    };
    let fg = if waiting {
        t.c("warning")
    } else if done == 0 && running {
        t.c("send")
    } else {
        t.c("thread-done")
    };
    let active_share = if share > 0.0 {
        share
    } else if running || waiting {
        (1.0 / total.max(1) as f32).max(0.12)
    } else {
        0.0
    };

    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let center = point(
                bounds.origin.x + bounds.size.width * 0.5,
                bounds.origin.y + bounds.size.height * 0.5,
            );
            paint_ring_arc(window, center, 5.4, 1.75, 0.0, std::f32::consts::TAU, track);
            if active_share > 0.0 {
                paint_ring_arc(
                    window,
                    center,
                    5.4,
                    1.75,
                    -std::f32::consts::FRAC_PI_2,
                    std::f32::consts::TAU * active_share,
                    fg,
                );
            }
        },
    )
    .size(px(14.))
    .flex_shrink_0()
}

impl Workbench {
    fn sidebar_scroller(&self, scroller: Stateful<Div>) -> Div {
        col()
            .relative()
            .flex_1()
            .min_h_0()
            .child(scroller)
            .child(crate::ui::scrollbar(
                "sidebar-scrollbar",
                &self.sidebar.scroll_handle,
                self.theme,
            ))
    }

    fn collapsed_sidebar_notice(&self) -> Option<crate::shell::narrow::CollapsedNotice> {
        let (_, session_stats, approvals) = rows::visible_rows(&self.sessions);
        let mut waiting = approvals.max(session_stats.waiting);
        let mut unread = session_stats.unread;
        if self.live.is_some() {
            let covered_task_ids: HashSet<&str> = self
                .live_inbox
                .open_items(crate::inbox_live::now_millis())
                .into_iter()
                .filter_map(|item| item.task_id.as_deref())
                .collect();
            waiting = waiting
                .saturating_add(
                    self.live_tasks
                        .attention_task_count_excluding(&covered_task_ids),
                )
                .saturating_add(self.live_reminders.due_count());
            unread = unread.saturating_add(self.live_inbox.unread_open_count());
            for task in self.live_tasks.sidebar_tasks() {
                if task.unread && !covered_task_ids.contains(task.id) {
                    unread = unread.saturating_add(1);
                }
            }
        }
        crate::shell::narrow::CollapsedNotice::new(waiting, unread)
    }

    pub(crate) fn corner_controls_right_x(&self) -> f32 {
        let layout = self.resolve_folded_toolbar(0., None);
        let corner_start = if IS_MAC { 92. } else { 8. };
        let history_w = if self
            .settings
            .toolbar
            .visible(crate::settings::ToolbarItem::History)
        {
            48.
        } else {
            0.
        };
        let left_items_w = layout.left.len() as f32 * 26.;
        corner_start + 30. + history_w + left_items_w
    }

    pub(crate) fn render_corner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = self.resolve_folded_toolbar(0., None);
        self.render_toolbar_corner(layout.left, None, cx)
    }

    fn render_toolbar_corner(
        &self,
        left: Vec<toolbar::ResolvedToolbarItem<'_>>,
        activity_dot: Option<Hsla>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let muted = t.c("shell-muted");
        let hover_bg = t.c("shell-hover");
        let focus_bg = t.c("control-on-tint");
        let sidebar_shown = (!self.layout.narrow && !self.layout.collapsed)
            || self.layout.drawer
            || self.sidebar.peek.visible();
        let collapsed_notice = if sidebar_shown {
            None
        } else {
            self.collapsed_sidebar_notice()
        };
        let badge_color = collapsed_notice.map(|notice| match notice.badge_kind() {
            crate::shell::narrow::CollapsedNoticeKind::Waiting => t.c("attention-dot"),
            crate::shell::narrow::CollapsedNoticeKind::Unread => t.c("shell-accent"),
        });
        let toggle_tip: SharedString =
            crate::shell::narrow::collapsed_sidebar_tooltip(sidebar_shown, collapsed_notice, t)
                .into();
        let toggle_aria = toggle_tip.clone();

        let toggle_btn = row()
            .id("corner-sidebar-toggle")
            .relative()
            .role(Role::Button)
            .aria_label(toggle_aria)
            .aria_expanded(sidebar_shown)
            .w(px(28.))
            .h(px(28.))
            .rounded(px(8.))
            .justify_center()
            .flex_shrink_0()
            .mr(px(2.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(focus_bg))
            .hover(move |s| s.bg(hover_bg))
            .tooltip(move |window, cx| Tooltip::new(toggle_tip.clone()).build(window, cx))
            .on_hover(cx.listener(|this, &over, _, cx| this.hover_sidebar_toggle(over, cx)))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                this.toggle_sidebar_with_pointer(matches!(event, ClickEvent::Mouse(_)), cx);
            }))
            .child(icon("SidebarLeftIcon", 16., muted))
            .when_some(badge_color, |el, color| {
                el.child(
                    row()
                        .id("corner-sidebar-badge")
                        .absolute()
                        .top(px(3.))
                        .right(px(3.))
                        .size(px(8.))
                        .rounded_full()
                        .bg(t.c("bg-sidebar"))
                        .justify_center()
                        .child(div().size(px(5.5)).rounded_full().bg(color)),
                )
            });

        let history_btn = |id: &'static str,
                           glyph: &'static str,
                           label: &'static str,
                           enabled: bool,
                           back: bool| {
            row()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .w(px(24.))
                .h(px(28.))
                .rounded(px(8.))
                .justify_center()
                .flex_shrink_0()
                .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.bg(t.c("control-on-tint")))
                        .hover(move |s| s.bg(hover_bg))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.history_menu(back, window, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.hold_history(back, window, cx);
                            }),
                        )
                        .capture_any_mouse_up(cx.listener(
                            |this, event: &gpui::MouseUpEvent, _, _| {
                                if event.button == MouseButton::Left {
                                    this.history.cancel_hold();
                                }
                            },
                        ))
                        .on_hover(cx.listener(|this, over: &bool, _, _| {
                            if !*over {
                                this.history.cancel_hold();
                            }
                        }))
                        .on_key_down(cx.listener(
                            move |this, event: &gpui::KeyDownEvent, window, cx| {
                                if matches!(event.keystroke.key.as_str(), "up" | "down") {
                                    cx.stop_propagation();
                                    window.prevent_default();
                                    this.history_menu(back, window, cx);
                                }
                            },
                        ))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if matches!(this.overlay, Some(Overlay::HistoryMenu(..))) {
                                return;
                            }
                            this.sidebar.close_popups();
                            if back {
                                this.back(window, cx);
                            } else {
                                this.forward(window, cx);
                            }
                        }))
                })
                .when(!enabled, |el| el.opacity(0.38))
                .child(icon(glyph, 18., muted))
        };

        row()
            .id("sidebar-corner")
            .on_hover(cx.listener(|this, &over, _, cx| this.hover_sidebar_region(true, over, cx)))
            .flex_shrink_0()
            .child(toggle_btn)
            .when(
                self.settings
                    .toolbar
                    .visible(crate::settings::ToolbarItem::History),
                |el| {
                    el.child(history_btn(
                        "corner-history-back",
                        "ArrowLeft01Icon",
                        t.tr("Back", "后退"),
                        self.can_back(),
                        true,
                    ))
                    .child(history_btn(
                        "corner-history-forward",
                        "ArrowRight01Icon",
                        t.tr("Forward", "前进"),
                        self.can_forward(),
                        false,
                    ))
                },
            )
            .children(
                left.into_iter()
                    .map(|item| self.render_resolved_toolbar_button(item, true, activity_dot, cx))
                    .collect::<Vec<_>>(),
            )
    }

    pub(crate) fn project_sort_mode(&self) -> ProjectSortMode {
        self.sidebar.project_sort
    }

    pub(crate) fn set_project_sort(&mut self, mode: ProjectSortMode, cx: &mut Context<Self>) {
        let changed = self.sidebar.project_sort != mode
            || self.settings.project_sort != mode
            || !self.sidebar.project_sort_synced;
        self.sidebar.project_sort = mode;
        self.settings.project_sort = mode;
        self.sidebar.project_sort_synced = true;
        if changed {
            self.sync_live_settings(cx);
            cx.notify();
        }
    }

    pub(crate) fn toggle_project_sort(&mut self, cx: &mut Context<Self>) {
        self.set_project_sort(self.sidebar.project_sort.toggle(), cx);
    }

    /// Reconciles `appearance.projectSort` loaded from host settings into `SidebarState`
    /// and `self.settings.project_sort`.
    pub(crate) fn apply_project_sort_preference(
        &mut self,
        from_settings: ProjectSortMode,
        cx: &mut Context<Self>,
    ) {
        let (resolved, migrate) = ProjectSortMode::reconcile_preference(
            from_settings,
            Some(self.sidebar.project_sort),
            self.sidebar.project_sort_synced,
        );
        self.sidebar.project_sort_synced = true;
        let changed =
            self.sidebar.project_sort != resolved || self.settings.project_sort != resolved;
        self.sidebar.project_sort = resolved;
        self.settings.project_sort = resolved;
        if migrate {
            self.sync_live_settings(cx);
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn render_sidebar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.render_sidebar_with_chrome(false, false, window, cx)
    }

    pub(crate) fn render_sidebar_with_chrome(
        &self,
        hide_top_bar: bool,
        hide_corner: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let m = Metrics::new(
            window.scale_factor(),
            t.ui_scale(),
            window.viewport_size().width.as_f32(),
        );
        let remote_workspace = self.is_remote_workspace();

        // Cached frames reuse the previous sidebar, including its preview.
        self.sidebar.row_focus.begin(
            window,
            &self.sidebar.scroll_handle,
            self.settings
                .activity_sidebar
                .then_some(&self.sidebar.bots_scroll_handle),
        );
        self.sidebar.session_card.rendered.set(false);
        self.schedule_live_reminders_initial_load(window, cx);
        let (real_indices, mut total_stats, approvals) = rows::visible_rows(&self.sessions);
        let now = plan_ring::now_ms();
        let remote_away = remote_workspace
            && self.remote_connection_status()
                != crate::host::remote::RemoteConnectionStatus::Online;
        *self.sidebar.subagents.borrow_mut() = if remote_away {
            HashMap::new()
        } else {
            subagents::groups(
                &self.sessions,
                &real_indices,
                self.sidebar.show_finished_subagents,
            )
        };
        let cache_deadline = real_indices
            .iter()
            .filter_map(|&idx| sidebar_cache_state(&self.sessions[idx], now).next_wakeup_at(now))
            .min();
        let time_deadline = (self.settings.sidebar_activity_time && !remote_away)
            .then(|| {
                real_indices
                    .iter()
                    .filter_map(|&idx| {
                        let s = &self.sessions[idx];
                        if s.waiting || session_is_running(s) || s.unread {
                            return None;
                        }
                        let ts = activity_time::session_activity_timestamp_ms(s)?;
                        activity_time::next_compact_ago_wakeup_at(ts, now)
                    })
                    .min()
            })
            .flatten();
        if let Some(deadline) = match (cache_deadline, time_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        } {
            self.sidebar.schedule_cache_wakeup(deadline, now, cx);
        }
        let live_tasks = if self.live.is_some() && !remote_workspace {
            self.live_tasks.sidebar_tasks()
        } else {
            Vec::new()
        };
        for task in &live_tasks {
            total_stats.record_task(task);
        }
        *self.sidebar.hierarchy.borrow_mut() =
            children::SessionHierarchy::build(&self.sessions, &real_indices);
        let covered_task_ids: HashSet<&str> = if self.live.is_some() && !remote_workspace {
            self.live_inbox
                .open_items(crate::inbox_live::now_millis())
                .into_iter()
                .filter_map(|item| item.task_id.as_deref())
                .collect()
        } else {
            HashSet::new()
        };
        let overview_waiting = overview_badge_count(
            self.live.is_some(),
            approvals,
            self.live_inbox.unread_open_count(),
            self.live_tasks
                .attention_task_count_excluding(&covered_task_ids),
        )
        .saturating_add(if self.live.is_some() {
            self.live_reminders.due_count()
        } else {
            0
        });
        let has_real = !real_indices.is_empty();
        let demo_signed_in = self.demo && has_real;
        let signed_in = demo_signed_in || (self.live.is_some() && self.live_account_signed_in());

        let active_is_empty_chat = self.page == Page::Chat
            && self
                .sessions
                .get(self.active)
                .is_none_or(|s| !s.session_available() || s.is_draft());
        let active_real_chat_idx = (self.page == Page::Chat && !active_is_empty_chat)
            .then(|| self.sidebar_session_index(self.active));
        if self.page == Page::Chat
            && self.split.is_split()
            && self.overlay != Some(Overlay::Settings)
        {
            let size = window.viewport_size();
            let rect = self
                .layout
                .geometry(size.width.as_f32(), size.height.as_f32(), self.pane);
            *self.sidebar.visible_split.borrow_mut() =
                self.visible_split_sessions(rect.content, rect.height);
        } else {
            self.sidebar.visible_split.borrow_mut().clear();
        }
        self.record_activity_viewed_target(active_real_chat_idx);

        let archives =
            !remote_workspace && self.live.as_ref().is_some_and(|live| live.archives.visible);

        let sidebar_data = SidebarData {
            real_indices: &real_indices,
            active_real_chat_idx,
            live_tasks: &live_tasks,
            total_stats,
            m,
        };

        let resolved_plan_ring = if remote_workspace {
            None
        } else {
            self.resolve_sidebar_plan_ring(demo_signed_in)
        };
        let current_plan_key = resolved_plan_ring
            .as_ref()
            .map(|r| r.card.card_key().to_owned());
        let plan_hover_card = resolved_plan_ring
            .as_ref()
            .and_then(|r| self.render_plan_ring_hover_card(r, cx));
        let star_card = self.star_card(
            plan_hover_card.is_some() || self.sidebar.popup.is_some() || remote_workspace,
            cx,
        );

        if self.settings.activity_sidebar {
            return col()
                .id("sidebar-root")
                .on_key_down(cx.listener(Self::sidebar_row_key))
                .size_full()
                .bg(t.c("bg-sidebar"))
                .children(self.settings.theme_background("sidebar", t, 0.))
                .text_size(px(t.ui))
                .text_color(t.c("shell-row"))
                .when(!hide_top_bar, |el| {
                    el.child(self.render_sidebar_top_bar(total_stats, hide_corner, m, cx))
                })
                .child(self.render_activity_sidebar_body(
                    &sidebar_data,
                    overview_waiting,
                    active_is_empty_chat,
                    archives,
                    signed_in,
                    demo_signed_in,
                    remote_workspace,
                    resolved_plan_ring.as_ref(),
                    star_card,
                    m,
                    window,
                    cx,
                ))
                .children(plan_hover_card)
                .children(self.render_active_popup(
                    signed_in,
                    demo_signed_in,
                    current_plan_key.as_deref(),
                    real_indices.len(),
                    overview_waiting,
                    cx,
                ))
                .when(self.page != Page::Overview, |el| {
                    el.children(self.render_reminder_modal(window, cx))
                        .children(self.render_reminder_undo_toast(window, cx))
                });
        }

        let short = window.viewport_size().height <= px(SHORT_WINDOW_HEIGHT);
        let mut nav = col()
            .id("sidebar-top-menu")
            .w_full()
            .flex_shrink_0()
            .line_height(m.line_h)
            .when(!short, |menu| {
                // Leave room for sessions even with many plugin pages.
                menu.pl(m.side_pl)
                    .pr(m.side_pr)
                    .max_h(window.viewport_size().height * 0.5)
                    .overflow_y_scroll()
                    .scrollbar_width(px(0.))
            })
            .child(
                self.sidebar
                    .nav_fill
                    .layer(crate::ui::motion::Fill::Sidebar, t),
            );

        let new_key = self.settings.shortcuts.label("newSession");
        nav = nav.child(
            self.render_top_nav_item(
                ("top-nav", 0usize),
                "PencilEdit02Icon",
                t.tr("New session", "新建会话"),
                active_is_empty_chat,
                false,
                m,
                cx,
                Some(
                    div()
                        .ml_auto()
                        .flex_shrink_0()
                        .text_size(m.text(12.))
                        .text_color(t.c("shell-faint"))
                        .child(new_key),
                ),
                cx.listener(|this, _, window, cx| {
                    this.sidebar.close_popups();
                    this.clear_active_plugin_sidebar_page();
                    this.hide_archives();
                    let project = this.default_draft_project();
                    this.new_session(project, window, cx);
                }),
            ),
        );
        let builtin_indices: Vec<usize> = self
            .settings
            .sidebar_order
            .map(crate::settings::SidebarPage::index)
            .into_iter()
            .chain([6])
            .filter(|&p_idx| {
                show_top_nav_page(
                    SIDEBAR_PAGES[p_idx],
                    self.settings.sidebar_pages[p_idx],
                    self.live.is_some(),
                    self.demo,
                    remote_workspace,
                    self.page,
                )
            })
            .collect();
        let visible_plugin_pages: Vec<&crate::market_live::slots::Entry> = self
            .ordered_sidebar_plugin_pages()
            .into_iter()
            .filter(|entry| !self.sidebar.plugins.is_entry_hidden(entry))
            .collect();
        for item in
            plugins::merge_sidebar_pages_with_plugins(&builtin_indices, &visible_plugin_pages)
        {
            match item {
                plugins::MergedSidebarPage::Builtin(p_idx) => {
                    let nav_page = SIDEBAR_PAGES[p_idx];
                    let end = self.render_nav_page_end(nav_page, demo_signed_in, overview_waiting);
                    nav = nav.child(self.render_top_nav_item(
                        ("top-nav", p_idx + 1),
                        page_icon(nav_page),
                        page_label(nav_page, t),
                        self.page == nav_page && self.sidebar.plugins.active_page_key.is_none(),
                        true,
                        m,
                        cx,
                        end,
                        cx.listener(move |this, _, window, cx| {
                            this.sidebar.close_popups();
                            this.clear_active_plugin_sidebar_page();
                            this.hide_archives();
                            this.navigate(nav_page, window, cx);
                        }),
                    ));
                }
                plugins::MergedSidebarPage::Plugin(entry) => {
                    nav = nav.child(self.render_classic_plugin_page_row(entry, m, cx));
                }
            }
        }

        if self.live.is_some() && !remote_workspace {
            nav = nav.child(self.render_archive_toggle(archives, m, cx));
        }

        let handle = self.sidebar.scroll_handle.clone();
        let divider = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if short || handle.offset().y < px(0.) {
                    window.paint_quad(gpui::fill(bounds, t.c("border-subtle")));
                }
            },
        )
        .when(!short, |el| el.ml(m.side_pl).mr(m.side_pr))
        .h(px(1. / m.scale))
        .mt(m.snap(if short { 11. } else { 10. }) - px(1. / m.scale))
        .when(short, |el| el.mb(m.snap(10.)))
        .flex_shrink_0();
        let menu = col().w_full().flex_shrink_0().child(nav).child(divider);
        // The glide layer and (in short windows) menu precede the list rows.
        let mut child_ix = 1 + usize::from(short);
        let mut scroller = col()
            .id("sidebar-nav-scroll")
            .flex_1()
            .min_h_0()
            .pl(m.side_pl)
            .pr(m.side_pr)
            .line_height(m.line_h)
            .overflow_y_scroll()
            .track_scroll(&self.sidebar.scroll_handle)
            .scrollbar_width(px(0.))
            .child(
                self.sidebar
                    .hover_fill
                    .layer(crate::ui::motion::Fill::Sidebar, t),
            );
        let fixed_menu = if short {
            scroller = scroller.child(menu);
            None
        } else {
            Some(menu)
        };

        if !archives && let Some(remotes) = self.render_workspace_index("sessions", "", cx) {
            scroller = scroller.child(remotes);
            child_ix += 1;
        }
        if !self.sidebar.activity_view {
            self.sidebar.completed_selection.borrow_mut().end();
        }
        scroller = if !archives && !self.workspace_includes_local() {
            scroller
        } else if archives {
            self.append_archives(scroller, m, cx)
        } else if self.sidebar.activity_view {
            self.append_activity_view(scroller, &sidebar_data, m, &mut child_ix, cx)
        } else {
            self.append_projects_view(scroller, &sidebar_data, m, &mut child_ix, window, cx)
        };

        col()
            .id("sidebar-root")
            .on_key_down(cx.listener(Self::sidebar_row_key))
            .size_full()
            .pb(m.snap(8.0))
            .bg(t.c("bg-sidebar"))
            .on_drag_move::<crate::split::SessionDrag>(cx.listener(Self::on_sidebar_root_drag_move))
            .children(self.settings.theme_background("sidebar", t, 0.))
            .text_size(px(t.ui))
            .text_color(t.c("shell-row"))
            .when(!hide_top_bar, |el| {
                el.child(self.render_sidebar_top_bar(total_stats, hide_corner, m, cx))
            })
            .child(self.render_host_switcher(m, cx))
            .children(fixed_menu)
            .child(self.sidebar_scroller(scroller))
            .when_some(self.render_completed_selection_bar(m, cx), |el, bar| {
                el.child(bar)
            })
            .when_some(self.render_sidebar_idle_bots_card(cx), |el, card| {
                el.child(div().px(m.snap(10.)).pb(m.snap(6.)).child(card))
            })
            .when_some(star_card, |el, card| {
                el.child(div().px(m.snap(10.0)).pb(m.snap(6.0)).child(card))
            })
            .child(self.render_user_footer(signed_in, resolved_plan_ring.as_ref(), m, cx))
            .children(plan_hover_card)
            .children(self.render_active_popup(
                signed_in,
                demo_signed_in,
                current_plan_key.as_deref(),
                real_indices.len(),
                overview_waiting,
                cx,
            ))
            .when(self.page != Page::Overview, |el| {
                el.children(self.render_reminder_modal(window, cx))
                    .children(self.render_reminder_undo_toast(window, cx))
            })
    }

    fn set_hovered(&mut self, item: HoveredItem, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.sidebar.hovered.as_ref() == Some(&item) {
                return;
            }
            self.sidebar.hovered = Some(item);
        } else if self.sidebar.hovered == Some(item) {
            self.sidebar.hovered = None;
        } else {
            return;
        }
        cx.notify();
    }

    fn record_row_scroll(&self, is_active: bool, ix: usize) {
        if is_active && self.sidebar.pending_scroll_active.replace(false) {
            self.sidebar.scroll_handle.scroll_to_item(ix);
        }
    }

    fn render_sidebar_top_bar(
        &self,
        stats: FolderStats,
        hide_corner: bool,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let dot_color = if stats.waiting > 0 {
            Some(t.c("attention-dot"))
        } else if stats.running > 0 {
            Some(t.c("send"))
        } else if stats.unread > 0 {
            Some(t.c("shell-accent"))
        } else {
            None
        };

        let layout =
            self.resolve_folded_toolbar(self.layout.sidebar, self.sidebar.toolbar_fold_count.get());
        self.sidebar.toolbar_fold_count.set(Some(layout.more.len()));
        let more = !layout.more.is_empty();
        let more_dot = layout
            .more
            .iter()
            .any(|item| {
                matches!(
                    item,
                    toolbar::ResolvedToolbarItem::Builtin(crate::settings::ToolbarItem::Activity)
                )
            })
            .then_some(dot_color)
            .flatten();
        let show_corner = !hide_corner
            && (!self.layout.drawer
                || crate::shell::narrow::drawer_shows_corner(crate::layout::BAND));
        row()
            .w_full()
            .h(m.snap(TOP_BAR_H))
            .when(!IS_MAC, |el| el.pl(m.side_pr))
            .when(IS_MAC, |el| {
                el.child(
                    div()
                        .w(m.snap(92.0))
                        .h_full()
                        .flex_shrink_0()
                        .window_control_area(WindowControlArea::Drag),
                )
            })
            .pr(m.side_pr)
            .flex_shrink_0()
            .when(show_corner, |el| {
                el.child(self.render_toolbar_corner(layout.left, dot_color, cx))
            })
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                row()
                    .gap(px(2.))
                    .flex_shrink_0()
                    .when(more, |el| el.child(self.toolbar_more(more_dot, cx)))
                    .children(
                        layout
                            .right
                            .into_iter()
                            .map(|item| {
                                self.render_resolved_toolbar_button(item, false, dot_color, cx)
                            })
                            .collect::<Vec<_>>(),
                    ),
            )
    }

    pub(crate) fn sync_sidebar_visibility(&mut self, cx: &mut Context<Self>) -> bool {
        self.dismiss_stale_pin();
        if self.page != Page::Chat || self.sidebar.collapsed_over != Some(self.active) {
            self.sidebar.collapsed_over = None;
        }
        // A resized window can hide the panel without a toggle. The standalone
        // activity bar can still open its own menus after the panel disappears.
        let visible = self.layout.drawer
            || (!self.layout.narrow && (!self.layout.collapsed || self.sidebar.peek.visible()));
        let hidden = self.sidebar.panel_was_visible && !visible;
        if hidden {
            self.close_sidebar_popups(cx);
        }
        if visible && !self.sidebar.selection.is_empty() {
            if !self.workspace_includes_local()
                || self.live.as_ref().is_some_and(|live| live.archives.visible)
            {
                self.sidebar.selection.clear();
            } else {
                let shown = self.visible_sidebar_sessions();
                self.sidebar.selection.retain_visible(shown);
            }
        }
        self.sidebar.panel_was_visible = visible;
        hidden
    }

    pub(crate) fn close_sidebar_popups(&mut self, cx: &mut Context<Self>) -> bool {
        let was_host = self.sidebar.is_host_popup_open();
        let closed = self.sidebar.close_popups();
        if was_host && self.is_remote_workspace() {
            self.unwatch_remote_host_load(cx);
        }
        closed
    }

    fn render_host_switcher(&self, m: Metrics, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let remote_workspace = self.is_remote_workspace();
        let host_name = self.workspace_switcher_label();
        let menu_open = matches!(self.sidebar.popup, Some(SidebarPopup::Host));

        div()
            .w_full()
            .mt(m.snap(4.0))
            .mb(m.snap(6.0))
            .pl(m.side_pl)
            .pr(m.side_pr)
            .flex_shrink_0()
            .child(
                row()
                    .id("sidebar-host-switcher")
                    .w_full()
                    .h(m.snap(32.0))
                    .pl(m.snap(4.0))
                    .pr(m.snap(8.0))
                    .gap(m.snap(6.0))
                    .rounded(px(8.))
                    .role(Role::Button)
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .when(menu_open, |el| el.bg(t.c("shell-hover")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let closing = matches!(this.sidebar.popup, Some(SidebarPopup::Host));
                        this.sidebar.popup = if closing {
                            None
                        } else {
                            Some(SidebarPopup::Host)
                        };
                        if this.is_remote_workspace() {
                            if closing {
                                this.unwatch_remote_host_load(cx);
                            } else {
                                this.watch_remote_host_load(cx);
                            }
                        }
                        cx.notify();
                    }))
                    .child(host_tile(t, m.snap(20.0), remote_workspace))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(m.text(14.))
                            .font_weight(crate::ui::text_medium(&host_name))
                            .text_color(t.c("shell-ink"))
                            .child(host_name),
                    )
                    .when(remote_workspace, |el| {
                        el.child(self.render_remote_host_status_badge(self.layout.narrow))
                    })
                    .child(div().ml_auto().flex_shrink_0().child(icon(
                        "UnfoldMoreIcon",
                        14.,
                        t.c("shell-faint"),
                    ))),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_top_nav_item(
        &self,
        id: (&'static str, usize),
        icon_name: &'static str,
        label: &'static str,
        active: bool,
        gap_top: bool,
        m: Metrics,
        cx: &Context<Self>,
        end: Option<Div>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        let t = self.theme;
        let hovered = self.sidebar.hovered == Some(HoveredItem::Nav(id));
        let fg = if active || hovered {
            t.c("shell-ink")
        } else {
            t.c("shell-row")
        };

        row()
            .when(id == ("top-nav", 0), |row| {
                crate::ui::test_target(row, "nav-new")
            })
            .when(id == ("top-nav", 1), |row| {
                crate::ui::test_target(row, "nav-overview")
            })
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .w_full()
            .h(m.row_h)
            .when(gap_top, |el| el.mt(m.nav_gap))
            .px(m.row_pad)
            .gap(m.snap(8.0))
            .rounded(px(crate::settings::themes::radius(
                "sidebar-item-radius",
                ROW_RADIUS,
            )))
            .flex_shrink_0()
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .text_color(fg)
            .when(active, |el| {
                el.bg(t.c("shell-select"))
                    .font_weight(crate::ui::ui_medium(t))
            })
            .hover(|s| s.text_color(t.c("shell-ink")))
            .when(!active && hovered, |el| {
                if matches!(id.0, "top-nav" | "sidebar-archives") {
                    el.child(self.sidebar.nav_fill.target())
                } else {
                    el.child(self.sidebar.hover_fill.target())
                }
            })
            .on_hover(cx.listener(move |this, &over, _, cx| {
                this.set_hovered(HoveredItem::Nav(id), over, cx)
            }))
            .on_click(on_click)
            .child(
                row()
                    .size(px(16.))
                    .justify_center()
                    .flex_shrink_0()
                    .child(icon(icon_name, 16., fg)),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
            .children(end)
    }

    fn render_nav_page_end(&self, page: Page, demo_signed_in: bool, waiting: usize) -> Option<Div> {
        let t = self.theme;
        if page == Page::Overview && waiting > 0 {
            let label = if t.zh {
                format!("{waiting} 件事等你处理")
            } else if waiting == 1 {
                "1 item needs you".into()
            } else {
                format!("{waiting} items need you")
            };
            return Some(
                div().ml_auto().flex_shrink_0().child(
                    row()
                        .id("sidebar-overview-badge")
                        .role(Role::Status)
                        .aria_label(label.clone())
                        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                        .min_w(px(16.))
                        .h(px(16. * t.ui_scale()))
                        .px(px(5.))
                        .rounded_full()
                        .bg(t.c("attention-dot"))
                        .justify_center()
                        .text_size(px(10.5 * t.ui_scale()))
                        .line_height(px(10.5 * t.ui_scale()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("on-fill"))
                        .child(rows::badge_text(waiting)),
                ),
            );
        }
        if page == Page::Usage
            && let Some(label) = self.today_label()
        {
            return Some(
                div()
                    .ml_auto()
                    .flex_shrink_0()
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(t.c("shell-faint"))
                    .child(label),
            );
        }
        if page == Page::Usage && demo_signed_in {
            return Some(
                div()
                    .ml_auto()
                    .flex_shrink_0()
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(t.c("shell-faint"))
                    .child(self.demo_today_label()),
            );
        }
        None
    }

    fn active_sidebar_task_id(&self) -> Option<&str> {
        (self.page == Page::Overview && self.live_tasks.visible && self.live.is_some())
            .then(|| self.live_tasks.selected_task_id())
            .flatten()
    }

    fn sidebar_project_rows<'a>(&'a self, data: &SidebarData<'a>) -> rows::ProjectRows<'a> {
        rows::project_rows(
            self.live.as_ref(),
            &self.sidebar.pinned_projects,
            &self.sessions,
            data.real_indices,
            &self.sidebar.hierarchy.borrow(),
            data.live_tasks,
        )
    }

    fn append_projects_view(
        &self,
        mut scroller: Stateful<Div>,
        data: &SidebarData<'_>,
        m: Metrics,
        child_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let chip = t.c("shell-chip");

        if self.live.is_some() {
            self.schedule_live_projects_load(cx);
        }

        if self.live.is_some() {
            scroller = self.append_bot_group(scroller, m, child_ix, window, cx);
        }
        if self.live.is_none() {
            let bots_active = self.page == Page::Bots;
            let bots_hovered = self.sidebar.hovered == Some(HoveredItem::BotsHead);
            scroller = scroller.child(
                row()
                    .id("section-bots-head")
                    .w_full()
                    .h(m.sec_h)
                    .px(m.row_pad)
                    .rounded(px(6.))
                    .justify_between()
                    .flex_shrink_0()
                    .when(bots_active, |el| el.bg(t.c("shell-select")))
                    .on_hover(cx.listener(|this, &hov, _, cx| {
                        this.set_hovered(HoveredItem::BotsHead, hov, cx)
                    }))
                    .child(
                        row()
                            .id("section-bots-toggle")
                            .role(Role::Button)
                            .aria_label(t.tr("Bots", "Bot"))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .gap(px(2.))
                            .cursor_pointer()
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.sidebar.close_popups();
                                this.navigate(Page::Bots, window, cx);
                            }))
                            .child(
                                div()
                                    .text_size(m.text(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if bots_active || bots_hovered {
                                        t.c("shell-ink")
                                    } else {
                                        t.c("shell-faint")
                                    })
                                    .child(t.tr("Bots", "Bot")),
                            )
                            .when(bots_hovered, |el| {
                                el.child(icon("ArrowRight01Icon", 12., t.c("shell-faint")))
                            })
                            .map(|button| {
                                self.sidebar
                                    .row_focus
                                    .row(button, FocusRow::Item, bots_active, cx)
                            }),
                    )
                    .child(
                        icon_btn(
                            "section-bots-add",
                            m.tool_size(),
                            6.,
                            "Add01Icon",
                            14.,
                            t.tr("Bots", "Bot"),
                            t.c("shell-muted"),
                            chip,
                            t,
                        )
                        .tab_stop(false)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.sidebar.close_popups();
                            this.navigate(Page::Bots, window, cx);
                        })),
                    ),
            );
            *child_ix += 1;
        }

        self.append_projects_list_body(
            scroller,
            data,
            self.sidebar_project_rows(data),
            true,
            m,
            child_ix,
            window,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn append_projects_list_body(
        &self,
        mut scroller: Stateful<Div>,
        data: &SidebarData<'_>,
        mut project_rows: rows::ProjectRows<'_>,
        show_projects_head: bool,
        m: Metrics,
        child_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active_real_chat_idx = data.active_real_chat_idx;
        let live_tasks = data.live_tasks;
        let t = self.theme;
        let chip = t.c("shell-chip");

        let count = show_projects_head.then(|| project_rows.project_count());
        let filters = &self.sidebar.project_filters;
        project_rows.filter(filters, &self.sessions, &self.sidebar.hierarchy.borrow());
        let rows::ProjectRows {
            mut pinned_projects,
            mut unpinned_projects,
            mut pinned_sessions,
            folders,
        } = project_rows;
        if self.live.is_some() {
            rows::order_pinned_projects(
                &mut pinned_projects,
                &self.sidebar.projects.meta.no_project.pinned_project_order,
            );
        }
        if self.live.is_some() {
            rows::sort_pinned_rows_with_order(
                &mut pinned_sessions,
                &self.sessions,
                self.sidebar.projects.meta.no_project.pinned_session_sort,
                self.custom_pinned_session_order(),
                self.demo,
            );
        } else if self.sidebar.reorder.local_pinned_custom {
            rows::sort_pinned_rows_with_order(
                &mut pinned_sessions,
                &self.sessions,
                projects::LivePinnedSort::Custom,
                self.custom_pinned_session_order(),
                self.demo,
            );
        } else {
            rows::sort_rows(
                &mut pinned_sessions,
                &self.sessions,
                self.sidebar.pinned_sort,
                self.demo,
            );
        }

        if self.project_sort_mode() == ProjectSortMode::Activity {
            rows::order_activity_projects(
                &mut unpinned_projects,
                &self.sidebar.projects.meta.by_path,
                |path| folders[path].stats,
            );
        } else {
            rows::order_manual_projects(
                &mut unpinned_projects,
                &self.sidebar.projects.meta.by_path,
            );
        }

        let mut pinned_tasks = rows::pinned_tasks(
            live_tasks,
            self.sidebar.projects.meta.no_project.pinned_session_sort,
        );
        pinned_tasks.retain(|task| rows::matches_task(task, filters));
        let no_matches =
            folders.is_empty() && pinned_sessions.is_empty() && pinned_tasks.is_empty();

        if !pinned_projects.is_empty() || !pinned_sessions.is_empty() || !pinned_tasks.is_empty() {
            let pinned_open = !self.sidebar.pinned_collapsed;
            let pinned_hovered = self.sidebar.hovered == Some(HoveredItem::PinnedHead);
            let mut pinned_stats = FolderStats::default();
            for &proj in &pinned_projects {
                pinned_stats.merge(folders[proj].stats);
            }
            {
                let hierarchy = self.sidebar.hierarchy.borrow();
                for &idx in &pinned_sessions {
                    pinned_stats.record_tree(&self.sessions[idx], hierarchy.stats_of(idx));
                }
            }
            for task in &pinned_tasks {
                pinned_stats.record_task(task);
            }

            scroller = scroller.child(
                row()
                    .id("section-pinned-head")
                    .w_full()
                    .h(m.sec_h)
                    .mt(m.snap(11.0))
                    .px(m.row_pad)
                    .rounded(px(6.))
                    .justify_between()
                    .flex_shrink_0()
                    .on_hover(cx.listener(|this, &hov, _, cx| {
                        this.set_hovered(HoveredItem::PinnedHead, hov, cx)
                    }))
                    .child(
                        row()
                            .id("section-pinned-toggle")
                            .role(Role::Button)
                            .aria_label(t.tr("Pinned", "已置顶"))
                            .aria_expanded(pinned_open)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .gap(px(2.))
                            .cursor_pointer()
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar.pinned_collapsed = !this.sidebar.pinned_collapsed;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(m.text(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if pinned_hovered {
                                        t.c("shell-muted")
                                    } else {
                                        t.c("shell-faint")
                                    })
                                    .child(t.tr("Pinned", "已置顶")),
                            )
                            .child(
                                div()
                                    .ml(m.snap(4.))
                                    .text_size(m.text(12.))
                                    .text_color(t.c("shell-faint"))
                                    .child(
                                        (pinned_projects.len()
                                            + pinned_sessions.len()
                                            + pinned_tasks.len())
                                        .to_string(),
                                    ),
                            )
                            .when(!pinned_open || pinned_hovered, |el| {
                                el.child(crate::ui::chevron(
                                    "section-pinned-chev",
                                    pinned_open,
                                    12.,
                                    t.c("shell-faint"),
                                    t,
                                ))
                            })
                            .map(|button| {
                                self.sidebar
                                    .row_focus
                                    .row(button, FocusRow::Pinned, false, cx)
                            }),
                    )
                    .when(
                        !pinned_open && !pinned_hovered && !pinned_stats.is_empty(),
                        |el| {
                            el.child(self.render_collapsed_stats_indicator(
                                "pinned-collapsed-dots",
                                pinned_stats,
                            ))
                        },
                    )
                    .when(
                        pinned_hovered && pinned_sessions.len() + pinned_tasks.len() > 1,
                        |el| {
                            let sort_active = if self.live.is_some() {
                                self.sidebar.projects.meta.no_project.pinned_session_sort
                                    != projects::LivePinnedSort::Pin
                            } else {
                                self.sidebar.pinned_sort == SessionSortMode::Title
                            };
                            let fg = if sort_active {
                                t.c("shell-ink")
                            } else {
                                t.c("shell-muted")
                            };
                            el.child(
                                icon_btn(
                                    "section-pinned-sort",
                                    (22., 22.),
                                    6.,
                                    "ArrowUpDownIcon",
                                    13.5,
                                    t.tr("Sort pinned sessions", "排序置顶会话"),
                                    fg,
                                    chip,
                                    t,
                                )
                                .tab_stop(false)
                                .when(sort_active, |b| b.bg(t.c("shell-select")))
                                .on_click(cx.listener(
                                    |this, ev: &ClickEvent, _, cx| {
                                        if this.live.is_some() {
                                            let same = matches!(
                                                this.sidebar.popup,
                                                Some(SidebarPopup::PinnedSort { .. })
                                            );
                                            this.sidebar.popup = if same {
                                                None
                                            } else {
                                                Some(SidebarPopup::PinnedSort {
                                                    pos: ev.position(),
                                                })
                                            };
                                        } else {
                                            this.sidebar.reorder.local_pinned_custom = false;
                                            this.sidebar.pinned_sort = match this
                                                .sidebar
                                                .pinned_sort
                                            {
                                                SessionSortMode::Activity
                                                | SessionSortMode::Created
                                                | SessionSortMode::Custom => SessionSortMode::Title,
                                                SessionSortMode::Title => SessionSortMode::Activity,
                                            };
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        },
                    ),
            );
            *child_ix += 1;

            let pinned_target_ix = *child_ix;
            if let Some(body) = self.sidebar.row_focus.fold(
                "section-pinned-body",
                pinned_open,
                t,
                window,
                cx,
                |window, cx| {
                    let mut inner = col().id("section-pinned-inner").w_full();
                    inner = self.append_project_folders(
                        inner,
                        &pinned_projects,
                        folder_reorder::Section::Pinned,
                        &folders,
                        data,
                        &mut { pinned_target_ix },
                        window,
                        cx,
                    );
                    let hierarchy = self.sidebar.hierarchy.borrow();
                    for &idx in &pinned_sessions {
                        let child_mode = self.session_sort_for_project(&self.sessions[idx].project);
                        inner = self.append_session_tree(
                            inner,
                            idx,
                            "pinned",
                            false,
                            0,
                            None,
                            child_mode,
                            active_real_chat_idx,
                            &hierarchy,
                            m,
                            &mut { pinned_target_ix },
                            window,
                            cx,
                        );
                    }
                    let active_task_id = self.active_sidebar_task_id();
                    for task in pinned_tasks {
                        let is_active = active_task_id == Some(task.id);
                        self.record_row_scroll(is_active, pinned_target_ix);
                        inner = inner.child(self.render_sidebar_task_row(
                            tasks::TaskRowParams {
                                task,
                                scope: "pinned",
                                indented: false,
                                subtitle: None,
                                is_active,
                                completed_pick: false,
                                m,
                            },
                            cx,
                        ));
                    }
                    inner.into_any_element()
                },
            ) {
                scroller = scroller.child(body);
                *child_ix += 1;
            }
        }

        if let Some(count) = count {
            scroller = scroller.child(
                row()
                    .id("section-projects-head")
                    .w_full()
                    .h(m.sec_h)
                    .mt(m.snap(11.0))
                    .px(m.row_pad)
                    .gap(px(4.))
                    .text_size(m.text(12.))
                    .text_color(t.c("shell-faint"))
                    .flex_shrink_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t.tr("Projects", "项目")),
                    )
                    .when(count > 0, |el| el.child(count.to_string()))
                    .child(self.projects_tools(m, cx)),
            );
            *child_ix += 1;
        }

        if !filters.is_empty() {
            scroller = scroller.child(self.projects_filter_bar(no_matches, m, cx));
            *child_ix += 1;
        }
        scroller = self.append_projects_status_and_create_editor(scroller, m, child_ix, cx);
        if self.live.is_some()
            && !self.is_remote_workspace()
            && self.services_ready()
            && self.live_tasks.list_error_code().is_some()
        {
            scroller =
                scroller.child(self.render_tasks_load_error_strip("projects-tasks-error", m, cx));
            *child_ix += 1;
        }

        if unpinned_projects.first() == Some(&"") {
            scroller = self.append_project_folder(
                scroller,
                "",
                &folders[""],
                None,
                data,
                child_ix,
                window,
                cx,
            );
        }
        let has_groups = self.live.is_some() && !self.sidebar.projects.meta.groups.is_empty();
        let ungrouped = if has_groups {
            let partitioned = rows::partition_projects_by_group(
                &unpinned_projects,
                &self.sidebar.projects.meta.groups,
                &self.sidebar.projects.meta.by_path,
            );
            for section in partitioned.grouped {
                if !filters.is_empty() && section.projects.is_empty() {
                    continue;
                }
                scroller = self.append_project_group_section(
                    scroller,
                    section.group,
                    &section.projects,
                    &folders,
                    data,
                    child_ix,
                    window,
                    cx,
                );
            }
            if !partitioned.ungrouped.is_empty() {
                scroller = scroller.child(
                    div()
                        .w_full()
                        .h(px(1.0 / m.scale))
                        .mt(m.snap(8.0))
                        .mb(m.snap(4.0))
                        .bg(t.c("border-subtle"))
                        .flex_shrink_0(),
                );
                *child_ix += 1;
            }
            partitioned.ungrouped
        } else {
            unpinned_projects.retain(|path| !path.is_empty());
            unpinned_projects
        };
        scroller = self.append_project_folders(
            scroller,
            &ungrouped,
            folder_reorder::Section::Root,
            &folders,
            data,
            child_ix,
            window,
            cx,
        );
        scroller = self.append_archived_projects_link(scroller, m, child_ix, cx);
        scroller
    }

    pub(crate) fn session_sort_for_project(&self, project_key: &str) -> SessionSortMode {
        if self.live.is_some() {
            self.sidebar
                .projects
                .meta
                .session_sort_of(project_key)
                .to_sidebar_mode()
        } else if self
            .sidebar
            .reorder
            .local_custom_projects
            .contains(project_key)
        {
            SessionSortMode::Custom
        } else if self.sidebar.title_sorted_projects.contains(project_key) {
            SessionSortMode::Title
        } else {
            SessionSortMode::Activity
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn append_session_tree(
        &self,
        mut scroller: Stateful<Div>,
        idx: usize,
        scope: &'static str,
        indent: bool,
        depth: usize,
        branch: Option<TreeBranch>,
        child_sort_mode: SessionSortMode,
        active_real_chat_idx: Option<usize>,
        hierarchy: &children::SessionHierarchy,
        m: Metrics,
        child_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let kids = hierarchy.children_of(idx);
        let has_children = !kids.is_empty();
        let stats = hierarchy.stats_of(idx);
        let child_selected =
            active_real_chat_idx.is_some_and(|active| hierarchy.contains_descendant(idx, active));
        let parent_key = self.sessions[idx].live.session_key();
        let user_expanded =
            parent_key.and_then(|key| self.sidebar.expanded_parents.borrow().get(key).copied());
        // A worker finishing between two turns must not collapse its siblings.
        if user_expanded.is_none()
            && stats.has_active()
            && let Some(key) = parent_key
        {
            self.sidebar
                .expanded_parents
                .borrow_mut()
                .insert(key.to_owned(), true);
        }
        let expanded = children::resolve_parent_expansion(
            has_children,
            user_expanded,
            stats.has_active(),
            child_selected,
        );

        let is_active = active_real_chat_idx == Some(idx);
        *child_ix += 1;
        let tree = RowTree {
            completed_pick: None,
            depth,
            branch,
            child_count: stats.total_children,
            expanded,
            rolled_up: (has_children && !expanded).then_some(stats),
        };
        scroller = scroller
            .child(self.render_session_row(idx, scope, indent, None, is_active, tree, m, cx));

        if has_children {
            let kids_target_ix = *child_ix;
            if let Some(body) = self.sidebar.row_focus.fold(
                SharedString::from(format!("sess-kids:{scope}:{idx}")),
                expanded,
                self.theme,
                window,
                cx,
                |window, cx| {
                    let mut inner = col()
                        .id(SharedString::from(format!("sess-kids-inner:{scope}:{idx}")))
                        .w_full();
                    let mut kids = kids.to_vec();
                    rows::sort_rows(&mut kids, &self.sessions, child_sort_mode, self.demo);
                    let last = kids.len().saturating_sub(1);
                    for (pos, child_id) in kids.into_iter().enumerate() {
                        let child_branch = if pos == last {
                            TreeBranch::Last
                        } else {
                            TreeBranch::Middle
                        };
                        inner = self.append_session_tree(
                            inner,
                            child_id,
                            scope,
                            indent,
                            depth + 1,
                            Some(child_branch),
                            child_sort_mode,
                            active_real_chat_idx,
                            hierarchy,
                            m,
                            &mut { kids_target_ix },
                            window,
                            cx,
                        );
                    }
                    inner.into_any_element()
                },
            ) {
                scroller = scroller.child(body);
                *child_ix += 1;
            }
        }
        scroller
    }

    #[allow(clippy::too_many_arguments)]
    fn append_project_folder(
        &self,
        mut scroller: Stateful<Div>,
        project_key: &str,
        folder: &rows::ProjectFolder<'_>,
        drag: Option<Rc<folder_reorder::FolderDrag>>,
        data: &SidebarData<'_>,
        child_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active_real_chat_idx = data.active_real_chat_idx;
        let m = data.m;
        let t = self.theme;
        let chip = t.c("shell-chip");
        let hierarchy = self.sidebar.hierarchy.borrow();
        let open = !self.sidebar.collapsed_projects.contains(project_key);
        let hovered =
            matches!(&self.sidebar.hovered, Some(HoveredItem::Project(p)) if p == project_key);
        let menu_open = matches!(&self.sidebar.popup, Some(SidebarPopup::Project { project, .. }) if project == project_key);
        let show_tools = hovered || menu_open || m.compact_tools;
        let saving_pin = self
            .live
            .as_ref()
            .is_some_and(|live| live.project_pin_pending(project_key))
            || self.sidebar.projects.meta.project_pending(project_key);

        let stats = folder.stats;
        let is_scratch = project_key.trim().is_empty();
        let display_name = if is_scratch {
            t.tr("No project", "无项目")
        } else if self.live.is_some() {
            folder
                .live_project
                .map_or(project_key, |project| project.name.as_str())
        } else {
            project_display_name(project_key, t)
        }
        .to_string();
        let row_fg = if hovered || menu_open {
            t.c("shell-ink")
        } else {
            t.c("shell-row")
        };
        let proj = project_key.to_string();
        let (p_hov, p_ctx, p_click, p_more, p_add) = (
            proj.clone(),
            proj.clone(),
            proj.clone(),
            proj.clone(),
            proj.clone(),
        );

        let drag_target_ix = drag.as_ref().map(|_| *child_ix);
        let button_id = format!("folder-btn:{project_key}");
        scroller = scroller.child(
            row()
                .id(SharedString::from(format!("folder-row:{project_key}")))
                .w_full()
                .h(m.row_h)
                .mt(m.nav_gap)
                .px(m.row_pad)
                .rounded(px(crate::settings::themes::radius("sidebar-item-radius", ROW_RADIUS)))
                .flex_shrink_0()
                .text_color(row_fg)
                .when(menu_open, |el| el.bg(t.c("shell-hover")))
                .when(hovered && !menu_open, |el| el.child(self.sidebar.hover_fill.target()))
                .on_hover(cx.listener(move |this, &hov, _, cx| {
                    this.set_hovered(HoveredItem::Project(p_hov.clone()), hov, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.sidebar.popup = Some(SidebarPopup::Project {
                            project: p_ctx.clone(),
                            pos: ev.position,
                        });
                        cx.notify();
                    }),
                )
                .child(
                    crate::ui::test_target(row(), &button_id)
                        .id(SharedString::from(button_id))
                        .role(Role::Button)
                        .aria_label(display_name.clone())
                        .aria_expanded(open)
                        .when_some(drag, |button, drag| folder_reorder::draggable(button, drag, cx))
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .gap(m.snap(8.0))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.sidebar.close_popups();
                            this.sidebar.toggle_project_collapsed(&p_click);
                            cx.notify();
                        }))
                        .child(if is_scratch {
                            row()
                                .size(px(16.))
                                .justify_center()
                                .flex_shrink_0()
                                .child(icon("NoProjectMark", 16., row_fg))
                                .into_any_element()
                        } else if let Some(custom) =
                            self.render_live_custom_project_icon(project_key, 15., row_fg)
                        {
                            row()
                                .size(px(16.))
                                .justify_center()
                                .flex_shrink_0()
                                .child(custom)
                                .into_any_element()
                        } else {
                            render_project_folder_mark(t).into_any_element()
                        })
                        .child(div().min_w_0().truncate().child(display_name))
                        .children(folder.live_project.and_then(|project| self.render_project_folder_status_badge(project)))
                        .when(saving_pin, |el| {
                            el.child(div().flex_shrink_0().text_color(t.c("shell-faint"))
                                .child(t.tr("Saving…", "保存中…")))
                        })
                        .when(!open || show_tools, |el| {
                            el.child(div().ml(px(-4.)).flex_shrink_0().child(crate::ui::chevron(
                                SharedString::from(format!("folder-chev:{project_key}")),
                                open,
                                12.5,
                                t.c("shell-faint"),
                                t,
                            )))
                        })
                        .map(|button| self.sidebar.row_focus.row(button, FocusRow::Project(project_key.to_owned()), false, cx)),
                )
                .when(m.compact_tools && !open && !stats.is_empty(), |el| {
                    el.child(self.render_collapsed_stats_indicator(
                        SharedString::from(format!("folder-dots:{project_key}")),
                        stats,
                    ))
                })
                .when(show_tools, |el| {
                    el.child(
                        row()
                            .ml_auto()
                            .mr(m.snap(-2.))
                            .gap(px(2.))
                            .flex_shrink_0()
                            .child(
                                icon_btn(
                                    SharedString::from(format!("folder-more:{project_key}")),
                                    m.tool_size(),
                                    6.,
                                    "MoreHorizontalIcon",
                                    15.,
                                    t.tr("Project options", "项目操作"),
                                    t.c("shell-muted"),
                                    chip,
                                    t,
                                )
                                .tab_stop(false)
                                .when(menu_open, |b| b.bg(chip))
                                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                                    let same = matches!(
                                        &this.sidebar.popup,
                                        Some(SidebarPopup::Project { project, .. }) if project == &p_more
                                    );
                                    this.sidebar.popup = if same {
                                        None
                                    } else {
                                        Some(SidebarPopup::Project {
                                            project: p_more.clone(),
                                            pos: ev.position(),
                                        })
                                    };
                                    cx.notify();
                                })),
                            )
                            .child(
                                icon_btn(
                                    SharedString::from(format!("folder-add:{project_key}")),
                                    m.tool_size(),
                                    6.,
                                    "Add01Icon",
                                    14.,
                                    if is_scratch {
                                        t.tr("New session without project", "新建无项目会话")
                                    } else {
                                        t.tr("New session in project", "在此项目新建会话")
                                    },
                                    t.c("shell-muted"),
                                    chip,
                                    t,
                                )
                                .tab_stop(false)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.sidebar.close_popups();
                                    let arg = (!p_add.trim().is_empty()).then(|| p_add.clone());
                                    this.remember_live_project(arg.clone(), cx);
                                    this.new_session(arg, window, cx);
                                })),
                            ),
                    )
                })
                .when(!show_tools, |el| {
                    el.child(row().min_w(m.sec_h * 2. + px(2.)).mr(m.snap(-2.)).flex_shrink_0()
                        .when(!open && !stats.is_empty(), |end| {
                            end.child(self.render_collapsed_stats_indicator(
                                SharedString::from(format!("folder-dots:{project_key}")),
                                stats,
                            ))
                        }))
                }),
        );
        *child_ix += 1;

        scroller = self.append_project_rename_editor_if_active(scroller, project_key, child_ix, cx);
        scroller =
            self.append_project_archive_confirm_if_active(scroller, project_key, child_ix, cx);

        let folder_target_ix = drag_target_ix.unwrap_or(*child_ix);
        if (folder.live_project.is_some() || !folder.sessions.is_empty())
            && let Some(body) = self.sidebar.row_focus.fold(
                SharedString::from(format!("folder-body:{project_key}")),
                open,
                t,
                window,
                cx,
                |window, cx| {
                    let mut inner = col()
                        .id(SharedString::from(format!("folder-inner:{project_key}")))
                        .w_full();
                    let mode = self.session_sort_for_project(project_key);
                    if !folder.tasks.is_empty() {
                        let active_task_id = self.active_sidebar_task_id();
                        let mut folder_tasks = folder.tasks.clone();
                        rows::sort_sidebar_tasks(&mut folder_tasks, mode);
                        for task in folder_tasks {
                            let is_active = active_task_id == Some(task.id);
                            self.record_row_scroll(is_active, folder_target_ix);
                            inner = inner.child(self.render_sidebar_task_row(
                                tasks::TaskRowParams {
                                    task,
                                    scope: "project",
                                    indented: true,
                                    subtitle: None,
                                    is_active,
                                    completed_pick: false,
                                    m,
                                },
                                cx,
                            ));
                        }
                    }

                    if !folder.sessions.is_empty() {
                        let mut folder_sessions = folder.sessions.clone();
                        rows::sort_rows_with_order(
                            &mut folder_sessions,
                            &self.sessions,
                            mode,
                            self.custom_session_order_for_project(project_key),
                            self.demo,
                        );
                        rows::prioritize_drafts(
                            &mut folder_sessions,
                            &self.sessions,
                            &hierarchy,
                            mode,
                        );
                        let all_shown = self.sidebar.expanded_all_rows.contains(project_key);
                        let total = folder_sessions.len();
                        let active = active_real_chat_idx
                            .filter(|&id| self.sidebar.collapsed_over != Some(id));
                        let collapsible = self.sidebar.project_filters.is_empty()
                            && rows::limit_project_rows(
                                &mut folder_sessions,
                                &self.sessions,
                                active,
                                &hierarchy,
                                all_shown,
                            );
                        let hidden = total - folder_sessions.len();

                        let shown_tail = active_real_chat_idx.filter(|&id| {
                            all_shown && rows::in_tail(&folder_sessions, hierarchy.root_of(id))
                        });
                        for idx in folder_sessions {
                            inner = self.append_session_tree(
                                inner,
                                idx,
                                "project",
                                true,
                                0,
                                None,
                                mode,
                                active_real_chat_idx,
                                &hierarchy,
                                m,
                                &mut { folder_target_ix },
                                window,
                                cx,
                            );
                        }

                        if collapsible {
                            let more = HoveredItem::More(proj.clone());
                            let more_label = if all_shown {
                                t.tr("Show less", "收起").to_string()
                            } else if t.zh {
                                format!("再显示 {hidden} 个")
                            } else {
                                format!("Show {hidden} more")
                            };
                            let more_id = format!("folder-show-more:{project_key}");
                            inner = inner.child(
                                crate::ui::test_target(row(), &more_id)
                                    .id(SharedString::from(more_id))
                                    .role(Role::Button)
                                    .aria_expanded(all_shown)
                                    .aria_label(more_label.clone())
                                    .w_full()
                                    .h(m.row_h)
                                    .mt(m.nav_gap)
                                    .pl(m.indent_pad)
                                    .pr(m.row_pad)
                                    .rounded(px(crate::settings::themes::radius(
                                        "sidebar-item-radius",
                                        ROW_RADIUS,
                                    )))
                                    .flex_shrink_0()
                                    .cursor_pointer()
                                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                    .text_color(t.c("shell-muted"))
                                    .hover(|s| s.text_color(t.c("shell-ink")))
                                    .when(self.sidebar.hovered.as_ref() == Some(&more), |el| {
                                        el.child(self.sidebar.hover_fill.target())
                                    })
                                    .on_hover(cx.listener(move |this, &over, _, cx| {
                                        this.set_hovered(more.clone(), over, cx)
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.sidebar.expanded_all_rows.remove(&proj) {
                                            if shown_tail.is_some() {
                                                this.sidebar.collapsed_over = shown_tail;
                                            }
                                        } else {
                                            this.sidebar.expanded_all_rows.insert(proj.clone());
                                            this.sidebar.collapsed_over = None;
                                        }
                                        cx.notify();
                                    }))
                                    .child(div().min_w_0().truncate().child(more_label))
                                    .map(|button| {
                                        self.sidebar.row_focus.row(
                                            button,
                                            FocusRow::Item,
                                            false,
                                            cx,
                                        )
                                    }),
                            );
                        }
                    }
                    inner.into_any_element()
                },
            )
        {
            scroller = scroller.child(body);
            *child_ix += 1;
        }
        scroller
    }

    pub(crate) fn can_set_sidebar_reminder(&self, index: usize) -> bool {
        self.live.is_some()
            && self.services_ready()
            && self.live_reminders.supported()
            && self.sessions.get(index).is_some_and(|session| {
                session.session_available()
                    && !session.is_draft()
                    && session.live.session_key().is_some()
            })
    }

    pub(crate) fn open_sidebar_reminder(
        &mut self,
        index: usize,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_set_sidebar_reminder(index) {
            return;
        }
        self.close_sidebar_popups(cx);
        self.sidebar.popup = Some(SidebarPopup::Reminder {
            session_index: index,
            pos,
        });
        cx.notify();
    }

    fn can_quick_archive(&self, index: usize) -> bool {
        self.sessions.get(index).is_some_and(|session| {
            session.session_available()
                && !session.is_draft()
                && session.live.source.listed()
                && !session_is_running(session)
                && self.session_change_blocker(index).is_none()
                && !self.session_has_active_work_or_terminal(index)
        })
    }

    fn quick_archive_session(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_quick_archive(index) {
            return;
        }
        let children = selection::descendant_indices(index, &self.sessions);
        if children.iter().any(|&child| {
            session_is_running(&self.sessions[child])
                || self.session_change_blocker(child).is_some()
                || self.session_has_active_work_or_terminal(child)
        }) {
            self.notice(
                self.theme.tr(
                    "Wait for child sessions to finish or archive this session alone from More.",
                    "请等待子会话结束，或在“更多”中仅归档此会话。",
                ),
                cx,
            );
            return;
        }
        if !self.sidebar.reserve_quick_archive(Instant::now()) {
            return;
        }
        self.close_sidebar_popups(cx);
        self.archive_session_with_subs(index, !children.is_empty(), window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_session_row(
        &self,
        index: usize,
        scope: &'static str,
        indent: bool,
        subtitle: Option<String>,
        active: bool,
        tree: RowTree,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let chip = t.c("shell-chip");
        let sess = &self.sessions[index];
        let completed_selecting =
            tree.completed_pick.is_some() && self.sidebar.completed_selection.borrow().is_active();
        let completed_picked = tree.completed_pick == Some(true)
            && self
                .sidebar
                .completed_selection
                .borrow()
                .contains(&completed_archive::CompletedKey::Session(index));
        let reveal = active
            .then(|| {
                self.sidebar
                    .reveal
                    .layer(index, &self.sidebar.scroll_handle, t)
            })
            .flatten();
        let picked = self.is_session_selected(index);
        let front = active;
        let active = active || picked || completed_picked;
        let menu_open = self.pin_open((index, scope))
            || matches!(self.overlay, Some(Overlay::Session(id, _)) if id == index)
            || matches!(self.sidebar.popup, Some(SidebarPopup::Reminder { session_index, .. }) if session_index == index);
        let disabled = completed_selecting && tree.completed_pick == Some(false);
        let hovered =
            !disabled && self.sidebar.hovered == Some(HoveredItem::Session { index, scope });
        let card_id = session_card::Row {
            index,
            scope,
            subagents: false,
        };
        let badge_id = session_card::Row {
            subagents: true,
            ..card_id
        };
        let groups = self.sidebar.subagents.borrow();
        let subagents = groups.get(&index).filter(|_| !completed_selecting);
        let badge_open = subagents.is_some()
            && self.sidebar.session_card.visible(badge_id)
            && self.session_card_allowed(badge_id, cx);
        let card_visible =
            self.sidebar.session_card.visible(card_id) && self.session_card_allowed(card_id, cx);
        let in_split = !active && self.sidebar.visible_split.borrow().contains(&index);
        let in_view = menu_open || in_split || card_visible || badge_open;
        let show_tools = !completed_selecting && (hovered || menu_open || m.compact_tools);
        let hide_end = show_tools && !m.compact_tools;
        let remote_away = self.is_remote_workspace()
            && self.remote_connection_status()
                != crate::host::remote::RemoteConnectionStatus::Online;
        let row_fg = if remote_away {
            t.c("shell-faint")
        } else if active || hovered || in_view {
            t.c("shell-ink")
        } else {
            t.c("shell-row")
        };
        let is_running = session_is_running(sess);
        let session_prs = sess.live.prs();
        let session_reminder = sess
            .live
            .session_key()
            .and_then(|key| self.live_reminders.open_for_session(key))
            .cloned();
        let has_pr_badge = !session_prs.is_empty();
        let has_branch = sess.branch && !has_pr_badge;
        let progress = sess.progress.filter(|&(_, total)| total > 0);
        let agent = sess.agent;
        let regenerating = sess.live.regenerating();
        let title = if regenerating {
            t.tr("Regenerating title…", "正在重新生成标题…").to_owned()
        } else if sess.title.trim().is_empty() {
            t.tr("Untitled session", "未命名会话").to_string()
        } else {
            sess.title.clone()
        };

        let now = plan_ring::now_ms();
        let cache_state = if remote_away {
            SidebarCacheState::Unknown
        } else {
            sidebar_cache_state(sess, now)
        };
        let cache_gone = cache_state.is_gone();
        let cache_ending = match cache_state {
            SidebarCacheState::Ending {
                expires_at,
                estimate,
            } => Some((expires_at, estimate)),
            _ => None,
        };
        let cache_gone_label = cache_state.gone_label(t);

        let left_mark: AnyElement = if let Some((done, total)) = progress {
            render_task_progress_ring(done, total, sess.waiting, is_running, t).into_any_element()
        } else {
            let mark_color = if cache_gone {
                row_fg
            } else {
                agent_mark_color(agent, t)
            };
            icon(agent, 14., mark_color)
                .when(cache_gone, |mark| mark.grayscale().opacity(0.4))
                .into_any_element()
        };

        let rolled = tree.rolled_up.unwrap_or_default();
        let signal = RowSignal::for_session(sess, rolled, cache_ending).filter(|_| !remote_away);
        let description = signal
            .map_or(cache_gone_label, |signal| signal.label(t))
            .or_else(|| in_split.then(|| t.tr("In split view", "已在分屏中打开")));
        let show_indicator = !hide_end || subagents.is_some();
        let indicator = signal.filter(|_| show_indicator).map(|signal| {
            let id = SharedString::from(format!("sess-status:{scope}:{index}"));
            signal.render(id, t)
        });

        // Keep the badge and status in place when hover tools replace the row end.
        let (indicator, badge_status) = if subagents.is_some() {
            (None, indicator)
        } else {
            (indicator, None)
        };
        let renaming = self.overlay == Some(Overlay::Rename(index, false));
        let can_rename = !completed_selecting
            && sess.live.source.listed()
            && self.session_change_blocker(index).is_none();
        let has_children = tree.child_count > 0;
        let use_inline_toggle = has_children && (!indent || tree.depth > 0);
        let use_gutter_toggle = has_children && !use_inline_toggle;
        let show_collapsed_count = use_gutter_toggle && !tree.expanded;
        let toggle_key = has_children
            .then(|| sess.live.session_key().map(str::to_owned))
            .flatten();
        let key_for_kbd = toggle_key.clone();
        let key_for_toggle = toggle_key;
        let toggle_expanded = tree.expanded;
        let toggle_label = if tree.expanded {
            t.tr("Collapse child sessions", "收起子会话")
        } else {
            t.tr("Expand child sessions", "展开子会话")
        };

        let base_pl = if indent { INDENT_PAD } else { ROW_PAD };
        let visual_depth = tree.depth.min(children::MAX_TREE_DEPTH);
        let row_pl = base_pl + NESTED_STEP * visual_depth as f32;
        let connector_left = (visual_depth > 0)
            .then(|| m.snap(base_pl + NESTED_STEP * (visual_depth - 1) as f32 + 7.0));
        let connector_color = t.c("border-default");

        let menu_anchor = std::rc::Rc::new(Cell::new(None));
        let anchor = menu_anchor.clone();
        let card_anchor = menu_anchor.clone();
        let worktree_badge = self
            .live
            .is_some()
            .then(|| tasks::session_worktree_badge(sess))
            .flatten();
        let abnormal_wt = worktree_badge.as_ref().filter(|b| b.is_abnormal());
        let ready_wt = worktree_badge.as_ref().filter(|b| !b.is_abnormal());
        let updated_at_ms = activity_time::session_activity_timestamp_ms(sess);
        let activity_time_text = activity_time::should_show_session_row_time(
            self.settings.sidebar_activity_time && session_reminder.is_none(),
            remote_away,
            signal.is_some(),
            updated_at_ms,
        )
        .then(|| {
            activity_time::format_compact_ago(
                updated_at_ms.unwrap_or(0),
                now,
                activity_time::compact_now_label(t),
            )
        });

        let has_sub = subtitle.is_some();
        let has_draft = !sess.draft.trim().is_empty() || rolled.has_draft;
        let project_pin =
            indent && tree.depth == 0 && !has_sub && sess.live.project_pinned_at.is_some();
        let compact_draft = (has_pr_badge
            || worktree_badge.is_some()
            || subagents.is_some()
            || session_reminder.is_some())
            && self.layout.sidebar - 18. <= 17.5 * t.ui;
        let has_end = progress.is_some()
            || has_draft
            || project_pin
            || ready_wt.is_some()
            || has_branch
            || show_collapsed_count
            || indicator.is_some()
            || activity_time_text.is_some();

        let reorder_group =
            (tree.depth == 0 && !renaming && self.sidebar.project_filters.is_empty())
                .then(|| match scope {
                    "pinned" => Some(reorder::ReorderGroup::Pinned),
                    "project" => Some(reorder::ReorderGroup::Project(sess.project.clone())),
                    _ => None,
                })
                .flatten();
        let drop_indicator = reorder_group
            .as_ref()
            .and_then(|group| self.sidebar.reorder.drop_indicator_for(group, index));
        let is_drag_source = reorder_group
            .as_ref()
            .is_some_and(|group| self.sidebar.reorder.is_dragging(group, index));
        let can_preview =
            !renaming && !completed_selecting && !is_drag_source && !menu_open && !remote_away;

        row()
            .id(SharedString::from(format!("sess-row:{scope}:{index}")))
            .relative()
            .children(reveal)
            .when(disabled, |el| el.opacity(0.5))
            .when(is_drag_source, |el| el.opacity(0.4))
            .when_some(drop_indicator, |el, pos| {
                let edge_left = m.snap(row_pl);
                el.child(
                    div()
                        .absolute()
                        .left(edge_left)
                        .right(m.row_pad)
                        .h(px(2.))
                        .rounded_full()
                        .bg(t.c("accent"))
                        .when(pos == reorder::DropPosition::Before, |line| {
                            line.top(px(-1.))
                        })
                        .when(pos == reorder::DropPosition::After, |line| {
                            line.bottom(px(-1.))
                        }),
                )
            })
            .when_some(reorder_group, |el, group| {
                let move_group = group.clone();
                el.on_drag_move::<crate::split::SessionDrag>(cx.listener(
                    move |this, ev: &gpui::DragMoveEvent<crate::split::SessionDrag>, _, cx| {
                        this.on_sidebar_row_drag_move(
                            &move_group,
                            index,
                            ev.bounds,
                            ev.event.position,
                            ev.drag(cx).0,
                            cx,
                        );
                    },
                ))
                .on_drop(cx.listener(
                    move |this, drag: &crate::split::SessionDrag, _, cx| {
                        this.on_sidebar_row_drop(group.clone(), index, drag, cx);
                    },
                ))
            })
            .w_full()
            .mt(m.nav_gap)
            .when(!has_sub, |el| el.h(m.row_h))
            .when(has_sub, |el| {
                el.min_h(m.text(44.)).py(m.snap(5.0)).items_start()
            })
            .pl(m.snap(row_pl))
            .pr(m.row_pad)
            .rounded(px(crate::settings::themes::radius(
                "sidebar-item-radius",
                ROW_RADIUS,
            )))
            .flex_shrink_0()
            .text_color(row_fg)
            .when(active, |el| {
                el.bg(if picked {
                    t.c("row-picked")
                } else {
                    t.c("shell-select")
                })
                .font_weight(FontWeight::NORMAL)
            })
            .when(!active && in_view, |el| el.bg(t.c("shell-hover")))
            .when(!active && !in_view && hovered, |el| {
                el.child(self.sidebar.hover_fill.target())
            })
            .on_hover(cx.listener(move |this, &hov, _, cx| {
                this.set_hovered(HoveredItem::Session { index, scope }, hov, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if completed_selecting {
                        return;
                    }
                    this.sidebar.close_popups();
                    this.session_menu(index, window, cx);
                }),
            )
            .when_some(tree.branch.zip(connector_left), |el, (branch, left)| {
                let line_w = px(1.0 / m.scale);
                let mid_y = m.snap(m.row_h.as_f32() * 0.5);
                el.child(
                    div()
                        .absolute()
                        .left(left)
                        .top(-m.nav_gap)
                        .when(branch == TreeBranch::Middle, |v| v.bottom(px(0.)))
                        .when(branch == TreeBranch::Last, |v| v.h(mid_y + m.nav_gap))
                        .w(line_w)
                        .bg(connector_color),
                )
                .child(
                    div()
                        .absolute()
                        .left(left)
                        .top(mid_y)
                        .w(m.snap(NESTED_STEP - 9.0))
                        .h(line_w)
                        .bg(connector_color),
                )
            })
            .when(use_gutter_toggle, |el| {
                let key = key_for_toggle.clone();
                el.child(
                    row()
                        .id(SharedString::from(format!("sess-toggle:{scope}:{index}")))
                        .role(Role::Button)
                        .aria_label(toggle_label)
                        .aria_expanded(tree.expanded)
                        .tooltip(move |window, cx| Tooltip::new(toggle_label).build(window, cx))
                        .absolute()
                        .left(m.snap(INDENT_PAD - 19.0))
                        .top(m.snap((m.row_h.as_f32() - 18.0) * 0.5))
                        .size(px(18.))
                        .rounded(px(5.))
                        .justify_center()
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(false)
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .hover(move |s| s.bg(chip))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.sidebar.close_popups();
                            if let Some(key) = key.as_deref() {
                                this.sidebar.toggle_parent_expanded(key, toggle_expanded);
                                cx.notify();
                            }
                        }))
                        .child(crate::ui::chevron(
                            SharedString::from(format!("sess-chev:{scope}:{index}")),
                            tree.expanded,
                            12.,
                            t.c("shell-faint"),
                            t,
                        )),
                )
            })
            .child(
                col()
                    .on_children_prepainted(move |bounds, _, _| {
                        if let Some(rect) = bounds.first() {
                            anchor.set(Some(point(rect.right(), rect.top())));
                            #[cfg(feature = "visual-tests")]
                            {
                                crate::visual_tests::split::record_row(index, *rect);
                                crate::visual_tests::record_target(
                                    &format!("sidebar-session-{index}"),
                                    *rect,
                                );
                            }
                        }
                    })
                    .id(SharedString::from(format!("sess-btn:{scope}:{index}")))
                    .when(can_preview, |button| {
                        button.on_hover(cx.listener(move |this, &over: &bool, window, cx| {
                            this.hover_session_card(card_id, over, card_anchor.get(), window, cx);
                        }))
                    })
                    .when(!has_sub, |el| el.h_full())
                    .when(!renaming, |d| {
                        d.role(Role::Button)
                            .aria_label(title.clone())
                            .aria_selected(active)
                            .when(has_children, |el| el.aria_expanded(tree.expanded))
                            .when_some(description, |el, label| el.aria_description(label))
                            .when(!completed_selecting, |el| {
                                el.on_drag(
                                    crate::split::SessionDrag(index),
                                    self.session_drag(index),
                                )
                            })
                            .on_key_down(cx.listener(
                                move |this, ev: &gpui::KeyDownEvent, window, cx| {
                                    if ev.is_held || completed_selecting {
                                        return;
                                    }
                                    if can_rename
                                        && crate::keys::matches_binding(&ev.keystroke, "F2")
                                    {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                        this.close_sidebar_popups(cx);
                                        this.rename_session(index, false, window, cx);
                                        return;
                                    }
                                    if has_children
                                        && ev.keystroke.modifiers == gpui::Modifiers::default()
                                        && let Some(key) = key_for_kbd.as_deref()
                                    {
                                        match ev.keystroke.key.as_str() {
                                            "right" | "arrowright" if !toggle_expanded => {
                                                window.prevent_default();
                                                cx.stop_propagation();
                                                this.sidebar.toggle_parent_expanded(key, false);
                                                cx.notify();
                                                return;
                                            }
                                            "left" | "arrowleft" if toggle_expanded => {
                                                window.prevent_default();
                                                cx.stop_propagation();
                                                this.sidebar.toggle_parent_expanded(key, true);
                                                cx.notify();
                                                return;
                                            }
                                            _ => {}
                                        }
                                    }
                                    if crate::keys::matches_binding(&ev.keystroke, "Shift+F10")
                                        || matches!(
                                            ev.keystroke.key.as_str(),
                                            "contextmenu" | "menu" | "apps"
                                        )
                                    {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                        this.sidebar.close_popups();
                                        this.session_menu_at(
                                            index,
                                            menu_anchor
                                                .get()
                                                .unwrap_or_else(|| window.mouse_position()),
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            ))
                    })
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if !renaming {
                            this.sidebar.close_popups();
                            if let Some(pickable) = tree.completed_pick {
                                let key = pickable
                                    .then_some(completed_archive::CompletedKey::Session(index));
                                if this.handle_completed_row_click(key, event.modifiers(), cx) {
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                            if this.handle_sidebar_session_click(index, event.modifiers(), cx) {
                                cx.stop_propagation();
                                return;
                            }
                            if can_rename
                                && event.click_count() == 2
                                && event.modifiers() == gpui::Modifiers::default()
                                && this.page == Page::Chat
                                && this.active == index
                            {
                                cx.stop_propagation();
                                this.rename_session(index, false, window, cx);
                                return;
                            }
                            this.clear_active_plugin_sidebar_page();
                            this.open_session(index, window, cx);
                        }
                    }))
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .gap(m.snap(8.0))
                            .child(
                                row()
                                    .size(px(16.))
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(left_mark),
                            )
                            .child(if renaming {
                                self.session_title_field(false, cx)
                            } else if regenerating {
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(m.snap(6.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(crate::thread::render_working_dots(
                                        SharedString::from(format!("sess-rename:{scope}:{index}")),
                                        t,
                                        12.,
                                        t.c("thread-fox"),
                                    ))
                                    .child(div().min_w_0().truncate().child(title))
                                    .into_any_element()
                            } else {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(title)
                                    .into_any_element()
                            }),
                    )
                    .when_some(subtitle, |el, sub| {
                        el.child(
                            div()
                                .pl(m.snap(24.0))
                                .mt(m.snap(2.))
                                .min_w_0()
                                .truncate()
                                .text_size(m.text(11.5))
                                .line_height(m.text(16.))
                                .text_color(t.c("shell-faint"))
                                .child(sub),
                        )
                    })
                    .map(|button| {
                        self.sidebar
                            .row_focus
                            .row(button, FocusRow::Item, front, cx)
                    }),
            )
            .when_some(
                (!renaming)
                    .then(|| {
                        rows::render_session_pr_badge(
                            SharedString::from(format!("sess-pr:{scope}:{index}")),
                            session_prs,
                            t,
                            move |this, window, cx| {
                                this.sidebar.close_popups();
                                this.clear_active_plugin_sidebar_page();
                                this.open_session(index, window, cx);
                                this.toggle_board(Some(true), window, cx);
                            },
                            cx,
                        )
                    })
                    .flatten(),
                |el, badge| el.child(div().ml(px(4.)).flex_shrink_0().child(badge)),
            )
            .when_some(
                (!renaming).then_some(session_reminder.as_ref()).flatten(),
                |el, reminder| {
                    el.child(div().ml(px(3.)).flex_shrink_0().child(
                        rows::render_session_reminder_badge(
                            SharedString::from(format!("sess-rem:{scope}:{index}")),
                            reminder,
                            t,
                            move |this, window, cx| {
                                this.open_sidebar_reminder(index, window.mouse_position(), cx);
                            },
                            cx,
                        ),
                    ))
                },
            )
            .when(use_inline_toggle && !renaming, |el| {
                let key = key_for_toggle.clone();
                el.child(
                    row()
                        .id(SharedString::from(format!(
                            "sess-inline-toggle:{scope}:{index}"
                        )))
                        .role(Role::Button)
                        .aria_label(toggle_label)
                        .aria_expanded(tree.expanded)
                        .tooltip(move |window, cx| Tooltip::new(toggle_label).build(window, cx))
                        .ml(px(4.))
                        .h(px(18.))
                        .px(px(5.))
                        .gap(px(2.))
                        .rounded(px(5.))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(false)
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .text_size(m.text(11.5))
                        .text_color(t.c("shell-faint"))
                        .hover(move |s| s.bg(chip).text_color(t.c("shell-ink")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.sidebar.close_popups();
                            if let Some(key) = key.as_deref() {
                                this.sidebar.toggle_parent_expanded(key, toggle_expanded);
                                cx.notify();
                            }
                        }))
                        .child(tree.child_count.to_string())
                        .child(crate::ui::chevron(
                            SharedString::from(format!("sess-inline-chev:{scope}:{index}")),
                            tree.expanded,
                            11.,
                            t.c("shell-faint"),
                            t,
                        )),
                )
            })
            .when_some(abnormal_wt.filter(|_| !renaming), |el, badge| {
                el.child(
                    div()
                        .ml(px(4.))
                        .flex_shrink_0()
                        .child(self.render_worktree_badge(index, scope, badge, cx)),
                )
            })
            .when(!hide_end && !renaming && has_end, |el| {
                el.child(
                    row()
                        .ml(m.snap(6.0))
                        .gap(m.snap(6.0))
                        .flex_shrink_0()
                        .when(has_draft, |end| {
                            end.child(draft_tag(t, active, compact_draft))
                        })
                        .when(project_pin, |end| {
                            end.child(row().size(px(14.)).justify_center().child(icon(
                                "PinIcon",
                                11.5,
                                t.c("shell-faint"),
                            )))
                        })
                        .when_some(progress, |end, (done, total)| {
                            end.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(m.text(12.))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(t.c("shell-faint"))
                                    .child(format!("{done}/{total}")),
                            )
                        })
                        .when_some(ready_wt, |end, badge| {
                            end.child(self.render_worktree_badge(index, scope, badge, cx))
                        })
                        .when(has_branch, |end| {
                            end.child(
                                row()
                                    .size(px(16.))
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(icon("GitPullRequestIcon", 13.5, t.c("success"))),
                            )
                        })
                        .when(show_collapsed_count, |end| {
                            end.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(m.text(12.))
                                    .text_color(t.c("shell-faint"))
                                    .child(tree.child_count.to_string()),
                            )
                        })
                        .when_some(indicator, |end, mark| end.child(mark))
                        .when_some(activity_time_text, |end, age| {
                            end.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(m.text(11.))
                                    .line_height(m.text(13.2))
                                    .text_color(t.c("text-tertiary"))
                                    .child(age),
                            )
                        }),
                )
            })
            .when(show_tools && !renaming, |el| {
                let shortcuts = !remote_away && !m.compact_tools;
                let tool = |name: &str, glyph, size, label| {
                    icon_btn(
                        SharedString::from(format!("sess-{name}:{scope}:{index}")),
                        m.tool_size(),
                        6.,
                        glyph,
                        size,
                        label,
                        t.c("shell-muted"),
                        chip,
                        t,
                    )
                    .tab_stop(false)
                };
                let can_archive = shortcuts && self.can_quick_archive(index);
                let tools = row();
                #[cfg(feature = "visual-tests")]
                let tools = tools.on_children_prepainted(move |bounds, _, _| {
                    if let Some(rect) = bounds.first() {
                        crate::visual_tests::record_target(&format!("sidebar-more-{index}"), *rect);
                    }
                    if can_archive && let Some(rect) = bounds.last() {
                        crate::visual_tests::record_target(
                            &format!("sidebar-archive-{index}"),
                            *rect,
                        );
                    }
                });
                let tools = tools
                    .ml(px(4.))
                    .mr(m.snap(-2.))
                    .gap(px(2.))
                    .flex_shrink_0()
                    .child(
                        tool("more", "MoreHorizontalIcon", 15., t.tr("More", "更多"))
                            .when(menu_open && !self.pin_open((index, scope)), |button| {
                                button.bg(chip)
                            })
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.close_sidebar_popups(cx);
                                this.session_menu_at(index, event.position(), window, cx);
                            })),
                    )
                    .when(shortcuts && sess.live.can_pin() && can_rename, |actions| {
                        actions.child(self.session_pin_button((index, scope), m, cx))
                    })
                    .when(can_archive, |actions| {
                        let button = tool("archive", "Archive03Icon", 14., t.tr("Archive", "归档"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.quick_archive_session(index, window, cx);
                            }));
                        actions.child(button)
                    });
                el.child(tools)
            })
            .when_some(subagents.filter(|_| !renaming), |el, group| {
                el.child(self.render_subagent_badge(badge_id, group, badge_open, m, cx))
                    .when_some(badge_status, |el, status| {
                        el.child(div().ml(m.snap(6.)).child(status))
                    })
                    .when(badge_open && can_preview, |el| {
                        el.child(self.render_subagents_card(badge_id, group, m, cx))
                    })
            })
            .when(completed_selecting, |el| {
                el.child(row().ml(m.snap(6.0)).flex_shrink_0().child(
                    completed_archive::render_completed_pick_mark(
                        completed_picked,
                        tree.completed_pick == Some(true),
                        t,
                    ),
                ))
            })
            .when(can_preview && card_visible, |el| {
                el.child(self.render_session_card(card_id, rolled, m, cx))
            })
    }

    fn append_activity_view(
        &self,
        mut scroller: Stateful<Div>,
        data: &SidebarData<'_>,
        m: Metrics,
        child_ix: &mut usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let real_indices = data.real_indices;
        let active_real_chat_idx = data.active_real_chat_idx;
        let t = self.theme;
        let task_buckets = rows::activity_tasks(data.live_tasks);
        let mut waiting: Vec<usize> = real_indices
            .iter()
            .copied()
            .filter(|&i| self.sessions[i].waiting)
            .collect();
        let mut running: Vec<usize> = real_indices
            .iter()
            .copied()
            .filter(|&i| !self.sessions[i].waiting && session_is_running(&self.sessions[i]))
            .collect();
        let mut completed_unread: Vec<usize> = real_indices
            .iter()
            .copied()
            .filter(|&i| {
                let s = &self.sessions[i];
                !s.waiting && !session_is_running(s) && s.unread
            })
            .collect();
        for bucket in [&mut waiting, &mut running, &mut completed_unread] {
            rows::sort_activity(bucket, &self.sessions, self.demo);
        }

        let pickable_completed_sessions: Vec<usize> = completed_unread
            .iter()
            .copied()
            .filter(|&idx| {
                completed_archive::is_finished_archivable_session(idx, &self.sessions, &|id| {
                    self.session_has_active_work_or_terminal(id)
                })
            })
            .collect();
        let pickable_completed_session_set: HashSet<usize> =
            pickable_completed_sessions.iter().copied().collect();
        let completed_task_ids: Vec<String> = task_buckets
            .completed
            .iter()
            .map(|task| task.id.to_owned())
            .collect();
        let mut pick_order: Vec<completed_archive::CompletedKey> = pickable_completed_sessions
            .iter()
            .copied()
            .map(completed_archive::CompletedKey::Session)
            .collect();
        pick_order.extend(
            completed_task_ids
                .iter()
                .cloned()
                .map(completed_archive::CompletedKey::Task),
        );
        self.sidebar
            .completed_selection
            .borrow_mut()
            .sync_order(&pick_order);
        let completed_selecting = self.sidebar.completed_selection.borrow().is_active();
        let has_archivable_completed = !pick_order.is_empty();

        scroller = scroller.child(
            row()
                .w_full()
                .h(m.sec_h)
                .px(m.row_pad)
                .mb(m.snap(4.0))
                .justify_between()
                .flex_shrink_0()
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-ink"))
                        .child(t.tr("Activity", "活动")),
                )
                .child(
                    div()
                        .id("activity-back-projects")
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .text_size(px(11.5))
                        .text_color(t.c("shell-muted"))
                        .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar.completed_selection.borrow_mut().end();
                            this.sidebar.activity_view = false;
                            cx.notify();
                        }))
                        .child(t.tr("Projects", "项目列表")),
                ),
        );
        *child_ix += 1;

        if self.live.is_some()
            && self.services_ready()
            && self.live_tasks.list_error_code().is_some()
        {
            scroller =
                scroller.child(self.render_tasks_load_error_strip("activity-tasks-error", m, cx));
            *child_ix += 1;
        }

        if waiting.is_empty()
            && running.is_empty()
            && completed_unread.is_empty()
            && task_buckets.waiting.is_empty()
            && task_buckets.running.is_empty()
            && task_buckets.completed.is_empty()
        {
            scroller = scroller.child(
                col()
                    .w_full()
                    .px(m.row_pad)
                    .py(m.snap(10.0))
                    .gap(m.snap(4.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(crate::ui::ui_medium(t))
                            .text_color(t.c("shell-text"))
                            .child(t.tr("No active work", "当前没有活跃活动")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-faint"))
                            .whitespace_normal()
                            .child(t.tr(
                                "Active, waiting, or unread sessions and tasks across projects appear here.",
                                "运行中、等你处理或未读的会话与任务会集中显示在这里。",
                            )),
                    ),
            );
            *child_ix += 1;
            return scroller;
        }

        let groups: [(
            &'static str,
            &[usize],
            &[crate::tasks_live::SidebarTask<'_>],
            bool,
        ); 3] = [
            (
                t.tr("Waiting for you", "等你处理"),
                &waiting,
                &task_buckets.waiting,
                false,
            ),
            (
                t.tr("Running", "运行中"),
                &running,
                &task_buckets.running,
                false,
            ),
            (
                t.tr("Completed", "已完成"),
                &completed_unread,
                &task_buckets.completed,
                true,
            ),
        ];

        let active_task_id = self.active_sidebar_task_id();
        let mut any_prior = false;
        for (heading, list, task_list, allow_mark_read) in groups {
            if list.is_empty() && task_list.is_empty() {
                continue;
            }
            let total_count = list.len() + task_list.len();
            scroller =
                scroller.child(
                    row()
                        .w_full()
                        .when(any_prior, |el| {
                            el.mt(m.snap(8.0))
                                .pt(m.snap(8.0))
                                .border_t_1()
                                .border_color(t.c("border-subtle"))
                        })
                        .px(m.row_pad)
                        .py(m.snap(3.0))
                        .justify_between()
                        .flex_shrink_0()
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(crate::ui::ui_medium(t))
                                        .text_color(t.c("shell-faint"))
                                        .child(heading),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-faint"))
                                        .child(total_count.to_string()),
                                ),
                        )
                        .when(
                            allow_mark_read && (!list.is_empty() || has_archivable_completed),
                            |el| {
                                let archive_sessions = pickable_completed_sessions.clone();
                                let archive_tasks = completed_task_ids.clone();
                                el.child(
                                    row()
                                        .gap(px(4.))
                                        .flex_shrink_0()
                                        .when(!list.is_empty() && !completed_selecting, |actions| {
                                            actions.child(
                                                div()
                                                    .id("activity-mark-all-read")
                                                    .px(px(6.))
                                                    .py(px(1.))
                                                    .rounded(px(5.))
                                                    .cursor_pointer()
                                                    .focusable()
                                                    .tab_stop(true)
                                                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-muted"))
                                                    .hover(|s| {
                                                        s.bg(t.c("shell-hover"))
                                                            .text_color(t.c("shell-ink"))
                                                    })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        for s in &mut this.sessions {
                                                            if s.session_available() {
                                                                s.unread = false;
                                                            }
                                                        }
                                                        cx.notify();
                                                    }))
                                                    .child(t.tr("Mark all read", "全部已读")),
                                            )
                                        })
                                        .when(has_archivable_completed, |actions| {
                                            actions.child(
                                                div()
                                                    .id("activity-completed-select-toggle")
                                                    .role(Role::Button)
                                                    .px(px(6.))
                                                    .py(px(1.))
                                                    .rounded(px(5.))
                                                    .cursor_pointer()
                                                    .focusable()
                                                    .tab_stop(true)
                                                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                                    .text_size(px(11.5))
                                                    .text_color(if completed_selecting {
                                                        t.c("shell-ink")
                                                    } else {
                                                        t.c("shell-muted")
                                                    })
                                                    .when(completed_selecting, |s| {
                                                        s.bg(t.c("shell-select"))
                                                    })
                                                    .hover(|s| {
                                                        s.bg(t.c("shell-hover"))
                                                            .text_color(t.c("shell-ink"))
                                                    })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        let mut sel = this
                                                            .sidebar
                                                            .completed_selection
                                                            .borrow_mut();
                                                        if sel.is_active() {
                                                            sel.end();
                                                        } else {
                                                            sel.start();
                                                        }
                                                        drop(sel);
                                                        cx.notify();
                                                    }))
                                                    .child(if completed_selecting {
                                                        t.tr("Done", "完成")
                                                    } else {
                                                        t.tr("Select", "选择")
                                                    }),
                                            )
                                        })
                                        .when(
                                            has_archivable_completed && !completed_selecting,
                                            |actions| {
                                                actions.child(
                                        div()
                                            .id("activity-archive-all-completed")
                                            .role(Role::Button)
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(5.))
                                            .cursor_pointer()
                                            .focusable()
                                            .tab_stop(true)
                                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                            .text_size(px(11.5))
                                            .text_color(t.c("shell-muted"))
                                            .hover(|s| {
                                                s.bg(t.c("shell-hover"))
                                                    .text_color(t.c("shell-ink"))
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.archive_completed_activity_batch(
                                                    &archive_sessions,
                                                    &archive_tasks,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(t.tr("Archive all", "全部归档")),
                                    )
                                            },
                                        ),
                                )
                            },
                        ),
                );
            *child_ix += 1;
            any_prior = true;

            let hierarchy = self.sidebar.hierarchy.borrow();
            for &idx in list {
                let proj_label = project_display_name(&self.sessions[idx].project, t);
                let subtitle = match hierarchy.parent_of(idx) {
                    Some(parent_idx) => {
                        let parent_title = self.sessions[parent_idx].title.trim();
                        if parent_title.is_empty() {
                            proj_label.to_string()
                        } else {
                            format!("{proj_label} · {parent_title}")
                        }
                    }
                    None => proj_label.to_string(),
                };
                let is_active = active_real_chat_idx == Some(idx);
                *child_ix += 1;
                scroller = scroller.child(self.render_session_row(
                    idx,
                    "activity",
                    false,
                    Some(subtitle),
                    is_active,
                    RowTree {
                        completed_pick:
                            allow_mark_read.then(|| pickable_completed_session_set.contains(&idx)),
                        ..RowTree::default()
                    },
                    m,
                    cx,
                ));
            }

            for &task in task_list {
                let subtitle = task
                    .project_path
                    .and_then(|path| {
                        self.live
                            .as_ref()
                            .and_then(|live| live.project(path))
                            .map(|proj| proj.name.clone())
                    })
                    .unwrap_or_else(|| task.workflow_name.to_owned());
                let is_active = active_task_id == Some(task.id);
                self.record_row_scroll(is_active, *child_ix);
                *child_ix += 1;
                scroller = scroller.child(self.render_sidebar_task_row(
                    tasks::TaskRowParams {
                        task,
                        scope: "activity",
                        indented: false,
                        subtitle: Some(subtitle),
                        is_active,
                        completed_pick: allow_mark_read,
                        m,
                    },
                    cx,
                ));
            }
        }
        scroller
    }

    fn render_collapsed_stats_indicator(
        &self,
        dots_id: impl Into<ElementId>,
        stats: FolderStats,
    ) -> Div {
        let t = self.theme;
        let away = self.is_remote_workspace()
            && self.remote_connection_status()
                != crate::host::remote::RemoteConnectionStatus::Online;
        let signal = stats.signal().filter(|_| !away);
        let concurrent = if stats.waiting > 0 && !away {
            if stats.running > 0 {
                Some(RowSignal::Running)
            } else {
                stats.starting.then_some(RowSignal::Starting)
            }
        } else {
            None
        };
        let id = dots_id.into();
        let compact = signal.is_some() && self.layout.sidebar - 18. <= 17.5 * t.ui;
        row()
            .ml_auto()
            .gap(px(6.))
            .flex_shrink_0()
            .when(stats.has_draft, |end| {
                end.child(draft_tag(t, false, compact))
            })
            .when_some(signal, |end, signal| {
                let label = match concurrent {
                    Some(RowSignal::Running) => {
                        t.tr("Waiting for you and running", "等待你处理，另有会话运行中")
                    }
                    Some(_) => t.tr("Waiting for you and starting", "等待你处理，另有会话启动中"),
                    None => signal.label(t).expect("folder statuses have labels"),
                };
                end.child(
                    row()
                        .id(id)
                        .role(Role::Status)
                        .aria_label(label)
                        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                        .gap(px(6.))
                        .child(signal.render("primary", t))
                        .when_some(concurrent, |r, other| {
                            r.child(other.render("concurrent", t))
                        }),
                )
            })
    }

    fn account_name(&self, signed_in: bool) -> String {
        if self.demo && signed_in {
            return "Alex Chen".into();
        }
        if self.live.is_some() {
            return self
                .live_account_label()
                .unwrap_or_else(|| self.live_account_status_label().to_owned());
        }
        self.theme.tr("Not signed in", "未登录").into()
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn open_plan_popover(&mut self, open: bool, cx: &mut Context<Self>) {
        self.layout.drawer = open && self.layout.narrow;
        self.sidebar.popup = open.then_some(SidebarPopup::PlanLimits);
        cx.notify();
    }

    pub(crate) fn sidebar_remote_access_status(&self) -> (SharedString, bool) {
        let t = self.theme;
        let devices = self
            .live_hosts
            .incoming
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.devices.as_slice())
            .unwrap_or_default();
        let label = match devices.len() {
            0 => SharedString::from(t.tr("Remote access", "远程访问")),
            count if t.zh => format!("远程访问：{count} 台设备").into(),
            1 => "Remote access: 1 device".into(),
            count => format!("Remote access: {count} devices").into(),
        };
        (label, devices.iter().any(|device| device.online))
    }

    fn render_remote_access_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.is_remote_workspace() {
            return None;
        }
        let t = self.theme;
        let (label, online) = self.sidebar_remote_access_status();
        let button = if self.settings.activity_sidebar {
            activity_bar::remote_access_button(label, online, t)
        } else {
            icon_btn(
                "sidebar-remote-access",
                (28., 28.),
                8.,
                "ComputerPhoneSyncIcon",
                16.,
                label,
                t.c("shell-muted"),
                t.c("shell-hover"),
                t,
            )
            .when(online, |el| {
                let ring = BoxShadow::new(px(0.), px(0.), t.c("bg-sidebar")).spread_radius(px(1.5));
                el.child(
                    div()
                        .absolute()
                        .bottom(px(5.))
                        .right(px(5.))
                        .size(px(6.))
                        .rounded_full()
                        .bg(t.c("success"))
                        .shadow(vec![ring]),
                )
            })
        }
        .on_click(cx.listener(|this, _, window, cx| {
            this.close_sidebar_popups(cx);
            this.open_host_settings(window, cx);
        }));
        #[cfg(feature = "visual-tests")]
        let button = crate::ui::test_target(row(), "sidebar-remote-access")
            .flex_shrink_0()
            .child(button);
        Some(button)
    }

    fn render_user_footer(
        &self,
        signed_in: bool,
        resolved_plan_ring: Option<&plan_ring::ResolvedPlanRing>,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let account_open = matches!(self.sidebar.popup, Some(SidebarPopup::Account));
        let settings_active =
            self.page == Page::Settings || matches!(self.overlay, Some(Overlay::Settings));
        let hover_bg = t.c("shell-hover");
        let muted = t.c("shell-muted");

        let user_label = self.account_name(signed_in);
        let initials = account_initials(&user_label);
        let avatar = row()
            .size(m.snap(22.0))
            .rounded_full()
            .bg(t.c("shell-accent-soft"))
            .justify_center()
            .flex_shrink_0()
            .when(signed_in, |el| {
                el.text_size(px(9.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-accent"))
                    .child(initials)
            })
            .when(!signed_in, |el| {
                el.child(icon("UserIcon", 12., t.c("shell-accent")))
            });

        let user_trigger = row()
            .id("sidebar-user-trigger")
            .role(Role::Button)
            .flex_1()
            .min_w_0()
            .h(m.snap(36.0))
            .pl(m.snap(3.0))
            .pr(m.snap(6.0))
            .gap(m.snap(6.0))
            .rounded(px(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .when(account_open, |el| el.bg(hover_bg))
            .hover(move |s| s.bg(hover_bg))
            .on_click(cx.listener(|this, _, _, cx| {
                this.sidebar.popup = if matches!(this.sidebar.popup, Some(SidebarPopup::Account)) {
                    None
                } else {
                    Some(SidebarPopup::Account)
                };
                cx.notify();
            }))
            .child(avatar)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui))
                    .font_weight(crate::ui::text_medium(&user_label))
                    .text_color(t.c("shell-ink"))
                    .child(user_label),
            );

        row()
            .w_full()
            .mt(m.snap(4.0))
            .pl(m.side_pl)
            .pr(m.side_pr)
            .gap(px(2.))
            .flex_shrink_0()
            .child(user_trigger)
            .when_some(resolved_plan_ring, |el, resolved| {
                el.child(self.render_plan_ring_button(resolved, cx))
            })
            .children(self.render_remote_access_button(cx))
            .when(!self.is_remote_workspace(), |el| {
                el.child(
                    icon_btn(
                        "sidebar-open-settings",
                        (28., 28.),
                        8.,
                        "Settings01Icon",
                        16.,
                        t.tr("Settings", "设置"),
                        if settings_active {
                            t.c("shell-ink")
                        } else {
                            muted
                        },
                        hover_bg,
                        t,
                    )
                    .when(settings_active, |b| b.bg(t.c("shell-select")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.navigate(Page::Settings, window, cx);
                    })),
                )
            })
    }

    fn render_active_popup(
        &self,
        signed_in: bool,
        demo_signed_in: bool,
        current_plan_key: Option<&str>,
        real_session_count: usize,
        overview_waiting: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let popup = self.sidebar.popup.clone()?;
        let t = self.theme;

        let card_shell = |id: &'static str, width: f32, cx: &mut Context<Self>| {
            popup_card(id, width, t).on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.close_sidebar_popups(cx) {
                    cx.notify();
                }
            }))
        };

        let live = self.live.is_some();
        let remote_workspace = self.is_remote_workspace();

        let menu_elem = match popup {
            SidebarPopup::Projects(menu) => self.render_projects_menu(menu, cx),
            SidebarPopup::Pin(menu) => self.render_pin_menu(menu, cx),
            SidebarPopup::Toolbar { pos } => {
                let layout = self.resolve_folded_toolbar(
                    self.layout.sidebar,
                    self.sidebar.toolbar_fold_count.get(),
                );
                let mut menu = card_shell("popup-toolbar", 226., cx);
                for item in layout.more {
                    match item {
                        toolbar::ResolvedToolbarItem::Builtin(builtin) => {
                            let enabled = self.toolbar_enabled(builtin);
                            menu = menu.child(div().when(!enabled, |el| el.opacity(0.45)).child(
                                self.render_popup_item(
                                    ("toolbar-more-item", builtin as usize),
                                    builtin.glyph(),
                                    builtin.label(t),
                                    builtin.shortcut(&self.settings),
                                    cx.listener(move |this, _, window, cx| {
                                        this.run_toolbar_item(builtin, window, cx)
                                    }),
                                ),
                            ));
                        }
                        toolbar::ResolvedToolbarItem::Plugin(entry) => {
                            menu = menu.child(self.render_toolbar_plugin_popup_item(entry, cx));
                        }
                    }
                }
                menu = menu.child(menu_divider(t)).child(self.render_popup_item(
                    "toolbar-customize",
                    "Settings01Icon",
                    t.tr("Customize toolbar", "自定义工具栏"),
                    None,
                    cx.listener(|this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.settings
                            .open_section(crate::settings::SectionId::Appearance);
                        this.navigate(Page::Settings, window, cx);
                        this.flash_setting("appearance-toolbar-toggle", cx);
                    }),
                ));
                anchored()
                    .position(pos)
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu)
            }
            SidebarPopup::Host => {
                let host_x = activity_bar::activity_popup_x(self.settings.activity_sidebar, true);
                let host_y = activity_bar::activity_host_popup_y();
                if remote_workspace {
                    let popup_width = if self.layout.narrow { 284.0 } else { 348.0 };
                    anchored()
                        .position(point(host_x, host_y))
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            card_shell("popup-remote-host-load", popup_width, cx)
                                .child(self.render_remote_host_popover(popup_width, cx)),
                        )
                } else {
                    let this_computer = self.only_this_computer();
                    let computer_label = self.current_computer_label();
                    let count_line = if t.zh {
                        format!("本机 · {real_session_count} 个会话")
                    } else if real_session_count == 1 {
                        "This computer · 1 session".to_string()
                    } else {
                        format!("This computer · {real_session_count} sessions")
                    };

                    anchored()
                        .position(point(host_x, host_y))
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            card_shell("popup-host-menu", 252.0, cx)
                                .child(
                                    div()
                                        .px(px(8.))
                                        .py(px(4.))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("shell-faint"))
                                        .child(t.tr("Hosts", "电脑")),
                                )
                                .child(
                                    row()
                                        .id("host-menu-self")
                                        .w_full()
                                        .px(px(8.))
                                        .py(px(6.))
                                        .gap(px(8.))
                                        .rounded(px(8.))
                                        .when(this_computer, |el| el.bg(t.c("shell-select")))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.close_popups();
                                            this.select_this_computer(cx);
                                        }))
                                        .child(host_tile(t, px(22.), false))
                                        .child(
                                            col()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .font_weight(crate::ui::text_medium(&computer_label))
                                                        .child(computer_label),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(11.5))
                                                        .text_color(t.c("shell-muted"))
                                                        .child(count_line),
                                                ),
                                        ),
                                )
                                .children(self.workspace_switcher_items(cx))
                                .when(show_host_menu_add(live, self.demo, remote_workspace), |el| {
                                    el.child(menu_divider(t)).child(self.render_popup_item(
                                        "host-menu-add",
                                        "Add01Icon",
                                        t.tr("Add host…", "添加电脑…"),
                                        None,
                                        cx.listener(|this, _, window, cx| {
                                            this.sidebar.close_popups();
                                            if this.live.is_some() {
                                                this.open_host_settings(window, cx);
                                                return;
                                            }
                                            this.notice(
                                                this.theme.tr(
                                                    "Local preview runs on this computer only; remote host pairing is not connected.",
                                                    "本地预览仅运行在本机，未接入远程主机连接。",
                                                ),
                                                cx,
                                            );
                                        }),
                                    ))
                                }),
                        )
                }
            }
            SidebarPopup::Account => {
                let entries = account_menu_entries(live, self.demo, remote_workspace);
                let show_host_group = entries.add_host || entries.remote_desktop;
                let name = self.account_name(signed_in);
                let initials = account_initials(&name);
                let email = if signed_in && self.demo {
                    "alex@kettu.sh"
                } else {
                    t.tr("Kettu account", "Kettu 账号")
                };
                let settings_key = self.settings.shortcuts.label("settings");
                let shortcuts_key = self.settings.shortcuts.label("showShortcuts");
                let (auth_icon, auth_label) = if live && signed_in {
                    ("UserCircleIcon", t.tr("Manage account", "管理账号"))
                } else if signed_in {
                    ("Logout01Icon", t.tr("Sign out", "退出登录"))
                } else {
                    ("Login01Icon", t.tr("Sign in to Kettu…", "登录 Kettu…"))
                };

                let acc_x = activity_bar::activity_popup_x(self.settings.activity_sidebar, false);
                let acc_margin = if self.settings.activity_sidebar {
                    px(12.)
                } else {
                    px(52.)
                };
                anchored()
                    .position(point(acc_x, px(99999.)))
                    .anchor(Anchor::BottomLeft)
                    .snap_to_window_with_margin(acc_margin)
                    .child(
                        card_shell("popup-account-menu", 252.0, cx)
                            .child(
                                row()
                                    .w_full()
                                    .px(px(8.))
                                    .py(px(7.))
                                    .mb(px(3.))
                                    .gap(px(9.))
                                    .border_b_1()
                                    .border_color(t.c("border-subtle"))
                                    .child(
                                        row()
                                            .size(px(30.))
                                            .rounded_full()
                                            .bg(t.c("shell-accent-soft"))
                                            .justify_center()
                                            .flex_shrink_0()
                                            .when(signed_in, |el| {
                                                el.text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(t.c("shell-accent")).child(initials)
                                            })
                                            .when(!signed_in, |el| el.child(icon("UserIcon", 15., t.c("shell-accent")))),
                                    )
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .child(div().min_w_0().truncate().font_weight(crate::ui::text_medium(&name)).child(name))
                                            .child(div().min_w_0().truncate().text_size(px(12.)).text_color(t.c("shell-muted")).child(email)),
                                    ),
                            )
                            .when(entries.add_host, |el| {
                                el.child(self.render_popup_item(
                                    "acc-add-host",
                                    "Add01Icon",
                                    t.tr("Add host…", "添加电脑…"),
                                    None,
                                    cx.listener(|this, _, window, cx| {
                                        this.sidebar.close_popups();
                                        if this.live.is_some() {
                                            this.open_host_settings(window, cx);
                                            return;
                                        }
                                        this.notice(
                                            this.theme.tr(
                                                "Local preview runs on this computer only; remote host pairing is not connected.",
                                                "本地预览仅运行在本机，未接入远程主机连接。",
                                            ),
                                            cx,
                                        );
                                    }),
                                ))
                            })
                            .when(entries.remote_desktop, |el| {
                                el.child(self.render_popup_item(
                                    "acc-remote-desktop",
                                    "ComputerIcon",
                                    t.tr("Remote Desktop", "远程桌面"),
                                    None,
                                    cx.listener(|this, _, window, cx| {
                                        this.sidebar.close_popups();
                                        this.navigate(Page::RemoteDesktop, window, cx);
                                    }),
                                ))
                            })
                            .when(show_host_group && (entries.settings || entries.shortcuts), |el| {
                                el.child(menu_divider(t))
                            })
                            .when(entries.settings, |el| {
                                el.child(self.render_popup_item(
                                    "acc-settings",
                                    "Settings01Icon",
                                    t.tr("Settings", "设置"),
                                    Some(settings_key),
                                    cx.listener(|this, _, window, cx| {
                                        this.sidebar.close_popups();
                                        this.navigate(Page::Settings, window, cx);
                                    }),
                                ))
                            })
                            .when(entries.shortcuts, |el| {
                                el.child(self.render_popup_item(
                                    "acc-shortcuts",
                                    "HelpCircleIcon",
                                    t.tr("Keyboard shortcuts", "键盘快捷键"),
                                    Some(shortcuts_key),
                                    cx.listener(|this, _, window, cx| {
                                        this.sidebar.close_popups();
                                        this.open_shortcuts(window, cx);
                                    }),
                                ))
                            })
                            .when(entries.auth, |el| {
                                el.child(menu_divider(t)).child(self.render_popup_item(
                                    "acc-auth",
                                    auth_icon,
                                    auth_label,
                                    None,
                                    cx.listener(|this, _, window, cx| {
                                        this.sidebar.close_popups();
                                        if this.live.is_some() {
                                            this.settings.open_section(crate::settings::SectionId::Account);
                                            this.navigate(Page::Settings, window, cx);
                                            return;
                                        }
                                        this.notice(
                                            this.theme.tr(
                                                "Account sign-in is not connected in the local GPUI preview.",
                                                "本地 GPUI 预览未接入账号登录。",
                                            ),
                                            cx,
                                        );
                                    }),
                                ))
                            }),
                    )
            }
            SidebarPopup::PlanLimits => {
                let plan_x = activity_bar::activity_popup_x(self.settings.activity_sidebar, false);
                let plan_margin = if self.settings.activity_sidebar {
                    px(12.)
                } else {
                    px(52.)
                };
                anchored()
                    .position(point(plan_x, px(99999.)))
                    .anchor(Anchor::BottomLeft)
                    .snap_to_window_with_margin(plan_margin)
                    .child(
                        card_shell("popup-plan-limits", Self::PLAN_POPOVER_W, cx).child(
                            self.render_plan_popover(
                                self.current_computer_label().into(),
                                current_plan_key,
                                demo_signed_in,
                                cx,
                            ),
                        ),
                    )
            }
            SidebarPopup::ActivityBarMenu { target, pos } => anchored()
                .position(pos)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(
                    card_shell("popup-activity-bar-menu", 232.0, cx)
                        .children(self.render_activity_bar_menu_items(&target, cx)),
                ),
            SidebarPopup::ActivityMore { pos } => anchored()
                .position(point(
                    activity_bar::activity_popup_x(true, false),
                    pos.y.max(px(TOP_BAR_H)),
                ))
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(card_shell("popup-activity-more", 216.0, cx).children(
                    self.render_activity_more_items(overview_waiting, demo_signed_in, cx),
                )),
            SidebarPopup::PluginPageMenu { key, pos } => anchored()
                .position(pos)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(
                    card_shell("popup-plugin-page-menu", 224.0, cx)
                        .child(self.render_popup_item(
                            "plugin-page-hide",
                            "ViewOffSlashIcon",
                            t.tr("Hide from sidebar", "从侧边栏隐藏"),
                            None,
                            cx.listener(move |this, _, _, cx| {
                                this.sidebar.plugins.set_page_hidden(&key, true);
                                this.sync_live_settings(cx);
                                this.close_sidebar_popups(cx);
                                cx.notify();
                            }),
                        ))
                        .child(menu_divider(t))
                        .child(self.render_popup_item(
                            "plugin-page-customize",
                            "SlidersHorizontalIcon",
                            t.tr("Customize sidebar", "自定义侧边栏"),
                            None,
                            cx.listener(|this, _, window, cx| {
                                this.close_sidebar_popups(cx);
                                this.clear_active_plugin_sidebar_page();
                                this.settings
                                    .open_section(crate::settings::SectionId::Appearance);
                                this.navigate(Page::Settings, window, cx);
                                this.flash_setting("appearance-sidebar-pins", cx);
                            }),
                        )),
                ),
            SidebarPopup::PinnedSort { pos } => anchored()
                .position(pos)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(
                    card_shell("popup-pinned-sort-menu", 200.0, cx)
                        .children(self.render_pinned_sort_popup_items(cx)),
                ),
            SidebarPopup::ProjectGroup { group_id, pos } => anchored()
                .position(pos)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(
                    card_shell("popup-project-group-menu", 210.0, cx)
                        .children(self.render_group_popup_items(&group_id, cx)),
                ),
            SidebarPopup::Project { project, pos } => {
                let is_scratch = project.trim().is_empty();
                let pin = self.render_project_pin(&project, cx);
                let live_extras = self.render_live_project_menu_extras(&project, cx);
                let plugin_items = self.render_project_plugin_menu_items(&project, cx);
                let by_title = self.sidebar.title_sorted_projects.contains(&project);
                let demo_finished_count = if self.live.is_none() {
                    self.project_finished_archivable_count(&project)
                } else {
                    0
                };
                let has_unread = self.sessions.iter().any(|s| {
                    s.session_available() && !s.is_draft() && s.project == project && s.unread
                });
                let (p_files, p_git, p_terminal) =
                    (project.clone(), project.clone(), project.clone());
                let (p_new, p_sort, p_arch, p_read) =
                    (project.clone(), project.clone(), project.clone(), project);

                anchored()
                    .position(pos)
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        card_shell("popup-project-menu", 224.0, cx)
                            .max_h(px(460.))
                            .overflow_y_scroll()
                            .child(self.render_popup_item(
                                "proj-menu-new",
                                "PencilEdit02Icon",
                                t.tr("New session", "新建会话"),
                                None,
                                cx.listener(move |this, _, window, cx| {
                                    this.sidebar.close_popups();
                                    let arg = (!p_new.trim().is_empty()).then(|| p_new.clone());
                                    this.remember_live_project(arg.clone(), cx);
                                    this.new_session(arg, window, cx);
                                }),
                            ))
                            .children(pin)
                            .when(self.live.is_none(), |el| {
                                el.child(self.render_popup_item(
                                    "proj-menu-sort",
                                    "ArrowUpDownIcon",
                                    if by_title {
                                        t.tr("Sort by recent activity", "按最近活跃排序")
                                    } else {
                                        t.tr("Sort by name", "按名称排序")
                                    },
                                    None,
                                    cx.listener(move |this, _, _, cx| {
                                        this.sidebar.reorder.local_custom_projects.remove(&p_sort);
                                        if !this.sidebar.title_sorted_projects.remove(&p_sort) {
                                            this.sidebar
                                                .title_sorted_projects
                                                .insert(p_sort.clone());
                                        }
                                        this.sidebar.close_popups();
                                        cx.notify();
                                    }),
                                ))
                                .when(
                                    demo_finished_count > 0,
                                    |el| {
                                        el.child(self.render_popup_item(
                                            "proj-menu-archive-finished",
                                            "Archive01Icon",
                                            t.tr("Archive finished sessions", "归档已完成会话"),
                                            Some(demo_finished_count.to_string()),
                                            cx.listener(move |this, _, window, cx| {
                                                this.sidebar.close_popups();
                                                this.archive_finished_sessions_in_project(
                                                    &p_arch, window, cx,
                                                );
                                            }),
                                        ))
                                    },
                                )
                            })
                            .children(live_extras)
                            .when(!is_scratch, |el| {
                                el.child(menu_divider(t))
                                    .child(self.render_popup_item(
                                        "proj-menu-files",
                                        "Folder01Icon",
                                        t.tr("Open Files", "打开文件面板"),
                                        None,
                                        cx.listener(move |this, _, window, cx| {
                                            this.open_project_pane(
                                                &p_files,
                                                Pane::Files,
                                                window,
                                                cx,
                                            )
                                        }),
                                    ))
                                    .child(self.render_popup_item(
                                        "proj-menu-git",
                                        "GitBranchIcon",
                                        t.tr("Open Git", "打开 Git 面板"),
                                        None,
                                        cx.listener(move |this, _, window, cx| {
                                            this.open_project_pane(&p_git, Pane::Git, window, cx)
                                        }),
                                    ))
                                    .child(self.render_popup_item(
                                        "proj-menu-term",
                                        "ComputerTerminal01Icon",
                                        t.tr("Open in terminal", "在终端中打开"),
                                        None,
                                        cx.listener(move |this, _, window, cx| {
                                            this.open_project_pane(
                                                &p_terminal,
                                                Pane::Terminal,
                                                window,
                                                cx,
                                            )
                                        }),
                                    ))
                            })
                            .when(has_unread, |el| {
                                el.child(menu_divider(t)).child(self.render_popup_item(
                                    "proj-menu-read",
                                    "Tick02Icon",
                                    t.tr("Mark all read", "全部标为已读"),
                                    None,
                                    cx.listener(move |this, _, _, cx| {
                                        for s in &mut this.sessions {
                                            if s.session_available() && s.project == p_read {
                                                s.unread = false;
                                            }
                                        }
                                        this.sidebar.close_popups();
                                        cx.notify();
                                    }),
                                ))
                            })
                            .children(plugin_items),
                    )
            }
            SidebarPopup::Reminder { session_index, pos } => {
                let sess = self.sessions.get(session_index)?;
                let session_key = sess.live.session_key().map(str::to_owned)?;
                let existing = self.live_reminders.open_for_session(&session_key).cloned();
                let now_ms = crate::reminders_live::now_millis();
                let offset = crate::reminders_live::local_offset();
                let presets = crate::reminders_live::available_presets(now_ms, offset);
                let due_id = existing
                    .as_ref()
                    .filter(|r| r.status == crate::reminders_live::ReminderStatus::Due)
                    .map(|r| r.id.clone());
                let is_pending = existing
                    .as_ref()
                    .is_some_and(|r| r.status == crate::reminders_live::ReminderStatus::Pending);

                let mut menu = card_shell("popup-reminder-menu", 232.0, cx).child(
                    col()
                        .px(px(8.))
                        .py(px(5.))
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-faint"))
                                .child(t.tr("Remind me later", "稍后提醒")),
                        )
                        .when_some(existing.as_ref(), |el, rem| {
                            let when = crate::reminders_live::format_reminder_time(
                                rem.at, now_ms, offset, t.zh,
                            );
                            let line = if t.zh {
                                format!("{when} 提醒")
                            } else {
                                format!("Reminder: {when}")
                            };
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(if due_id.is_some() {
                                        t.c("attention-dot")
                                    } else {
                                        t.c("shell-muted")
                                    })
                                    .child(line),
                            )
                        }),
                );

                for (idx, target) in presets.into_iter().enumerate() {
                    let sid = session_key.clone();
                    let from_due = due_id.clone();
                    let preset = target.preset;
                    let clock = crate::reminders_live::format_short_clock(target.at, offset);
                    menu = menu.child(self.render_popup_item(
                        ("rem-menu-preset", idx),
                        "Clock01Icon",
                        preset.label(t),
                        Some(clock),
                        cx.listener(move |this, _, _, cx| {
                            this.sidebar.close_popups();
                            this.set_session_reminder_preset(
                                sid.clone(),
                                preset,
                                from_due.clone(),
                                cx,
                            );
                        }),
                    ));
                }

                let custom_sid = session_key.clone();
                let custom_due = due_id.clone();
                menu = menu.child(self.render_popup_item(
                    "rem-menu-custom",
                    "Calendar03Icon",
                    t.tr("Custom…", "自定义…"),
                    None,
                    cx.listener(move |this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.open_reminder_modal(
                            custom_sid.clone(),
                            custom_due.clone(),
                            window,
                            cx,
                        );
                    }),
                ));

                if let Some(rid) = due_id {
                    let open_sid = session_key.clone();
                    let open_rid = rid.clone();
                    let done_sid = session_key.clone();
                    menu = menu
                        .child(menu_divider(t))
                        .child(self.render_popup_item(
                            "rem-menu-open",
                            "ArrowUpRight01Icon",
                            t.tr("Open", "打开"),
                            None,
                            cx.listener(move |this, _, window, cx| {
                                this.sidebar.close_popups();
                                this.open_reminder_session(&open_sid, Some(&open_rid), window, cx);
                            }),
                        ))
                        .child(self.render_popup_item(
                            "rem-menu-done",
                            "Tick02Icon",
                            t.tr("Done", "完成"),
                            None,
                            cx.listener(move |this, _, _, cx| {
                                this.sidebar.close_popups();
                                this.complete_session_reminder(
                                    done_sid.clone(),
                                    rid.clone(),
                                    crate::reminders_live::ReminderHow::Done,
                                    cx,
                                );
                            }),
                        ));
                } else if is_pending {
                    let cancel_sid = session_key;
                    menu = menu.child(menu_divider(t)).child(self.render_popup_item(
                        "rem-menu-cancel",
                        "Cancel01Icon",
                        t.tr("Cancel reminder", "取消提醒"),
                        None,
                        cx.listener(move |this, _, _, cx| {
                            this.sidebar.close_popups();
                            this.cancel_session_reminder(cancel_sid.clone(), cx);
                        }),
                    ));
                }

                anchored()
                    .position(pos)
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu)
            }
        };

        let menu = crate::ui::motion::enter(
            div().absolute().inset_0().child(menu_elem),
            "sidebar-menu-enter",
            (0., 0.),
            150,
            t,
        );
        Some(deferred(menu).with_priority(30).into_any_element())
    }

    fn project_is_pinned(&self, path: &str) -> bool {
        if path.trim().is_empty() {
            return false;
        }
        self.live.as_ref().map_or_else(
            || self.sidebar.is_project_pinned(path),
            |live| live.project(path).is_some_and(|p| p.pinned_at().is_some()),
        )
    }

    fn render_project_pin(&self, path: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        if path.trim().is_empty() {
            return None;
        }
        let t = self.theme;
        let target = if let Some(live) = &self.live {
            let pending = live.project_pin_pending(path);
            if pending || !self.services_ready() {
                if !live.project(path)?.supports_pin() {
                    return None;
                }
                let label = if pending {
                    t.tr("Saving pin…", "正在保存置顶状态…")
                } else {
                    t.tr("Connect to pin projects", "连接后可更改项目置顶")
                };
                return Some(
                    row()
                        .id("proj-menu-pin")
                        .w_full()
                        .h(px(30.))
                        .px(px(8.))
                        .text_color(t.c("shell-faint"))
                        .child(label)
                        .into_any_element(),
                );
            }
            Some(live.project_pin_target(path)?)
        } else {
            None
        };
        let is_pinned = self.project_is_pinned(path);
        let project = path.to_owned();
        Some(
            self.render_popup_item(
                "proj-menu-pin",
                if is_pinned { "PinOffIcon" } else { "PinIcon" },
                if is_pinned {
                    t.tr("Unpin project", "取消置顶项目")
                } else {
                    t.tr("Pin project", "置顶项目")
                },
                None,
                cx.listener(move |this, _, _, cx| {
                    this.sidebar.close_popups();
                    if let Some(target) = &target {
                        this.change_project_pin(target, cx);
                    } else if this.live.is_none() {
                        this.sidebar.toggle_project_pinned(&project);
                    }
                    cx.notify();
                }),
            )
            .into_any_element(),
        )
    }

    fn open_project_pane(
        &mut self,
        project: &str,
        pane: Pane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.close_popups();
        if self.live.is_some() && self.sessions[self.active].project != project {
            // Keep the previous project's unsent draft and terminal binding intact.
            self.new_session(Some(project.to_owned()), window, cx);
        } else if self.page != Page::Chat {
            self.navigate(Page::Chat, window, cx);
        }
        if pane == Pane::Git && self.live.is_some() {
            self.close_turn_review(cx);
        }
        self.show_pane(Some(pane), cx);
    }

    fn render_popup_item(
        &self,
        id: impl Into<ElementId>,
        icon_name: &'static str,
        label: &'static str,
        shortcut: Option<String>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        let t = self.theme;
        popup_row(id, Some(icon_name), label, true, t)
            .on_click(on_click)
            .when_some(shortcut, |el, key| {
                el.child(
                    div()
                        .ml_auto()
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-faint"))
                        .child(key),
                )
            })
    }

    pub(crate) fn locate_active_session(&mut self, cx: &mut Context<Self>) {
        let Some(sess) = self.sessions.get(self.active) else {
            return;
        };
        if !sess.session_available() || sess.is_draft() {
            return;
        }
        let (real_indices, _, _) = rows::visible_rows(&self.sessions);
        let hierarchy = children::SessionHierarchy::build(&self.sessions, &real_indices);
        let shown = self.sidebar_session_index(self.active);
        let root = hierarchy.root_of(shown);
        if !rows::matches_tree(
            &self.sessions[root],
            hierarchy.stats_of(root),
            &self.sidebar.project_filters,
        ) {
            self.sidebar.project_filters.clear();
        }
        let proj = self.sessions[root].project.clone();
        let mut unfolding = self.sidebar.activity_projects_collapsed;
        for ancestor in hierarchy.ancestors_of(shown) {
            if let Some(key) = self.sessions[ancestor].live.session_key() {
                unfolding |= self
                    .sidebar
                    .expanded_parents
                    .get_mut()
                    .insert(key.to_owned(), true)
                    == Some(false);
            }
        }
        self.hide_archives();
        self.sidebar.activity_view = false;
        self.sidebar.collapsed_over = None;
        self.sidebar.activity_projects_collapsed = false;
        if rows::globally_pinned(&self.sessions[root]) || self.project_is_pinned(&proj) {
            unfolding |= self.sidebar.pinned_collapsed;
            self.sidebar.pinned_collapsed = false;
        }
        if let Some(gid) = self
            .sidebar
            .projects
            .meta
            .group_id_of(&proj)
            .map(str::to_owned)
        {
            unfolding |= self.sidebar.projects.collapsed_groups.remove(&gid);
        }
        unfolding |= self.sidebar.collapsed_projects.remove(&proj);
        self.sidebar
            .pending_scroll_active
            .set(self.active_sidebar_task_id().is_some());
        self.sidebar
            .reveal
            .start(shown, unfolding, self.theme.reduce_motion, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AccountMenuEntries, SIDEBAR_PAGES, account_menu_entries, overview_badge_count, page_icon,
        show_host_menu_add, show_top_nav_page,
    };
    use crate::Page;

    #[test]
    fn quick_archive_ignores_the_second_click_without_extending_the_quiet_period() {
        use std::time::{Duration, Instant};

        let mut sidebar = super::SidebarState::default();
        let start = Instant::now();
        assert!(sidebar.reserve_quick_archive(start));
        assert!(!sidebar.reserve_quick_archive(start + Duration::from_millis(349)));
        assert!(sidebar.reserve_quick_archive(start + Duration::from_millis(350)));
        assert!(!sidebar.reserve_quick_archive(start + Duration::from_millis(540)));
    }

    #[test]
    fn sidebar_row_pitch_and_line_height_follow_ui_size_at_fractional_dpi() {
        for dpi in [1., 1.25, 1.5, 1.75, 2.] {
            for ui in [12., 13., 14., 15., 16.] {
                let m = super::Metrics::new(dpi, ui / 13., 720.);
                let height = (30_f32 * ui / 13.).round();
                assert_eq!(m.row_h, super::dp(height, dpi));
                assert_eq!(m.line_h, super::dp(20. * ui / 13., dpi));
                assert!(m.row_h > m.sec_h && m.sec_h >= m.line_h);
                assert!(
                    ((m.row_h + m.nav_gap).as_f32() * dpi - ((height + 2.) * dpi).round()).abs()
                        < 0.001
                );
                assert!(!m.compact_tools);
            }
        }
        assert!(super::Metrics::new(1.25, 1., 719.).compact_tools);
    }

    #[test]
    fn idle_agent_marks_reflect_prompt_cache_lifecycle() {
        use super::{SidebarCacheState, cache_ring_label, dim_agent_mark, sidebar_cache_state};
        use crate::session::{PromptCacheExpiry, SummaryCache};

        let mut session = crate::Session::new(String::new(), "Chat", "CodexMark", vec![]);
        // Demo / unknown rows keep their color.
        assert_eq!(
            sidebar_cache_state(&session, 200),
            SidebarCacheState::Unknown
        );
        assert!(!dim_agent_mark(&session, 200));

        // Sessions with no recorded prompt cache turn grey while idle.
        session.live.set_test_summary_cache(SummaryCache::None);
        assert_eq!(sidebar_cache_state(&session, 200), SidebarCacheState::None);
        assert!(dim_agent_mark(&session, 200));

        // A 5-minute summary cache is warm -> ending (last 1m) -> expired.
        session.live.set_test_summary_cache(SummaryCache::Known {
            last_request_at: 1_000,
            ttl: 300_000,
            expires_at: 301_000,
            estimate: true,
        });
        assert_eq!(
            sidebar_cache_state(&session, 200_000),
            SidebarCacheState::Warm {
                expires_at: 301_000,
                ttl: 300_000,
                estimate: true,
            }
        );
        assert_eq!(
            sidebar_cache_state(&session, 200_000).next_wakeup_at(200_000),
            Some(241_000)
        );
        assert!(!dim_agent_mark(&session, 200_000));

        assert_eq!(
            sidebar_cache_state(&session, 241_000),
            SidebarCacheState::Ending {
                expires_at: 301_000,
                estimate: true,
            }
        );
        assert_eq!(
            sidebar_cache_state(&session, 241_000).next_wakeup_at(241_000),
            Some(241_001)
        );
        assert_eq!(
            sidebar_cache_state(&session, 241_001).next_wakeup_at(241_001),
            Some(301_000)
        );
        assert!(!dim_agent_mark(&session, 241_000));

        assert_eq!(
            sidebar_cache_state(&session, 301_000),
            SidebarCacheState::Expired { estimate: true }
        );
        assert_eq!(
            sidebar_cache_state(&session, 301_000).next_wakeup_at(301_000),
            None
        );
        assert!(dim_agent_mark(&session, 301_000));

        // Running or waiting sessions always keep full color.
        session.running = true;
        assert!(!dim_agent_mark(&session, 301_001));
        session.running = false;
        session.waiting = true;
        assert!(!dim_agent_mark(&session, 301_001));
        session.waiting = false;

        // Forked user child sessions still reflect their own cache expiry.
        session
            .live
            .bind_test_hierarchy("child", Some("parent"), false);
        assert!(dim_agent_mark(&session, 301_001));

        // A 1-hour cache enters its ending window 5 minutes before expiry.
        session.host_info.cache_expiry = Some(PromptCacheExpiry {
            used: 25_000,
            last_request_at: 10_000,
            expires_at: 3_610_000,
            estimate: false,
        });
        assert_eq!(
            sidebar_cache_state(&session, 3_309_999),
            SidebarCacheState::Warm {
                expires_at: 3_610_000,
                ttl: 3_600_000,
                estimate: false,
            }
        );
        assert_eq!(
            sidebar_cache_state(&session, 3_310_000),
            SidebarCacheState::Ending {
                expires_at: 3_610_000,
                estimate: false,
            }
        );
        let en = crate::ui::Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = crate::ui::Theme { zh: true, ..en };
        assert_eq!(
            cache_ring_label(3_610_000, false, 3_430_000, en),
            "Prompt cache expires in 3 minutes"
        );
        assert_eq!(
            cache_ring_label(3_610_000, true, 3_560_000, zh),
            "提示词缓存可能在一分钟内过期"
        );
    }

    #[test]
    fn sidebar_pages_follow_upstream_order_and_live_visibility_rules() {
        assert_eq!(
            SIDEBAR_PAGES,
            [
                Page::Overview,
                Page::Artifacts,
                Page::Routines,
                Page::Marketplace,
                Page::Usage,
                Page::RemoteDesktop,
                Page::Bots,
            ]
        );
        assert_eq!(page_icon(Page::Bots), "BotIcon");

        let live_visible: Vec<Page> = SIDEBAR_PAGES
            .into_iter()
            .filter(|&page| show_top_nav_page(page, true, true, false, false, Page::Chat))
            .collect();
        assert_eq!(
            live_visible,
            vec![
                Page::Overview,
                Page::Artifacts,
                Page::Routines,
                Page::Marketplace,
                Page::Usage,
                Page::RemoteDesktop,
            ]
        );
        // Bots now has its own collapsible group above Pinned.
        assert!(!live_visible.contains(&Page::Bots));
        assert!(super::bots::show_group(true, true, false));
        assert!(!super::bots::show_group(false, true, false));
        assert!(!super::bots::show_group(true, false, false));
        assert!(super::bots::show_group(true, false, true));
        for page in SIDEBAR_PAGES {
            assert!(!show_top_nav_page(page, false, true, false, false, page));
            assert_eq!(
                show_top_nav_page(page, true, true, false, true, page),
                matches!(
                    page,
                    Page::Overview
                        | Page::Artifacts
                        | Page::Routines
                        | Page::Marketplace
                        | Page::Usage
                )
            );
        }

        let demo_visible: Vec<Page> = SIDEBAR_PAGES
            .into_iter()
            .filter(|&page| show_top_nav_page(page, true, false, true, false, Page::Chat))
            .collect();
        assert_eq!(
            demo_visible,
            vec![
                Page::Overview,
                Page::Artifacts,
                Page::Routines,
                Page::Marketplace,
                Page::Usage,
            ]
        );
        assert!(show_top_nav_page(
            Page::RemoteDesktop,
            true,
            false,
            true,
            false,
            Page::RemoteDesktop,
        ));
        assert!(show_top_nav_page(
            Page::RemoteDesktop,
            true,
            true,
            false,
            false,
            Page::RemoteDesktop,
        ));
        assert!(!show_top_nav_page(
            Page::RemoteDesktop,
            true,
            false,
            false,
            false,
            Page::RemoteDesktop,
        ));
    }

    #[test]
    fn account_and_host_menu_entries_respect_live_demo_isolated_and_remote_modes() {
        assert_eq!(
            account_menu_entries(true, false, false),
            AccountMenuEntries {
                add_host: true,
                remote_desktop: true,
                settings: true,
                shortcuts: true,
                auth: true,
            }
        );
        assert_eq!(
            account_menu_entries(false, true, false),
            AccountMenuEntries {
                add_host: true,
                remote_desktop: true,
                settings: true,
                shortcuts: true,
                auth: true,
            }
        );
        assert_eq!(
            account_menu_entries(false, false, false),
            AccountMenuEntries {
                add_host: false,
                remote_desktop: false,
                settings: true,
                shortcuts: true,
                auth: true,
            }
        );
        assert_eq!(
            account_menu_entries(true, false, true),
            AccountMenuEntries {
                add_host: false,
                remote_desktop: false,
                settings: false,
                shortcuts: true,
                auth: false,
            }
        );

        assert!(show_host_menu_add(true, false, false));
        assert!(show_host_menu_add(false, true, false));
        assert!(!show_host_menu_add(false, false, false));
        assert!(!show_host_menu_add(true, false, true));
    }

    #[test]
    fn overview_badge_includes_live_unread_inbox_and_uncovered_tasks_without_changing_demo() {
        assert_eq!(overview_badge_count(true, 0, 0, 0), 0);
        assert_eq!(overview_badge_count(true, 1, 0, 0), 1);
        assert_eq!(overview_badge_count(true, 1, 3, 0), 4);
        assert_eq!(overview_badge_count(true, 1, 3, 2), 6);
        assert_eq!(overview_badge_count(false, 2, 5, 3), 2);
    }

    #[test]
    fn no_project_cannot_be_pinned_locally() {
        let mut sidebar = super::SidebarState::default();
        sidebar.toggle_project_pinned("");
        sidebar.toggle_project_pinned("   ");
        assert!(sidebar.pinned_projects.is_empty());
        sidebar.toggle_project_pinned("/repo/a");
        assert_eq!(sidebar.pinned_projects, vec!["/repo/a"]);
    }

    #[test]
    fn project_task_stats_groups_non_pinned_tasks_once_without_duplicating_pinned() {
        let make = |id: &'static str,
                    project_path: Option<&'static str>,
                    active: bool,
                    needs_you: bool,
                    pinned: bool,
                    unread: bool| crate::tasks_live::SidebarTask {
            id,
            project_path,
            title: id,
            workflow_name: "Flow",
            active,
            running: active && !needs_you,
            needs_you,
            error: false,
            pinned,
            unread,
            step_done: 0,
            step_total: 1,
            created_at: 1,
            updated_at: 2,
        };
        let tasks = [
            make("t-wait", Some("/repo/a"), true, true, false, false),
            make("t-run", Some("/repo/a"), true, false, false, true),
            make("t-pinned", Some("/repo/a"), true, true, true, true),
            make("t-other", Some("/repo/b"), false, false, false, true),
            make("t-none", None, true, true, false, true),
        ];
        let mut live = crate::host::live::Live::default();
        live.projects = serde_json::from_value(serde_json::json!([
            {"path": "/repo/a", "name": "A", "missing": false},
            {"path": "/repo/b", "name": "B", "missing": false}
        ]))
        .unwrap();
        let grouped =
            super::rows::project_rows(Some(&live), &[], &[], &[], &Default::default(), &tasks)
                .folders;
        assert_eq!(grouped.len(), 3);
        assert!(grouped[""].tasks.is_empty());
        let a = grouped["/repo/a"].stats;
        assert_eq!((a.waiting, a.running, a.unread), (1, 1, 1));
        let b = grouped["/repo/b"].stats;
        assert_eq!((b.waiting, b.running, b.unread), (0, 0, 1));
    }

    #[test]
    fn project_sort_mode_wire_round_trip_and_reconcile_match_upstream() {
        use super::ProjectSortMode;
        assert_eq!(
            ProjectSortMode::from_wire("activity"),
            ProjectSortMode::Activity
        );
        assert_eq!(
            ProjectSortMode::from_wire("manual"),
            ProjectSortMode::Manual
        );
        assert_eq!(ProjectSortMode::from_wire("bogus"), ProjectSortMode::Manual);
        assert_eq!(ProjectSortMode::Manual.as_wire(), "manual");
        assert_eq!(ProjectSortMode::Activity.as_wire(), "activity");
        assert_eq!(ProjectSortMode::Manual.toggle(), ProjectSortMode::Activity);
        assert_eq!(ProjectSortMode::Activity.toggle(), ProjectSortMode::Manual);

        // Pre-sync local Activity preference migrates to settings when settings still say Manual.
        assert_eq!(
            ProjectSortMode::reconcile_preference(
                ProjectSortMode::Manual,
                Some(ProjectSortMode::Activity),
                false,
            ),
            (ProjectSortMode::Activity, true)
        );
        // Once synced, settings is authoritative.
        assert_eq!(
            ProjectSortMode::reconcile_preference(
                ProjectSortMode::Manual,
                Some(ProjectSortMode::Activity),
                true,
            ),
            (ProjectSortMode::Manual, false)
        );
        assert_eq!(
            ProjectSortMode::reconcile_preference(
                ProjectSortMode::Activity,
                Some(ProjectSortMode::Manual),
                false,
            ),
            (ProjectSortMode::Activity, false)
        );
    }

    #[test]
    fn session_pr_badge_uses_live_slot_prs_and_suppresses_demo_branch_fallback() {
        use super::rows::{
            SessionPrState, SessionPullRequest, pr_badge_aria_label, summarize_session_prs,
        };
        use crate::ui::Theme;

        let mut session = crate::Session::new(String::new(), "PR row", "CodexMark", vec![]);
        session.branch = true;
        assert!(session.live.prs().is_empty());
        assert!(summarize_session_prs(session.live.prs()).is_none());

        session.live.set_test_prs(vec![
            SessionPullRequest {
                url: "https://github.com/octo/kettu/pull/91".into(),
                owner: "octo".into(),
                repo: "kettu".into(),
                number: 91,
                state: Some(SessionPrState::Draft),
                failing: false,
            },
            SessionPullRequest {
                url: "https://github.com/octo/kettu/pull/92".into(),
                owner: "octo".into(),
                repo: "kettu".into(),
                number: 92,
                state: Some(SessionPrState::Open),
                failing: true,
            },
        ]);
        let has_pr_badge = !session.live.prs().is_empty();
        assert!(has_pr_badge);
        assert!(!(session.branch && !has_pr_badge));

        let summary = summarize_session_prs(session.live.prs()).expect("summary");
        assert_eq!(summary.top_state, Some(SessionPrState::Open));
        assert_eq!(summary.count, 2);
        assert_eq!(summary.failing_count, 1);

        let zh = Theme {
            dark: true,
            zh: true,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        assert_eq!(pr_badge_aria_label(&summary, zh), "2 个 PR，1 个检查失败");
    }
}
