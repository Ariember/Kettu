//! A negative offset moves back. Positive offsets follow the forward stack.
//! Entries retain their timestamps when crossing several places at once.
use crate::{Page, Workbench, actions::Overlay, settings::SectionId, sidebar, ui::Theme};
use gpui::{Context, ScrollHandle, Task, Window};
use std::time::{Duration, Instant};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub page: Page,
    pub subpage: SubPage,
    pub session: usize,
    pub settings: Option<SectionId>,
}

#[derive(Clone, Copy)]
struct Step {
    place: Place,
    visited: Instant,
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
    hold: Option<Task<()>>,
}

impl History {
    pub(super) fn push(&mut self, place: Place) {
        self.forward.clear();
        if self.back.len() == LIMIT {
            self.back.remove(0);
        }
        self.back.push(Step {
            place,
            visited: Instant::now(),
        });
    }

    pub(super) fn remove_session(&mut self, id: usize) {
        for stack in [&mut self.back, &mut self.forward] {
            stack.retain(|step| step.place.session != id);
        }
    }

    fn jump(&mut self, current: Place, offset: i32) -> Option<Place> {
        let (from, to) = if offset < 0 {
            (&mut self.back, &mut self.forward)
        } else {
            (&mut self.forward, &mut self.back)
        };
        let distance = offset.unsigned_abs() as usize;
        if distance == 0 || distance > from.len() {
            return None;
        }
        to.push(Step {
            place: current,
            visited: Instant::now(),
        });
        to.extend(from.drain(from.len() - distance + 1..).rev());
        from.pop().map(|step| step.place)
    }

    pub(crate) fn reset_cursor(&mut self) {
        self.cursor = None;
        self.scroll.set_offset(gpui::Point::default());
    }

    pub(crate) fn cancel_hold(&mut self) {
        self.hold = None;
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
    place: Place,
    session_title: Option<&str>,
    session_agent: &'static str,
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
    pub(crate) fn can_back(&self) -> bool {
        !self.history.back.is_empty()
    }
    pub(crate) fn can_forward(&self) -> bool {
        !self.history.forward.is_empty()
    }

    pub(crate) fn go_to_history(
        &mut self,
        offset: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(place) = self.history.jump(self.place(), offset) {
            self.restore(place, window, cx);
        } else if offset == 0 {
            self.dismiss(window, cx);
        }
    }

    pub(crate) fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.close_popups();
        self.history.cancel_hold();
        self.history.reset_cursor();
        self.open_query(Overlay::History, String::new(), window, cx);
    }

    pub(crate) fn history_menu(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.close_popups();
        self.history.reset_cursor();
        self.overlay = Some(Overlay::HistoryMenu(back, window.mouse_position()));
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn hold_history(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.history.hold = Some(cx.spawn_in(window, async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(450))
                .await;
            let _ = cx.update(|window, cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |this, cx| {
                        if this.overlay.is_none() {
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
        let row = |place: Place, offset, visited: Option<Instant>| {
            let session = self.sessions.get(place.session)?;
            let session_title = (!session.messages.is_empty()).then_some(session.title.as_str());
            let (title, icon) = place_presentation(place, session_title, session.agent, t);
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
                    row(step.place, offset, Some(step.visited))
                })
        };
        if let Some(Overlay::HistoryMenu(back, _)) = self.overlay {
            return stack(back).take(MENU_LIMIT).collect();
        }
        stack(false)
            .rev()
            .chain(row(self.place(), 0, None))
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
            session: id,
            settings: None,
        }
    }

    fn surface(page: Page, subpage: SubPage) -> Place {
        Place {
            page,
            subpage,
            session: 0,
            settings: None,
        }
    }

    #[test]
    fn multi_step_jump_preserves_order_in_both_directions() {
        let mut h = History::default();
        for id in 0..4 {
            h.push(place(id));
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
            h.push(place(id));
        }
        assert_eq!(h.back.len(), LIMIT);
        assert_eq!(h.back[0].place, place(1));
        assert_eq!(h.jump(place(LIMIT + 1), -2), Some(place(LIMIT - 1)));
        h.remove_session(LIMIT);
        assert_eq!(h.jump(place(LIMIT - 1), 1), Some(place(LIMIT + 1)));
        assert_eq!(h.jump(place(LIMIT + 1), -1), Some(place(LIMIT - 1)));
        h.push(place(0));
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
        h.push(overview);
        h.push(tasks);
        assert_eq!(h.jump(artifacts, -1), Some(tasks));
        assert_eq!(h.jump(tasks, -1), Some(overview));
        assert_eq!(h.jump(overview, 1), Some(tasks));
        assert_eq!(h.jump(tasks, 1), Some(artifacts));

        // Marketplace -> Workflows -> Tasks -> Back -> Forward -> Back -> Back
        let mut h = History::default();
        h.push(marketplace);
        h.push(workflows);
        assert_eq!(h.jump(tasks, -1), Some(workflows));
        assert_eq!(h.jump(workflows, 1), Some(tasks));
        assert_eq!(h.jump(tasks, -2), Some(marketplace));
        assert_eq!(h.jump(marketplace, 1), Some(workflows));
        assert_eq!(h.jump(workflows, 1), Some(tasks));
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
            place_presentation(surface(Page::Overview, SubPage::Tasks), None, "", en),
            ("Tasks".to_owned(), "Layers01Icon")
        );
        assert_eq!(
            place_presentation(surface(Page::Overview, SubPage::Tasks), None, "", zh),
            ("任务".to_owned(), "Layers01Icon")
        );
        assert_eq!(
            place_presentation(surface(Page::Overview, SubPage::Root), None, "", en),
            ("Overview".to_owned(), "KanbanIcon")
        );
        assert_eq!(
            place_presentation(surface(Page::Marketplace, SubPage::Workflows), None, "", en),
            ("Workflows".to_owned(), "FlowIcon")
        );
        assert_eq!(
            place_presentation(surface(Page::Marketplace, SubPage::Workflows), None, "", zh),
            ("工作流".to_owned(), "FlowIcon")
        );
        assert_eq!(
            place_presentation(surface(Page::Marketplace, SubPage::Root), None, "", en),
            ("Marketplace".to_owned(), "Store01Icon")
        );
    }
}
