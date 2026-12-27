//! Sidebar drag-to-reorder model and Workbench commit bridge for Pinned and Project session
//! lists, mirroring upstream `shared/sidebar-reorder-shift.ts`, `shared/session-pin.ts`,
//! and `features/split/sidebar-reorder.ts`.

use std::collections::{HashMap, HashSet};

use gpui::{Bounds, Context, DragMoveEvent, Pixels, Point, Window};

use super::{
    projects::{LivePinnedSort, LiveSessionSort, SortTarget},
    rows,
};
use crate::{Session, Workbench, split::SessionDrag};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DropPosition {
    Before,
    After,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ReorderGroup {
    Pinned,
    Project(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReorderHover {
    pub group: ReorderGroup,
    pub dragged_id: usize,
    pub target_id: usize,
    pub position: DropPosition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReorderSectionRow {
    pub id: usize,
    pub key: String,
    pub project_pinned: bool,
}

#[derive(Default)]
pub(crate) struct State {
    pub hover: Option<ReorderHover>,
    /// Demo/non-live per-project custom order fallback (real live mode persists to the host).
    pub local_project_orders: HashMap<String, Vec<String>>,
    pub local_custom_projects: HashSet<String>,
    pub local_pinned_order: Vec<String>,
    pub local_pinned_custom: bool,
}

impl State {
    pub(crate) fn clear_hover(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub(crate) fn drop_indicator_for(
        &self,
        group: &ReorderGroup,
        row_id: usize,
    ) -> Option<DropPosition> {
        let hover = self.hover.as_ref()?;
        (&hover.group == group && hover.target_id == row_id).then_some(hover.position)
    }

    pub(crate) fn is_dragging(&self, group: &ReorderGroup, row_id: usize) -> bool {
        self.hover
            .as_ref()
            .is_some_and(|h| &h.group == group && h.dragged_id == row_id)
    }
}

/// Stable identifier used for persisted `sessionOrder` / `pinnedSessionOrder`.
/// Uses the real host session key in live mode and a deterministic fallback in demo mode.
pub(crate) fn session_order_key(idx: usize, session: &Session) -> String {
    session
        .live
        .session_key()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("demo:{idx}"))
}

/// Resolves whether a pointer inside a row box targets `Before` (top half) or `After` (bottom half).
pub(crate) fn resolve_drop_position(local_y: f32, height: f32) -> DropPosition {
    if height <= 0.0 || local_y < height * 0.5 {
        DropPosition::Before
    } else {
        DropPosition::After
    }
}

/// Reorders `moved_id` before or after `target_id` within `rows`, disallowing self-drops,
/// cross-section drops across the project-pinned/unpinned boundary, and no-op moves so
/// drag-and-drop never triggers an unnecessary switch to Custom sort.
/// Mirrors `src/shared/session-pin.ts:reorderSectionRowIds`.
pub(crate) fn reorder_section_row_ids(
    rows: &[ReorderSectionRow],
    moved_id: usize,
    target_id: usize,
    position: DropPosition,
) -> Option<Vec<String>> {
    if moved_id == target_id || rows.len() < 2 {
        return None;
    }
    let moved = rows.iter().find(|r| r.id == moved_id)?;
    let target = rows.iter().find(|r| r.id == target_id)?;
    if moved.project_pinned != target.project_pinned {
        return None;
    }
    let current_keys: Vec<String> = rows.iter().map(|r| r.key.clone()).collect();
    let mut next: Vec<String> = rows
        .iter()
        .filter(|r| r.id != moved_id)
        .map(|r| r.key.clone())
        .collect();
    let target_at = next.iter().position(|k| k == &target.key)?;
    let insert_at = match position {
        DropPosition::Before => target_at,
        DropPosition::After => target_at + 1,
    };
    next.insert(insert_at, moved.key.clone());
    if next == current_keys {
        return None;
    }
    Some(next)
}

/// Merges a reordered visible pinned subset into the shared global pinned session order,
/// preserving hidden/other-host entries at their existing slots.
/// Mirrors `src/shared/session-pin.ts:mergePinnedSessionOrder`.
pub(crate) fn merge_pinned_session_order(
    sort_mode: LivePinnedSort,
    custom_order: &[String],
    global_order: &[String],
    reordered: &[String],
) -> Vec<String> {
    let mut unique_reordered = Vec::with_capacity(reordered.len());
    let mut own = HashSet::with_capacity(reordered.len());
    for id in reordered {
        if own.insert(id.clone()) {
            unique_reordered.push(id.clone());
        }
    }

    let mut base_order = Vec::new();
    let mut seen = HashSet::new();
    let mut append = |list: &[String]| {
        for id in list {
            if seen.insert(id.clone()) {
                base_order.push(id.clone());
            }
        }
    };
    if sort_mode == LivePinnedSort::Custom {
        append(custom_order);
        append(global_order);
    } else {
        append(global_order);
        append(custom_order);
    }
    append(&unique_reordered);

    let mut cursor = 0usize;
    base_order
        .into_iter()
        .map(|id| {
            if own.contains(&id) {
                let next = unique_reordered[cursor].clone();
                cursor += 1;
                next
            } else {
                id
            }
        })
        .collect()
}

/// Applies a custom persisted `order` to `ids` (preserving project-pinned vs unpinned separation
/// when `respect_project_pins` is true). Unlisted sessions are placed at the top (projects) or
/// bottom (pinned) in their existing tie-break order, matching `src/shared/session-pin.ts`.
pub(crate) fn apply_custom_session_order(
    ids: &mut [usize],
    sessions: &[Session],
    custom_order: &[String],
    unlisted_at_top: bool,
    respect_project_pins: bool,
) {
    if custom_order.is_empty() || ids.len() < 2 {
        return;
    }
    let rank: HashMap<&str, usize> = custom_order
        .iter()
        .enumerate()
        .map(|(idx, id)| (id.as_str(), idx))
        .collect();
    ids.sort_by_key(|&id| {
        let s = &sessions[id];
        let pin_bucket = if respect_project_pins {
            usize::from(s.live.project_pinned_at.is_none())
        } else {
            0
        };
        let key = session_order_key(id, s);
        let (list_bucket, pos) = match rank.get(key.as_str()).copied() {
            Some(r) => (usize::from(unlisted_at_top), r),
            None => (usize::from(!unlisted_at_top), usize::MAX),
        };
        (pin_bucket, list_bucket, pos)
    });
}

impl Workbench {
    pub(crate) fn custom_session_order_for_project(&self, project_key: &str) -> &[String] {
        if self.live.is_some() {
            if project_key.trim().is_empty() {
                &self.sidebar.projects.meta.no_project.session_order
            } else {
                self.sidebar
                    .projects
                    .meta
                    .by_path
                    .get(project_key)
                    .map_or(&[], |meta| meta.session_order.as_slice())
            }
        } else {
            self.sidebar
                .reorder
                .local_project_orders
                .get(project_key)
                .map_or(&[], Vec::as_slice)
        }
    }

    pub(crate) fn custom_pinned_session_order(&self) -> &[String] {
        if self.live.is_some() {
            &self.sidebar.projects.meta.no_project.pinned_session_order
        } else {
            &self.sidebar.reorder.local_pinned_order
        }
    }

    fn current_reorder_section_rows(&self, group: &ReorderGroup) -> Vec<ReorderSectionRow> {
        let mut real_indices: Vec<usize> = self
            .sessions
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                (s.session_available() && !s.is_draft() && s.live.source.listed()).then_some(i)
            })
            .collect();
        if real_indices.is_empty() {
            return Vec::new();
        }
        match group {
            ReorderGroup::Pinned => {
                real_indices.retain(|&i| rows::globally_pinned(&self.sessions[i]));
                if self.live.is_some() {
                    rows::sort_pinned_rows_with_order(
                        &mut real_indices,
                        &self.sessions,
                        self.sidebar.projects.meta.no_project.pinned_session_sort,
                        self.custom_pinned_session_order(),
                        self.demo,
                    );
                } else if self.sidebar.reorder.local_pinned_custom {
                    rows::sort_pinned_rows_with_order(
                        &mut real_indices,
                        &self.sessions,
                        LivePinnedSort::Custom,
                        self.custom_pinned_session_order(),
                        self.demo,
                    );
                } else {
                    rows::sort_rows(
                        &mut real_indices,
                        &self.sessions,
                        self.sidebar.pinned_sort,
                        self.demo,
                    );
                }
                real_indices
                    .into_iter()
                    .map(|id| ReorderSectionRow {
                        id,
                        key: session_order_key(id, &self.sessions[id]),
                        project_pinned: false,
                    })
                    .collect()
            }
            ReorderGroup::Project(project_key) => {
                let is_scratch = project_key.trim().is_empty();
                real_indices.retain(|&i| {
                    let s = &self.sessions[i];
                    !rows::globally_pinned(s)
                        && !s.live.is_child()
                        && if is_scratch {
                            s.project.trim().is_empty()
                        } else {
                            s.project == *project_key
                        }
                });
                let mode = self.session_sort_for_project(project_key);
                rows::sort_rows_with_order(
                    &mut real_indices,
                    &self.sessions,
                    mode,
                    self.custom_session_order_for_project(project_key),
                    self.demo,
                );
                rows::prioritize_drafts(
                    &mut real_indices,
                    &self.sessions,
                    &self.sidebar.hierarchy.borrow(),
                    mode,
                );
                real_indices
                    .into_iter()
                    .map(|id| ReorderSectionRow {
                        id,
                        key: session_order_key(id, &self.sessions[id]),
                        project_pinned: self.sessions[id].live.project_pinned_at.is_some(),
                    })
                    .collect()
            }
        }
    }

    pub(crate) fn on_sidebar_root_drag_move(
        &mut self,
        event: &DragMoveEvent<SessionDrag>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !event.bounds.contains(&event.event.position) && self.sidebar.reorder.clear_hover() {
            cx.notify();
        }
    }

    pub(crate) fn on_sidebar_row_drag_move(
        &mut self,
        group: &ReorderGroup,
        target_id: usize,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        dragged_id: usize,
        cx: &mut Context<Self>,
    ) {
        if !bounds.contains(&position) {
            return;
        }
        let drop_pos = resolve_drop_position(
            (position.y - bounds.origin.y).as_f32(),
            bounds.size.height.as_f32(),
        );
        let section_rows = self.current_reorder_section_rows(group);
        let next_hover = reorder_section_row_ids(&section_rows, dragged_id, target_id, drop_pos)
            .map(|_| ReorderHover {
                group: group.clone(),
                dragged_id,
                target_id,
                position: drop_pos,
            });
        let split_cleared = if next_hover.is_some() {
            self.split.clear_drop_hint()
        } else {
            false
        };
        if self.sidebar.reorder.hover != next_hover || split_cleared {
            self.sidebar.reorder.hover = next_hover;
            cx.notify();
        }
    }

    pub(crate) fn on_sidebar_row_drop(
        &mut self,
        group: ReorderGroup,
        target_id: usize,
        drag: &SessionDrag,
        cx: &mut Context<Self>,
    ) {
        let dragged_id = drag.0;
        let hover = self.sidebar.reorder.hover.take();
        self.split.clear_drop_hint();
        let drop_pos = hover
            .filter(|h| h.group == group && h.dragged_id == dragged_id && h.target_id == target_id)
            .map_or(DropPosition::Before, |h| h.position);

        let section_rows = self.current_reorder_section_rows(&group);
        let Some(next_order) =
            reorder_section_row_ids(&section_rows, dragged_id, target_id, drop_pos)
        else {
            cx.notify();
            return;
        };

        self.commit_sidebar_session_reorder(group, next_order, &section_rows, cx);
    }

    fn commit_sidebar_session_reorder(
        &mut self,
        group: ReorderGroup,
        next_order: Vec<String>,
        section_rows: &[ReorderSectionRow],
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        match group {
            ReorderGroup::Pinned => {
                if self.live.is_some() {
                    if !self.services_ready() {
                        self.notice(
                            t.tr("Connect to local services first.", "请先连接本机服务。"),
                            cx,
                        );
                        cx.notify();
                        return;
                    }
                    let prev_sort = self.sidebar.projects.meta.no_project.pinned_session_sort;
                    let global_order: Vec<String> =
                        section_rows.iter().map(|r| r.key.clone()).collect();
                    let merged = merge_pinned_session_order(
                        prev_sort,
                        &self.sidebar.projects.meta.no_project.pinned_session_order,
                        &global_order,
                        &next_order,
                    );
                    self.sidebar.projects.meta.no_project.pinned_session_sort =
                        LivePinnedSort::Custom;
                    self.sidebar.projects.meta.no_project.pinned_session_order = merged.clone();
                    self.set_live_pinned_sort_with_order(LivePinnedSort::Custom, Some(merged), cx);
                    if prev_sort != LivePinnedSort::Custom {
                        self.notice(
                            t.tr(
                                "Switched Pinned to custom order.",
                                "已切换「已置顶」为自定义排序。",
                            ),
                            cx,
                        );
                    }
                } else {
                    self.sidebar.reorder.local_pinned_custom = true;
                    self.sidebar.reorder.local_pinned_order = next_order;
                }
            }
            ReorderGroup::Project(project_key) => {
                let is_scratch = project_key.trim().is_empty();
                if self.live.is_some() {
                    if !self.services_ready() {
                        self.notice(
                            t.tr("Connect to local services first.", "请先连接本机服务。"),
                            cx,
                        );
                        cx.notify();
                        return;
                    }
                    let prev_sort = self.sidebar.projects.meta.session_sort_of(&project_key);
                    let target = if is_scratch {
                        self.sidebar.projects.meta.no_project.session_sort =
                            LiveSessionSort::Custom;
                        self.sidebar.projects.meta.no_project.session_order = next_order.clone();
                        SortTarget::NoProject
                    } else {
                        if let Some(meta) = self.sidebar.projects.meta.by_path.get_mut(&project_key)
                        {
                            meta.session_sort = LiveSessionSort::Custom;
                            meta.session_order = next_order.clone();
                        }
                        SortTarget::Project(project_key.clone())
                    };
                    self.set_live_session_sort_with_order(
                        target,
                        LiveSessionSort::Custom,
                        Some(next_order),
                        cx,
                    );
                    if prev_sort != LiveSessionSort::Custom {
                        let name = super::project_display_name(&project_key, t);
                        let msg = if t.zh {
                            format!("已切换「{name}」为自定义排序。")
                        } else {
                            format!("Switched {name} to custom order.")
                        };
                        self.notice(msg, cx);
                    }
                } else {
                    self.sidebar
                        .reorder
                        .local_custom_projects
                        .insert(project_key.clone());
                    self.sidebar
                        .reorder
                        .local_project_orders
                        .insert(project_key, next_order);
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message};

    fn row_item(id: usize, key: &str, project_pinned: bool) -> ReorderSectionRow {
        ReorderSectionRow {
            id,
            key: key.to_owned(),
            project_pinned,
        }
    }

    fn test_session(key: &str, project_pinned_at: Option<i64>) -> Session {
        let mut s = Session::new(
            "/proj".into(),
            key,
            FAKE_AGENT,
            vec![Message::User("hi".into())],
        );
        s.live.bind_test_hierarchy(key, None, false);
        s.live.project_pinned_at = project_pinned_at;
        s
    }

    #[test]
    fn reorder_section_row_ids_respects_pin_boundary_and_rejects_noops() {
        let rows = vec![
            row_item(0, "p1", true),
            row_item(1, "p2", true),
            row_item(2, "u1", false),
            row_item(3, "u2", false),
            row_item(4, "u3", false),
        ];

        // Moving u3 before u1 succeeds.
        assert_eq!(
            reorder_section_row_ids(&rows, 4, 2, DropPosition::Before),
            Some(vec![
                "p1".into(),
                "p2".into(),
                "u3".into(),
                "u1".into(),
                "u2".into(),
            ])
        );

        // Moving u1 after u2 succeeds.
        assert_eq!(
            reorder_section_row_ids(&rows, 2, 3, DropPosition::After),
            Some(vec![
                "p1".into(),
                "p2".into(),
                "u2".into(),
                "u1".into(),
                "u3".into(),
            ])
        );

        // Reordering within project-pinned rows succeeds.
        assert_eq!(
            reorder_section_row_ids(&rows, 1, 0, DropPosition::Before),
            Some(vec![
                "p2".into(),
                "p1".into(),
                "u1".into(),
                "u2".into(),
                "u3".into(),
            ])
        );

        // Crossing pinned/unpinned boundary is rejected.
        assert_eq!(
            reorder_section_row_ids(&rows, 2, 1, DropPosition::Before),
            None
        );
        assert_eq!(
            reorder_section_row_ids(&rows, 0, 2, DropPosition::After),
            None
        );

        // No-op adjacent drops (u1 before u2, u2 after u1, self-drop) return None.
        assert_eq!(
            reorder_section_row_ids(&rows, 2, 3, DropPosition::Before),
            None
        );
        assert_eq!(
            reorder_section_row_ids(&rows, 3, 2, DropPosition::After),
            None
        );
        assert_eq!(
            reorder_section_row_ids(&rows, 2, 2, DropPosition::Before),
            None
        );
    }

    #[test]
    fn merge_pinned_session_order_preserves_hidden_other_host_pins() {
        // In custom mode, hidden "remote-x" stays at slot 1 while visible local pins reorder.
        let merged = merge_pinned_session_order(
            LivePinnedSort::Custom,
            &["local-a".into(), "remote-x".into(), "local-b".into()],
            &["local-a".into(), "local-b".into()],
            &["local-b".into(), "local-a".into()],
        );
        assert_eq!(merged, vec!["local-b", "remote-x", "local-a"]);

        // Switching from Pin mode seeds from globalOrder first.
        let seeded = merge_pinned_session_order(
            LivePinnedSort::Pin,
            &["stale-z".into()],
            &["local-a".into(), "local-b".into()],
            &["local-b".into(), "local-a".into()],
        );
        assert_eq!(seeded, vec!["local-b", "local-a", "stale-z"]);
    }

    #[test]
    fn apply_custom_session_order_places_unlisted_at_top_for_projects_and_bottom_for_pinned() {
        let sessions = vec![
            test_session("s1", None),
            test_session("s2", None),
            test_session("s3", None),
            test_session("s-new", None),
        ];
        let mut proj_ids = vec![3, 0, 1, 2];
        apply_custom_session_order(
            &mut proj_ids,
            &sessions,
            &["s3".into(), "s1".into(), "s2".into()],
            true,
            true,
        );
        // Unlisted "s-new" (idx 3) stays at top; listed follow custom order [s3, s1, s2].
        assert_eq!(proj_ids, vec![3, 2, 0, 1]);

        let mut pinned_ids = vec![3, 0, 1, 2];
        apply_custom_session_order(
            &mut pinned_ids,
            &sessions,
            &["s2".into(), "s1".into()],
            false,
            false,
        );
        // Listed [s2, s1] come first; unlisted [s-new, s3] stay at bottom in existing order.
        assert_eq!(pinned_ids, vec![1, 0, 3, 2]);
    }

    #[test]
    fn resolve_drop_position_splits_at_row_midpoint() {
        assert_eq!(resolve_drop_position(0.0, 30.0), DropPosition::Before);
        assert_eq!(resolve_drop_position(14.9, 30.0), DropPosition::Before);
        assert_eq!(resolve_drop_position(15.0, 30.0), DropPosition::After);
        assert_eq!(resolve_drop_position(30.0, 30.0), DropPosition::After);
    }
}
