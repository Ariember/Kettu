//! Shared Overview counters and the docked request bar. A permission, a workflow
//! step and a hand-off may all describe the same waiting item.

mod card;

#[cfg(test)]
mod tests;

use super::*;
use crate::{
    host::live::mark,
    inbox_live::{InboxItem, now_millis},
    tasks_live::SidebarTask,
};

#[derive(Clone, Debug, Eq, PartialEq)]
enum Destination {
    Session(usize),
    Task(String),
    Inbox(String),
    Routine(String),
    Reminder { session: String, id: String },
}

impl Destination {
    fn inline(&self) -> bool {
        matches!(self, Self::Session(_) | Self::Task(_))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WaitingTarget {
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) updated_at: i64,
    mark: &'static str,
    destination: Destination,
}

#[derive(Default)]
pub(super) struct Overview {
    pub(crate) waiting: Vec<WaitingTarget>,
    unread: usize,
}

impl Overview {
    pub(super) fn counts(&self) -> (usize, usize) {
        (self.waiting.len(), self.unread)
    }

    fn inline_count(&self) -> usize {
        self.waiting
            .partition_point(|item| item.destination.inline())
    }

    fn finish(targets: HashMap<String, WaitingTarget>, unread: usize) -> Self {
        let mut waiting: Vec<_> = targets.into_values().collect();
        waiting.sort_unstable_by(|a, b| {
            b.destination
                .inline()
                .cmp(&a.destination.inline())
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.key.cmp(&b.key))
        });
        Self { waiting, unread }
    }
}

fn put(targets: &mut HashMap<String, WaitingTarget>, next: WaitingTarget) {
    // Keep a directly answerable request ahead of a link to the same work.
    // Prefer an open hand-off over a generic routine or reminder link.
    let rank = |item: &WaitingTarget| {
        let priority = match item.destination {
            Destination::Session(_) => 3,
            Destination::Task(_) => 2,
            Destination::Inbox(_) => 1,
            _ => 0,
        };
        (priority, item.updated_at)
    };
    match targets.entry(next.key.clone()) {
        std::collections::hash_map::Entry::Occupied(mut entry) => {
            if rank(&next) > rank(entry.get()) {
                entry.insert(next);
            }
        }
        std::collections::hash_map::Entry::Vacant(entry) => {
            entry.insert(next);
        }
    }
}

struct SessionIndex<'a> {
    sessions: &'a [Session],
    ids: std::cell::OnceCell<HashMap<&'a str, usize>>,
}

impl<'a> SessionIndex<'a> {
    fn new(sessions: &'a [Session]) -> Self {
        Self {
            sessions,
            ids: Default::default(),
        }
    }

    fn ids(&self) -> &HashMap<&'a str, usize> {
        self.ids.get_or_init(|| {
            self.sessions
                .iter()
                .enumerate()
                .filter_map(|(index, session)| Some((session.live.session_key()?, index)))
                .collect()
        })
    }

    fn root(&self, index: usize) -> &Session {
        let mut current = &self.sessions[index];
        // Host summaries may be incomplete or briefly contain a cycle.
        for _ in 0..self.sessions.len() {
            if current.live.source.task_id.is_some() || current.live.source.routine_id.is_some() {
                break;
            }
            let Some(&parent) = current.live.parent_key().and_then(|id| self.ids().get(id)) else {
                break;
            };
            if parent == index {
                return &self.sessions[index];
            }
            current = &self.sessions[parent];
        }
        current
    }

    fn key(&self, index: usize) -> String {
        let root = self.root(index);
        if let Some(id) = &root.live.source.task_id {
            format!("task:{id}")
        } else if let Some(id) = &root.live.source.routine_id {
            format!("routine:{id}")
        } else if let Some(id) = root.live.session_key() {
            format!("session:{id}")
        } else {
            format!("example:{index}")
        }
    }

    fn inbox_key(&self, item: &InboxItem) -> String {
        if let Some(id) = item.task_id.as_deref().filter(|id| !id.is_empty()) {
            format!("task:{id}")
        } else if let Some(id) = item.routine_id.as_deref().filter(|id| !id.is_empty()) {
            format!("routine:{id}")
        } else if let Some(&index) = self.ids().get(item.session_id.as_str()) {
            self.key(index)
        } else if !item.session_id.is_empty() {
            format!("session:{}", item.session_id)
        } else if let Some(id) = &item.bot_id {
            format!("bot:{id}")
        } else {
            format!("inbox:{}", item.id)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InboxSignal {
    Waiting,
    Unread,
}

fn inbox_signal(item: &InboxItem, muted: bool, now: i64) -> Option<InboxSignal> {
    if muted || item.is_deferred(now) {
        None
    } else if item.action_required(now) {
        Some(InboxSignal::Waiting)
    } else {
        item.unread.then_some(InboxSignal::Unread)
    }
}

impl Workbench {
    pub(crate) fn sidebar_overview_counts(&self) -> (usize, usize) {
        let tasks = self.live_tasks.sidebar_tasks();
        self.sidebar_overview(&tasks).counts()
    }

    pub(super) fn sidebar_overview(&self, tasks: &[SidebarTask<'_>]) -> Overview {
        let live = self.live.is_some();
        let local = live && !self.is_remote_workspace() && self.workspace_includes_local();
        if live && !local && !self.is_remote_workspace() {
            return Overview::default();
        }
        let sessions = SessionIndex::new(&self.sessions);
        let mut targets = HashMap::new();
        let mut unread = HashSet::new();
        for (index, session) in self.sessions.iter().enumerate() {
            if !session.session_available()
                || session.is_draft()
                || session.live.source.origin.as_deref() == Some("subagent")
            {
                continue;
            }
            if session.waiting || session.live.permissions > 0 {
                let root = sessions.root(index);
                put(
                    &mut targets,
                    WaitingTarget {
                        key: sessions.key(index),
                        title: root.title.clone(),
                        updated_at: session.host_info.updated_at.unwrap_or(0),
                        mark: session.agent,
                        destination: Destination::Session(index),
                    },
                );
            } else if session.unread && !session_is_running(session) && session.live.source.listed()
            {
                unread.insert(sessions.key(index));
            }
        }
        if !local {
            return Overview::finish(targets, unread.len());
        }
        for task in tasks {
            if task.active && (task.needs_you || task.error) {
                put(
                    &mut targets,
                    WaitingTarget {
                        key: format!("task:{}", task.id),
                        title: if task.title.is_empty() {
                            task.workflow_name
                        } else {
                            task.title
                        }
                        .to_owned(),
                        updated_at: task.updated_at,
                        mark: "FlowIcon",
                        destination: Destination::Task(task.id.to_owned()),
                    },
                );
            } else if !task.active && task.unread {
                unread.insert(format!("task:{}", task.id));
            }
        }
        for routine in &self.live_routines.routines {
            if let Some(run) = routine
                .active_run
                .as_ref()
                .filter(|run| run.status == "waiting")
            {
                put(
                    &mut targets,
                    WaitingTarget {
                        key: format!("routine:{}", routine.id),
                        title: routine.name.clone(),
                        updated_at: run.started_at.unwrap_or(0),
                        mark: "TimeScheduleIcon",
                        destination: Destination::Routine(routine.id.clone()),
                    },
                );
            }
        }
        let now = now_millis();
        let archived_tasks = self.live_tasks.archived_task_ids().collect::<HashSet<_>>();
        for item in self.live_inbox.visible_items() {
            let owner = sessions.ids().get(item.session_id.as_str()).copied();
            let source = owner.map(|i| &self.sessions[i]);
            if !self.live_inbox.visible_in_overview(
                item,
                source.is_some_and(|s| s.archived),
                source
                    .filter(|s| s.session_available())
                    .and_then(|s| s.live.source.task_id.as_deref()),
                &archived_tasks,
            ) {
                continue;
            }
            match inbox_signal(item, self.live_inbox.is_muted(&item.sender()), now) {
                None => continue,
                Some(InboxSignal::Unread) => {
                    unread.insert(sessions.inbox_key(item));
                    continue;
                }
                Some(InboxSignal::Waiting) => {}
            }
            let session = owner.map(|i| sessions.root(i));
            let title = session
                .map(|s| s.title.as_str())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| (!item.task_title.is_empty()).then_some(item.task_title.as_str()))
                .unwrap_or(&item.title);
            let glyph = if item.bot_id.is_some() {
                "BotIcon"
            } else if item.task_id.is_some() {
                "FlowIcon"
            } else if item.routine_id.is_some() {
                "TimeScheduleIcon"
            } else {
                session.map_or_else(|| mark(item.agent_id.as_deref().unwrap_or("")), |s| s.agent)
            };
            put(
                &mut targets,
                WaitingTarget {
                    key: sessions.inbox_key(item),
                    title: title.to_owned(),
                    updated_at: item.updated_at,
                    mark: glyph,
                    destination: Destination::Inbox(item.id.clone()),
                },
            );
        }
        for reminder in self.live_reminders.due_reminders() {
            let index = sessions.ids().get(reminder.session_id.as_str()).copied();
            put(
                &mut targets,
                WaitingTarget {
                    key: index.map_or_else(
                        || format!("session:{}", reminder.session_id),
                        |i| sessions.key(i),
                    ),
                    title: index
                        .map(|i| self.sessions[i].title.clone())
                        .or_else(|| reminder.note.clone())
                        .unwrap_or_else(|| self.theme.tr("Reminder", "提醒").to_owned()),
                    updated_at: reminder.due_at.unwrap_or(reminder.at),
                    mark: "Clock01Icon",
                    destination: Destination::Reminder {
                        session: reminder.session_id.clone(),
                        id: reminder.id.clone(),
                    },
                },
            );
        }
        unread.retain(|key| !targets.contains_key(key));
        Overview::finish(targets, unread.len())
    }
}
