use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use crate::{
    Message, Session, Workbench,
    board_live::{BackgroundTask, LiveSubagent, TaskKind, TaskStatus},
};
use gpui::{Context, ListAlignment, ListState, Task, px};

use super::{
    DemoArtifact, ProjectInfo,
    model::{
        BOARD_STATUS_DEFAULT_LIMIT, BoardSectionId as Section, CommandRunKind, Entry, IndexedEntry,
        PlanProgress, Revision, RunState, index_messages, move_visible_section,
    },
    plugin_status::{BOARD_PLUGIN_STATUS_LIMIT, PluginStatusRow, PluginStatusTone},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LiveBgTask {
    pub(super) task: BackgroundTask,
    pub(super) msg_ix: Option<usize>,
    pub(super) fallback_output: Arc<str>,
}

pub(super) fn bg_run_state(task: &BackgroundTask) -> RunState {
    match task.status {
        TaskStatus::Running => RunState::Running,
        TaskStatus::Failed => RunState::Failed,
        TaskStatus::Stopped => RunState::Stopped,
        TaskStatus::Completed => {
            if let Some(summary) = task.summary.as_deref()
                && let Some(code) = parse_bg_exit_code(summary)
            {
                return RunState::Exit(code);
            }
            RunState::Exit(0)
        }
    }
}

fn parse_bg_exit_code(summary: &str) -> Option<i32> {
    let lower = summary.to_ascii_lowercase();
    let idx = lower.find("exit code ")?;
    let rest = &summary[idx + "exit code ".len()..];
    let token: String = rest
        .chars()
        .enumerate()
        .take_while(|&(i, c)| c.is_ascii_digit() || (i == 0 && c == '-'))
        .map(|(_, c)| c)
        .collect();
    token.parse::<i32>().ok()
}

pub(super) fn bg_command_kind(kind: TaskKind) -> CommandRunKind {
    match kind {
        TaskKind::Monitor => CommandRunKind::Monitor,
        TaskKind::Timer => CommandRunKind::Timer,
        TaskKind::Cron => CommandRunKind::Cron,
        TaskKind::Shell | TaskKind::Workflow | TaskKind::Other => CommandRunKind::Shell,
    }
}

#[derive(Default)]
pub(super) struct Group {
    pub(super) shown: Vec<usize>,
    pub(super) history: Vec<usize>,
    pub(super) waiting: usize,
    pub(super) failed: bool,
}

impl Group {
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
    BgTask(usize),
    Item(usize),
    PluginStatus(usize),
    Demo(usize),
    Drawer(Section),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CardEdges {
    pub slot: usize,
    pub first: bool,
    pub last: bool,
}

impl CardEdges {
    pub(super) const COUNT: usize = Section::DEFAULT_ORDER.len() + 1;
}

#[derive(Default)]
struct Preferences {
    project_open: bool,
    hide_plan: bool,
    history: BTreeMap<Section, bool>,
}

// These inputs come from outside BoardState. Changes to indexed entries and
// disclosure state invalidate the prepared rows at their mutation sites.
#[derive(Clone, Copy, PartialEq, Eq)]
struct RowInputs {
    git: bool,
    demos: usize,
    progress: Option<(usize, usize)>,
}

pub(crate) struct BoardState {
    prepared: Option<RowInputs>,
    order: Vec<Section>,
    closed: BTreeSet<Section>,
    preferences: BTreeMap<usize, Preferences>,
    peek: BTreeMap<Section, Task<()>>,
    session: usize,
    pub(super) rows: Vec<Row>,
    pub(super) floating: bool,
    card_starts: Vec<(usize, usize)>,
    pub(super) list: ListState,
    pub(super) visible: Vec<Section>,
    pub(super) groups: [Group; 5],
    pub(super) items: Vec<IndexedEntry>,
    pub(super) bg_tasks: Vec<LiveBgTask>,
    pub(super) bg_shown: Vec<usize>,
    pub(super) bg_history: Vec<usize>,
    pub(super) bg_failed: bool,
    pub(super) subagents: Vec<LiveSubagent>,
    pub(super) sub_shown: Vec<usize>,
    pub(super) sub_history: Vec<usize>,
    pub(super) plugin_status: Vec<PluginStatusRow>,
    pub(super) plugin_status_shown: Vec<usize>,
    pub(super) plugin_status_history: Vec<usize>,
    pub(super) plugin_status_failed: bool,
    pub(super) plugin_status_attention: bool,
    pub(super) claimed_msg_ix: BTreeSet<usize>,
    pub(super) project: ProjectInfo,
    pub(super) live_project: Option<super::live::LiveProjectView>,
    pub(super) git_query_key: Option<(usize, String)>,
    pub(super) demo: Vec<DemoArtifact>,
    pub(super) plan: Option<Arc<PlanProgress>>,
    pub(super) expanded: Option<usize>,
    pub(crate) expanded_bg: Option<String>,
    pub(super) revision: Option<Revision>,
    processing: Option<(Revision, Task<()>)>,
    pub(super) logs: Option<super::logs::LogView>,
}

impl Default for BoardState {
    fn default() -> Self {
        Self {
            prepared: None,
            order: Section::DEFAULT_ORDER.to_vec(),
            closed: Default::default(),
            preferences: Default::default(),
            peek: Default::default(),
            session: usize::MAX,
            rows: Vec::new(),
            floating: false,
            card_starts: Vec::with_capacity(CardEdges::COUNT),
            list: ListState::new(0, ListAlignment::Top, px(140.)),
            visible: Vec::new(),
            groups: Default::default(),
            items: Vec::new(),
            bg_tasks: Vec::new(),
            bg_shown: Vec::new(),
            bg_history: Vec::new(),
            bg_failed: false,
            subagents: Vec::new(),
            sub_shown: Vec::new(),
            sub_history: Vec::new(),
            plugin_status: Vec::new(),
            plugin_status_shown: Vec::new(),
            plugin_status_history: Vec::new(),
            plugin_status_failed: false,
            plugin_status_attention: false,
            claimed_msg_ix: BTreeSet::new(),
            project: ProjectInfo::default(),
            live_project: None,
            git_query_key: None,
            demo: Vec::new(),
            plan: None,
            expanded: None,
            expanded_bg: None,
            revision: None,
            processing: None,
            logs: None,
        }
    }
}

impl BoardState {
    const SUBAGENT_ROW_BIT: usize = 1 << (usize::BITS - 1);

    pub(super) fn encode_subagent_row(ix: usize) -> usize {
        Self::SUBAGENT_ROW_BIT | ix
    }

    pub(super) fn decode_subagent_row(ix: usize) -> Option<usize> {
        (ix & Self::SUBAGENT_ROW_BIT != 0).then_some(ix & !Self::SUBAGENT_ROW_BIT)
    }

    pub(crate) fn is_log_watching(&self, task_id: &str) -> bool {
        self.logs
            .as_ref()
            .is_some_and(|log| log.is_watching_bg(task_id))
    }

    pub(crate) fn sync_subagents(&mut self, next: Vec<LiveSubagent>) {
        if self.subagents == next {
            return;
        }
        self.prepared = None;
        self.subagents = next;
        self.sub_shown.clear();
        self.sub_history.clear();
        for (ix, sub) in self.subagents.iter().enumerate() {
            if sub.running || sub.waiting {
                self.sub_shown.push(ix);
            } else {
                self.sub_history.push(ix);
            }
        }
        self.sub_shown
            .sort_by_key(|&ix| !self.subagents[ix].waiting);
        self.list.remeasure();
    }

    pub(crate) fn github_reference_urls(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut urls = Vec::new();
        for entry in self.items.iter().rev() {
            if let Entry::Reference(reference) = &entry.item
                && seen.insert(reference.url.clone())
            {
                urls.push(reference.url.clone());
                if urls.len() >= 64 {
                    break;
                }
            }
        }
        urls
    }

    fn select_session(&mut self, id: usize) {
        if self.session != id {
            self.session = id;
            self.prepared = None;
            self.peek.clear();
            self.revision = None;
            self.processing = None;
            self.expanded = None;
            self.expanded_bg = None;
            self.logs = None;
            self.rows.clear();
            self.list.reset(0);
            self.items.clear();
            self.bg_tasks.clear();
            self.bg_shown.clear();
            self.bg_history.clear();
            self.bg_failed = false;
            self.subagents.clear();
            self.sub_shown.clear();
            self.sub_history.clear();
            self.plugin_status.clear();
            self.plugin_status_shown.clear();
            self.plugin_status_history.clear();
            self.plugin_status_failed = false;
            self.plugin_status_attention = false;
            self.claimed_msg_ix.clear();
            self.live_project = None;
            self.git_query_key = None;
            self.groups = Default::default();
            self.plan = None;
        }
    }

    pub(super) fn sync_background(
        &mut self,
        tasks: &[BackgroundTask],
        resolve_anchor: impl Fn(&str) -> Option<usize>,
    ) {
        let mut next_claimed = BTreeSet::new();
        let mut next_bg = Vec::with_capacity(tasks.len());
        for task in tasks {
            let msg_ix = task.entry_anchor.as_deref().and_then(&resolve_anchor);
            if let Some(ix) = msg_ix {
                next_claimed.insert(ix);
            }
            let fallback_output = msg_ix
                .and_then(|ix| {
                    let start = self.items.partition_point(|entry| entry.msg_ix < ix);
                    self.items[start..]
                        .iter()
                        .take_while(|entry| entry.msg_ix == ix)
                        .find_map(|entry| match &entry.item {
                            Entry::Command(cmd) => Some(cmd.output.clone()),
                            _ => None,
                        })
                })
                .unwrap_or_else(|| Arc::from(""));
            next_bg.push(LiveBgTask {
                task: task.clone(),
                msg_ix,
                fallback_output,
            });
        }
        if next_bg == self.bg_tasks && next_claimed == self.claimed_msg_ix {
            return;
        }
        self.bg_tasks = next_bg;
        self.claimed_msg_ix = next_claimed;
        self.bg_shown.clear();
        self.bg_history.clear();
        self.bg_failed = false;
        for (ix, item) in self.bg_tasks.iter().enumerate() {
            let state = bg_run_state(&item.task);
            if state.live() {
                self.bg_shown.push(ix);
            } else {
                self.bg_failed |= state.failed();
                self.bg_history.push(ix);
            }
        }
        if self
            .expanded_bg
            .as_deref()
            .is_some_and(|id| !self.bg_tasks.iter().any(|t| t.task.id == id))
        {
            self.expanded_bg = None;
        }
        if let Some(log) = &mut self.logs {
            log.invalidate_runs();
        }
        self.rebuild_groups();
        self.list.remeasure();
    }

    pub(super) fn sync_plugin_status(&mut self, next: Vec<PluginStatusRow>) {
        if self.plugin_status == next {
            return;
        }
        self.prepared = None;
        self.plugin_status = next;
        self.plugin_status_shown.clear();
        self.plugin_status_history.clear();
        self.plugin_status_failed = false;
        self.plugin_status_attention = false;
        for (ix, row) in self.plugin_status.iter().enumerate() {
            let is_failed = row.is_error || row.tone == PluginStatusTone::Danger;
            let is_attention = is_failed || row.tone == PluginStatusTone::Warning;
            self.plugin_status_failed |= is_failed;
            self.plugin_status_attention |= is_attention;
            if ix < BOARD_PLUGIN_STATUS_LIMIT {
                self.plugin_status_shown.push(ix);
            } else {
                self.plugin_status_history.push(ix);
            }
        }
        self.list.remeasure();
    }

    pub(super) fn section_shown_len(&self, id: Section) -> usize {
        let base = self.groups[id.index()].shown.len();
        match id {
            Section::Agents => base + self.sub_shown.len(),
            Section::Terminals => base + self.bg_shown.len(),
            Section::Status => base + self.plugin_status_shown.len(),
            _ => base,
        }
    }

    pub(super) fn section_history_len(&self, id: Section) -> usize {
        let base = self.groups[id.index()].history.len();
        match id {
            Section::Agents => base + self.sub_history.len(),
            Section::Terminals => base + self.bg_history.len(),
            Section::Status => base + self.plugin_status_history.len(),
            _ => base,
        }
    }

    pub(super) fn section_waiting_len(&self, id: Section) -> usize {
        let base = self.groups[id.index()].waiting;
        if id == Section::Agents {
            base + self
                .sub_shown
                .iter()
                .filter(|&&ix| self.subagents[ix].waiting)
                .count()
        } else {
            base
        }
    }

    pub(super) fn section_history_only(&self, id: Section) -> bool {
        self.section_shown_len(id) == 0 && self.section_history_len(id) > 0
    }

    pub(super) fn section_failed(&self, id: Section) -> bool {
        self.groups[id.index()].failed
            || (id == Section::Terminals && self.bg_failed)
            || (id == Section::Status && self.plugin_status_failed)
            || (id == Section::Git
                && self
                    .live_project
                    .as_ref()
                    .is_some_and(|view| view.git_section_failed()))
    }

    pub(super) fn has_git_section(&self) -> bool {
        match &self.live_project {
            Some(view) => view.show_git_section(),
            None => self.project.branch.is_some(),
        }
    }

    fn sync_plan(&mut self, session: &Session) {
        let plan = session
            .host_info
            .task_plan
            .as_ref()
            .filter(|plan| plan.current)
            .and_then(|plan| plan.progress.as_ref());
        if self.plan.as_ref().filter(|p| !p.steps.is_empty()) != plan {
            self.plan = plan.cloned();
            // A step can wrap to a different height without changing the row count.
            let end = self
                .rows
                .iter()
                .take_while(|row| matches!(row, Row::Plan | Row::Step(_)))
                .count();
            if end > 0 {
                self.list.remeasure_items(0..end);
            }
            self.prepared = None;
        }
    }

    pub(super) fn sync(&mut self, id: usize, s: &Session, cx: &mut Context<Workbench>) {
        self.select_session(id);
        // Plan-only frames leave the message revision unchanged.
        self.sync_plan(s);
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
                    Message::Marker { .. } | Message::Subagent { .. } | Message::Deck => 0,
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
                            this.board.prepared = None;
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
        self.prepared = None;
        self.groups = Default::default();
        let mut refs = BTreeSet::new();
        let mut artifacts = BTreeSet::new();
        for (ix, entry) in self.items.iter().enumerate().rev() {
            match &entry.item {
                Entry::Agent(agent) => self.groups[Section::Agents.index()].insert(ix, agent.state),
                Entry::Command(command) if !self.claimed_msg_ix.contains(&entry.msg_ix) => {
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
        self.prepared = None;
    }
    pub(super) fn drawer_open(&self, id: Section) -> bool {
        self.preferences
            .get(&self.session)
            .and_then(|p| p.history.get(&id))
            .copied()
            .unwrap_or_else(|| self.peek.contains_key(&id))
    }
    pub(super) fn open(&self, id: Section) -> bool {
        if self.section_history_only(id) {
            self.drawer_open(id)
        } else {
            !self.closed.contains(&id)
        }
    }
    pub(super) fn toggle(&mut self, id: Section, history: bool) {
        if history || self.section_history_only(id) {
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
        self.prepared = None;
    }
    pub(super) fn reorder(&mut self, from: Section, to: Section) {
        let find = |id| self.visible.iter().position(|&v| v == id);
        if let (Some(a), Some(b)) = (find(from), find(to)) {
            move_visible_section(&mut self.order, &self.visible, a, b);
            self.prepared = None;
        }
    }
    pub(super) fn set_floating(&mut self, floating: bool) {
        if self.floating != floating {
            self.floating = floating;
            self.list.remeasure();
        }
    }

    pub(super) fn card_edges(&self, ix: usize) -> CardEdges {
        let next = self.card_starts.partition_point(|&(start, _)| start <= ix);
        let (start, slot) = self.card_starts[next - 1];
        let end = self
            .card_starts
            .get(next)
            .map_or(self.rows.len(), |&(index, _)| index);
        CardEdges {
            slot,
            first: start == ix,
            last: ix + 1 == end,
        }
    }

    pub(super) fn prepare_rows(&mut self, progress: Option<(usize, usize)>) {
        let inputs = RowInputs {
            git: self.has_git_section(),
            demos: self.demo.len(),
            progress,
        };
        if self.prepared == Some(inputs) {
            return;
        }
        self.prepared = Some(inputs);
        if self.plan.as_ref().is_none_or(|plan| plan.steps.is_empty()) {
            self.plan = progress
                .filter(|&(_, total)| total > 0)
                .map(|(done, total)| {
                    Arc::new(PlanProgress {
                        done: done.min(total),
                        total,
                        step: None,
                        steps: Vec::new(),
                    })
                });
        }
        let mut rows = Vec::new();
        self.card_starts.clear();
        if let Some(plan) = &self.plan {
            self.card_starts.push((0, 0));
            rows.push(Row::Plan);
            if self.plan_open() {
                rows.extend((0..plan.steps.len()).map(Row::Step));
            }
        }
        self.visible.clear();
        for &id in &self.order {
            let group = &self.groups[id.index()];
            let git = id == Section::Git && inputs.git;
            let demo = id == Section::Artifacts && inputs.demos > 0;
            let shown_len = self.section_shown_len(id);
            let history_len = self.section_history_len(id);
            if !git && !demo && shown_len == 0 && history_len == 0 {
                continue;
            }
            self.visible.push(id);
            self.card_starts.push((rows.len(), id.index() + 1));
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
            if id == Section::Agents {
                rows.extend(
                    self.sub_shown
                        .iter()
                        .copied()
                        .map(|ix| Row::Item(Self::encode_subagent_row(ix))),
                );
            }
            if id == Section::Terminals {
                rows.extend(self.bg_shown.iter().copied().map(Row::BgTask));
            }
            rows.extend(group.shown.iter().copied().map(Row::Item));
            if id == Section::Status {
                rows.extend(
                    self.plugin_status_shown
                        .iter()
                        .copied()
                        .map(Row::PluginStatus),
                );
            }
            if history_len > 0 {
                if !self.section_history_only(id) {
                    rows.push(Row::Drawer(id));
                }
                if self.drawer_open(id) {
                    if id == Section::Agents {
                        rows.extend(
                            self.sub_history
                                .iter()
                                .copied()
                                .map(|ix| Row::Item(Self::encode_subagent_row(ix))),
                        );
                    }
                    if id == Section::Terminals {
                        rows.extend(self.bg_history.iter().copied().map(Row::BgTask));
                    }
                    rows.extend(group.history.iter().copied().map(Row::Item));
                    if id == Section::Status {
                        rows.extend(
                            self.plugin_status_history
                                .iter()
                                .copied()
                                .map(Row::PluginStatus),
                        );
                    }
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
            // A folded section changes the padding of the preceding row,
            // even when that row is in the unchanged prefix of the splice.
            if self.floating && prefix > 0 {
                self.list.remeasure_items(prefix - 1..prefix);
            }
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
        let mut board = snapshot(&[tool("Plan", "[ ] unrelated tool")]);
        assert!(board.rows.is_empty());
        let mut session = Session::new(String::new(), "plan", "Codex", Vec::new());
        let update = |board: &mut BoardState, session: &mut Session, body: &str, current: bool| {
            session.apply_host_info(
                serde_json::from_value(serde_json::json!({
                    "taskPlan": { "current": current, "body": body }
                }))
                .unwrap(),
            );
            board.sync_plan(session);
            board.prepare_rows(None);
        };
        update(&mut board, &mut session, "[ ] Old", true);
        assert_eq!(board.rows, [Row::Plan, Row::Step(0)]);
        let body = "[x] Read\n[>] 复查\n[ ] Test";
        update(&mut board, &mut session, body, true);
        let plan = board.plan.as_ref().unwrap();
        assert_eq!((plan.done, plan.total, plan.step), (1, 3, Some(1)));
        assert_eq!(
            board.rows,
            [Row::Plan, Row::Step(0), Row::Step(1), Row::Step(2)]
        );
        board.toggle_plan();
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Plan]);
        update(&mut board, &mut session, body, false);
        assert!(board.rows.is_empty());
        board.prepare_rows(Some((5, 6)));
        let plan = board.plan.as_ref().unwrap();
        assert_eq!((plan.done, plan.total, plan.step), (5, 6, None));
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
    fn floating_cards_follow_the_visible_edges_after_collapsing_and_removing_the_plan() {
        let mut board = snapshot(&[]);
        board.set_floating(true);
        board.project.path = Some("E:/local/habit-tracker".into());
        board.project.branch = Some("main".into());
        board.prepare_rows(Some((1, 3)));
        let git = Section::Git.index() + 1;
        assert_eq!(board.rows, [Row::Plan, Row::Header(Section::Git), Row::Git]);
        assert_eq!(
            board.card_edges(0),
            CardEdges {
                slot: 0,
                first: true,
                last: true
            }
        );
        assert_eq!(
            board.card_edges(1),
            CardEdges {
                slot: git,
                first: true,
                last: false
            }
        );
        assert_eq!(
            board.card_edges(2),
            CardEdges {
                slot: git,
                first: false,
                last: true
            }
        );

        board.toggle(Section::Git, false);
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Header(Section::Git)]);
        assert_eq!(
            board.card_edges(0),
            CardEdges {
                slot: git,
                first: true,
                last: true
            }
        );
    }

    #[test]
    fn animation_frames_reuse_rows_until_the_board_changes() {
        let mut board = BoardState {
            plan: PlanProgress::parse("[>] Inspect\n[ ] Verify").map(Arc::new),
            ..Default::default()
        };
        board.prepare_rows(None);
        let prepared = board.prepared;
        assert!(prepared.is_some());
        assert_eq!(board.rows, [Row::Plan, Row::Step(0), Row::Step(1)]);
        board.prepare_rows(None);
        assert!(board.prepared == prepared);
        board.toggle_plan();
        assert!(board.prepared.is_none());
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Plan]);
        board.project.branch = Some("main".into());
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Plan, Row::Header(Section::Git), Row::Git]);
        board.toggle(Section::Git, false);
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Plan, Row::Header(Section::Git)]);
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

    #[test]
    fn background_tasks_deduplicate_matching_entry_commands_and_split_running_history() {
        let mut board = snapshot(&[
            tool("Run pnpm dev", "server ready on :3000"),
            tool("Run cargo test", "ok"),
        ]);
        board.sync_background(
            &[
                BackgroundTask {
                    id: "bg-dev".into(),
                    kind: TaskKind::Shell,
                    title: "Dev server".into(),
                    command: Some("pnpm dev".into()),
                    status: TaskStatus::Running,
                    started_at: 1000,
                    ended_at: None,
                    summary: None,
                    entry_anchor: Some("anchor-0".into()),
                    stop_capability: crate::board_live::StopCapability::ProcessTree,
                    output_readable: true,
                    daemon: true,
                    schedule: None,
                },
                BackgroundTask {
                    id: "bg-old".into(),
                    kind: TaskKind::Monitor,
                    title: "Watch build".into(),
                    command: None,
                    status: TaskStatus::Failed,
                    started_at: 500,
                    ended_at: Some(900),
                    summary: Some("Exited with exit code 1".into()),
                    entry_anchor: None,
                    stop_capability: crate::board_live::StopCapability::None,
                    output_readable: false,
                    daemon: false,
                    schedule: None,
                },
            ],
            |anchor| (anchor == "anchor-0").then_some(0),
        );
        board.prepare_rows(None);
        // Tool index 0 is claimed by bg-dev; tool index 1 stays in history beside bg-old.
        assert_eq!(board.bg_shown, [0]);
        assert_eq!(board.bg_history, [1]);
        assert!(board.bg_failed);
        assert_eq!(
            board.bg_tasks[0].fallback_output.as_ref(),
            "server ready on :3000"
        );
        assert_eq!(board.groups[Section::Terminals.index()].shown.len(), 0);
        assert_eq!(board.groups[Section::Terminals.index()].history.len(), 1);
        assert_eq!(
            board.rows,
            [
                Row::Header(Section::Terminals),
                Row::BgTask(0),
                Row::Drawer(Section::Terminals),
            ]
        );
        board.toggle(Section::Terminals, true);
        board.prepare_rows(None);
        assert_eq!(
            board.rows,
            [
                Row::Header(Section::Terminals),
                Row::BgTask(0),
                Row::Drawer(Section::Terminals),
                Row::BgTask(1),
                Row::Item(1),
            ]
        );
    }

    #[test]
    fn live_project_git_states_control_git_row_failure_dot_and_reset_on_session_switch() {
        use super::super::live::{
            LiveGitState, LiveProjectView, LiveRepoSummary, LiveWorkspace, WorktreeIssue,
        };

        let mut board = snapshot(&[]);
        board.toggle_project();
        assert!(board.project_open());

        // Non-repo hides Git section completely.
        board.live_project = Some(LiveProjectView {
            project_name: Some("Docs".into()),
            workspace: LiveWorkspace::MainReady {
                folder: "/docs".into(),
            },
            git: LiveGitState::NotARepo,
        });
        board.prepare_rows(None);
        assert!(board.rows.is_empty());
        assert!(!board.section_failed(Section::Git));

        // Worktree setup failure shows Git section with failure dot.
        board.live_project = Some(LiveProjectView {
            project_name: Some("App".into()),
            workspace: LiveWorkspace::WorktreeUnavailable {
                issue: WorktreeIssue::SetupFailed,
                branch: Some("feat/wt".into()),
                inspectable: true,
            },
            git: LiveGitState::WorkspaceBlocked,
        });
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Header(Section::Git), Row::Git]);
        assert!(board.section_failed(Section::Git));

        // Clean live repo clears failure dot and keeps Git section visible.
        board.live_project = Some(LiveProjectView {
            project_name: Some("App".into()),
            workspace: LiveWorkspace::MainReady {
                folder: "/app".into(),
            },
            git: LiveGitState::Repo(LiveRepoSummary {
                branch: Some("main".into()),
                short_oid: Some("12345678".into()),
                detached: false,
                ahead: 0,
                behind: 0,
                changed: 0,
                conflicts: 0,
                operation: None,
                insertions: 0,
                deletions: 0,
            }),
        });
        board.git_query_key = Some((0, "/app".into()));
        board.prepare_rows(None);
        assert_eq!(board.rows, [Row::Header(Section::Git), Row::Git]);
        assert!(!board.section_failed(Section::Git));

        // Switching sessions clears live_project and git_query_key while retaining W18 preferences.
        board.select_session(1);
        assert!(board.live_project.is_none());
        assert!(board.git_query_key.is_none());
        assert!(!board.project_open());
        board.select_session(0);
        assert!(board.project_open());
    }

    #[test]
    fn plugin_status_rows_partition_after_four_and_surface_status_section() {
        use super::super::plugin_status::parse_plugin_status_item;
        use crate::market_live::slots::Entry as SlotEntry;
        use serde_json::json;

        let entry = SlotEntry {
            plugin_id: "acme.ci".into(),
            plugin_name: "CI Radar".into(),
            slot: "board.status".into(),
            id: "ci".into(),
            key: "acme.ci:board.status:ci".into(),
            title: "CI".into(),
            description: None,
            icon: Some("rocket".into()),
            view: Some("runs".into()),
            when: BTreeMap::new(),
            shown: true,
            offered: false,
            ..Default::default()
        };
        let rows: Vec<_> = (0..6)
            .map(|n| {
                let tone = if n == 5 { "danger" } else { "info" };
                parse_plugin_status_item(
                    &entry,
                    json!({ "id": format!("r{n}"), "text": format!("Job {n}"), "tone": tone }),
                    n,
                )
                .unwrap()
            })
            .collect();

        let mut board = snapshot(&[]);
        board.sync_plugin_status(rows);
        board.prepare_rows(None);
        assert_eq!(board.visible, [Section::Status]);
        assert_eq!(board.section_shown_len(Section::Status), 4);
        assert_eq!(board.section_history_len(Section::Status), 2);
        assert!(board.section_failed(Section::Status));
        assert_eq!(
            board.rows,
            [
                Row::Header(Section::Status),
                Row::PluginStatus(0),
                Row::PluginStatus(1),
                Row::PluginStatus(2),
                Row::PluginStatus(3),
                Row::Drawer(Section::Status),
            ]
        );
        board.toggle(Section::Status, true);
        board.prepare_rows(None);
        assert_eq!(
            board.rows,
            [
                Row::Header(Section::Status),
                Row::PluginStatus(0),
                Row::PluginStatus(1),
                Row::PluginStatus(2),
                Row::PluginStatus(3),
                Row::Drawer(Section::Status),
                Row::PluginStatus(4),
                Row::PluginStatus(5),
            ]
        );
        board.select_session(1);
        assert!(board.plugin_status.is_empty());
        assert!(!board.section_failed(Section::Status));
    }
}
