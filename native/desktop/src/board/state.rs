use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use crate::{Message, Session, Workbench};
use gpui::{Context, ListAlignment, ListState, Task, px};

use super::{
    DemoArtifact, ProjectInfo,
    model::{
        BOARD_STATUS_DEFAULT_LIMIT, BoardSectionId as Section, Entry, IndexedEntry, PlanProgress,
        Revision, RunState, index_messages, move_visible_section,
    },
};

#[derive(Default)]
pub(super) struct Group {
    pub(super) shown: Vec<usize>,
    pub(super) history: Vec<usize>,
    pub(super) waiting: usize,
    pub(super) failed: bool,
}

impl Group {
    pub(super) fn history_only(&self) -> bool {
        self.shown.is_empty() && !self.history.is_empty()
    }

    fn insert(&mut self, index: usize, state: RunState) {
        if state.live() {
            self.waiting += usize::from(state == RunState::Waiting);
            self.shown.push(index);
        } else {
            self.failed |= state.failed();
            self.history.push(index);
        }
    }
    fn insert_limited(&mut self, index: usize) {
        if self.shown.len() < BOARD_STATUS_DEFAULT_LIMIT {
            self.shown.push(index)
        } else {
            self.history.push(index)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Plan,
    Step(usize),
    Header(Section),
    Git,
    Item(usize),
    Demo(usize),
    Drawer(Section),
}

#[derive(Default)]
struct Preferences {
    project_open: bool,
    hide_plan: bool,
    history: BTreeMap<Section, bool>,
}

pub(crate) struct BoardState {
    order: Vec<Section>,
    closed: BTreeSet<Section>,
    preferences: BTreeMap<usize, Preferences>,
    peek: BTreeMap<Section, Task<()>>,
    session: usize,
    pub(super) rows: Vec<Row>,
    pub(super) list: ListState,
    pub(super) visible: Vec<Section>,
    pub(super) groups: [Group; 5],
    pub(super) items: Vec<IndexedEntry>,
    pub(super) project: ProjectInfo,
    pub(super) demo: Vec<DemoArtifact>,
    pub(super) plan: Option<PlanProgress>,
    pub(super) expanded: Option<usize>,
    pub(super) revision: Option<Revision>,
    processing: Option<(Revision, Task<()>)>,
    pub(super) logs: Option<super::logs::LogView>,
}

impl Default for BoardState {
    fn default() -> Self {
        Self {
            order: Section::DEFAULT_ORDER.to_vec(),
            closed: Default::default(),
            preferences: Default::default(),
            peek: Default::default(),
            session: usize::MAX,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(140.)),
            visible: Vec::new(),
            groups: Default::default(),
            items: Vec::new(),
            project: ProjectInfo::default(),
            demo: Vec::new(),
            plan: None,
            expanded: None,
            revision: None,
            processing: None,
            logs: None,
        }
    }
}

impl BoardState {
    fn select_session(&mut self, id: usize) {
        if self.session != id {
            self.session = id;
            self.peek.clear();
            self.revision = None;
            self.processing = None;
            self.expanded = None;
            self.logs = None;
            self.rows.clear();
            self.list.reset(0);
            self.items.clear();
            self.groups = Default::default();
            self.plan = None;
        }
    }

    pub(super) fn sync(&mut self, id: usize, s: &Session, cx: &mut Context<Workbench>) {
        self.select_session(id);
        let stamp = Revision::new(id, s);
        if self.revision == Some(stamp)
            || self
                .processing
                .as_ref()
                .is_some_and(|(pending, _)| *pending == stamp)
        {
            return;
        }
        let from = stamp.first_changed(self.revision);
        let messages = &s.messages[from..];
        let running = s.running;
        // A stream rewrites the last message. Re-index that suffix, never the whole
        // thread on a simple tail update. Larger pages and logs run off the UI thread.
        let small = messages.len() <= 32
            && messages
                .iter()
                .map(|msg| match msg {
                    Message::User(text) | Message::Assistant(text) => text.len(),
                    Message::Tool { title, body, .. } => title.len() + body.len(),
                    Message::Permission { title, detail, .. } => title.len() + detail.len(),
                    Message::Deck => 0,
                })
                .sum::<usize>()
                <= 8192;
        if small {
            self.processing = None;
            self.apply(stamp, from, index_messages(from, messages, running), cx);
        } else {
            let messages = messages.to_vec();
            let compute = cx
                .background_executor()
                .spawn(async move { index_messages(from, &messages, running) });
            let task = cx.spawn(async move |weak, cx| {
                let suffix = compute.await;
                weak.update(cx, |this, cx| {
                    if this.board.session == id
                        && this
                            .board
                            .processing
                            .as_ref()
                            .is_some_and(|(rev, _)| *rev == stamp)
                    {
                        this.board.processing = None;
                        if this.active == id && Revision::new(id, &this.sessions[id]) == stamp {
                            this.board.apply(stamp, from, suffix, cx);
                        }
                        cx.notify();
                    }
                })
                .ok();
            });
            self.processing = Some((stamp, task));
        }
    }

    fn apply(
        &mut self,
        stamp: Revision,
        from: usize,
        suffix: Vec<IndexedEntry>,
        cx: &mut Context<Workbench>,
    ) {
        let cut = self.items.partition_point(|item| item.msg_ix < from);
        let previous = self.revision.replace(stamp);
        if previous.is_some() && self.items[cut..] == suffix {
            return;
        }
        let live_keys = [Section::Agents, Section::Terminals].map(|section| {
            (
                section,
                self.groups[section.index()]
                    .shown
                    .iter()
                    .map(|&ix| self.items[ix].msg_ix)
                    .collect::<BTreeSet<_>>(),
            )
        });
        // A prepended history page or rewritten tool may occupy the previous row index.
        // Keep a detail open only if its identity survives the replacement.
        if let Some(ix) = self.expanded
            && ix >= cut
        {
            self.expanded = self.items.get(ix).and_then(|old| {
                suffix
                    .iter()
                    .position(|new| {
                        old.msg_ix == new.msg_ix
                            && match (&old.item, &new.item) {
                                (Entry::Command(a), Entry::Command(b)) => a.command == b.command,
                                (Entry::Reference(a), Entry::Reference(b)) => a == b,
                                _ => false,
                            }
                    })
                    .map(|position| position + cut)
            });
        }
        self.items.truncate(cut);
        self.items.extend(suffix);
        if let Some(log) = &mut self.logs {
            log.invalidate_runs();
        }
        self.rebuild_groups();
        for (section, live) in live_keys {
            let group = &self.groups[section.index()];
            if !self.closed.contains(&section)
                && !self
                    .preferences
                    .get(&self.session)
                    .is_some_and(|p| p.history.contains_key(&section))
                && group
                    .history
                    .iter()
                    .any(|&ix| live.contains(&self.items[ix].msg_ix))
            {
                self.peek.insert(
                    section,
                    cx.spawn(async move |weak, cx| {
                        cx.background_executor().timer(Duration::from_secs(5)).await;
                        weak.update(cx, |this, cx| {
                            this.board.peek.remove(&section);
                            cx.notify();
                        })
                        .ok();
                    }),
                );
            }
        }
        self.list.remeasure();
    }

    fn rebuild_groups(&mut self) {
        self.groups = Default::default();
        let mut refs = BTreeSet::new();
        let mut artifacts = BTreeSet::new();
        self.plan = None;
        let mut current_turn = true;
        for (ix, entry) in self.items.iter().enumerate().rev() {
            match &entry.item {
                Entry::Agent(agent) => self.groups[Section::Agents.index()].insert(ix, agent.state),
                Entry::Command(command) => {
                    self.groups[Section::Terminals.index()].insert(ix, command.state)
                }
                Entry::Reference(reference) if refs.insert(reference.canonical_key()) => {
                    self.groups[Section::Status.index()].insert_limited(ix)
                }
                Entry::Artifact { name, deleted }
                    if artifacts.insert(name.to_ascii_lowercase()) && !deleted =>
                {
                    self.groups[Section::Artifacts.index()].insert_limited(ix)
                }
                Entry::Plan(plan) if current_turn && self.plan.is_none() => {
                    self.plan = Some(plan.clone())
                }
                Entry::LastPrompt => current_turn = false,
                _ => {}
            }
        }
        for group in &mut self.groups {
            group.shown.sort_by_key(|&ix| {
                !matches!(&self.items[ix].item, Entry::Agent(a) if a.state == RunState::Waiting)
            });
            group.history.sort_by_key(|&ix| match &self.items[ix].item {
                Entry::Command(c) => !c.state.failed(),
                Entry::Agent(a) => !a.state.failed(),
                _ => true,
            });
        }
    }

    pub(super) fn project_open(&self) -> bool {
        self.preferences
            .get(&self.session)
            .is_some_and(|p| p.project_open)
    }
    pub(super) fn toggle_project(&mut self) {
        let p = self.preferences.entry(self.session).or_default();
        p.project_open = !p.project_open;
    }
    pub(super) fn plan_open(&self) -> bool {
        !self
            .preferences
            .get(&self.session)
            .is_some_and(|p| p.hide_plan)
    }
    pub(super) fn toggle_plan(&mut self) {
        let p = self.preferences.entry(self.session).or_default();
        p.hide_plan = !p.hide_plan;
    }
    pub(super) fn drawer_open(&self, id: Section) -> bool {
        self.preferences
            .get(&self.session)
            .and_then(|p| p.history.get(&id))
            .copied()
            .unwrap_or_else(|| self.peek.contains_key(&id))
    }
    pub(super) fn open(&self, id: Section) -> bool {
        if self.groups[id.index()].history_only() {
            self.drawer_open(id)
        } else {
            !self.closed.contains(&id)
        }
    }
    pub(super) fn toggle(&mut self, id: Section, history: bool) {
        if history || self.groups[id.index()].history_only() {
            let open = self.drawer_open(id);
            self.preferences
                .entry(self.session)
                .or_default()
                .history
                .insert(id, !open);
        } else if !self.closed.remove(&id) {
            self.closed.insert(id);
        }
        self.peek.remove(&id);
    }
    pub(super) fn reorder(&mut self, from: Section, to: Section) {
        let find = |id| self.visible.iter().position(|&v| v == id);
        if let (Some(a), Some(b)) = (find(from), find(to)) {
            move_visible_section(&mut self.order, &self.visible, a, b);
        }
    }
    pub(super) fn prepare_rows(&mut self, progress: Option<(usize, usize)>) {
        if self.plan.as_ref().is_none_or(|plan| plan.msg_ix.is_none()) {
            self.plan = progress
                .filter(|&(_, total)| total > 0)
                .map(|(done, total)| PlanProgress {
                    done: done.min(total),
                    total,
                    msg_ix: None,
                    steps: Vec::new(),
                });
        }
        let mut rows = Vec::new();
        if let Some(plan) = &self.plan {
            rows.push(Row::Plan);
            if self.plan_open() {
                rows.extend((0..plan.steps.len()).map(Row::Step));
            }
        }
        self.visible.clear();
        for &id in &self.order {
            let group = &self.groups[id.index()];
            let git = id == Section::Git && self.project.branch.is_some();
            let demo = id == Section::Artifacts && !self.demo.is_empty();
            if !git && !demo && group.shown.is_empty() && group.history.is_empty() {
                continue;
            }
            self.visible.push(id);
            rows.push(Row::Header(id));
            if !self.open(id) {
                continue;
            }
            if git {
                rows.push(Row::Git);
            }
            if demo {
                rows.extend((0..self.demo.len()).map(Row::Demo));
            }
            rows.extend(group.shown.iter().copied().map(Row::Item));
            if !group.history.is_empty() {
                if !group.history_only() {
                    rows.push(Row::Drawer(id));
                }
                if self.drawer_open(id) {
                    rows.extend(group.history.iter().copied().map(Row::Item));
                }
            }
        }
        if self.rows != rows {
            let prefix = self
                .rows
                .iter()
                .zip(&rows)
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = self.rows[prefix..]
                .iter()
                .rev()
                .zip(rows[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            self.list.splice(
                prefix..self.rows.len() - suffix,
                rows.len() - prefix - suffix,
            );
            self.rows = rows;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(title: &str, body: &str) -> Message {
        Message::Tool {
            title: title.into(),
            body: body.into(),
            info: None,
            expanded: false,
        }
    }

    fn snapshot(messages: &[Message]) -> BoardState {
        let mut board = BoardState::default();
        board.select_session(0);
        board.items = index_messages(0, messages, true);
        board.rebuild_groups();
        board.prepare_rows(None);
        board
    }

    #[test]
    fn latest_plan_is_scoped_to_the_current_turn_and_falls_back_to_summary() {
        let mut board = snapshot(&[
            Message::User("request".into()),
            tool("Plan", "[ ] Old"),
            tool("Plan", "[x] Read\n[>] 复查\n[ ] Test"),
        ]);
        let plan = board.plan.as_ref().unwrap();
        assert_eq!((plan.done, plan.total, plan.msg_ix), (1, 3, Some(2)));
        assert_eq!(
            board.rows,
            [Row::Plan, Row::Step(0), Row::Step(1), Row::Step(2)]
        );
        board.toggle_plan();
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Plan]);
        board
            .items
            .extend(index_messages(3, &[Message::User("next".into())], true));
        board.rebuild_groups();
        board.prepare_rows(None);
        assert!(board.rows.is_empty());
        board.prepare_rows(Some((5, 6)));
        let plan = board.plan.as_ref().unwrap();
        assert_eq!((plan.done, plan.total, plan.msg_ix), (5, 6, None));
        assert_eq!(board.rows, [Row::Plan]);
        board.prepare_rows(Some((0, 0)));
        assert!(board.rows.is_empty());
    }

    #[test]
    fn folded_history_places_failures_first_and_remembers_each_session() {
        let mut board = snapshot(&[
            tool("Run cargo test", "Failed"),
            tool("Run cargo check", "some output"),
        ]);
        let section = Section::Terminals;
        assert_eq!(board.rows, [Row::Header(section)]);
        board.toggle(section, false);
        board.prepare_rows(None);
        assert_eq!(
            board.rows,
            [Row::Header(section), Row::Item(0), Row::Item(1)]
        );
        assert_eq!(board.list.item_count(), 3);
        board.toggle_project();
        board.expanded = Some(1);
        board.select_session(1);
        board.prepare_rows(None);
        assert!(!board.project_open());
        assert!(!board.drawer_open(section));
        assert!(board.expanded.is_none());
        assert!(board.rows.is_empty() && board.items.is_empty());
        assert_eq!(board.list.item_count(), 0);
        board.select_session(0);
        assert!(board.project_open() && board.drawer_open(section));
    }

    #[test]
    fn pending_approvals_stay_visible_and_history_is_separate() {
        let mut board = snapshot(&[
            Message::Permission {
                title: "pending".into(),
                detail: String::new(),
                approved: None,
            },
            Message::Permission {
                title: "reviewed".into(),
                detail: String::new(),
                approved: Some(false),
            },
            tool("Explore the repository (subagent)", "Running..."),
        ]);
        let section = Section::Agents;
        assert_eq!(board.groups[section.index()].waiting, 1);
        assert_eq!(
            board.rows,
            [
                Row::Header(section),
                Row::Item(0),
                Row::Item(2),
                Row::Drawer(section)
            ]
        );
        board.toggle(section, true);
        board.prepare_rows(None);
        assert_eq!(board.rows.last(), Some(&Row::Item(1)));
        board.toggle(section, false);
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Header(section)]);
    }

    #[test]
    fn references_and_artifacts_use_the_latest_entry_and_bounded_drawers() {
        let mut messages = (1..=10)
            .map(|n| Message::User(format!("owner/repo#{n}")))
            .collect::<Vec<_>>();
        messages.extend([
            Message::Assistant("https://github.com/Owner/Repo/pull/1".into()),
            tool("create_artifact: deck", "ok"),
            tool("update_artifact: deck", "ok"),
            tool("create_artifact: old", "ok"),
            tool("delete_artifact: old", "ok"),
            tool("create_artifact: failed", "Failed"),
        ]);
        let mut board = snapshot(&messages);
        let status = &board.groups[Section::Status.index()];
        assert_eq!((status.shown.len(), status.history.len()), (8, 2));
        assert_eq!(board.items[status.shown[0]].msg_ix, 10);
        let artifacts = &board.groups[Section::Artifacts.index()];
        assert_eq!(artifacts.shown.len(), 1);
        assert_eq!(board.items[artifacts.shown[0]].msg_ix, 12);
        assert_eq!(board.visible, [Section::Status, Section::Artifacts]);
        board.reorder(Section::Artifacts, Section::Status);
        board.prepare_rows(None);
        assert_eq!(board.visible, [Section::Artifacts, Section::Status]);
        assert_eq!(board.order.len(), Section::DEFAULT_ORDER.len());
    }

    #[test]
    fn absent_git_data_never_presents_a_clean_repository() {
        let mut board = snapshot(&[]);
        board.project.path = Some("E:/local/habit-tracker".into());
        board.prepare_rows(None);
        assert!(board.rows.is_empty());
        board.project.branch = Some("feat/local-streaks".into());
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Header(Section::Git), Row::Git]);
    }
}
