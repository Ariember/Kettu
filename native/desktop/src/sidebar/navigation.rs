//! Visible sidebar session order for keyboard navigation (`previousSession` / `nextSession`).
//! Mirrors the exact presentation order of `sidebar.rs` (Pinned, project groups/sort,
//! collapsed sections, row limits, expanded parent-child trees, and Activity view).

use std::collections::{HashMap, HashSet};

use super::{
    ProjectSortMode, SessionSortMode, children, projects::ProjectsMetaState, rows,
    session_is_running,
};
use crate::{Page, Session, Workbench, host::live::Live, tasks_live::SidebarTask};

pub(super) struct OrderContext<'a> {
    pub sessions: &'a [Session],
    pub live: Option<&'a Live>,
    pub demo: bool,
    pub active_real_chat_idx: Option<usize>,
    pub activity_view: bool,
    pub projects_collapsed: bool,
    pub pinned_collapsed: bool,
    pub project_sort: ProjectSortMode,
    pub filters: &'a [rows::StatusFilter],
    pub pinned_sort: SessionSortMode,
    pub pinned_projects: &'a [String],
    pub collapsed_projects: &'a HashSet<String>,
    pub expanded_all_rows: &'a HashSet<String>,
    pub expanded_parents: &'a HashMap<String, bool>,
    pub title_sorted_projects: &'a HashSet<String>,
    pub collapsed_groups: &'a HashSet<String>,
    pub projects_meta: &'a ProjectsMetaState,
    pub live_tasks: &'a [SidebarTask<'a>],
}

fn session_sort_for(ctx: &OrderContext<'_>, project_key: &str) -> SessionSortMode {
    if ctx.live.is_some() {
        ctx.projects_meta
            .session_sort_of(project_key)
            .to_sidebar_mode()
    } else if ctx.title_sorted_projects.contains(project_key) {
        SessionSortMode::Title
    } else {
        SessionSortMode::Activity
    }
}

fn append_tree_order(
    out: &mut Vec<usize>,
    idx: usize,
    child_sort_mode: SessionSortMode,
    hierarchy: &children::SessionHierarchy,
    ctx: &OrderContext<'_>,
) {
    out.push(idx);
    let kids = hierarchy.children_of(idx);
    if kids.is_empty() {
        return;
    }
    let stats = hierarchy.stats_of(idx);
    let child_selected = ctx
        .active_real_chat_idx
        .is_some_and(|active| hierarchy.contains_descendant(idx, active));
    let user_expanded = ctx.sessions[idx]
        .live
        .session_key()
        .and_then(|key| ctx.expanded_parents.get(key).copied());
    let expanded =
        children::resolve_parent_expansion(true, user_expanded, stats.has_active(), child_selected);
    if expanded {
        let mut kids = kids.to_vec();
        rows::sort_rows(&mut kids, ctx.sessions, child_sort_mode, ctx.demo);
        for child_id in kids {
            append_tree_order(out, child_id, child_sort_mode, hierarchy, ctx);
        }
    }
}

fn append_folder_order(
    out: &mut Vec<usize>,
    project_key: &str,
    folder: &rows::ProjectFolder<'_>,
    hierarchy: &children::SessionHierarchy,
    ctx: &OrderContext<'_>,
) {
    if ctx.collapsed_projects.contains(project_key) || folder.sessions.is_empty() {
        return;
    }
    let mut folder_sessions = folder.sessions.clone();
    let mode = session_sort_for(ctx, project_key);
    let custom = if project_key.trim().is_empty() {
        &ctx.projects_meta.no_project.session_order[..]
    } else {
        ctx.projects_meta
            .by_path
            .get(project_key)
            .map_or(&[] as &[String], |meta| meta.session_order.as_slice())
    };
    rows::sort_rows_with_order(&mut folder_sessions, ctx.sessions, mode, custom, ctx.demo);
    rows::prioritize_drafts(&mut folder_sessions, ctx.sessions, hierarchy, mode);
    if ctx.filters.is_empty() && !ctx.expanded_all_rows.contains(project_key) {
        rows::limit_project_rows(
            &mut folder_sessions,
            ctx.sessions,
            ctx.active_real_chat_idx,
            hierarchy,
            false,
        );
    }
    for idx in folder_sessions {
        append_tree_order(out, idx, mode, hierarchy, ctx);
    }
}

pub(super) fn collect_visible_sessions(ctx: &OrderContext<'_>) -> Vec<usize> {
    let (real_indices, _, _) = rows::visible_rows(ctx.sessions);
    if real_indices.is_empty() {
        return Vec::new();
    }
    if ctx.activity_view {
        let mut waiting: Vec<usize> = real_indices
            .iter()
            .copied()
            .filter(|&i| ctx.sessions[i].waiting)
            .collect();
        let mut running: Vec<usize> = real_indices
            .iter()
            .copied()
            .filter(|&i| !ctx.sessions[i].waiting && session_is_running(&ctx.sessions[i]))
            .collect();
        let mut completed_unread: Vec<usize> = real_indices
            .iter()
            .copied()
            .filter(|&i| {
                let s = &ctx.sessions[i];
                !s.waiting && !session_is_running(s) && s.unread
            })
            .collect();
        for bucket in [&mut waiting, &mut running, &mut completed_unread] {
            rows::sort_activity(bucket, ctx.sessions, ctx.demo);
        }
        let mut out = Vec::with_capacity(waiting.len() + running.len() + completed_unread.len());
        out.extend(waiting);
        out.extend(running);
        out.extend(completed_unread);
        return out;
    }

    if ctx.projects_collapsed {
        return Vec::new();
    }

    let hierarchy = children::SessionHierarchy::build(ctx.sessions, &real_indices);
    let mut projects = rows::project_rows(
        ctx.live,
        ctx.pinned_projects,
        ctx.sessions,
        &real_indices,
        &hierarchy,
        ctx.live_tasks,
    );
    projects.filter(ctx.filters, ctx.sessions, &hierarchy);
    let rows::ProjectRows {
        mut pinned_projects,
        mut unpinned_projects,
        mut pinned_sessions,
        folders,
    } = projects;
    if ctx.live.is_some() {
        rows::order_pinned_projects(
            &mut pinned_projects,
            &ctx.projects_meta.no_project.pinned_project_order,
        );
        rows::sort_pinned_rows_with_order(
            &mut pinned_sessions,
            ctx.sessions,
            ctx.projects_meta.no_project.pinned_session_sort,
            &ctx.projects_meta.no_project.pinned_session_order,
            ctx.demo,
        );
    } else {
        rows::sort_rows(
            &mut pinned_sessions,
            ctx.sessions,
            ctx.pinned_sort,
            ctx.demo,
        );
    }

    if ctx.project_sort == ProjectSortMode::Activity {
        rows::order_activity_projects(&mut unpinned_projects, &ctx.projects_meta.by_path, |path| {
            folders[path].stats
        });
    } else {
        rows::order_manual_projects(&mut unpinned_projects, &ctx.projects_meta.by_path);
    }

    let mut out = Vec::with_capacity(real_indices.len());
    if !ctx.pinned_collapsed {
        for &proj_key in &pinned_projects {
            append_folder_order(&mut out, proj_key, &folders[proj_key], &hierarchy, ctx);
        }
        for &idx in &pinned_sessions {
            let child_mode = session_sort_for(ctx, &ctx.sessions[idx].project);
            append_tree_order(&mut out, idx, child_mode, &hierarchy, ctx);
        }
    }

    if ctx.live.is_some() && !ctx.projects_meta.groups.is_empty() {
        let partitioned = rows::partition_projects_by_group(
            &unpinned_projects,
            &ctx.projects_meta.groups,
            &ctx.projects_meta.by_path,
        );
        if let Some(proj_key) = partitioned.no_project {
            append_folder_order(&mut out, proj_key, &folders[proj_key], &hierarchy, ctx);
        }
        for section in partitioned.grouped {
            if ctx.collapsed_groups.contains(&section.group.id) {
                continue;
            }
            for &proj_key in &section.projects {
                append_folder_order(&mut out, proj_key, &folders[proj_key], &hierarchy, ctx);
            }
        }
        for &proj_key in &partitioned.ungrouped {
            append_folder_order(&mut out, proj_key, &folders[proj_key], &hierarchy, ctx);
        }
    } else {
        for &proj_key in &unpinned_projects {
            append_folder_order(&mut out, proj_key, &folders[proj_key], &hierarchy, ctx);
        }
    }

    out
}

/// Computes the next or previous session in the visible sidebar list.
/// Returns `None` if the list is empty or only contains the already-active session.
pub(crate) fn step_in_order(
    order: &[usize],
    current: Option<usize>,
    forward: bool,
) -> Option<usize> {
    if order.is_empty() {
        return None;
    }
    let pos = current.and_then(|id| order.iter().position(|&item| item == id));
    match (pos, forward) {
        (Some(_), _) if order.len() == 1 => None,
        (Some(at), true) => Some(order[(at + 1) % order.len()]),
        (Some(at), false) => Some(order[(at + order.len() - 1) % order.len()]),
        (None, true) => Some(order[0]),
        (None, false) => Some(order[order.len() - 1]),
    }
}

impl Workbench {
    // A native subagent has a badge, not its own row. Its nearest listed
    // parent remains marked while the user is reading that subagent.
    pub(super) fn sidebar_session_index(&self, index: usize) -> usize {
        let mut row = index;
        while self
            .sessions
            .get(row)
            .is_some_and(|session| session.live.source.origin.as_deref() == Some("subagent"))
        {
            let Some(parent) = self.parent_session(row) else {
                return index;
            };
            row = parent;
        }
        row
    }

    pub(crate) fn visible_sidebar_sessions(&self) -> Vec<usize> {
        let archives_open = self.live.as_ref().is_some_and(|live| live.archives.visible);
        let activity_view = !archives_open && self.sidebar.activity_view;
        let active_is_empty_chat = self.page == Page::Chat
            && self
                .sessions
                .get(self.active)
                .is_none_or(|s| !s.session_available() || s.is_draft());
        let active_real_chat_idx = (self.page == Page::Chat && !active_is_empty_chat)
            .then(|| self.sidebar_session_index(self.active));

        let live_tasks = if self.live.is_some()
            && !activity_view
            && self.sidebar.project_sort == ProjectSortMode::Activity
        {
            self.live_tasks.sidebar_tasks()
        } else {
            Vec::new()
        };
        let ctx = OrderContext {
            sessions: &self.sessions,
            live: self.live.as_ref(),
            demo: self.demo,
            active_real_chat_idx: active_real_chat_idx
                .filter(|&id| self.sidebar.collapsed_over != Some(id)),
            activity_view,
            projects_collapsed: self.settings.activity_sidebar
                && self.sidebar.activity_projects_collapsed,
            pinned_collapsed: self.sidebar.pinned_collapsed,
            project_sort: self.sidebar.project_sort,
            filters: &self.sidebar.project_filters,
            pinned_sort: self.sidebar.pinned_sort,
            pinned_projects: &self.sidebar.pinned_projects,
            collapsed_projects: &self.sidebar.collapsed_projects,
            expanded_all_rows: &self.sidebar.expanded_all_rows,
            expanded_parents: &self.sidebar.expanded_parents.borrow(),
            title_sorted_projects: &self.sidebar.title_sorted_projects,
            collapsed_groups: &self.sidebar.projects.collapsed_groups,
            projects_meta: &self.sidebar.projects.meta,
            live_tasks: &live_tasks,
        };
        collect_visible_sessions(&ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        session::{FAKE_AGENT, Message},
        sidebar::projects::{ProjectGroup, ProjectMeta},
    };

    fn saved_session(project: &str, key: &str, updated_at: i64, parent: Option<&str>) -> Session {
        let mut session = Session::new(
            project.into(),
            key,
            FAKE_AGENT,
            vec![Message::User("hi".into())],
        );
        session.host_info.updated_at = Some(updated_at);
        session
            .live
            .bind_test_hierarchy(key, parent, project.is_empty());
        session
    }

    #[test]
    fn visible_order_follows_pinned_groups_collapsed_folders_and_expanded_children() {
        let mut sessions = vec![
            // 0: draft (excluded)
            Session::new("/a".into(), "draft", FAKE_AGENT, vec![]),
            // 1: archived (excluded)
            saved_session("/a", "archived", 999, None),
            // 2: globally pinned parent in /b
            saved_session("/b", "pin-parent", 50, None),
            // 3: child of globally pinned parent (nested under 2)
            saved_session("/b", "pin-child", 40, Some("pin-parent")),
            // 4: unpinned session in grouped project /a (newer)
            saved_session("/a", "a-new", 90, None),
            // 5: child of 4 (collapsed unless expanded/active)
            saved_session("/a", "a-child", 85, Some("a-new")),
            // 6: unpinned session in collapsed group project /c
            saved_session("/c", "c-hidden", 100, None),
            // 7: ungrouped scratch session
            saved_session("", "scratch-1", 70, None),
        ];
        sessions[1].archived = true;
        sessions[2].pinned = true;

        let mut live = Live::default();
        for path in ["/a", "/b", "/c"] {
            live.projects.push(
                serde_json::from_value(serde_json::json!({
                    "path": path, "name": path, "missing": false
                }))
                .unwrap(),
            );
        }

        let mut meta = ProjectsMetaState {
            groups: vec![
                ProjectGroup {
                    id: "g-open".into(),
                    name: "Open".into(),
                    order: 0,
                },
                ProjectGroup {
                    id: "g-closed".into(),
                    name: "Closed".into(),
                    order: 1,
                },
            ],
            ..Default::default()
        };
        meta.by_path.insert(
            "/a".into(),
            ProjectMeta {
                group_id: Some("g-open".into()),
                order: Some(0),
                ..Default::default()
            },
        );
        meta.by_path.insert(
            "/c".into(),
            ProjectMeta {
                group_id: Some("g-closed".into()),
                order: Some(1),
                ..Default::default()
            },
        );

        let collapsed_groups = HashSet::from(["g-closed".into()]);
        let collapsed_projects = HashSet::new();
        let expanded_all_rows = HashSet::new();
        let mut expanded_parents = HashMap::from([("pin-parent".into(), true)]);
        let title_sorted_projects = HashSet::new();
        let pinned_projects = Vec::new();

        let collect = |sessions: &[Session],
                       expanded_parents: &HashMap<String, bool>,
                       pinned_collapsed: bool,
                       activity_view: bool| {
            collect_visible_sessions(&OrderContext {
                sessions,
                live: Some(&live),
                demo: false,
                active_real_chat_idx: Some(4),
                activity_view,
                projects_collapsed: false,
                pinned_collapsed,
                project_sort: ProjectSortMode::Manual,
                filters: &[],
                pinned_sort: SessionSortMode::Activity,
                pinned_projects: &pinned_projects,
                collapsed_projects: &collapsed_projects,
                expanded_all_rows: &expanded_all_rows,
                expanded_parents,
                title_sorted_projects: &title_sorted_projects,
                collapsed_groups: &collapsed_groups,
                projects_meta: &meta,
                live_tasks: &[],
            })
        };

        // Pinned tree (2 -> 3), built-in No project (7), open group /a (4; child 5 collapsed).
        // Draft 0, archived 1, and collapsed group /c (6) are skipped.
        assert_eq!(
            collect(&sessions, &expanded_parents, false, false),
            vec![2, 3, 7, 4]
        );

        // Expanding parent 4 brings its child 5 immediately after 4.
        expanded_parents.insert("a-new".into(), true);
        assert_eq!(
            collect(&sessions, &expanded_parents, false, false),
            vec![2, 3, 7, 4, 5]
        );

        // Collapsing Pinned omits pinned parent and its nested child.
        assert_eq!(
            collect(&sessions, &expanded_parents, true, false),
            vec![7, 4, 5]
        );

        // Activity view orders strictly by Waiting -> Running -> Unread buckets.
        sessions[7].waiting = true;
        sessions[3].running = true;
        sessions[4].unread = true;
        assert_eq!(
            collect(&sessions, &expanded_parents, false, true),
            vec![7, 3, 4]
        );

        // Collapsing the Activity bar Projects explorer section hides project sessions.
        let collapsed_projects_order = collect_visible_sessions(&OrderContext {
            sessions: &sessions,
            live: Some(&live),
            demo: false,
            active_real_chat_idx: Some(4),
            activity_view: false,
            projects_collapsed: true,
            pinned_collapsed: false,
            project_sort: ProjectSortMode::Manual,
            filters: &[],
            pinned_sort: SessionSortMode::Activity,
            pinned_projects: &pinned_projects,
            collapsed_projects: &collapsed_projects,
            expanded_all_rows: &expanded_all_rows,
            expanded_parents: &expanded_parents,
            title_sorted_projects: &title_sorted_projects,
            collapsed_groups: &collapsed_groups,
            projects_meta: &meta,
            live_tasks: &[],
        });
        assert!(collapsed_projects_order.is_empty());
    }

    #[test]
    fn activity_project_sort_still_keeps_no_project_above_all_folders() {
        let mut sessions = vec![
            saved_session("/busy", "busy-1", 500, None),
            saved_session("", "scratch-1", 10, None),
            saved_session("/idle", "idle-1", 5, None),
        ];
        sessions[0].waiting = true;

        let mut live = Live::default();
        for path in ["/idle", "/busy"] {
            live.projects.push(
                serde_json::from_value(serde_json::json!({
                    "path": path, "name": path, "missing": false
                }))
                .unwrap(),
            );
        }

        let order = collect_visible_sessions(&OrderContext {
            sessions: &sessions,
            live: Some(&live),
            demo: false,
            active_real_chat_idx: None,
            activity_view: false,
            projects_collapsed: false,
            pinned_collapsed: false,
            project_sort: ProjectSortMode::Activity,
            filters: &[],
            pinned_sort: SessionSortMode::Activity,
            pinned_projects: &[],
            collapsed_projects: &HashSet::new(),
            expanded_all_rows: &HashSet::new(),
            expanded_parents: &HashMap::new(),
            title_sorted_projects: &HashSet::new(),
            collapsed_groups: &HashSet::new(),
            projects_meta: &ProjectsMetaState::default(),
            live_tasks: &[],
        });
        assert_eq!(order, vec![1, 0, 2]);
    }

    #[test]
    fn step_in_order_wraps_safely_and_handles_empty_or_unfocused_states() {
        assert_eq!(step_in_order(&[], None, true), None);
        assert_eq!(step_in_order(&[], Some(0), false), None);
        assert_eq!(step_in_order(&[4], Some(4), true), None);
        assert_eq!(step_in_order(&[4], None, true), Some(4));
        assert_eq!(step_in_order(&[4], None, false), Some(4));

        let order = [2, 3, 4, 7];
        assert_eq!(step_in_order(&order, Some(2), true), Some(3));
        assert_eq!(step_in_order(&order, Some(7), true), Some(2));
        assert_eq!(step_in_order(&order, Some(2), false), Some(7));
        assert_eq!(step_in_order(&order, Some(4), false), Some(3));
        // When active is on a draft or non-Chat page, forward picks first and backward picks last.
        assert_eq!(step_in_order(&order, None, true), Some(2));
        assert_eq!(step_in_order(&order, None, false), Some(7));
    }
}
