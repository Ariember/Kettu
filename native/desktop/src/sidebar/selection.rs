//! Multi-session sidebar selection state and parent/child batch helpers.
//! Mirrors upstream `stores/session-selection.ts`, `shared/session-archive.ts`,
//! and `shared/session-pin.ts`.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui::{Context, Modifiers};

use crate::{Page, Session, Workbench};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PinScope {
    Global,
    Project,
}

impl PinScope {
    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

/// Whether a top-level session belongs to a project and may be pinned at the top of
/// that project in addition to supporting the global Pinned group.
pub(crate) fn supports_project_pin(session: &Session) -> bool {
    !session.is_draft()
        && !session.live.is_child()
        && !session.live.is_scratch()
        && !session.project.trim().is_empty()
}

/// Effective pin scope of a session, matching `src/shared/session-pin.ts`.
pub(crate) fn session_pin_scope(session: &Session) -> Option<PinScope> {
    if !session.pinned {
        return None;
    }
    if session.live.project_pinned_at.is_some() && !session.live.is_scratch() {
        Some(PinScope::Project)
    } else {
        Some(PinScope::Global)
    }
}

/// Whether a sidebar row is currently listed (not archived, not unlisted, not a draft,
/// and none of its known ancestors are archived or unlisted).
pub(crate) fn session_is_listed(id: usize, sessions: &[Session]) -> bool {
    let Some(row) = sessions.get(id) else {
        return false;
    };
    if !row.session_available() || row.is_draft() {
        return false;
    }
    let key_to_idx = build_key_index(sessions);
    let mut seen = HashSet::from([id]);
    let mut cursor = row.live.parent_key();
    while let Some(parent_key) = cursor {
        let Some(&parent_idx) = key_to_idx.get(parent_key) else {
            break;
        };
        if !seen.insert(parent_idx) {
            break;
        }
        let parent = &sessions[parent_idx];
        if !parent.session_available() {
            return false;
        }
        cursor = parent.live.parent_key();
    }
    true
}

fn build_key_index(sessions: &[Session]) -> HashMap<&str, usize> {
    let mut map = HashMap::with_capacity(sessions.len());
    for (idx, session) in sessions.iter().enumerate() {
        if let Some(key) = session.live.session_key() {
            map.insert(key, idx);
        }
    }
    map
}

fn build_children_index(sessions: &[Session]) -> HashMap<usize, Vec<usize>> {
    let key_to_idx = build_key_index(sessions);
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    for (idx, session) in sessions.iter().enumerate() {
        if !session.session_available() || session.live.is_unlisted() || session.is_draft() {
            continue;
        }
        let Some(parent_key) = session.live.parent_key() else {
            continue;
        };
        let Some(&parent_idx) = key_to_idx.get(parent_key) else {
            continue;
        };
        if parent_idx == idx {
            continue;
        }
        let parent = &sessions[parent_idx];
        if !parent.session_available() {
            continue;
        }
        if parent.project != session.project
            || parent.live.is_scratch() != session.live.is_scratch()
        {
            continue;
        }
        children.entry(parent_idx).or_default().push(idx);
    }
    children
}

/// All available non-archived descendants of `root`, breadth-first and cycle-safe.
pub(crate) fn descendant_indices(root: usize, sessions: &[Session]) -> Vec<usize> {
    let Some(root_row) = sessions.get(root) else {
        return Vec::new();
    };
    if !root_row.session_available() || root_row.live.is_unlisted() {
        return Vec::new();
    }
    descendants_in(root, &build_children_index(sessions))
}

/// Build the hierarchy once for a batch of disjoint deletion roots.
pub(crate) fn delete_trees(roots: &[usize], sessions: &[Session]) -> Vec<(usize, Vec<usize>)> {
    let children = build_children_index(sessions);
    roots
        .iter()
        .map(|&root| (root, descendants_in(root, &children)))
        .collect()
}

fn descendants_in(root: usize, children: &HashMap<usize, Vec<usize>>) -> Vec<usize> {
    let mut seen = HashSet::from([root]);
    let mut queue = VecDeque::from([root]);
    let mut out = Vec::new();
    while let Some(parent) = queue.pop_front() {
        if let Some(kids) = children.get(&parent) {
            for &kid in kids {
                if seen.insert(kid) {
                    out.push(kid);
                    queue.push_back(kid);
                }
            }
        }
    }
    out
}

/// Drops any session whose ancestor is also in `ids`, since acting on an ancestor
/// already covers its descendants on the host. Mirrors `shared/session-archive.ts:rootSessionIds`.
pub(crate) fn root_session_indices(ids: &[usize], sessions: &[Session]) -> Vec<usize> {
    let mut unique = Vec::new();
    let mut picked = HashSet::new();
    for &id in ids {
        if id < sessions.len() && picked.insert(id) {
            unique.push(id);
        }
    }
    if unique.len() <= 1 {
        return unique;
    }
    let key_to_idx = build_key_index(sessions);
    unique
        .into_iter()
        .filter(|&id| {
            let mut seen = HashSet::from([id]);
            let mut parent_key = sessions[id].live.parent_key();
            while let Some(key) = parent_key {
                let Some(&parent_idx) = key_to_idx.get(key) else {
                    break;
                };
                if !seen.insert(parent_idx) {
                    break;
                }
                if picked.contains(&parent_idx) {
                    return false;
                }
                parent_key = sessions[parent_idx].live.parent_key();
            }
            true
        })
        .collect()
}

/// Groups `ids` into waves from deepest descendants to shallowest ancestors when a
/// selection contains both an ancestor and its descendant, so archiving alone marks
/// selected children archived before their parent promotes unselected sub-sessions.
/// Mirrors `shared/session-archive.ts:archiveWavesForAlone`.
pub(crate) fn archive_waves_for_alone(ids: &[usize], sessions: &[Session]) -> Vec<Vec<usize>> {
    let mut unique = Vec::new();
    let mut picked = HashSet::new();
    for &id in ids {
        if id < sessions.len() && picked.insert(id) {
            unique.push(id);
        }
    }
    if unique.is_empty() {
        return Vec::new();
    }
    if unique.len() == 1 {
        return vec![unique];
    }
    let key_to_idx = build_key_index(sessions);
    let mut by_depth: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut max_depth = 0usize;
    for &id in &unique {
        let mut depth = 0usize;
        let mut seen = HashSet::from([id]);
        let mut parent_key = sessions[id].live.parent_key();
        while let Some(key) = parent_key {
            let Some(&parent_idx) = key_to_idx.get(key) else {
                break;
            };
            if !seen.insert(parent_idx) {
                break;
            }
            if picked.contains(&parent_idx) {
                depth += 1;
            }
            parent_key = sessions[parent_idx].live.parent_key();
        }
        max_depth = max_depth.max(depth);
        by_depth.entry(depth).or_default().push(id);
    }
    let mut waves = Vec::new();
    for depth in (0..=max_depth).rev() {
        if let Some(wave) = by_depth.remove(&depth)
            && !wave.is_empty()
        {
            waves.push(wave);
        }
    }
    waves
}

/// Counts unselected listed sub-sessions belonging to any session in `ids`.
/// Mirrors upstream `useListedSubSessions`.
pub(crate) fn unselected_listed_subsession_count(ids: &[usize], sessions: &[Session]) -> usize {
    let picked: HashSet<usize> = ids.iter().copied().collect();
    let mut found: HashSet<usize> = HashSet::new();
    for &id in ids {
        for desc in descendant_indices(id, sessions) {
            if !picked.contains(&desc) {
                found.insert(desc);
            }
        }
    }
    found.len()
}

/// Sidebar multi-session selection state (Mod-click toggle, Shift-click range)
/// plus the transient undoable archive toast state shared across live and preview modes.
#[derive(Default)]
pub(crate) struct Selection {
    ids: Vec<usize>,
    /// Where a Shift-click range starts: the row picked last, or the session in front.
    anchor: Option<usize>,
    pub(crate) archive_undo: crate::host::live::sessions::archive_undo::State,
}

impl Selection {
    pub(crate) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub(super) fn retain_visible(&mut self, rows: Vec<usize>) {
        let visible: HashSet<_> = rows.into_iter().collect();
        self.ids.retain(|id| visible.contains(id));
        self.anchor = self.anchor.filter(|id| visible.contains(id));
    }

    #[cfg(test)]
    pub(crate) fn ids(&self) -> &[usize] {
        &self.ids
    }

    pub(crate) fn contains(&self, id: usize) -> bool {
        self.ids.contains(&id)
    }

    /// Mod-click: adds the row, or takes it out.
    pub(crate) fn toggle(&mut self, id: usize) {
        if let Some(pos) = self.ids.iter().position(|&other| other == id) {
            self.ids.remove(pos);
        } else {
            self.ids.push(id);
        }
        self.anchor = Some(id);
    }

    /// Shift-click: selects every row from the anchor (or active session) to `id` in sidebar order.
    pub(crate) fn select_range(&mut self, id: usize, current: Option<usize>, order: &[usize]) {
        let anchor = self.anchor.or(current);
        let from = anchor.and_then(|a| order.iter().position(|&item| item == a));
        let to = order.iter().position(|&item| item == id);
        let (Some(from), Some(to)) = (from, to) else {
            self.ids = vec![id];
            self.anchor = Some(id);
            return;
        };
        let (start, end) = if from < to { (from, to) } else { (to, from) };
        self.ids = order[start..=end].to_vec();
        self.anchor = self.anchor.or(anchor);
    }

    /// Clears the selection. Returns `true` if anything was cleared.
    pub(crate) fn clear(&mut self) -> bool {
        if self.ids.is_empty() && self.anchor.is_none() {
            return false;
        }
        self.ids.clear();
        self.anchor = None;
        true
    }

    /// The selection a row's menu acts on: several rows when `id` is among them, else `None`.
    pub(crate) fn selection_for(&self, id: usize) -> Option<&[usize]> {
        (self.ids.len() > 1 && self.ids.contains(&id)).then_some(self.ids.as_slice())
    }

    /// Drops rows that are no longer listed (archived, deleted, unlisted, or under an archived parent).
    pub(crate) fn prune(&mut self, sessions: &[Session]) -> bool {
        if self.ids.is_empty() && self.anchor.is_none() {
            return false;
        }
        let prev_len = self.ids.len();
        let prev_anchor = self.anchor;
        self.ids.retain(|&id| session_is_listed(id, sessions));
        if let Some(anchor) = self.anchor
            && !session_is_listed(anchor, sessions)
        {
            self.anchor = None;
        }
        self.ids.len() != prev_len || self.anchor != prev_anchor
    }

    /// Handles a sidebar row click with modifiers.
    /// Returns `true` when consumed as a multi-selection update (do NOT open the session);
    /// returns `false` on a plain click (clears selection so the caller opens the session).
    pub(crate) fn handle_row_click(
        &mut self,
        id: usize,
        current: Option<usize>,
        modifiers: Modifiers,
        order: &[usize],
    ) -> bool {
        let mod_only = if cfg!(target_os = "macos") {
            modifiers.platform && !modifiers.control && !modifiers.shift && !modifiers.alt
        } else {
            modifiers.control && !modifiers.platform && !modifiers.shift && !modifiers.alt
        };
        if mod_only {
            self.toggle(id);
            return true;
        }
        let shift_only =
            modifiers.shift && !modifiers.platform && !modifiers.control && !modifiers.alt;
        if shift_only {
            self.select_range(id, current, order);
            return true;
        }
        self.clear();
        false
    }
}

impl Workbench {
    /// Wiring hook for `sidebar.rs` session row click: pass the click event's modifiers.
    /// Returns `true` if handled as Mod-click / Shift-click selection (caller should NOT open the row).
    pub(crate) fn handle_sidebar_session_click(
        &mut self,
        id: usize,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        if !session_is_listed(id, &self.sessions) {
            return false;
        }
        self.sidebar.selection.prune(&self.sessions);
        let current = (self.page == Page::Chat && session_is_listed(self.active, &self.sessions))
            .then_some(self.active);
        let order = self.visible_sidebar_sessions();
        let handled = self
            .sidebar
            .selection
            .handle_row_click(id, current, modifiers, &order);
        cx.notify();
        handled
    }

    /// Clears multi-session selection (and Activity Completed selection on Esc / switch).
    pub(crate) fn clear_session_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let cleared_multi = self.sidebar.selection.clear();
        let cleared_completed = self.sidebar.completed_selection.borrow_mut().end();
        let cleared = cleared_multi || cleared_completed;
        if cleared {
            cx.notify();
        }
        cleared
    }

    /// Prunes archived/deleted sessions from multi-session selection.
    pub(crate) fn prune_session_selection(&mut self) {
        self.sidebar.selection.prune(&self.sessions);
    }

    /// Whether `id` is highlighted as part of the current sidebar multi-selection.
    pub(crate) fn is_session_selected(&self, id: usize) -> bool {
        self.sidebar.selection.contains(id)
    }

    /// Returns the multi-session targets when right-clicking a row in a multi-selection,
    /// or `None` when the menu should act on `id` alone.
    pub(crate) fn multi_session_targets_for(&self, id: usize) -> Option<Vec<usize>> {
        let slice = self.sidebar.selection.selection_for(id)?;
        let listed: Vec<usize> = slice
            .iter()
            .copied()
            .filter(|&row_id| session_is_listed(row_id, &self.sessions))
            .collect();
        (listed.len() > 1 && listed.contains(&id)).then_some(listed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Theme;

    fn sample_theme() -> Theme {
        Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn saved_session(key: &str, parent: Option<&str>, project: &str) -> Session {
        let mut s = Session::blank(project.into(), sample_theme());
        s.live.bind_test_hierarchy(key, parent, project.is_empty());
        s
    }

    #[test]
    fn toggle_and_shift_range_match_upstream_selection_semantics() {
        let mut sel = Selection::default();
        let order = [10, 20, 30, 40, 50];

        sel.toggle(20);
        assert_eq!(sel.ids(), &[20]);
        assert_eq!(sel.selection_for(20), None);

        sel.toggle(40);
        assert_eq!(sel.ids(), &[20, 40]);
        assert_eq!(sel.selection_for(20), Some(&[20, 40][..]));
        assert_eq!(sel.selection_for(30), None);

        // Shift-click extends from last anchor (40) backwards to 20.
        sel.select_range(20, Some(10), &order);
        assert_eq!(sel.ids(), &[20, 30, 40]);

        // Clearing resets ids and anchor; Shift-click then anchors at active session.
        assert!(sel.clear());
        assert!(!sel.clear());
        sel.select_range(40, Some(20), &order);
        assert_eq!(sel.ids(), &[20, 30, 40]);

        // Unlisted anchor falls back to single clicked item.
        sel.clear();
        sel.select_range(99, Some(20), &order);
        assert_eq!(sel.ids(), &[99]);
    }

    #[test]
    fn handle_row_click_uses_platform_mod_and_shift_and_plain_clears() {
        let mut sel = Selection::default();
        let order = [1, 2, 3, 4];
        let mod_key = if cfg!(target_os = "macos") {
            Modifiers {
                platform: true,
                ..Default::default()
            }
        } else {
            Modifiers {
                control: true,
                ..Default::default()
            }
        };
        assert!(sel.handle_row_click(1, Some(0), mod_key, &order));
        assert_eq!(sel.ids(), &[1]);
        assert!(sel.handle_row_click(
            3,
            Some(0),
            Modifiers {
                shift: true,
                ..Default::default()
            },
            &order,
        ));
        assert_eq!(sel.ids(), &[1, 2, 3]);
        // Plain click clears selection and returns false so row opens normally.
        assert!(!sel.handle_row_click(2, Some(0), Modifiers::default(), &order));
        assert!(sel.is_empty());
    }

    #[test]
    fn prune_drops_archived_rows_and_children_of_archived_parents() {
        let mut sessions = vec![
            saved_session("root", None, "/proj"),
            saved_session("child", Some("root"), "/proj"),
            saved_session("other", None, "/proj"),
            Session::blank("/proj".into(), sample_theme()),
        ];
        let mut sel = Selection::default();
        sel.toggle(0);
        sel.toggle(1);
        sel.toggle(2);
        sel.toggle(3); // draft
        assert!(sel.prune(&sessions));
        assert_eq!(sel.ids(), &[0, 1, 2]);

        // Archiving parent removes both parent and child from selection.
        sessions[0].archived = true;
        assert!(sel.prune(&sessions));
        assert_eq!(sel.ids(), &[2]);
    }

    #[test]
    fn root_indices_waves_and_subsession_counts_handle_deep_trees_and_cycles() {
        let sessions = vec![
            saved_session("p", None, "/proj"),              // 0
            saved_session("c1", Some("p"), "/proj"),        // 1
            saved_session("gc1", Some("c1"), "/proj"),      // 2
            saved_session("c2", Some("p"), "/proj"),        // 3
            saved_session("solo", None, "/proj"),           // 4
            saved_session("cyc_a", Some("cyc_b"), "/proj"), // 5
            saved_session("cyc_b", Some("cyc_a"), "/proj"), // 6
        ];

        assert_eq!(descendant_indices(0, &sessions), vec![1, 3, 2]);
        assert_eq!(root_session_indices(&[0, 1, 2, 4], &sessions), vec![0, 4]);
        assert_eq!(
            archive_waves_for_alone(&[0, 1, 2, 4], &sessions),
            vec![vec![2], vec![1], vec![0, 4]]
        );
        assert_eq!(unselected_listed_subsession_count(&[0], &sessions), 3);
        assert_eq!(unselected_listed_subsession_count(&[0, 1, 2], &sessions), 1);

        // Cycles terminate cleanly.
        assert_eq!(descendant_indices(5, &sessions), vec![6]);
        assert_eq!(root_session_indices(&[5], &sessions), vec![5]);
        assert!(!archive_waves_for_alone(&[5, 6], &sessions).is_empty());
    }

    #[test]
    fn pin_scope_helpers_match_shared_session_pin_rules() {
        let mut proj = saved_session("p1", None, "/proj");
        assert!(supports_project_pin(&proj));
        assert_eq!(session_pin_scope(&proj), None);

        proj.pinned = true;
        assert_eq!(session_pin_scope(&proj), Some(PinScope::Global));

        proj.live.project_pinned_at = Some(42);
        assert_eq!(session_pin_scope(&proj), Some(PinScope::Project));

        let child = saved_session("c1", Some("p1"), "/proj");
        assert!(!supports_project_pin(&child));

        let mut scratch = saved_session("s1", None, "");
        assert!(!supports_project_pin(&scratch));
        scratch.pinned = true;
        scratch.live.project_pinned_at = Some(42);
        assert_eq!(session_pin_scope(&scratch), Some(PinScope::Global));
    }
}
