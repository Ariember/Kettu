//! Build presentation order from stable session indices. Sidebar actions,
//! split panes and the host all keep their original session IDs.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use super::{
    FolderStats, SessionSortMode,
    projects::{LivePinnedSort, ProjectGroup, ProjectMeta},
    session_is_running,
};
use crate::{Session, host::live::Live, tasks_live::SidebarTask};

// src/shared/sidebar-reveal.ts::SIDEBAR_ROWS_SHOWN
pub(super) const ROWS_SHOWN: usize = 5;

pub(super) struct ProjectRows<'a> {
    pub pinned_projects: Vec<&'a str>,
    pub unpinned_projects: Vec<&'a str>,
    pub pinned_sessions: Vec<usize>,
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

fn sort_sidebar_tasks(tasks: &mut [SidebarTask<'_>], mode: SessionSortMode) {
    match mode {
        SessionSortMode::Title => {
            tasks.sort_by_cached_key(|task| (task.title.to_lowercase(), task.id));
        }
        SessionSortMode::Created => {
            tasks.sort_by_key(|task| (Reverse((task.created_at, task.updated_at)), task.id));
        }
        SessionSortMode::Activity => {
            tasks.sort_by_key(|task| (Reverse((task.updated_at, task.created_at)), task.id));
        }
    }
}

/// Match non-pinned workflow tasks to an authorized project by exact canonical path only.
/// Never falls back to folder basename or fuzzy matching, and never duplicates pinned tasks.
pub(super) fn project_tasks<'a>(
    tasks: &[SidebarTask<'a>],
    project_key: &str,
    authorized: bool,
    mode: SessionSortMode,
) -> Vec<SidebarTask<'a>> {
    if !authorized || project_key.trim().is_empty() {
        return Vec::new();
    }
    let mut out: Vec<SidebarTask<'a>> = tasks
        .iter()
        .copied()
        .filter(|task| !task.pinned && task.project_path == Some(project_key))
        .collect();
    sort_sidebar_tasks(&mut out, mode);
    out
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
    if pinned_order.is_empty() {
        return;
    }
    projects.sort_by_key(|&path| {
        pinned_order
            .iter()
            .position(|entry| entry == path)
            .map_or((1u8, usize::MAX), |pos| (0u8, pos))
    });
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

pub(super) fn in_folder(session: &Session, path: &str, include_pinned: bool) -> bool {
    session.project == path && (include_pinned || !globally_pinned(session))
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
) -> ProjectRows<'a> {
    let mut seen = HashSet::new();
    let mut pinned = Vec::new();
    let mut unpinned_projects = vec![""];
    let mut pinned_sessions = Vec::new();
    seen.insert("");
    if let Some(live) = live {
        for project in &live.projects {
            let path = project.path.as_str();
            if path.trim().is_empty() {
                continue;
            }
            seen.insert(path);
            if let Some(at) = project.pinned_at() {
                pinned.push((at, path));
            } else {
                unpinned_projects.push(path);
            }
        }
    }
    for &id in ids {
        let session = &sessions[id];
        let is_scratch = session.project.trim().is_empty();
        let local_pin = live.is_none() && !is_scratch && local_pins.contains(&session.project);
        if globally_pinned(session) && !local_pin {
            pinned_sessions.push(id);
        } else if !is_scratch && seen.insert(session.project.as_str()) && !local_pin {
            unpinned_projects.push(session.project.as_str());
        }
    }
    let pinned_projects = if live.is_some() {
        pinned.sort_unstable();
        pinned.into_iter().map(|(_, path)| path).collect()
    } else {
        local_pins
            .iter()
            .map(String::as_str)
            .filter(|path| !path.trim().is_empty() && seen.contains(path))
            .collect()
    };
    ProjectRows {
        pinned_projects,
        unpinned_projects,
        pinned_sessions,
    }
}

/// Folders and Activity count sessions. The Overview badge counts requests.
pub(super) fn visible_rows(sessions: &[Session]) -> (Vec<usize>, FolderStats, usize) {
    let mut ids = Vec::new();
    let mut stats = FolderStats::default();
    let mut approvals = 0;
    for (id, session) in sessions.iter().enumerate() {
        if !session.session_available() || session.is_draft() {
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
    match mode {
        SessionSortMode::Title => ids.sort_by_cached_key(|&id| sessions[id].title.to_lowercase()),
        SessionSortMode::Created if !demo => ids.sort_by_key(|&id| {
            let (updated, created) = timestamps(&sessions[id]);
            (Reverse((created, updated)), id)
        }),
        SessionSortMode::Activity if !demo => {
            ids.sort_by_key(|&id| (Reverse(timestamps(&sessions[id])), id))
        }
        SessionSortMode::Activity | SessionSortMode::Created => {}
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
}

pub(super) fn sort_pinned_rows(
    ids: &mut [usize],
    sessions: &[Session],
    mode: LivePinnedSort,
    demo: bool,
) {
    match mode {
        LivePinnedSort::Pin | LivePinnedSort::Custom => {}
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

#[cfg(test)]
fn limit_rows(ids: &mut Vec<usize>, sessions: &[Session], active: Option<usize>) {
    limit_rows_keeping(ids, sessions, active, |_| false);
}

/// Match sidebar-drafts.ts::limitSidebarRows / keepInSight. Limiting a
/// folder must never put a request, active run, visible chat or draft out of reach.
pub(super) fn limit_rows_keeping(
    ids: &mut Vec<usize>,
    sessions: &[Session],
    active: Option<usize>,
    keep: impl Fn(usize) -> bool,
) {
    let mut position = 0;
    ids.retain(|&id| {
        let session = &sessions[id];
        position += 1;
        position <= ROWS_SHOWN
            || Some(id) == active
            || session.waiting
            || session_is_running(session)
            || !session.draft.trim().is_empty()
            || keep(id)
    });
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
        let rows = project_rows(Some(&live), &local, &[], &[]);
        assert_eq!(rows.pinned_projects, ["/earliest", "/a", "/z"]);
        assert_eq!(rows.unpinned_projects, ["", "/ordinary"]);
        assert!(rows.pinned_sessions.is_empty());

        let empty_pins = [String::new()];
        let empty_rows = project_rows(None, &empty_pins, &[], &[]);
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
            let rows = project_rows(Some(&live), &[], &sessions, &ids);
            assert_eq!(rows.pinned_projects.is_empty(), at.is_none());
            let expected_unpinned: Vec<&str> = if at.is_some() {
                vec![""]
            } else {
                vec!["", "/a"]
            };
            assert_eq!(rows.unpinned_projects, expected_unpinned);
            assert_eq!(rows.pinned_sessions, [0]);
            let mut folder: Vec<_> = ids
                .into_iter()
                .filter(|&id| in_folder(&sessions[id], "/a", false))
                .collect();
            for mode in [SessionSortMode::Activity, SessionSortMode::Title] {
                sort_rows(&mut folder, &sessions, mode, false);
                assert_eq!(folder, [2, 3, 1]);
            }
        }
        let local = ["/a".into()];
        let rows = project_rows(None, &local, &sessions, &[0, 1]);
        assert_eq!(rows.pinned_projects, ["/a"]);
        assert!(rows.pinned_sessions.is_empty());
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
        limit_rows_keeping(&mut kept, &sessions, None, |id| id == 9);
        assert_eq!(kept, [0, 1, 2, 3, 4, 6, 7, 8, 9]);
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
                running: 0,
                unread: 0,
            },
            "/b" => FolderStats {
                waiting: 0,
                running: 1,
                unread: 0,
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
        sort_pinned_rows(&mut pinned, &sessions, LivePinnedSort::Pin, false);
        assert_eq!(pinned, [0, 1, 2]);
        sort_pinned_rows(&mut pinned, &sessions, LivePinnedSort::Created, false);
        assert_eq!(pinned, [2, 1, 0]);
    }

    #[test]
    fn pinned_project_order_overrides_pin_time_and_keeps_unlisted_last() {
        let mut pinned = vec!["/a", "/b", "/c"];
        order_pinned_projects(&mut pinned, &["/c".into(), "/a".into()]);
        assert_eq!(pinned, ["/c", "/a", "/b"]);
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

        let proj_a = project_tasks(&tasks, "/work/app", true, SessionSortMode::Activity);
        assert_eq!(proj_a.iter().map(|t| t.id).collect::<Vec<_>>(), vec!["t-a"]);

        let proj_b = project_tasks(&tasks, "/other/app", true, SessionSortMode::Activity);
        assert_eq!(proj_b.iter().map(|t| t.id).collect::<Vec<_>>(), vec!["t-b"]);

        // Unauthorized or scratch folder never receives tasks.
        assert!(project_tasks(&tasks, "/work/app", false, SessionSortMode::Activity).is_empty());
        assert!(project_tasks(&tasks, "", true, SessionSortMode::Activity).is_empty());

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
}
