//! Build presentation order from stable session indices. Sidebar actions,
//! split panes and the host all keep their original session IDs.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use gpui::{Context, Div, Hsla, Role, SharedString, Stateful, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

use super::{
    FolderStats, SessionSortMode,
    children::SessionHierarchy,
    projects::{LivePinnedSort, ProjectGroup, ProjectMeta},
    session_is_running,
};
use crate::{
    Session, Workbench,
    host::live::{
        Live,
        projects::{Project, compare_path_key},
    },
    reminders_live::{
        ReminderStatus, SessionReminder, format_reminder_time, local_offset_at, now_millis,
    },
    tasks_live::SidebarTask,
    ui::{Theme, icon, row},
};

// Replacing one session with a "Show 1 more" row would save no space.
const ROWS_SHOWN: usize = 5;
const MIN_HIDDEN: usize = 2;

pub(super) struct ProjectRows<'a> {
    pub pinned_projects: Vec<&'a str>,
    pub unpinned_projects: Vec<&'a str>,
    pub pinned_sessions: Vec<usize>,
    pub folders: HashMap<&'a str, ProjectFolder<'a>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StatusFilter {
    Running,
    Waiting,
    Unread,
}

impl StatusFilter {
    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Running => t.tr("Running", "运行中"),
            Self::Waiting => t.tr("Needs you", "等你处理"),
            Self::Unread => t.tr("Unread", "未读"),
        }
    }

    fn matches(self, stats: FolderStats) -> bool {
        match self {
            Self::Running => stats.running > 0,
            Self::Waiting => stats.waiting > 0,
            Self::Unread => stats.unread > 0,
        }
    }
}

pub(super) fn matches_tree(
    root: &Session,
    descendants: super::children::DescendantStats,
    filters: &[StatusFilter],
) -> bool {
    if filters.is_empty() {
        return true;
    }
    let mut stats = FolderStats::default();
    stats.record_tree(root, descendants);
    filters.iter().any(|filter| filter.matches(stats))
}

pub(super) fn matches_task(task: &SidebarTask<'_>, filters: &[StatusFilter]) -> bool {
    filters.is_empty()
        || filters.iter().any(|filter| match filter {
            StatusFilter::Running => task.active && task.running,
            StatusFilter::Waiting => task.active && (task.needs_you || task.error),
            StatusFilter::Unread => task.unread,
        })
}

impl ProjectRows<'_> {
    pub(super) fn project_count(&self) -> usize {
        self.pinned_projects.len()
            + self
                .unpinned_projects
                .iter()
                .filter(|p| !p.trim().is_empty())
                .count()
    }

    pub(super) fn filter(
        &mut self,
        filters: &[StatusFilter],
        sessions: &[Session],
        hierarchy: &SessionHierarchy,
    ) {
        if filters.is_empty() {
            return;
        }
        // As in sidebar-view.ts, a matching descendant keeps its parent tree visible.
        let keep = |&id: &usize| matches_tree(&sessions[id], hierarchy.stats_of(id), filters);
        self.pinned_sessions.retain(keep);
        self.folders.retain(|_, folder| {
            folder.sessions.retain(keep);
            folder.tasks.retain(|task| matches_task(task, filters));
            folder.stats = FolderStats::default();
            for &id in &folder.sessions {
                folder
                    .stats
                    .record_tree(&sessions[id], hierarchy.stats_of(id));
            }
            for task in &folder.tasks {
                folder.stats.record_task(task);
            }
            !folder.sessions.is_empty() || !folder.tasks.is_empty()
        });
        self.pinned_projects
            .retain(|key| self.folders.contains_key(key));
        self.unpinned_projects
            .retain(|key| self.folders.contains_key(key));
    }
}

#[derive(Default)]
pub(super) struct ProjectFolder<'a> {
    pub live_project: Option<&'a Project>,
    pub sessions: Vec<usize>,
    pub tasks: Vec<SidebarTask<'a>>,
    pub stats: FolderStats,
}

pub(super) struct GroupedProjects<'a> {
    pub group: &'a ProjectGroup,
    pub projects: Vec<&'a str>,
}

pub(super) struct PartitionedProjects<'a> {
    pub no_project: Option<&'a str>,
    pub grouped: Vec<GroupedProjects<'a>>,
    pub ungrouped: Vec<&'a str>,
}

pub(super) struct ActivityTasks<'a> {
    pub waiting: Vec<SidebarTask<'a>>,
    pub running: Vec<SidebarTask<'a>>,
    pub completed: Vec<SidebarTask<'a>>,
}

pub(super) fn sort_sidebar_tasks(tasks: &mut [SidebarTask<'_>], mode: SessionSortMode) {
    match mode {
        SessionSortMode::Title => {
            tasks.sort_by_cached_key(|task| (task.title.to_lowercase(), task.id));
        }
        SessionSortMode::Created => {
            tasks.sort_by_key(|task| (Reverse((task.created_at, task.updated_at)), task.id));
        }
        SessionSortMode::Activity | SessionSortMode::Custom => {
            tasks.sort_by_key(|task| (Reverse((task.updated_at, task.created_at)), task.id));
        }
    }
}

pub(super) fn pinned_tasks<'a>(
    tasks: &[SidebarTask<'a>],
    mode: LivePinnedSort,
) -> Vec<SidebarTask<'a>> {
    let mut out: Vec<SidebarTask<'a>> = tasks.iter().copied().filter(|task| task.pinned).collect();
    let sort_mode = match mode {
        LivePinnedSort::Pin | LivePinnedSort::Custom | LivePinnedSort::Activity => {
            SessionSortMode::Activity
        }
        LivePinnedSort::Created => SessionSortMode::Created,
        LivePinnedSort::Name => SessionSortMode::Title,
    };
    sort_sidebar_tasks(&mut out, sort_mode);
    out
}

pub(super) fn activity_tasks<'a>(tasks: &[SidebarTask<'a>]) -> ActivityTasks<'a> {
    let mut waiting = Vec::new();
    let mut running = Vec::new();
    let mut completed = Vec::new();
    for &task in tasks {
        if task.active && (task.needs_you || task.error) {
            waiting.push(task);
        } else if task.active {
            running.push(task);
        } else {
            completed.push(task);
        }
    }
    for bucket in [&mut waiting, &mut running, &mut completed] {
        bucket.sort_by_key(|task: &SidebarTask<'a>| (Reverse(task.updated_at), task.id));
    }
    ActivityTasks {
        waiting,
        running,
        completed,
    }
}

/// Apply persisted host project order for Manual mode while keeping No project first.
pub(super) fn order_manual_projects(
    projects: &mut [&str],
    meta_by_path: &HashMap<String, ProjectMeta>,
) {
    projects.sort_by_key(|&path| {
        if path.trim().is_empty() {
            return (0u8, 0usize);
        }
        match meta_by_path.get(path).and_then(|meta| meta.order) {
            Some(order) => (1u8, order),
            None => (2u8, usize::MAX),
        }
    });
}

/// Apply Activity sort order for unpinned folders while keeping No project first.
pub(super) fn order_activity_projects<'a>(
    projects: &mut [&'a str],
    meta_by_path: &HashMap<String, ProjectMeta>,
    mut stats_of: impl FnMut(&'a str) -> FolderStats,
) {
    projects.sort_by_cached_key(|&path| {
        let is_project = !path.trim().is_empty();
        let stats = stats_of(path);
        let last_activity = meta_by_path.get(path).and_then(|m| m.last_activity_at);
        (
            is_project,
            Reverse((stats.waiting, stats.running, stats.unread, last_activity)),
        )
    });
}

/// Apply persisted host pinned-project order while keeping unlisted entries in pin-time order.
pub(super) fn order_pinned_projects(projects: &mut [&str], pinned_order: &[String]) {
    if pinned_order.is_empty() || projects.len() < 2 {
        return;
    }
    let mut positions = HashMap::with_capacity(pinned_order.len());
    for (i, key) in pinned_order.iter().enumerate() {
        positions.entry(key.as_str()).or_insert(i);
    }
    projects.sort_by_cached_key(|&path| positions.get(path).copied().unwrap_or(usize::MAX));
}

/// Partition unpinned projects into the built-in No project folder (always first),
/// named groups in display order, and remaining ungrouped projects (including orphan IDs).
pub(super) fn partition_projects_by_group<'a>(
    projects: &[&'a str],
    groups: &'a [ProjectGroup],
    meta_by_path: &HashMap<String, ProjectMeta>,
) -> PartitionedProjects<'a> {
    let mut no_project = None;
    let mut index_by_id: HashMap<&str, usize> = HashMap::with_capacity(groups.len());
    let mut grouped: Vec<GroupedProjects<'a>> = Vec::with_capacity(groups.len());
    for (idx, group) in groups.iter().enumerate() {
        index_by_id.insert(group.id.as_str(), idx);
        grouped.push(GroupedProjects {
            group,
            projects: Vec::new(),
        });
    }
    let mut ungrouped = Vec::new();
    for &path in projects {
        if path.trim().is_empty() {
            if no_project.is_none() {
                no_project = Some(path);
            }
        } else if let Some(group_id) = meta_by_path.get(path).and_then(|m| m.group_id.as_deref())
            && let Some(&bucket) = index_by_id.get(group_id)
        {
            grouped[bucket].projects.push(path);
        } else {
            ungrouped.push(path);
        }
    }
    PartitionedProjects {
        no_project,
        grouped,
        ungrouped,
    }
}

pub(super) fn globally_pinned(session: &Session) -> bool {
    session.pinned && session.live.project_pinned_at.is_none()
}

/// Live projects exist independently of their sessions. The built-in No project
/// folder (`""`) is always present at the top of unpinned folders, even before
/// any scratch session exists. A global session pin stays in Pinned even when
/// its project moves there too.
pub(super) fn project_rows<'a>(
    live: Option<&'a Live>,
    local_pins: &'a [String],
    sessions: &'a [Session],
    ids: &[usize],
    hierarchy: &SessionHierarchy,
    tasks: &[SidebarTask<'a>],
) -> ProjectRows<'a> {
    let mut pinned = Vec::new();
    let mut unpinned_projects = vec![""];
    let mut pinned_sessions = Vec::new();
    let project_count = live.map_or(0, |host| host.projects.len());
    let mut folders = HashMap::with_capacity(project_count + 1);
    folders.insert("", ProjectFolder::default());
    // Live::project uses the first equivalent host path. Session and task
    // membership still use exact keys, even when two paths share a name.
    let mut projects_by_key = HashMap::with_capacity(project_count);
    if let Some(live) = live {
        for project in &live.projects {
            let path = project.path.as_str();
            if path.trim().is_empty() {
                continue;
            }
            let first = *projects_by_key
                .entry(compare_path_key(path))
                .or_insert(project);
            folders.entry(path).or_default().live_project = Some(first);
            if let Some(at) = project.pinned_at() {
                pinned.push((at, path));
            } else {
                unpinned_projects.push(path);
            }
        }
    }
    let local: HashSet<&str> = local_pins
        .iter()
        .map(String::as_str)
        .filter(|path| live.is_none() && !path.trim().is_empty())
        .collect();
    for &id in ids {
        let session = &sessions[id];
        let path = session.project.as_str();
        let local_pin = local.contains(path);
        if globally_pinned(session) && !local_pin {
            pinned_sessions.push(id);
            continue;
        }
        if !path.is_empty() && path.trim().is_empty() {
            continue;
        }
        let folder = folders.entry(path).or_insert_with(|| {
            if !local_pin {
                unpinned_projects.push(path);
            }
            ProjectFolder {
                live_project: live
                    .and_then(|_| projects_by_key.get(&compare_path_key(path)).copied()),
                ..Default::default()
            }
        });
        // A nested row belongs to the same folder as its visible root. Use
        // the root's rollup once, so global pins also take their children.
        if !hierarchy.is_nested(id) {
            folder.sessions.push(id);
            folder.stats.record_tree(session, hierarchy.stats_of(id));
        }
    }
    for &task in tasks {
        if !task.pinned
            && let Some(path) = task.project_path
            && let Some(folder) = folders.get_mut(path)
            && folder.live_project.is_some()
        {
            folder.tasks.push(task);
            folder.stats.record_task(&task);
        }
    }
    let pinned_projects = if live.is_some() {
        pinned.sort_unstable();
        pinned.into_iter().map(|(_, path)| path).collect()
    } else {
        local_pins
            .iter()
            .map(String::as_str)
            .filter(|path| !path.trim().is_empty() && folders.contains_key(path))
            .collect()
    };
    ProjectRows {
        pinned_projects,
        unpinned_projects,
        pinned_sessions,
        folders,
    }
}

/// Folders and Activity count sessions. The Overview badge counts requests.
pub(super) fn visible_rows(sessions: &[Session]) -> (Vec<usize>, FolderStats, usize) {
    let mut ids = Vec::new();
    let mut stats = FolderStats::default();
    let mut approvals = 0;
    for (id, session) in sessions.iter().enumerate() {
        if !session.session_available() || session.is_draft() || !session.live.source.listed() {
            continue;
        }
        ids.push(id);
        stats.record(session);
        // Avoid walking long histories on every streamed token.
        if session.live.permissions > 0 {
            approvals += session.live.permissions;
        } else if session.waiting {
            approvals += session
                .messages
                .iter()
                .filter(|entry| entry.pending())
                .count();
        }
    }
    (ids, stats, approvals)
}

pub(super) fn badge_text(waiting: usize) -> String {
    if waiting > 99 {
        "99+".into()
    } else {
        waiting.to_string()
    }
}

fn timestamps(session: &Session) -> (Option<i128>, Option<i128>) {
    let created = session
        .started_at
        .map(|time| time.unix_timestamp_nanos().div_euclid(1_000_000));
    // Locally created sessions have a first-send time but no host summary yet.
    (
        session.host_info.updated_at.map(i128::from).or(created),
        created,
    )
}

/// Equivalent to session-pin.ts for the modes exposed here. The example
/// sessions' construction times are incidental, so keep their authored order.
pub(super) fn sort_rows(
    ids: &mut [usize],
    sessions: &[Session],
    mode: SessionSortMode,
    demo: bool,
) {
    sort_rows_with_order(ids, sessions, mode, &[], demo);
}

pub(super) fn sort_rows_with_order(
    ids: &mut [usize],
    sessions: &[Session],
    mode: SessionSortMode,
    custom_order: &[String],
    demo: bool,
) {
    match mode {
        SessionSortMode::Title => ids.sort_by_cached_key(|&id| sessions[id].title.to_lowercase()),
        SessionSortMode::Created if !demo => ids.sort_by_key(|&id| {
            let (updated, created) = timestamps(&sessions[id]);
            (Reverse((created, updated)), id)
        }),
        SessionSortMode::Activity | SessionSortMode::Custom if !demo => {
            ids.sort_by_key(|&id| (Reverse(timestamps(&sessions[id])), id))
        }
        SessionSortMode::Activity | SessionSortMode::Created | SessionSortMode::Custom => {}
    }
    if ids
        .iter()
        .any(|&id| sessions[id].live.project_pinned_at.is_some())
    {
        // Stable sort leaves the selected order intact below project-scoped pins.
        ids.sort_by_key(|&id| {
            let slot = &sessions[id].live;
            let at = slot.project_pinned_at;
            (at.is_none(), at, at.and(slot.session_key()))
        });
    }
    if mode == SessionSortMode::Custom && !custom_order.is_empty() {
        super::reorder::apply_custom_session_order(ids, sessions, custom_order, true, true);
    }
}

pub(super) fn sort_pinned_rows_with_order(
    ids: &mut [usize],
    sessions: &[Session],
    mode: LivePinnedSort,
    custom_order: &[String],
    demo: bool,
) {
    match mode {
        LivePinnedSort::Pin => {}
        LivePinnedSort::Custom => {
            super::reorder::apply_custom_session_order(ids, sessions, custom_order, false, false);
        }
        LivePinnedSort::Activity => sort_rows(ids, sessions, SessionSortMode::Activity, demo),
        LivePinnedSort::Created => sort_rows(ids, sessions, SessionSortMode::Created, demo),
        LivePinnedSort::Name => sort_rows(ids, sessions, SessionSortMode::Title, demo),
    }
}

/// Activity keeps the status buckets separate. Their tie-breaker is the
/// row ID directly, without the project view's creation-time tie-breaker.
pub(super) fn sort_activity(ids: &mut [usize], sessions: &[Session], demo: bool) {
    if !demo {
        ids.sort_by_key(|&id| (Reverse(timestamps(&sessions[id]).0), id));
    }
}

pub(super) fn in_tail(ids: &[usize], id: usize) -> bool {
    ids.get(ROWS_SHOWN..).is_some_and(|tail| tail.contains(&id))
}

pub(super) fn prioritize_drafts(
    ids: &mut [usize],
    sessions: &[Session],
    hierarchy: &SessionHierarchy,
    mode: SessionSortMode,
) {
    if mode == SessionSortMode::Custom {
        return;
    }
    // Project pins stay first. Preserve the user's sort within each group.
    let drafted =
        |id: usize| !sessions[id].draft.trim().is_empty() || hierarchy.stats_of(id).has_draft;
    if ids.iter().any(|&id| drafted(id)) {
        ids.sort_by_key(|&id| {
            if sessions[id].live.project_pinned_at.is_some() {
                0
            } else if drafted(id) {
                1
            } else {
                2
            }
        });
    }
}

/// Returns whether the folder needs a Show more / Show less button.
pub(super) fn limit_project_rows(
    ids: &mut Vec<usize>,
    sessions: &[Session],
    active: Option<usize>,
    hierarchy: &SessionHierarchy,
    all_shown: bool,
) -> bool {
    // Opening a row at the end of an expanded list must not hide "Show less".
    let active = active.filter(|_| !all_shown);
    limit_rows_keeping(ids, sessions, active, all_shown, |id| {
        let stats = hierarchy.stats_of(id);
        stats.has_active()
            || stats.has_draft
            || active.is_some_and(|selected| {
                stats.total_children > 0 && hierarchy.contains_descendant(id, selected)
            })
    })
}

#[cfg(test)]
fn limit_rows(ids: &mut Vec<usize>, sessions: &[Session], active: Option<usize>) {
    limit_rows_keeping(ids, sessions, active, false, |_| false);
}

/// Match sidebar-drafts.ts::limitSidebarRows / keepInSight. Limiting a
/// folder must never put a request, active run, visible chat or draft out of reach.
fn limit_rows_keeping(
    ids: &mut Vec<usize>,
    sessions: &[Session],
    active: Option<usize>,
    all_shown: bool,
    keep: impl Fn(usize) -> bool,
) -> bool {
    let must_show = |id: usize| {
        let session = &sessions[id];
        Some(id) == active
            || session.live.project_pinned_at.is_some()
            || session.waiting
            || session_is_running(session)
            || !session.draft.trim().is_empty()
            || keep(id)
    };
    if ids.len() < ROWS_SHOWN + MIN_HIDDEN
        || ids[ROWS_SHOWN..]
            .iter()
            .filter(|&&id| !must_show(id))
            .nth(MIN_HIDDEN - 1)
            .is_none()
    {
        return false;
    }
    if !all_shown {
        let mut position = 0;
        ids.retain(|&id| {
            position += 1;
            position <= ROWS_SHOWN || must_show(id)
        });
    }
    true
}

// Maximum PR entries listed inside a multi-PR badge tooltip, mirroring upstream `pr-badge.tsx`.
const PR_BADGE_LISTED: usize = 8;
const MAX_SESSION_PRS: usize = 32;

/// Pull request lifecycle state shown on sidebar session rows, matching upstream `pr-badge.tsx`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SessionPrState {
    Open,
    Draft,
    Merged,
    Closed,
}

/// Sanitized GitHub pull request attached to a sidebar session row (from `SessionSummary.prs`
/// or legacy `SessionSummary.pr`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionPullRequest {
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    #[serde(default)]
    pub state: Option<SessionPrState>,
    #[serde(default)]
    pub failing: bool,
}

/// Deduplicates and bounds incoming session PR records while preserving wire order.
pub(crate) fn normalize_session_prs(prs: Vec<SessionPullRequest>) -> Vec<SessionPullRequest> {
    let mut out = Vec::with_capacity(prs.len().min(MAX_SESSION_PRS));
    let mut seen = HashSet::new();
    for pr in prs {
        if out.len() >= MAX_SESSION_PRS {
            break;
        }
        if pr.number == 0
            || pr.url.is_empty()
            || pr.owner.is_empty()
            || pr.repo.is_empty()
            || !seen.insert(pr.url.clone())
        {
            continue;
        }
        out.push(pr);
    }
    out
}

/// Aggregate summary for rendering a session row's PR status badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrBadgeSummary {
    /// Highest-priority state (`open > draft > merged > closed`), so purple means every PR merged.
    pub top_state: Option<SessionPrState>,
    pub count: usize,
    pub failing_count: usize,
    /// Set when every PR shares the same known state.
    pub single_state: Option<SessionPrState>,
}

const PR_STATE_ORDER: [SessionPrState; 4] = [
    SessionPrState::Open,
    SessionPrState::Draft,
    SessionPrState::Merged,
    SessionPrState::Closed,
];

/// Computes the aggregate PR badge summary for a session's pull requests.
pub(crate) fn summarize_session_prs(prs: &[SessionPullRequest]) -> Option<PrBadgeSummary> {
    if prs.is_empty() {
        return None;
    }
    let top_state = PR_STATE_ORDER
        .iter()
        .copied()
        .find(|&state| prs.iter().any(|pr| pr.state == Some(state)));
    let failing_count = prs.iter().filter(|pr| pr.failing).count();
    let first_state = prs[0].state;
    let single_state = first_state.filter(|&s| prs.iter().all(|pr| pr.state == Some(s)));
    Some(PrBadgeSummary {
        top_state,
        count: prs.len(),
        failing_count,
        single_state,
    })
}

/// Converts a legacy single `summary.pr` entry (`{ number, state, url }`) into a canonical
/// `SessionPullRequest`, mirroring upstream `session-prs.ts`.
pub(crate) fn parse_legacy_session_pr(
    number: u64,
    state: Option<SessionPrState>,
    url: &str,
) -> Option<SessionPullRequest> {
    if number == 0 {
        return None;
    }
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    let segment = parts.next()?;
    let num_str = parts.next()?;
    if parts.next().is_some() || segment != "pull" {
        return None;
    }
    let valid_slug = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_slug(owner) || !valid_slug(repo) || num_str.parse::<u64>().ok() != Some(number) {
        return None;
    }
    Some(SessionPullRequest {
        url: format!("https://github.com/{owner}/{repo}/pull/{number}"),
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        number,
        state,
        failing: false,
    })
}

pub(crate) fn pr_state_label(state: SessionPrState, t: Theme) -> &'static str {
    match state {
        SessionPrState::Open => t.tr("Open", "开放中"),
        SessionPrState::Draft => t.tr("Draft", "草稿"),
        SessionPrState::Merged => t.tr("Merged", "已合并"),
        SessionPrState::Closed => t.tr("Closed", "已关闭"),
    }
}

pub(crate) fn pr_badge_color(state: Option<SessionPrState>, t: Theme) -> Hsla {
    match state {
        Some(SessionPrState::Open) => t.c("success"),
        Some(SessionPrState::Draft) => t.c("shell-faint"),
        Some(SessionPrState::Merged) => t.c("project-icon-purple"),
        Some(SessionPrState::Closed) => t.c("danger"),
        None => t.c("shell-faint"),
    }
}

/// Accessible label for the sidebar PR status badge, matching upstream `useBadgeLabel`.
pub(crate) fn pr_badge_aria_label(summary: &PrBadgeSummary, t: Theme) -> String {
    let mut parts = Vec::new();
    if t.zh {
        parts.push(format!("{} 个 PR", summary.count));
    } else if summary.count == 1 {
        parts.push("1 PR".to_owned());
    } else {
        parts.push(format!("{} PRs", summary.count));
    }
    if let Some(state) = summary.single_state {
        let label = pr_state_label(state, t);
        if summary.count == 1 {
            parts.push(label.to_owned());
        } else if t.zh {
            parts.push(format!("全部{label}"));
        } else {
            parts.push(format!("all {}", label.to_ascii_lowercase()));
        }
    }
    if summary.failing_count > 0 {
        if t.zh {
            parts.push(format!("{} 个检查失败", summary.failing_count));
        } else {
            parts.push(format!("{} failing", summary.failing_count));
        }
    }
    parts.join(if t.zh { "，" } else { ", " })
}

/// Concise tooltip listing the PR or up to `PR_BADGE_LISTED` PRs with status and failing flag.
pub(crate) fn pr_badge_tooltip(
    prs: &[SessionPullRequest],
    summary: &PrBadgeSummary,
    t: Theme,
) -> String {
    if prs.len() == 1 {
        let pr = &prs[0];
        let mut parts = vec![format!("#{}", pr.number)];
        if let Some(state) = pr.state {
            parts.push(pr_state_label(state, t).to_owned());
        }
        if pr.failing {
            parts.push(t.tr("Checks failing", "检查失败").to_owned());
        }
        return parts.join(" · ");
    }
    let multi_repo = prs.first().is_some_and(|first| {
        prs.iter().skip(1).any(|pr| {
            !pr.owner.eq_ignore_ascii_case(&first.owner)
                || !pr.repo.eq_ignore_ascii_case(&first.repo)
        })
    });
    let mut lines = vec![pr_badge_aria_label(summary, t)];
    for pr in prs.iter().take(PR_BADGE_LISTED) {
        let mut line = if multi_repo {
            format!("{}/{}#{}", pr.owner, pr.repo, pr.number)
        } else {
            format!("#{}", pr.number)
        };
        if let Some(state) = pr.state {
            line.push_str(" · ");
            line.push_str(pr_state_label(state, t));
        }
        if pr.failing {
            line.push_str(" · ");
            line.push_str(t.tr("Failing", "失败"));
        }
        lines.push(line);
    }
    if prs.len() > PR_BADGE_LISTED {
        let rest = prs.len() - PR_BADGE_LISTED;
        lines.push(if t.zh {
            format!("另有 {rest} 个 PR，在面板查看")
        } else {
            format!("+{rest} more in Board")
        });
    }
    lines.join("\n")
}

/// Renders the sidebar session row's GitHub PR status badge (status-colored PR icon,
/// failing-check danger dot, multi-PR tabular count, tooltip, and click handler).
pub(crate) fn render_session_pr_badge(
    id: SharedString,
    prs: &[SessionPullRequest],
    t: Theme,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    cx: &mut Context<Workbench>,
) -> Option<Stateful<Div>> {
    let summary = summarize_session_prs(prs)?;
    let color = pr_badge_color(summary.top_state, t);
    let aria = SharedString::from(pr_badge_aria_label(&summary, t));
    let tip = SharedString::from(pr_badge_tooltip(prs, &summary, t));
    let chip = t.c("shell-chip");

    Some(
        row()
            .id(id)
            .role(Role::Button)
            .aria_label(aria)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .relative()
            .h(px(20.))
            .px(px(3.))
            .gap(px(3.))
            .rounded(px(5.))
            .flex_shrink_0()
            .cursor_pointer()
            .focusable()
            .tab_stop(false)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .hover(move |s| s.bg(chip))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .child(icon("GitPullRequestIcon", 13., color))
            .when(summary.failing_count > 0, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .left(px(11.))
                        .size(px(6.))
                        .rounded_full()
                        .bg(t.c("danger"))
                        .border_1()
                        .border_color(t.c("bg-sidebar")),
                )
            })
            .when(summary.count > 1, |el| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-faint"))
                        .child(summary.count.to_string()),
                )
            }),
    )
}

pub(crate) fn reminder_badge_tooltip(
    reminder: &SessionReminder,
    now_ms: i64,
    offset: crate::reminders_live::OffsetAt,
    t: Theme,
) -> String {
    let when = format_reminder_time(reminder.at, now_ms, offset, t.zh);
    let head = if t.zh {
        format!("{when} 提醒")
    } else {
        format!("Reminder: {when}")
    };
    match reminder.note.as_deref() {
        Some(note) if !note.is_empty() => format!("{head}\n{note}"),
        _ => head,
    }
}

pub(crate) fn reminder_badge_aria_label(
    reminder: &SessionReminder,
    now_ms: i64,
    offset: crate::reminders_live::OffsetAt,
    t: Theme,
) -> String {
    let when = format_reminder_time(reminder.at, now_ms, offset, t.zh);
    match (reminder.status, t.zh) {
        (ReminderStatus::Due, true) => format!("提醒已到点：{when}"),
        (ReminderStatus::Due, false) => format!("Reminder due: {when}"),
        (_, true) => format!("{when} 提醒"),
        (_, false) => format!("Reminder: {when}"),
    }
}

/// Renders a pending or due session reminder indicator on a sidebar session row.
pub(crate) fn render_session_reminder_badge(
    id: SharedString,
    reminder: &SessionReminder,
    t: Theme,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let now_ms = now_millis();
    let offset = local_offset_at;
    let is_due = reminder.status == ReminderStatus::Due;
    let color = if is_due {
        t.c("attention-dot")
    } else {
        t.c("shell-muted")
    };
    let aria = SharedString::from(reminder_badge_aria_label(reminder, now_ms, offset, t));
    let tip = SharedString::from(reminder_badge_tooltip(reminder, now_ms, offset, t));
    let chip = t.c("shell-chip");

    row()
        .id(id)
        .role(Role::Button)
        .aria_label(aria)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .relative()
        .h(px(20.))
        .px(px(3.))
        .rounded(px(5.))
        .flex_shrink_0()
        .cursor_pointer()
        .focusable()
        .tab_stop(false)
        .focus_visible(|s| s.bg(t.c("control-on-tint")))
        .hover(move |s| s.bg(chip))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            on_click(this, window, cx);
        }))
        .child(icon("Clock01Icon", 13., color))
        .when(is_due, |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(1.))
                    .size(px(5.5))
                    .rounded_full()
                    .bg(t.c("attention-dot"))
                    .border_1()
                    .border_color(t.c("bg-sidebar")),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message};

    fn chat(title: &str, created: i64, updated: Option<i64>) -> Session {
        let mut session = Session::new(
            String::new(),
            title,
            FAKE_AGENT,
            vec![Message::User("hello".into())],
        );
        session.started_at = Some(
            time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(created) * 1_000_000)
                .unwrap(),
        );
        session.host_info.updated_at = updated;
        session
    }

    fn permission(approved: Option<bool>) -> Message {
        Message::Permission {
            title: "Review".into(),
            detail: String::new(),
            approved,
        }
    }

    #[test]
    fn empty_live_projects_use_the_host_pin_order_without_local_pins() {
        let mut live = Live::default();
        for (path, at) in [
            ("/z", Some(9)),
            ("/ordinary", None),
            ("/earliest", Some(0)),
            ("/a", Some(9)),
        ] {
            live.projects.push(
                serde_json::from_value(serde_json::json!({
                    "path":path, "name":path, "missing":at == Some(0), "pinnedAt":at
                }))
                .unwrap(),
            );
        }
        let local = ["/ordinary".into(), String::new()];
        let rows = project_rows(Some(&live), &local, &[], &[], &Default::default(), &[]);
        assert_eq!(rows.pinned_projects, ["/earliest", "/a", "/z"]);
        assert_eq!(rows.unpinned_projects, ["", "/ordinary"]);
        assert!(rows.pinned_sessions.is_empty());

        let empty_pins = [String::new()];
        let empty_rows = project_rows(None, &empty_pins, &[], &[], &Default::default(), &[]);
        assert!(empty_rows.pinned_projects.is_empty());
        assert_eq!(empty_rows.unpinned_projects, [""]);
    }

    #[test]
    fn global_and_project_session_pins_keep_their_scope_when_the_folder_moves() {
        let mut sessions = [
            chat("Global", 1, None),
            chat("Active", 9, None),
            chat("Earlier pin", 2, None),
            chat("Later pin", 3, None),
        ];
        for s in &mut sessions {
            s.project = "/a".into();
        }
        sessions[0].pinned = true;
        for (id, at) in [(2, 4), (3, 5)] {
            sessions[id].pinned = true;
            sessions[id].live.project_pinned_at = Some(at);
        }
        let mut live = Live::default();
        for at in [Some(8), None] {
            live.projects = serde_json::from_value(serde_json::json!([
                {"path":"/a","name":"A","missing":false,"pinnedAt":at}
            ]))
            .unwrap();
            let ids = [0, 1, 2, 3];
            let rows = project_rows(Some(&live), &[], &sessions, &ids, &Default::default(), &[]);
            assert_eq!(rows.pinned_projects.is_empty(), at.is_none());
            let expected_unpinned: Vec<&str> = if at.is_some() {
                vec![""]
            } else {
                vec!["", "/a"]
            };
            assert_eq!(rows.unpinned_projects, expected_unpinned);
            assert_eq!(rows.pinned_sessions, [0]);
            let mut folder = rows.folders["/a"].sessions.clone();
            assert_eq!(folder, [1, 2, 3]);
            for mode in [SessionSortMode::Activity, SessionSortMode::Title] {
                sort_rows(&mut folder, &sessions, mode, false);
                assert_eq!(folder, [2, 3, 1]);
            }
        }
        let local = ["/a".into()];
        let rows = project_rows(None, &local, &sessions, &[0, 1], &Default::default(), &[]);
        assert_eq!(rows.folders["/a"].sessions, [0, 1]);
        assert_eq!(rows.pinned_projects, ["/a"]);
        assert!(rows.pinned_sessions.is_empty());
    }

    #[test]
    fn folder_rollups_follow_visible_roots_and_their_pin_scope() {
        let mut sessions = [
            chat("Pinned", 1, None),
            chat("Pinned child", 2, None),
            chat("Parent", 3, None),
            chat("Child", 4, None),
            chat("Grandchild", 5, None),
            chat("Hidden", 6, None),
        ];
        for (i, parent) in [None, Some("0"), None, Some("2"), Some("3"), None]
            .into_iter()
            .enumerate()
        {
            sessions[i].project = "/a".into();
            sessions[i]
                .live
                .bind_test_hierarchy(&i.to_string(), parent, false);
        }
        sessions[0].pinned = true;
        sessions[1].waiting = true;
        sessions[2].running = true;
        sessions[3].running = true;
        sessions[3].waiting = true;
        sessions[4].unread = true;
        sessions[5].unread = true;

        let ids = [0, 1, 2, 3, 4];
        let tree = SessionHierarchy::build(&sessions, &ids);
        let rows = project_rows(None, &[], &sessions, &ids, &tree, &[]);
        assert_eq!(rows.pinned_sessions, [0]);
        assert_eq!(rows.folders["/a"].sessions, [2]);
        let stats = rows.folders["/a"].stats;
        assert_eq!((stats.waiting, stats.running, stats.unread), (1, 1, 1));

        let local = ["/a".to_owned()];
        let rows = project_rows(None, &local, &sessions, &ids, &tree, &[]);
        assert!(rows.pinned_sessions.is_empty());
        assert_eq!(rows.folders["/a"].sessions, [0, 2]);
        let stats = rows.folders["/a"].stats;
        assert_eq!((stats.waiting, stats.running, stats.unread), (2, 1, 1));
    }

    #[test]
    fn project_filters_respect_pinned_trees_and_task_status() {
        let mut sessions = [
            chat("Parent", 1, None),
            chat("Child", 2, None),
            chat("Idle", 3, None),
        ];
        sessions[0].pinned = true;
        sessions[0].live.bind_test_hierarchy("parent", None, true);
        sessions[1]
            .live
            .bind_test_hierarchy("child", Some("parent"), true);
        sessions[1].unread = true;
        let ids = [0, 1, 2];
        let tree = SessionHierarchy::build(&sessions, &ids);
        let mut rows = project_rows(None, &[], &sessions, &ids, &tree, &[]);
        rows.filter(&[StatusFilter::Unread], &sessions, &tree);
        assert_eq!(rows.pinned_sessions, [0]);
        assert!(rows.unpinned_projects.is_empty());
        let waiting = sample_task("review", Some("/a"), false, true, true, false, 1);
        assert!(matches_task(&waiting, &[StatusFilter::Waiting]));
        assert!(!matches_task(&waiting, &[StatusFilter::Running]));
    }

    #[test]
    fn folder_names_follow_host_path_rules_but_tasks_stay_on_the_exact_key() {
        let mut live = Live::default();
        live.projects = serde_json::from_value(serde_json::json!([
            {"path":"D:/Repo","name":"Project","missing":false},
            {"path":"d:/repo/","name":"Duplicate","missing":false}
        ]))
        .unwrap();
        let mut session = chat("Alias", 1, None);
        session.project = r"d:\repo".into();
        let sessions = [session];
        let tasks = [sample_task(
            "task",
            Some(r"d:\repo"),
            false,
            true,
            true,
            false,
            50,
        )];
        let rows = project_rows(
            Some(&live),
            &[],
            &sessions,
            &[0],
            &Default::default(),
            &tasks,
        );
        for key in ["D:/Repo", "d:/repo/", r"d:\repo"] {
            assert!(std::ptr::eq(
                rows.folders[key].live_project.unwrap(),
                live.project(key).unwrap(),
            ));
        }
        assert!(rows.folders["D:/Repo"].tasks.is_empty());
        assert!(rows.folders["d:/repo/"].tasks.is_empty());
        assert_eq!(rows.folders[r"d:\repo"].tasks, tasks);
        assert_eq!(rows.folders[r"d:\repo"].stats.waiting, 1);
    }

    #[test]
    fn badge_counts_unanswered_requests_once_across_non_archived_chats() {
        let mut chat = chat("Concurrent approvals", 1, None);
        chat.messages.extend([
            permission(None),
            permission(Some(false)),
            permission(None),
            permission(Some(true)),
            permission(None),
        ]);
        chat.waiting = true;
        chat.running = true;
        let (_, stats, approvals) = visible_rows(std::slice::from_ref(&chat));
        assert_eq!((stats.waiting, stats.running, approvals), (1, 0, 3));
        chat.messages[1] = permission(Some(true));
        assert_eq!(visible_rows(std::slice::from_ref(&chat)).2, 2);
        let mut archived = Session::new(
            String::new(),
            "Archived",
            FAKE_AGENT,
            vec![permission(None)],
        );
        archived.archived = true;
        let active = Session::new(String::new(), "New", FAKE_AGENT, vec![permission(None)]);
        let blank = Session::new(String::new(), "Blank", FAKE_AGENT, vec![]);
        let (rows, stats, approvals) = visible_rows(&[chat, archived, active, blank]);
        assert_eq!(rows, [0, 2]);
        assert_eq!((stats.waiting, approvals), (2, 3));
        assert_eq!(badge_text(99), "99");
        assert_eq!(badge_text(100), "99+");
    }

    #[test]
    fn activity_orders_by_update_then_creation_without_reassigning_session_ids() {
        let sessions = [
            chat("first", 10, Some(40)),
            chat("second", 20, Some(40)),
            chat("third", 45, None),
            chat("fourth", 15, Some(50)),
            chat("other folder", 41, Some(70)),
        ];
        let mut group = [0, 1, 2, 3];
        sort_rows(&mut group, &sessions, SessionSortMode::Activity, false);
        assert_eq!(group, [3, 2, 1, 0]);
        assert_eq!(sessions[group[0]].title, "fourth");
        assert_eq!(sessions[0].title, "first");
        sort_activity(&mut group, &sessions, false);
        assert_eq!(group, [3, 2, 0, 1]);
        sort_rows(&mut group, &sessions, SessionSortMode::Title, false);
        assert_eq!(group, [0, 3, 1, 2]);
        sort_rows(&mut group, &sessions, SessionSortMode::Activity, true);
        assert_eq!(group, [0, 3, 1, 2]);
    }

    #[test]
    fn limited_folders_retain_lower_priority_live_rows_in_order() {
        let mut sessions: Vec<_> = (0..11).map(|id| chat("test", id, None)).collect();
        sessions[6].running = true;
        sessions[7].waiting = true;
        sessions[8].draft = "unsent".into();
        let mut ids: Vec<_> = (0..sessions.len()).collect();
        limit_rows(&mut ids, &sessions, Some(10));
        assert_eq!(ids, [0, 1, 2, 3, 4, 6, 7, 8, 10]);

        let mut kept: Vec<_> = (0..sessions.len()).collect();
        limit_rows_keeping(&mut kept, &sessions, None, false, |id| id == 9);
        assert_eq!(kept, [0, 1, 2, 3, 4, 6, 7, 8, 9]);
    }

    #[test]
    fn limited_folders_keep_roots_of_selected_active_and_drafted_children() {
        let mut sessions: Vec<_> = (0..12).map(|id| chat("test", id, None)).collect();
        for (id, session) in sessions.iter_mut().enumerate() {
            let parent = id.checked_sub(9).map(|i| (i + 6).to_string());
            session
                .live
                .bind_test_hierarchy(&id.to_string(), parent.as_deref(), true);
        }
        sessions[10].waiting = true;
        sessions[11].draft = "unsent".into();
        let ids: Vec<_> = (0..sessions.len()).collect();
        let tree = SessionHierarchy::build(&sessions, &ids);
        let rows = project_rows(None, &[], &sessions, &ids, &tree, &[]);
        let mut roots = rows.folders[""].sessions.clone();
        assert!(!limit_project_rows(
            &mut roots,
            &sessions,
            Some(9),
            &tree,
            false
        ));
        assert_eq!(roots, [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        sessions.push(chat("Another idle row", 12, None));
        roots.push(12);
        assert!(limit_project_rows(
            &mut roots,
            &sessions,
            Some(9),
            &tree,
            false
        ));
        assert_eq!(roots, [0, 1, 2, 3, 4, 6, 7, 8]);
    }

    #[test]
    fn project_pins_and_drafts_stay_visible_without_replacing_custom_order() {
        let mut sessions: Vec<_> = (0..10).map(|id| chat("test", id, None)).collect();
        sessions[1].live.project_pinned_at = Some(1);
        sessions[6].draft = "unsent".into();
        sessions[8].draft = "another".into();
        let tree = SessionHierarchy::default();
        let mut ids = vec![1, 0, 2, 3, 4, 5, 6, 7, 8, 9];
        prioritize_drafts(&mut ids, &sessions, &tree, SessionSortMode::Custom);
        assert_eq!(ids, [1, 0, 2, 3, 4, 5, 6, 7, 8, 9]);
        prioritize_drafts(&mut ids, &sessions, &tree, SessionSortMode::Activity);
        assert_eq!(ids, [1, 6, 8, 0, 2, 3, 4, 5, 7, 9]);
        sessions[5].live.project_pinned_at = Some(2);
        assert!(limit_project_rows(
            &mut ids,
            &sessions,
            Some(9),
            &tree,
            false
        ));
        assert_eq!(ids, [1, 6, 8, 0, 2, 5, 9]);
        ids.push(7);
        assert!(limit_project_rows(
            &mut ids,
            &sessions,
            Some(9),
            &tree,
            true
        ));
        assert_eq!(ids, [1, 6, 8, 0, 2, 5, 9, 7]);
    }

    #[test]
    fn groups_partition_and_manual_order_preserve_no_project_and_orphans() {
        let groups = vec![
            ProjectGroup {
                id: "g1".into(),
                name: "AI".into(),
                order: 0,
            },
            ProjectGroup {
                id: "g2".into(),
                name: "Empty".into(),
                order: 1,
            },
        ];
        let mut meta = HashMap::new();
        meta.insert(
            "/a".into(),
            ProjectMeta {
                name: "A".into(),
                group_id: Some("g1".into()),
                order: Some(2),
                ..ProjectMeta::default()
            },
        );
        meta.insert(
            "/b".into(),
            ProjectMeta {
                name: "B".into(),
                group_id: Some("g1".into()),
                order: Some(0),
                ..ProjectMeta::default()
            },
        );
        meta.insert(
            "/orphan".into(),
            ProjectMeta {
                name: "Orphan".into(),
                group_id: Some("deleted".into()),
                order: Some(1),
                ..ProjectMeta::default()
            },
        );

        let mut projects = vec!["/a", "/orphan", "", "/b"];
        order_manual_projects(&mut projects, &meta);
        assert_eq!(projects, ["", "/b", "/orphan", "/a"]);

        let partitioned = partition_projects_by_group(&projects, &groups, &meta);
        assert_eq!(partitioned.no_project, Some(""));
        assert_eq!(partitioned.grouped.len(), 2);
        assert_eq!(partitioned.grouped[0].group.id, "g1");
        assert_eq!(partitioned.grouped[0].projects, ["/b", "/a"]);
        assert_eq!(partitioned.grouped[1].group.id, "g2");
        assert!(partitioned.grouped[1].projects.is_empty());
        assert_eq!(partitioned.ungrouped, ["/orphan"]);

        meta.get_mut("/a").unwrap().last_activity_at = Some(500);
        meta.get_mut("/b").unwrap().last_activity_at = Some(100);
        let mut activity = vec!["/b", "/a", ""];
        order_activity_projects(&mut activity, &meta, |path| match path {
            "/a" => FolderStats {
                waiting: 1,
                ..Default::default()
            },
            "/b" => FolderStats {
                running: 1,
                ..Default::default()
            },
            _ => FolderStats::default(),
        });
        assert_eq!(activity, ["", "/a", "/b"]);
    }

    #[test]
    fn created_sort_orders_by_creation_then_update_and_keeps_project_pins_on_top() {
        let mut sessions = [
            chat("older-updated-later", 10, Some(90)),
            chat("same-created-older-update", 30, Some(40)),
            chat("same-created-newer-update", 30, Some(80)),
            chat("project-pinned-oldest", 5, Some(10)),
        ];
        sessions[3].pinned = true;
        sessions[3].live.project_pinned_at = Some(1);
        let mut ids = [0, 1, 2, 3];
        sort_rows(&mut ids, &sessions, SessionSortMode::Created, false);
        assert_eq!(ids, [3, 2, 1, 0]);
        let mut pinned = [0, 1, 2];
        sort_pinned_rows_with_order(&mut pinned, &sessions, LivePinnedSort::Pin, &[], false);
        assert_eq!(pinned, [0, 1, 2]);
        sort_pinned_rows_with_order(&mut pinned, &sessions, LivePinnedSort::Created, &[], false);
        assert_eq!(pinned, [2, 1, 0]);
    }

    #[test]
    fn pinned_project_order_overrides_pin_time_and_keeps_unlisted_last() {
        let mut pinned = vec!["/a", "/b", "/c"];
        order_pinned_projects(&mut pinned, &["/c".into(), "/a".into()]);
        assert_eq!(pinned, ["/c", "/a", "/b"]);

        let mut pinned = vec!["/b", "/a", "/c", "/d"];
        order_pinned_projects(&mut pinned, &["/d".into(), "/a".into(), "/d".into()]);
        assert_eq!(pinned, ["/d", "/a", "/b", "/c"]);
    }

    fn sample_task<'a>(
        id: &'a str,
        project_path: Option<&'a str>,
        pinned: bool,
        active: bool,
        needs_you: bool,
        error: bool,
        updated_at: i64,
    ) -> SidebarTask<'a> {
        SidebarTask {
            id,
            project_path,
            title: id,
            workflow_name: "Delivery",
            active,
            running: active && !needs_you && !error,
            needs_you,
            error,
            pinned,
            unread: false,
            step_done: 1,
            step_total: 3,
            created_at: updated_at - 10,
            updated_at,
        }
    }

    #[test]
    fn project_tasks_require_exact_authorized_path_and_exclude_pinned() {
        let tasks = [
            sample_task("t-a", Some("/work/app"), false, true, false, false, 200),
            sample_task("t-b", Some("/other/app"), false, true, true, false, 300),
            sample_task("t-pin", Some("/work/app"), true, true, false, true, 400),
            sample_task("t-unauth", None, false, false, false, false, 100),
        ];

        let mut live = Live::default();
        live.projects = serde_json::from_value(serde_json::json!([
            {"path":"/work/app","name":"A","missing":false},
            {"path":"/other/app","name":"B","missing":false}
        ]))
        .unwrap();
        let rows = project_rows(Some(&live), &[], &[], &[], &Default::default(), &tasks);
        let proj_a = &rows.folders["/work/app"].tasks;
        assert_eq!(proj_a.iter().map(|t| t.id).collect::<Vec<_>>(), vec!["t-a"]);

        let proj_b = &rows.folders["/other/app"].tasks;
        assert_eq!(proj_b.iter().map(|t| t.id).collect::<Vec<_>>(), vec!["t-b"]);

        // Unauthorized or scratch folder never receives tasks.
        live.projects.remove(0);
        let mut session = chat("Orphan", 1, None);
        session.project = "/work/app".into();
        let sessions = [session];
        let rows = project_rows(
            Some(&live),
            &[],
            &sessions,
            &[0],
            &Default::default(),
            &tasks,
        );
        assert!(rows.folders["/work/app"].tasks.is_empty());
        assert!(rows.folders[""].tasks.is_empty());

        let pinned = pinned_tasks(&tasks, LivePinnedSort::Pin);
        assert_eq!(
            pinned.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec!["t-pin"]
        );

        let buckets = activity_tasks(&tasks);
        assert_eq!(
            buckets.waiting.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec!["t-pin", "t-b"]
        );
        assert_eq!(
            buckets.running.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec!["t-a"]
        );
        assert_eq!(
            buckets.completed.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec!["t-unauth"]
        );
    }

    fn sample_pr(number: u64, state: Option<SessionPrState>, failing: bool) -> SessionPullRequest {
        SessionPullRequest {
            url: format!("https://github.com/octo/kettu/pull/{number}"),
            owner: "octo".into(),
            repo: "kettu".into(),
            number,
            state,
            failing,
        }
    }

    #[test]
    fn session_pr_badge_follows_upstream_priority_failing_dot_and_legacy_fallback() {
        assert!(summarize_session_prs(&[]).is_none());

        // Priority order: open > draft > merged > closed.
        let mixed = vec![
            sample_pr(10, Some(SessionPrState::Closed), false),
            sample_pr(11, Some(SessionPrState::Merged), false),
            sample_pr(12, Some(SessionPrState::Draft), true),
            sample_pr(13, Some(SessionPrState::Open), false),
        ];
        let summary = summarize_session_prs(&mixed).expect("summary");
        assert_eq!(summary.top_state, Some(SessionPrState::Open));
        assert_eq!(summary.count, 4);
        assert_eq!(summary.failing_count, 1);
        assert_eq!(summary.single_state, None);

        // Purple merged only when every PR is merged.
        let all_merged = vec![
            sample_pr(20, Some(SessionPrState::Merged), false),
            sample_pr(21, Some(SessionPrState::Merged), false),
        ];
        let merged_summary = summarize_session_prs(&all_merged).expect("merged");
        assert_eq!(merged_summary.top_state, Some(SessionPrState::Merged));
        assert_eq!(merged_summary.single_state, Some(SessionPrState::Merged));
        assert_eq!(merged_summary.failing_count, 0);

        // Legacy single summary.pr URL parser accepts canonical GitHub PR URLs and rejects others.
        let legacy = parse_legacy_session_pr(
            42,
            Some(SessionPrState::Open),
            "https://github.com/octo/kettu/pull/42",
        )
        .expect("legacy");
        assert_eq!(legacy.owner, "octo");
        assert_eq!(legacy.repo, "kettu");
        assert_eq!(legacy.number, 42);
        assert!(!legacy.failing);
        assert!(
            parse_legacy_session_pr(
                42,
                Some(SessionPrState::Open),
                "https://evil.example/octo/kettu/pull/42"
            )
            .is_none()
        );
        assert!(
            parse_legacy_session_pr(
                42,
                Some(SessionPrState::Open),
                "https://github.com/octo/kettu/pull/99"
            )
            .is_none()
        );

        // Localized labels and tooltips (EN & ZH-CN), including >8 overflow.
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(
            pr_badge_aria_label(&merged_summary, en),
            "2 PRs, all merged"
        );
        assert_eq!(
            pr_badge_aria_label(&merged_summary, zh),
            "2 个 PR，全部已合并"
        );

        let single = [sample_pr(7, Some(SessionPrState::Open), true)];
        let single_sum = summarize_session_prs(&single).unwrap();
        assert_eq!(
            pr_badge_tooltip(&single, &single_sum, en),
            "#7 · Open · Checks failing"
        );
        assert_eq!(
            pr_badge_tooltip(&single, &single_sum, zh),
            "#7 · 开放中 · 检查失败"
        );

        let many: Vec<_> = (1..=10)
            .map(|n| sample_pr(n, Some(SessionPrState::Open), false))
            .collect();
        let many_sum = summarize_session_prs(&many).unwrap();
        let tip_en = pr_badge_tooltip(&many, &many_sum, en);
        assert!(tip_en.contains("+2 more in Board"));
        let tip_zh = pr_badge_tooltip(&many, &many_sum, zh);
        assert!(tip_zh.contains("另有 2 个 PR"));

        // Multi-repo PRs disambiguate owner/repo in tooltips, and normalize_session_prs dedupes.
        let cross = normalize_session_prs(vec![
            sample_pr(7, Some(SessionPrState::Open), false),
            sample_pr(7, Some(SessionPrState::Draft), true),
            SessionPullRequest {
                url: "https://github.com/acme/docs/pull/3".into(),
                owner: "acme".into(),
                repo: "docs".into(),
                number: 3,
                state: Some(SessionPrState::Merged),
                failing: false,
            },
            SessionPullRequest {
                url: String::new(),
                owner: "octo".into(),
                repo: "kettu".into(),
                number: 9,
                state: None,
                failing: false,
            },
        ]);
        assert_eq!(cross.len(), 2);
        let cross_sum = summarize_session_prs(&cross).unwrap();
        let cross_tip = pr_badge_tooltip(&cross, &cross_sum, en);
        assert!(cross_tip.contains("octo/kettu#7"));
        assert!(cross_tip.contains("acme/docs#3"));
    }

    #[test]
    fn session_reminder_badge_copy_supports_pending_and_due_in_both_languages() {
        let utc: crate::reminders_live::OffsetAt = |_| time::UtcOffset::UTC;
        let now = crate::reminders_live::parse_wall_time("2026-06-15T10:00", utc).unwrap();
        let at = crate::reminders_live::parse_wall_time("2026-06-15T12:30", utc).unwrap();
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        let pending = SessionReminder {
            id: "r1".into(),
            session_id: "s1".into(),
            at,
            wall: Some("2026-06-15T12:30".into()),
            note: Some("Check CI".into()),
            set_at: now,
            updated_at: now,
            status: ReminderStatus::Pending,
            due_at: None,
            done_at: None,
            how: None,
        };
        assert_eq!(
            reminder_badge_tooltip(&pending, now, utc, en),
            "Reminder: today, 12:30\nCheck CI"
        );
        assert_eq!(
            reminder_badge_tooltip(&pending, now, utc, zh),
            "今天 12:30 提醒\nCheck CI"
        );
        assert_eq!(
            reminder_badge_aria_label(&pending, now, utc, en),
            "Reminder: today, 12:30"
        );
        let due = SessionReminder {
            status: ReminderStatus::Due,
            ..pending
        };
        assert_eq!(
            reminder_badge_aria_label(&due, now, utc, en),
            "Reminder due: today, 12:30"
        );
        assert_eq!(
            reminder_badge_aria_label(&due, now, utc, zh),
            "提醒已到点：今天 12:30"
        );
    }
}
