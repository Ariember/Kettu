//! A negative offset moves back. Positive offsets follow the forward stack.
//! Entries retain their timestamps when crossing several places at once.
use crate::{
    Page, Session, Workbench,
    actions::{
        Overlay,
        details::{DetailStatus, DetailTarget, detail_presentation},
    },
    settings::SectionId,
    sidebar,
    ui::Theme,
};
use gpui::{Context, Pixels, Point, ScrollHandle, Task, WeakFocusHandle, Window};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

const LIMIT: usize = 50;
const MENU_LIMIT: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SubPage {
    #[default]
    Root,
    Tasks,
    Workflows,
}

pub(super) fn normalize_subpage(page: Page, subpage: SubPage, live: bool) -> SubPage {
    if !live {
        return SubPage::Root;
    }
    match (page, subpage) {
        (Page::Overview, SubPage::Tasks) => SubPage::Tasks,
        (Page::Marketplace, SubPage::Workflows) => SubPage::Workflows,
        _ => SubPage::Root,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub page: Page,
    pub subpage: SubPage,
    pub detail: Option<DetailTarget>,
    pub session: usize,
    pub settings: Option<SectionId>,
}

#[derive(Clone)]
struct Step {
    place: Place,
    title_hint: Option<String>,
    visited: Instant,
}

#[derive(Debug, PartialEq, Eq)]
enum JumpOutcome {
    Moved(Place),
    Pruned,
    Unchanged,
}

pub(crate) struct HistoryRow {
    pub offset: i32,
    pub title: String,
    pub icon: &'static str,
    pub time: String,
}

#[derive(Default)]
pub(crate) struct History {
    back: Vec<Step>,
    forward: Vec<Step>,
    pub cursor: Option<usize>,
    pub scroll: ScrollHandle,
    anchors: [Rc<Cell<Option<Point<Pixels>>>>; 2],
    pub(super) origin: Option<WeakFocusHandle>,
    hold: Option<Task<()>>,
    held: bool,
    restoring: bool,
    landing: Option<(Page, SubPage)>,
}

impl History {
    pub(super) fn push(&mut self, place: Place, title_hint: Option<String>) {
        if self.restoring {
            return;
        }
        self.forward.clear();
        if let Some(last) = self.back.last_mut()
            && last.place == place
        {
            if title_hint.is_some() {
                last.title_hint = title_hint;
            }
            last.visited = Instant::now();
            return;
        }
        if self.back.len() == LIMIT {
            self.back.remove(0);
        }
        self.back.push(Step {
            place,
            title_hint,
            visited: Instant::now(),
        });
    }

    pub(super) fn is_restoring(&self) -> bool {
        self.restoring
    }

    pub(super) fn set_restoring(&mut self, restoring: bool) -> bool {
        let prev = self.restoring;
        self.restoring = restoring;
        prev
    }

    pub(super) fn set_landing(&mut self, landing: Option<(Page, SubPage)>) {
        self.landing = landing;
    }

    pub(super) fn clear_landing(&mut self) {
        self.landing = None;
    }

    pub(super) fn consume_landing(&mut self, page: Page, subpage: SubPage) -> bool {
        if self.landing == Some((page, subpage)) {
            self.landing = None;
            true
        } else {
            false
        }
    }

    pub(super) fn remove_session(&mut self, id: usize) {
        for stack in [&mut self.back, &mut self.forward] {
            stack.retain(|step| step.place.session != id);
        }
    }

    fn preview_jump(&self, offset: i32, showable: &[bool]) -> Option<Place> {
        let from = if offset < 0 {
            &self.back
        } else if offset > 0 {
            &self.forward
        } else {
            return None;
        };
        let distance = offset.unsigned_abs() as usize;
        if distance == 0 || distance > from.len() {
            return None;
        }
        if distance == 1 {
            from.iter()
                .enumerate()
                .rev()
                .find(|(idx, _)| showable.get(*idx).copied().unwrap_or(false))
                .map(|(_, step)| step.place.clone())
        } else {
            let idx = from.len() - distance;
            showable
                .get(idx)
                .copied()
                .unwrap_or(false)
                .then(|| from[idx].place.clone())
        }
    }

    fn jump_matching(
        &mut self,
        current: Place,
        current_hint: Option<String>,
        offset: i32,
        showable: &[bool],
    ) -> JumpOutcome {
        let (from, to) = if offset < 0 {
            (&mut self.back, &mut self.forward)
        } else if offset > 0 {
            (&mut self.forward, &mut self.back)
        } else {
            return JumpOutcome::Unchanged;
        };
        let distance = offset.unsigned_abs() as usize;
        if distance == 0 || distance > from.len() {
            return JumpOutcome::Unchanged;
        }
        if distance == 1 {
            let orig_len = from.len();
            while let Some(step) = from.pop() {
                let idx = from.len();
                if showable.get(idx).copied().unwrap_or(false) {
                    if to.len() == LIMIT {
                        to.remove(0);
                    }
                    to.push(Step {
                        place: current,
                        title_hint: current_hint,
                        visited: Instant::now(),
                    });
                    return JumpOutcome::Moved(step.place);
                }
            }
            return if from.len() < orig_len {
                JumpOutcome::Pruned
            } else {
                JumpOutcome::Unchanged
            };
        }
        let target_index = from.len() - distance;
        if !showable.get(target_index).copied().unwrap_or(false) {
            from.remove(target_index);
            return JumpOutcome::Pruned;
        }
        if to.len() == LIMIT {
            to.remove(0);
        }
        to.push(Step {
            place: current,
            title_hint: current_hint,
            visited: Instant::now(),
        });
        for (offset_from_target, step) in from.drain(target_index + 1..).enumerate().rev() {
            let orig_idx = target_index + 1 + offset_from_target;
            if showable.get(orig_idx).copied().unwrap_or(false) {
                if to.len() == LIMIT {
                    to.remove(0);
                }
                to.push(step);
            }
        }
        from.pop()
            .map(|step| JumpOutcome::Moved(step.place))
            .unwrap_or(JumpOutcome::Unchanged)
    }

    #[cfg(test)]
    fn jump(&mut self, current: Place, offset: i32) -> Option<Place> {
        let len = if offset < 0 {
            self.back.len()
        } else {
            self.forward.len()
        };
        let all_showable = vec![true; len];
        match self.jump_matching(current, None, offset, &all_showable) {
            JumpOutcome::Moved(place) => Some(place),
            JumpOutcome::Pruned | JumpOutcome::Unchanged => None,
        }
    }

    pub(crate) fn reset_cursor(&mut self) {
        self.cursor = None;
        self.scroll.set_offset(gpui::Point::default());
    }

    pub(crate) fn cancel_hold(&mut self) {
        self.hold = None;
    }

    pub(crate) fn anchor(&self, back: bool) -> Rc<Cell<Option<Point<Pixels>>>> {
        self.anchors[usize::from(back)].clone()
    }

    pub(crate) fn take_held(&mut self) -> bool {
        std::mem::take(&mut self.held)
    }
}

fn ago(elapsed: Duration, t: Theme) -> String {
    let minutes = elapsed.as_secs() / 60;
    match minutes {
        0 => t.tr("just now", "刚刚").to_owned(),
        1..60 => format!("{minutes} {}", t.tr("min", "分钟")),
        60..1440 => format!("{} {}", minutes / 60, t.tr("h", "小时")),
        _ => format!("{} {}", minutes / 1440, t.tr("d", "天")),
    }
}

fn place_presentation(
    place: &Place,
    session_title: Option<&str>,
    session_agent: &'static str,
    detail_live_title: Option<&str>,
    title_hint: Option<&str>,
    t: Theme,
) -> (String, &'static str) {
    if let Some(section) = place.settings {
        (
            format!(
                "{} › {}",
                sidebar::page_label(Page::Settings, t),
                section.title(t)
            ),
            sidebar::page_icon(Page::Settings),
        )
    } else if let Some(detail) = place.detail.as_ref() {
        detail_presentation(detail, detail_live_title, title_hint, t)
    } else if place.page == Page::Overview && place.subpage == SubPage::Tasks {
        (t.tr("Tasks", "任务").to_owned(), "Layers01Icon")
    } else if place.page == Page::Marketplace && place.subpage == SubPage::Workflows {
        (t.tr("Workflows", "工作流").to_owned(), "FlowIcon")
    } else if place.page == Page::Chat
        && let Some(title) = session_title
    {
        (title.to_owned(), session_agent)
    } else {
        (
            sidebar::page_label(place.page, t).to_owned(),
            sidebar::page_icon(place.page),
        )
    }
}

impl Workbench {
    fn can_show_place(&self, place: &Place) -> bool {
        if !self
            .sessions
            .get(place.session)
            .is_some_and(Session::session_available)
        {
            return false;
        }
        if place.settings.is_some() {
            return true;
        }
        if self.live.is_some() && !place.page.available_in_live() {
            return false;
        }
        let Some(detail) = place.detail.as_ref() else {
            return true;
        };
        !matches!(self.detail_status(detail), DetailStatus::Missing)
    }

    pub(crate) fn can_back(&self) -> bool {
        self.history
            .back
            .iter()
            .any(|step| self.can_show_place(&step.place))
    }

    pub(crate) fn can_forward(&self) -> bool {
        self.history
            .forward
            .iter()
            .any(|step| self.can_show_place(&step.place))
    }

    pub(crate) fn history_destination(&self, back: bool) -> Option<String> {
        let steps = if back {
            &self.history.back
        } else {
            &self.history.forward
        };
        let step = steps
            .iter()
            .rev()
            .find(|step| self.can_show_place(&step.place))?;
        self.history_presentation(&step.place, step.title_hint.as_deref())
            .map(|(title, _)| title)
    }

    fn history_presentation(
        &self,
        place: &Place,
        hint: Option<&str>,
    ) -> Option<(String, &'static str)> {
        let session = self.sessions.get(place.session)?;
        let title = (!session.messages.is_empty()).then_some(session.title.as_str());
        let detail = place.detail.as_ref().and_then(|d| self.detail_title(d));
        Some(place_presentation(
            place,
            title,
            session.agent,
            detail.as_deref(),
            hint,
            self.theme,
        ))
    }

    pub(crate) fn go_to_history(
        &mut self,
        offset: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if offset == 0 {
            self.dismiss(window, cx);
            return;
        }
        let showable: Vec<bool> = if offset < 0 {
            self.history
                .back
                .iter()
                .map(|step| self.can_show_place(&step.place))
                .collect()
        } else {
            self.history
                .forward
                .iter()
                .map(|step| self.can_show_place(&step.place))
                .collect()
        };
        let preview = self.history.preview_jump(offset, &showable);
        if let Some(target) = preview.as_ref()
            && let Some(reason) = self.detail_leave_blocker(target, cx)
        {
            self.notice(reason, cx);
            return;
        }
        let current = self.place();
        let current_hint = self.place_title_hint(&current);
        let outcome = self
            .history
            .jump_matching(current, current_hint, offset, &showable);
        match outcome {
            JumpOutcome::Moved(place) => self.restore(place, window, cx),
            JumpOutcome::Pruned => cx.notify(),
            JumpOutcome::Unchanged => {}
        }
    }

    pub(crate) fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(
            self.overlay,
            Some(Overlay::History | Overlay::HistoryMenu(..))
        ) {
            self.history.origin = window
                .focused(cx)
                .filter(|_| !self.layout.drawer && !self.sidebar.peek.visible())
                .map(|handle| handle.downgrade());
        }
        self.sidebar.close_popups();
        self.history.cancel_hold();
        self.history.reset_cursor();
        self.open_query(Overlay::History, String::new(), window, cx);
    }

    pub(crate) fn history_menu(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(anchor) = self.history.anchor(back).get() else {
            return;
        };
        let enabled = if back {
            self.can_back()
        } else {
            self.can_forward()
        };
        if self.overlay.is_some() || !enabled {
            return;
        }
        self.history.origin = window
            .focused(cx)
            .filter(|_| !self.layout.drawer && !self.sidebar.peek.visible())
            .map(|handle| handle.downgrade());
        self.sidebar.close_popups();
        self.history.cancel_hold();
        self.history.reset_cursor();
        self.overlay = Some(Overlay::HistoryMenu(back, anchor));
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn hold_history(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.history.held = false;
        self.history.hold = Some(cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(450))
                .await;
            let _ = cx.update(|window, cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |this, cx| {
                        if this.overlay.is_none() {
                            this.history.held = true;
                            this.history_menu(back, window, cx);
                        }
                    });
                }
            });
        }));
    }

    pub(crate) fn history_rows(&self, query: &str) -> Vec<HistoryRow> {
        let t = self.theme;
        let filter = query.trim().to_lowercase();
        let row =
            |place: &Place, title_hint: Option<&str>, offset: i32, visited: Option<Instant>| {
                if offset != 0 && !self.can_show_place(place) {
                    return None;
                }
                let (title, icon) = self.history_presentation(place, title_hint)?;
                if !filter.is_empty() && !title.to_lowercase().contains(&filter) {
                    return None;
                }
                let time = visited
                    .map(|at| ago(at.elapsed(), t))
                    .unwrap_or_else(|| t.tr("Current", "当前").to_owned());
                Some(HistoryRow {
                    offset,
                    title,
                    icon,
                    time,
                })
            };
        let stack = |back| {
            let entries = if back {
                &self.history.back
            } else {
                &self.history.forward
            };
            entries
                .iter()
                .rev()
                .enumerate()
                .filter_map(move |(i, step)| {
                    let offset = if back { -1 } else { 1 } * (i as i32 + 1);
                    row(
                        &step.place,
                        step.title_hint.as_deref(),
                        offset,
                        Some(step.visited),
                    )
                })
        };
        if let Some(Overlay::HistoryMenu(back, _)) = self.overlay {
            return stack(back).take(MENU_LIMIT).collect();
        }
        let current = self.place();
        stack(false)
            .rev()
            .chain(row(&current, None, 0, None))
            .chain(stack(true))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn place(id: usize) -> Place {
        Place {
            page: Page::Chat,
            subpage: SubPage::Root,
            detail: None,
            session: id,
            settings: None,
        }
    }

    fn surface(page: Page, subpage: SubPage) -> Place {
        Place {
            page,
            subpage,
            detail: None,
            session: 0,
            settings: None,
        }
    }

    fn detail_place(page: Page, subpage: SubPage, detail: DetailTarget, session: usize) -> Place {
        Place {
            page,
            subpage,
            detail: Some(detail),
            session,
            settings: None,
        }
    }

    #[test]
    fn multi_step_jump_preserves_order_in_both_directions() {
        let mut h = History::default();
        for id in 0..4 {
            h.push(place(id), None);
        }
        assert_eq!(h.jump(place(4), -3), Some(place(1)));
        assert_eq!(h.jump(place(1), 1), Some(place(2)));
        assert_eq!(h.jump(place(2), 2), Some(place(4)));
        assert_eq!(h.jump(place(4), -4), Some(place(0)));
        assert_eq!(h.jump(place(0), 5), None);
        assert_eq!(h.jump(place(0), 4), Some(place(4)));
    }

    #[test]
    fn archiving_and_new_visits_remove_stale_entries() {
        let mut h = History::default();
        for id in 0..=LIMIT {
            h.push(place(id), None);
        }
        assert_eq!(h.back.len(), LIMIT);
        assert_eq!(h.back[0].place, place(1));
        assert_eq!(h.jump(place(LIMIT + 1), -2), Some(place(LIMIT - 1)));
        h.remove_session(LIMIT);
        assert_eq!(h.jump(place(LIMIT - 1), 1), Some(place(LIMIT + 1)));
        assert_eq!(h.jump(place(LIMIT + 1), -1), Some(place(LIMIT - 1)));
        h.push(place(0), None);
        assert!(h.forward.is_empty());
    }

    #[test]
    fn subpage_history_preserves_tasks_and_workflows_across_back_and_forward() {
        let overview = surface(Page::Overview, SubPage::Root);
        let tasks = surface(Page::Overview, SubPage::Tasks);
        let artifacts = surface(Page::Artifacts, SubPage::Root);
        let marketplace = surface(Page::Marketplace, SubPage::Root);
        let workflows = surface(Page::Marketplace, SubPage::Workflows);

        // Overview -> Tasks -> Artifacts -> Back -> Back -> Forward
        let mut h = History::default();
        h.push(overview.clone(), None);
        h.push(tasks.clone(), None);
        assert_eq!(h.jump(artifacts.clone(), -1), Some(tasks.clone()));
        assert_eq!(h.jump(tasks.clone(), -1), Some(overview.clone()));
        assert_eq!(h.jump(overview.clone(), 1), Some(tasks.clone()));
        assert_eq!(h.jump(tasks.clone(), 1), Some(artifacts.clone()));

        // Marketplace -> Workflows -> Tasks -> Back -> Forward -> Back -> Back
        let mut h = History::default();
        h.push(marketplace.clone(), None);
        h.push(workflows.clone(), None);
        assert_eq!(h.jump(tasks.clone(), -1), Some(workflows.clone()));
        assert_eq!(h.jump(workflows.clone(), 1), Some(tasks.clone()));
        assert_eq!(h.jump(tasks.clone(), -2), Some(marketplace.clone()));
        assert_eq!(h.jump(marketplace.clone(), 1), Some(workflows.clone()));
        assert_eq!(h.jump(workflows.clone(), 1), Some(tasks));
    }

    #[test]
    fn subpage_normalization_blocks_demo_and_mismatched_parents() {
        assert_eq!(
            normalize_subpage(Page::Overview, SubPage::Tasks, true),
            SubPage::Tasks
        );
        assert_eq!(
            normalize_subpage(Page::Marketplace, SubPage::Workflows, true),
            SubPage::Workflows
        );
        assert_eq!(
            normalize_subpage(Page::Overview, SubPage::Tasks, false),
            SubPage::Root
        );
        assert_eq!(
            normalize_subpage(Page::Marketplace, SubPage::Workflows, false),
            SubPage::Root
        );
        assert_eq!(
            normalize_subpage(Page::Overview, SubPage::Workflows, true),
            SubPage::Root
        );
        assert_eq!(
            normalize_subpage(Page::Marketplace, SubPage::Tasks, true),
            SubPage::Root
        );
    }

    #[test]
    fn history_titles_distinguish_tasks_and_workflows_from_parent_pages() {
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
            place_presentation(
                &surface(Page::Overview, SubPage::Tasks),
                None,
                "",
                None,
                None,
                en
            ),
            ("Tasks".to_owned(), "Layers01Icon")
        );
        assert_eq!(
            place_presentation(
                &surface(Page::Overview, SubPage::Tasks),
                None,
                "",
                None,
                None,
                zh
            ),
            ("任务".to_owned(), "Layers01Icon")
        );
        assert_eq!(
            place_presentation(
                &surface(Page::Overview, SubPage::Root),
                None,
                "",
                None,
                None,
                en
            ),
            ("Overview".to_owned(), "KanbanIcon")
        );
        assert_eq!(
            place_presentation(
                &surface(Page::Marketplace, SubPage::Workflows),
                None,
                "",
                None,
                None,
                en
            ),
            ("Workflows".to_owned(), "FlowIcon")
        );
        assert_eq!(
            place_presentation(
                &surface(Page::Marketplace, SubPage::Workflows),
                None,
                "",
                None,
                None,
                zh
            ),
            ("工作流".to_owned(), "FlowIcon")
        );
        assert_eq!(
            place_presentation(
                &surface(Page::Marketplace, SubPage::Root),
                None,
                "",
                None,
                None,
                en
            ),
            ("Marketplace".to_owned(), "Store01Icon")
        );
    }

    #[test]
    fn task_session_task_round_trip_and_object_switching_preserve_forward_stack() {
        let task_a = detail_place(
            Page::Overview,
            SubPage::Tasks,
            DetailTarget::Task("task-a".into()),
            0,
        );
        let step_session = place(2);
        let task_b = detail_place(
            Page::Overview,
            SubPage::Tasks,
            DetailTarget::Task("task-b".into()),
            2,
        );

        let mut h = History::default();
        // Task A -> step session -> Task B
        h.push(task_a.clone(), Some("Ship A".into()));
        h.push(step_session.clone(), None);

        // Back -> step session, then Back -> Task A
        assert_eq!(h.jump(task_b.clone(), -1), Some(step_session.clone()));
        // Restoring must never clear forward or push duplicates.
        let prev = h.set_restoring(true);
        h.push(task_b.clone(), Some("Ship B".into()));
        h.set_restoring(prev);
        assert_eq!(h.forward.len(), 1);
        assert_eq!(h.jump(step_session.clone(), -1), Some(task_a.clone()));
        assert_eq!(h.forward.len(), 2);

        // Forward -> step session -> Forward -> Task B
        assert_eq!(h.jump(task_a.clone(), 1), Some(step_session.clone()));
        assert_eq!(h.jump(step_session, 1), Some(task_b));
        assert!(h.forward.is_empty());
    }

    #[test]
    fn object_history_deduplicates_and_skips_missing_objects() {
        let art_a = detail_place(
            Page::Artifacts,
            SubPage::Root,
            DetailTarget::Artifact("art-a".into()),
            0,
        );
        let art_deleted = detail_place(
            Page::Artifacts,
            SubPage::Root,
            DetailTarget::Artifact("art-deleted".into()),
            0,
        );
        let art_b = detail_place(
            Page::Artifacts,
            SubPage::Root,
            DetailTarget::Artifact("art-b".into()),
            0,
        );

        let mut h = History::default();
        h.push(art_a.clone(), Some("Doc A".into()));
        // Consecutive duplicate push updates in place without duplicating the stack.
        h.push(art_a.clone(), Some("Doc A v2".into()));
        assert_eq!(h.back.len(), 1);
        assert_eq!(h.back[0].title_hint.as_deref(), Some("Doc A v2"));

        h.push(art_deleted.clone(), Some("Deleted Doc".into()));
        assert_eq!(h.back.len(), 2);

        let showable: Vec<bool> = h
            .back
            .iter()
            .map(|step| step.place.detail != Some(DetailTarget::Artifact("art-deleted".into())))
            .collect();
        assert_eq!(h.preview_jump(-1, &showable), Some(art_a.clone()));
        assert_eq!(
            h.jump_matching(art_b.clone(), Some("Doc B".into()), -1, &showable),
            JumpOutcome::Moved(art_a.clone())
        );
        // Deleted entry was skipped and dropped; forward only holds current Art B.
        assert!(h.back.is_empty());
        assert_eq!(h.forward.len(), 1);
        assert_eq!(h.forward[0].place, art_b);
        assert_eq!(
            h.jump_matching(art_a, Some("Doc A v2".into()), 1, &[true]),
            JumpOutcome::Moved(art_b)
        );
    }

    #[test]
    fn multi_step_jump_and_pruning_handle_missing_objects_without_polluting_forward() {
        let bot_a = detail_place(
            Page::Bots,
            SubPage::Root,
            DetailTarget::Bot("bot-a".into()),
            0,
        );
        let rt_dead = detail_place(
            Page::Routines,
            SubPage::Root,
            DetailTarget::Routine("rt-dead".into()),
            0,
        );
        let wf_b = detail_place(
            Page::Marketplace,
            SubPage::Workflows,
            DetailTarget::Workflow("wf-b".into()),
            0,
        );

        let mut h = History::default();
        h.push(bot_a.clone(), Some("Fox".into()));
        h.push(rt_dead.clone(), Some("Deleted Routine".into()));

        // Multi-step jump to Bot A skips putting the dead intermediate Routine into forward.
        assert_eq!(
            h.jump_matching(
                wf_b.clone(),
                Some("Release Flow".into()),
                -2,
                &[true, false]
            ),
            JumpOutcome::Moved(bot_a.clone())
        );
        assert!(h.back.is_empty());
        assert_eq!(h.forward.len(), 1);
        assert_eq!(h.forward[0].place, wf_b);

        // Single-step Back when only a missing entry remains prunes it without touching forward.
        h.back.push(Step {
            place: rt_dead,
            title_hint: Some("Deleted Routine".into()),
            visited: Instant::now(),
        });
        assert_eq!(h.preview_jump(-1, &[false]), None);
        assert_eq!(
            h.jump_matching(bot_a, Some("Fox".into()), -1, &[false]),
            JumpOutcome::Pruned
        );
        assert!(h.back.is_empty());
        assert_eq!(h.forward.len(), 1);
        assert_eq!(h.forward[0].place, wf_b);
    }

    #[test]
    fn place_presentation_renders_object_detail_titles_and_icons() {
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };

        let task = detail_place(
            Page::Overview,
            SubPage::Tasks,
            DetailTarget::Task("task-a".into()),
            0,
        );
        assert_eq!(
            place_presentation(&task, None, "", Some("Ship v2"), None, en),
            ("Task › Ship v2".to_owned(), "Layers01Icon")
        );
        assert_eq!(
            place_presentation(&task, None, "", None, Some("发布 v2"), zh),
            ("任务 › 发布 v2".to_owned(), "Layers01Icon")
        );

        let wf = detail_place(
            Page::Marketplace,
            SubPage::Workflows,
            DetailTarget::Workflow("wf-a".into()),
            0,
        );
        assert_eq!(
            place_presentation(&wf, None, "", Some("Deploy"), None, en),
            ("Workflow › Deploy".to_owned(), "FlowIcon")
        );
    }

    #[test]
    fn landing_coalesce_consumes_only_matching_surface_once() {
        let mut h = History::default();
        h.set_landing(Some((Page::Artifacts, SubPage::Root)));
        assert!(!h.consume_landing(Page::Bots, SubPage::Root));
        assert!(h.consume_landing(Page::Artifacts, SubPage::Root));
        assert!(!h.consume_landing(Page::Artifacts, SubPage::Root));
    }
}
