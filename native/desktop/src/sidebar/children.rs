//! Single-pass O(N) visible parent/child hierarchy indexing for the sidebar.
//! Only links visible sessions within the same project/scratch scope and
//! breaks any cycle back to reachable top-level rows.

use std::collections::HashMap;

use super::{rows, session_is_running};
use crate::{Session, Workbench};

impl Workbench {
    /// The family follows validated session links even when a member has its own pin
    /// or is a native subagent that does not have a sidebar row.
    pub(crate) fn session_family(&self, index: usize) -> Vec<(usize, usize)> {
        let mut root = index;
        while let Some(parent) = self.parent_session(root) {
            root = parent;
        }
        family_rows(&self.sessions, root)
    }
}

fn family_rows(sessions: &[Session], root: usize) -> Vec<(usize, usize)> {
    let Some(parent) = sessions.get(root).filter(|s| s.session_available()) else {
        return Vec::new();
    };
    let Some(root_key) = parent.live.session_key() else {
        return vec![(root, 0)];
    };
    let mut children: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, child) in sessions.iter().enumerate() {
        if let Some(key) = child.live.parent_key()
            && child.live.session_key().is_some_and(|id| id != key)
            && child.session_available()
            && child.project == parent.project
            && child.live.is_scratch() == parent.live.is_scratch()
        {
            children.entry(key).or_default().push(i);
        }
    }
    let mut rows = Vec::new();
    let mut stack = vec![(root, root_key, 0)];
    // Remove each adjacency list on first visit. This also bounds malformed cycles.
    while let Some((index, key, depth)) = stack.pop() {
        rows.push((index, depth));
        if let Some(mut ids) = children.remove(key) {
            ids.sort_unstable_by_key(|&i| (sessions[i].started_at, sessions[i].live.session_key()));
            for i in ids.into_iter().rev() {
                if i != root
                    && let Some(id) = sessions[i].live.session_key()
                {
                    stack.push((i, id, depth + 1));
                }
            }
        }
    }
    rows
}

/// Safety cap for nested rendering depth so malformed deep chains stay legible on narrow sidebars.
pub(super) const MAX_TREE_DEPTH: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct DescendantStats {
    pub total_children: usize,
    pub waiting: usize,
    pub running: usize,
    pub unread: usize,
    pub failed: bool,
    pub interrupted: bool,
    pub starting: bool,
    pub has_draft: bool,
}

impl DescendantStats {
    pub(super) fn has_active(self) -> bool {
        self.waiting > 0 || self.running > 0
    }
}

/// Resolves a parent sidebar row's expanded state, matching `sidebar-collapsed.ts`.
/// Explicit user collapse/expand (`Some`) always wins; otherwise auto-expands when
/// any descendant is active or currently selected.
pub(super) fn resolve_parent_expansion(
    has_children: bool,
    user_expanded: Option<bool>,
    child_active: bool,
    child_selected: bool,
) -> bool {
    if !has_children {
        return false;
    }
    match user_expanded {
        Some(explicit) => explicit,
        None => child_active || child_selected,
    }
}

#[derive(Default)]
pub(super) struct SessionHierarchy {
    parent_of: HashMap<usize, usize>,
    children_of: HashMap<usize, Vec<usize>>,
    rollup: HashMap<usize, DescendantStats>,
}

impl SessionHierarchy {
    pub(super) fn build(sessions: &[Session], visible_ids: &[usize]) -> Self {
        if !visible_ids
            .iter()
            .any(|&id| sessions[id].live.parent_key().is_some())
        {
            return Self::default();
        }
        let mut key_to_idx: HashMap<&str, usize> = HashMap::with_capacity(visible_ids.len());
        for &id in visible_ids {
            if let Some(key) = sessions[id].live.session_key() {
                key_to_idx.insert(key, id);
            }
        }

        let mut tentative: HashMap<usize, usize> = HashMap::new();
        for &id in visible_ids {
            let child = &sessions[id];
            if rows::globally_pinned(child) {
                continue;
            }
            let Some(parent_key) = child.live.parent_key() else {
                continue;
            };
            let Some(&parent_idx) = key_to_idx.get(parent_key) else {
                continue;
            };
            if parent_idx == id {
                continue;
            }
            let parent = &sessions[parent_idx];
            if parent.project != child.project
                || parent.live.is_scratch() != child.live.is_scratch()
            {
                continue;
            }
            tentative.insert(id, parent_idx);
        }

        if tentative.is_empty() {
            return Self::default();
        }

        // Break every cycle so cyclic nodes remain reachable as top-level rows.
        // 0 = unvisited, 1 = visiting, 2 = clean.
        let mut state: HashMap<usize, u8> = HashMap::with_capacity(tentative.len());
        let mut cyclic: Vec<usize> = Vec::new();
        let keys: Vec<usize> = tentative.keys().copied().collect();
        for start in keys {
            if state.get(&start).copied().unwrap_or(0) != 0 {
                continue;
            }
            let mut path = Vec::new();
            let mut cursor = start;
            loop {
                match state.get(&cursor).copied().unwrap_or(0) {
                    1 => {
                        if let Some(pos) = path.iter().position(|&node| node == cursor) {
                            cyclic.extend_from_slice(&path[pos..]);
                        }
                        break;
                    }
                    2 => break,
                    _ => {
                        state.insert(cursor, 1);
                        path.push(cursor);
                        let Some(&next) = tentative.get(&cursor) else {
                            break;
                        };
                        cursor = next;
                    }
                }
            }
            for node in path {
                state.insert(node, 2);
            }
        }
        for node in cyclic {
            tentative.remove(&node);
        }

        let mut children_of: HashMap<usize, Vec<usize>> = HashMap::new();
        for &id in visible_ids {
            if let Some(&parent) = tentative.get(&id) {
                children_of.entry(parent).or_default().push(id);
            }
        }

        let mut hierarchy = Self {
            parent_of: tentative,
            children_of,
            rollup: HashMap::new(),
        };
        let parents: Vec<usize> = hierarchy.children_of.keys().copied().collect();
        for parent in parents {
            hierarchy.compute_rollup(parent, sessions);
        }
        hierarchy
    }

    fn compute_rollup(&mut self, id: usize, sessions: &[Session]) -> DescendantStats {
        if let Some(&cached) = self.rollup.get(&id) {
            return cached;
        }
        let Some(children) = self.children_of.get(&id).cloned() else {
            return DescendantStats::default();
        };
        let mut stats = DescendantStats::default();
        for child_id in children {
            let child = &sessions[child_id];
            let child_running = !child.waiting && session_is_running(child);
            stats.total_children += 1;
            stats.waiting += usize::from(child.waiting);
            stats.running += usize::from(child_running);
            stats.unread += usize::from(child.unread);
            stats.failed |= child.host_info.status == Some(crate::host::live::Status::Failed);
            stats.starting |= child.host_info.status == Some(crate::host::live::Status::Starting);
            stats.interrupted |= child.host_info.interruption.is_some();
            stats.has_draft |= !child.draft.trim().is_empty();

            let sub = self.compute_rollup(child_id, sessions);
            stats.total_children += sub.total_children;
            stats.waiting += sub.waiting;
            stats.running += sub.running;
            stats.unread += sub.unread;
            stats.failed |= sub.failed;
            stats.starting |= sub.starting;
            stats.interrupted |= sub.interrupted;
            stats.has_draft |= sub.has_draft;
        }
        self.rollup.insert(id, stats);
        stats
    }

    pub(super) fn is_nested(&self, id: usize) -> bool {
        self.parent_of.contains_key(&id)
    }

    pub(super) fn parent_of(&self, id: usize) -> Option<usize> {
        self.parent_of.get(&id).copied()
    }

    pub(super) fn root_of(&self, mut id: usize) -> usize {
        while let Some(&parent) = self.parent_of.get(&id) {
            id = parent;
        }
        id
    }

    pub(super) fn ancestors_of(&self, mut id: usize) -> Vec<usize> {
        let mut out = Vec::new();
        while let Some(&parent) = self.parent_of.get(&id) {
            out.push(parent);
            id = parent;
        }
        out
    }

    pub(super) fn children_of(&self, id: usize) -> &[usize] {
        self.children_of.get(&id).map_or(&[], Vec::as_slice)
    }

    pub(super) fn stats_of(&self, id: usize) -> DescendantStats {
        self.rollup.get(&id).copied().unwrap_or_default()
    }

    pub(super) fn contains_descendant(&self, ancestor: usize, mut target: usize) -> bool {
        while let Some(&parent) = self.parent_of.get(&target) {
            if parent == ancestor {
                return true;
            }
            target = parent;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message};

    fn live_row(project: &str, key: &str, parent: Option<&str>, scratch: bool) -> Session {
        let mut session = Session::new(
            project.into(),
            key,
            FAKE_AGENT,
            vec![Message::User("hi".into())],
        );
        session.live.bind_test_hierarchy(key, parent, scratch);
        session
    }

    #[test]
    fn family_includes_available_descendants_in_creation_order() {
        let mut sessions = vec![
            live_row("/a", "parent", Some("parent"), false),
            live_row("/a", "first", Some("parent"), false),
            live_row("/a", "grandchild", Some("first"), false),
            live_row("/a", "archived", Some("parent"), false),
            live_row("/a", "agent", Some("parent"), false),
            live_row("/a", "last", Some("parent"), false),
            live_row("/a", "orphan", Some("unknown"), false),
        ];
        sessions[3].archived = true;
        sessions[4].live.source.origin = Some("subagent".to_owned());
        for (child, at) in [(1, 10), (4, 20), (5, 20)] {
            sessions[child].started_at =
                Some(time::OffsetDateTime::from_unix_timestamp(at).unwrap());
        }
        sessions[1].running = true;
        sessions[5].waiting = true;
        sessions.push(live_row("/b", "outside", Some("parent"), false));
        sessions.push(live_row("/a", "scratch", Some("parent"), true));
        assert_eq!(
            family_rows(&sessions, 0),
            [(0, 0), (1, 1), (2, 2), (4, 1), (5, 1)]
        );
        assert_eq!(family_rows(&sessions, 1), [(1, 0), (2, 1)]);
        assert_eq!(family_rows(&sessions, 5), [(5, 0)]);
    }

    #[test]
    fn builds_tree_rolls_up_activity_and_keeps_orphans_and_cross_project_reachable() {
        let mut sessions = vec![
            live_row("/a", "p", None, false),
            live_row("/a", "c1", Some("p"), false),
            live_row("/a", "gc", Some("c1"), false),
            live_row("/b", "cross", Some("p"), false),
            live_row("/a", "orphan", Some("missing-parent"), false),
            live_row("", "scratch-child", Some("p"), true),
        ];
        sessions[1].unread = true;
        sessions[2].running = true;
        sessions[2].draft = "unsent".into();

        let visible: Vec<usize> = (0..sessions.len()).collect();
        let tree = SessionHierarchy::build(&sessions, &visible);

        assert!(!tree.is_nested(0));
        assert_eq!(tree.parent_of(1), Some(0));
        assert_eq!(tree.parent_of(2), Some(1));
        assert_eq!(tree.root_of(2), 0);
        assert_eq!(tree.ancestors_of(2), vec![1, 0]);
        assert!(tree.contains_descendant(0, 2));
        assert!(!tree.contains_descendant(1, 0));

        // Cross-project, missing-parent, and cross-scratch children stay reachable at top level.
        assert!(!tree.is_nested(3));
        assert!(!tree.is_nested(4));
        assert!(!tree.is_nested(5));

        let stats = tree.stats_of(0);
        assert_eq!(tree.children_of(0).len(), 1);
        assert_eq!(stats.total_children, 2);
        assert_eq!(stats.running, 1);
        assert_eq!(stats.unread, 1);
        assert!(stats.has_draft);
        assert!(stats.has_active());
    }

    #[test]
    fn collapsed_row_signal_shows_only_the_highest_priority_status() {
        use super::super::RowSignal;
        use crate::host::live::Status;
        let mut sessions = [
            live_row("/a", "parent", None, false),
            live_row("/a", "child", Some("parent"), false),
            live_row("/a", "grandchild", Some("child"), false),
        ];
        sessions[0].unread = true;
        sessions[0].host_info.status = Some(Status::Starting);
        sessions[1].running = true;
        sessions[2].host_info.status = Some(Status::Failed);
        sessions[2].host_info.interruption = Some(Default::default());
        sessions[2].waiting = true;
        let signal = |sessions: &[Session]| {
            let tree = SessionHierarchy::build(sessions, &[0, 1, 2]);
            RowSignal::for_session(&sessions[0], tree.stats_of(0), Some((42, true)))
        };
        assert_eq!(signal(&sessions), Some(RowSignal::Waiting));
        sessions[2].waiting = false;
        assert_eq!(signal(&sessions), Some(RowSignal::Failed));
        sessions[2].host_info.status = None;
        assert_eq!(signal(&sessions), Some(RowSignal::Running));
        sessions[1].running = false;
        assert_eq!(signal(&sessions), Some(RowSignal::Interrupted));
        sessions[2].host_info.interruption = None;
        assert_eq!(signal(&sessions), Some(RowSignal::Starting));
        sessions[0].host_info.status = None;
        assert_eq!(signal(&sessions), Some(RowSignal::Cache(42, true)));
        assert_eq!(
            RowSignal::for_session(&sessions[0], Default::default(), None),
            Some(RowSignal::Unread)
        );
    }

    #[test]
    fn cycles_and_self_loops_break_safely_without_dropping_or_duplicating_rows() {
        let sessions = vec![
            live_row("/a", "self", Some("self"), false),
            live_row("/a", "cyc-a", Some("cyc-b"), false),
            live_row("/a", "cyc-b", Some("cyc-a"), false),
            live_row("/a", "child-of-cycle", Some("cyc-a"), false),
        ];
        let visible: Vec<usize> = (0..sessions.len()).collect();
        let tree = SessionHierarchy::build(&sessions, &visible);

        assert!(!tree.is_nested(0));
        assert!(!tree.is_nested(1));
        assert!(!tree.is_nested(2));
        // Non-cycle descendant attaches safely to the now-top-level cycle member.
        assert_eq!(tree.parent_of(3), Some(1));
        assert_eq!(tree.root_of(3), 1);
    }

    #[test]
    fn pinned_parent_nests_children_and_expansion_respects_user_toggle() {
        let mut sessions = vec![
            live_row("/a", "pinned-parent", None, false),
            live_row("/a", "sub", Some("pinned-parent"), false),
        ];
        sessions[0].pinned = true;
        let visible = vec![0, 1];
        let tree = SessionHierarchy::build(&sessions, &visible);
        assert_eq!(tree.parent_of(1), Some(0));
        assert_eq!(tree.root_of(1), 0);

        assert!(!resolve_parent_expansion(false, None, true, true));
        assert!(!resolve_parent_expansion(true, None, false, false));
        assert!(resolve_parent_expansion(true, None, true, false));
        assert!(resolve_parent_expansion(true, None, false, true));
        // Explicit user collapse overrides auto-expand; explicit expand stays open when idle.
        assert!(!resolve_parent_expansion(true, Some(false), true, true));
        assert!(resolve_parent_expansion(true, Some(true), false, false));
    }
}
