//! Shared projection for the two tabs. Only sender rows are grouped by sender.
//! A blocking request, a step session and its workflow all refer to the same work.
use std::collections::{BTreeMap, HashMap, HashSet};

use super::{
    LiveQueueKey, LiveReviewItem, OverviewBotAttention, OverviewBotAttentionKind,
    OverviewRoutineAttention, Workbench, collect_bot_attention_items,
    collect_routine_attention_items, should_hide_session_in_overview,
};
use crate::{
    host::live::mark,
    inbox_live::{InboxItem, Sender, SenderKind},
    session::Session,
    tasks_live::{StepMode, StepState, TaskStatus, TaskSummary},
    ui::Theme,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub(super) enum Kind {
    #[default]
    All,
    Flow,
    Chat,
    Bot,
    Routine,
}

impl Kind {
    pub(super) const ORDER: [Self; 5] =
        [Self::All, Self::Flow, Self::Chat, Self::Bot, Self::Routine];

    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("All", "全部"),
            Self::Flow => t.tr("Workflows", "工作流"),
            Self::Chat => t.tr("Sessions", "会话"),
            Self::Bot => "Bot",
            Self::Routine => t.tr("Routines", "定时任务"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Phase {
    Wait,
    Cut,
    Run,
    Done,
    Idle,
}

impl Phase {
    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Wait => t.tr("Needs you", "等你处理"),
            Self::Cut => t.tr("Interrupted", "已中断"),
            Self::Run => t.tr("Running", "正在跑"),
            Self::Done => t.tr("Done", "做完了"),
            Self::Idle => t.tr("Idle", "没有动静"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Key {
    Session(String),
    Task(String),
    Routine(String),
    Bot(String),
    Sender(Sender),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Project {
    pub(super) path: String,
    pub(super) name: String,
}

impl Project {
    fn new(app: &Workbench, path: Option<&str>, label: Option<&str>) -> Self {
        let path = path.unwrap_or_default().trim();
        if !path.is_empty()
            && let Some(owner) = app
                .live
                .as_ref()
                .and_then(|live| live.project_for_folder(path))
        {
            return Self {
                path: owner.path.clone(),
                name: owner.name.clone(),
            };
        }
        let name = label.filter(|s| !s.is_empty()).unwrap_or_else(|| {
            path.trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
        });
        if name.is_empty() {
            Self {
                path: String::new(),
                name: app.theme.tr("No project", "不在项目里").to_owned(),
            }
        } else {
            Self {
                path: if path.is_empty() {
                    format!("label:{name}")
                } else {
                    path.to_owned()
                },
                name: name.to_owned(),
            }
        }
    }

    fn session(app: &Workbench, s: &Session) -> Self {
        Self::new(
            app,
            (!s.live.is_scratch()).then_some(s.project.as_str()),
            None,
        )
    }
}

#[derive(Clone)]
pub(super) struct Child {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) agent: &'static str,
    pub(super) phase: Phase,
    pub(super) unread: bool,
}

#[derive(Clone)]
pub(super) struct Work {
    pub(super) key: Key,
    pub(super) kind: Kind,
    pub(super) phase: Phase,
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) agent: &'static str,
    pub(super) project: Project,
    pub(super) updated: i64,
    pub(super) started: Option<i64>,
    pub(super) progress: Option<(usize, usize)>,
    pub(super) unread: bool,
    pub(super) stop: bool,
    pub(super) archive: bool,
    pub(super) children: Vec<Child>,
    pub(super) messages: Vec<String>,
    pub(super) requests: Vec<LiveQueueKey>,
}

impl Work {
    fn wait(&mut self, req: LiveQueueKey, title: &str, at: i64) {
        self.phase = Phase::Wait;
        self.archive = false;
        if self.requests.is_empty() && !title.is_empty() {
            self.subtitle = title.to_owned();
        }
        if !self.requests.contains(&req) {
            self.requests.push(req);
        }
        self.updated = self.updated.max(at);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Group {
    Waiting,
    News,
    Seen,
}

impl Group {
    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Waiting => t.tr("Waiting for you", "等你"),
            Self::News => t.tr("New messages", "新消息"),
            Self::Seen => t.tr("Seen", "看过的"),
        }
    }
}

#[derive(Clone)]
pub(super) struct Mail {
    pub(super) key: Key,
    pub(super) group: Group,
    pub(super) title: String,
    pub(super) source: String,
    pub(super) project: Project,
    pub(super) agent: &'static str,
    pub(super) at: i64,
    pub(super) unread: bool,
    pub(super) muted: bool,
    pub(super) later: Option<i64>,
    pub(super) targets: Vec<LiveQueueKey>,
}

impl Mail {
    pub(super) fn messages(&self) -> impl Iterator<Item = &str> {
        self.targets.iter().filter_map(|target| match target {
            LiveQueueKey::Inbox(id) => Some(id.as_str()),
            _ => None,
        })
    }
}

pub(super) struct Model {
    pub(super) work: BTreeMap<Key, Work>,
    pub(super) mail: Vec<Mail>,
    pub(super) permissions: Vec<LiveReviewItem>,
    pub(super) bots: Vec<OverviewBotAttention>,
    pub(super) routines: Vec<OverviewRoutineAttention>,
    pub(super) quiet: usize,
}

fn session_state(s: &Session) -> Phase {
    if s.waiting || s.live.permissions != 0 {
        Phase::Wait
    } else if s.host_info.interruption.is_some() || s.subagent_failed() || s.live.error.is_some() {
        Phase::Cut
    } else if s.subagent_running() || s.live.is_summary_busy() || s.is_starting() {
        Phase::Run
    } else if s.unread {
        Phase::Done
    } else {
        Phase::Idle
    }
}

fn task_state(task: &TaskSummary) -> Phase {
    match task.status {
        TaskStatus::Cancelled => Phase::Cut,
        TaskStatus::Running if task.needs_you || task.error => Phase::Wait,
        TaskStatus::Running => Phase::Run,
        _ if task.unread => Phase::Done,
        _ => Phase::Idle,
    }
}

pub(super) fn task_status(task: &TaskSummary, t: Theme) -> String {
    match task.status {
        TaskStatus::Cancelled => return t.tr("Stopped", "已停止").to_owned(),
        TaskStatus::Dropped => return t.tr("Dropped", "不做了").to_owned(),
        TaskStatus::Done => {
            return if t.zh {
                format!("做完了，共 {} 步", task.steps.len())
            } else {
                format!("Done in {} steps", task.steps.len())
            };
        }
        TaskStatus::Running => {}
    }
    let running = task
        .steps
        .iter()
        .filter(|s| s.state == StepState::Running)
        .collect::<Vec<_>>();
    let mut text = if let Some(step) = task
        .steps
        .iter()
        .find(|s| s.state == StepState::Error)
        .or_else(|| task.steps.iter().find(|s| s.state == StepState::NeedsYou))
    {
        let name = step.activity.display_name.as_ref().unwrap_or(&step.name);
        if step.state == StepState::Error {
            if t.zh {
                format!("{name}出错了")
            } else {
                format!("{name} failed")
            }
        } else if let Some(q) = &step.question {
            q.clone()
        } else if step.mode == Some(StepMode::Review) {
            if t.zh {
                format!("{name}等你审阅")
            } else {
                format!("{name} is ready for review")
            }
        } else if t.zh {
            format!("{name}等你处理")
        } else {
            format!("{name} needs you")
        }
    } else if !running.is_empty() {
        let labels = running
            .iter()
            .map(|s| s.activity.display_name.as_ref().unwrap_or(&s.name).as_str())
            .collect::<Vec<_>>()
            .join(t.tr(", ", "、"));
        return if t.zh {
            format!("正在做{labels}")
        } else {
            format!("Working on {labels}")
        };
    } else {
        return task_state(task).label(t).to_owned();
    };
    if !running.is_empty() {
        let n = running.len();
        text.push_str(&if t.zh {
            format!("，{n} 路还在做")
        } else {
            format!(", {n} still running")
        });
    }
    text
}

struct Index<'a> {
    sessions: HashMap<&'a str, &'a Session>,
    archived: HashMap<&'a str, bool>,
    main_sessions: HashSet<&'a str>,
    owners: HashMap<&'a str, Key>,
    bot_main: HashMap<&'a str, &'a str>,
}

impl<'a> Index<'a> {
    fn new(app: &'a Workbench) -> Self {
        let archived = app
            .sessions
            .iter()
            .filter_map(|s| s.live.session_key().map(|id| (id, s.archived)))
            .collect();
        let sessions = app
            .sessions
            .iter()
            .filter(|s| s.session_available())
            .filter_map(|s| s.live.session_key().map(|id| (id, s)))
            .collect::<HashMap<_, _>>();
        let mut owners = HashMap::new();
        for task in app.live_tasks.overview_tasks() {
            for step in &task.steps {
                for sid in step
                    .activity
                    .session_id
                    .iter()
                    .chain(&step.activity.round_session_ids)
                {
                    owners.insert(sid.as_str(), Key::Task(task.id.clone()));
                }
            }
        }
        for routine in &app.live_routines.routines {
            for run in routine.active_run.iter().chain(&routine.last_run) {
                if let Some(sid) = run.session_id.as_deref() {
                    owners
                        .entry(sid)
                        .or_insert_with(|| Key::Routine(routine.id.clone()));
                }
            }
        }
        for (&id, s) in &sessions {
            if let Some(task) = &s.live.source.task_id {
                owners.entry(id).or_insert_with(|| Key::Task(task.clone()));
            } else if let Some(routine) = &s.live.source.routine_id {
                owners
                    .entry(id)
                    .or_insert_with(|| Key::Routine(routine.clone()));
            }
        }
        let bot_main = app
            .live_bots
            .bots
            .iter()
            .filter_map(|b| b.main_session_id.as_deref().map(|id| (b.id.as_str(), id)))
            .collect::<HashMap<_, _>>();
        Self {
            sessions,
            owners,
            archived,
            main_sessions: bot_main.values().copied().collect(),
            bot_main,
        }
    }

    fn session(&self, sid: &str) -> Key {
        let mut cur = sid;
        let mut visited = HashSet::new();
        while visited.insert(cur) {
            if let Some(owner) = self.owners.get(cur) {
                return owner.clone();
            }
            let Some(parent) = self
                .sessions
                .get(cur)
                .and_then(|s| s.live.parent_key())
                .filter(|p| self.sessions.contains_key(p))
            else {
                break;
            };
            cur = parent;
        }
        Key::Session(cur.to_owned())
    }

    fn bot(&self, id: &str) -> Key {
        self.bot_main
            .get(id)
            .filter(|sid| self.sessions.contains_key(**sid))
            .map(|sid| self.session(sid))
            .unwrap_or_else(|| Key::Bot(id.to_owned()))
    }

    fn sender(&self, sender: &Sender, primary: &InboxItem) -> Key {
        if sender.kind == SenderKind::Task {
            return Key::Task(sender.id.clone());
        }
        if let Some(Key::Task(id)) = self.owners.get(primary.session_id.as_str()) {
            return Key::Task(id.clone());
        }
        match sender.kind {
            SenderKind::Task => Key::Task(sender.id.clone()),
            SenderKind::Routine => Key::Routine(sender.id.clone()),
            SenderKind::Bot => self.bot(&sender.id),
            SenderKind::Session if self.sessions.contains_key(primary.session_id.as_str()) => {
                self.session(&primary.session_id)
            }
            SenderKind::Session => Key::Sender(sender.clone()),
        }
    }
}

struct Featured<'a> {
    item: &'a InboxItem,
    waiting: bool,
    unread: bool,
    later: Option<i64>,
}

// Prefer the newest unresolved decision, then unread news, then the earliest wake time.
fn featured<'a>(
    items: &[&'a InboxItem],
    muted: bool,
    bot_unread: bool,
    now: i64,
) -> Option<Featured<'a>> {
    let first = items.first().copied()?;
    let todo = items.iter().copied().find(|i| i.action_required(now));
    let news = items
        .iter()
        .copied()
        .find(|i| !muted && i.unread && !i.is_deferred(now));
    let news = news.or_else(|| (bot_unread && !muted).then_some(first));
    let later = items
        .iter()
        .copied()
        .filter(|i| i.is_deferred(now))
        .min_by_key(|i| i.later_at);
    Some(Featured {
        item: todo.or(news).or(later).unwrap_or(first),
        waiting: todo.is_some() && !muted,
        unread: news.is_some(),
        later: if todo.is_none() && news.is_none() {
            later.and_then(|i| i.later_at)
        } else {
            None
        },
    })
}

fn order_mail(rows: &mut [Mail]) {
    rows.sort_by(|a, b| {
        a.group
            .cmp(&b.group)
            .then_with(|| {
                a.later
                    .unwrap_or(i64::MAX)
                    .cmp(&b.later.unwrap_or(i64::MAX))
            })
            .then_with(|| b.at.cmp(&a.at))
            .then_with(|| a.key.cmp(&b.key))
    });
}

impl Model {
    pub(super) fn build(app: &Workbench, now: i64) -> Self {
        let t = app.theme;
        let ui = &app.pages.overview.live.dashboard;
        let index = Index::new(app);
        let permissions = app.collect_live_permissions();
        let covered = permissions
            .iter()
            .filter_map(|p| app.sessions.get(p.session_idx)?.live.session_key())
            .collect();
        let bots =
            collect_bot_attention_items(&app.live_bots.bots, &app.live_bots.requests, &covered, t);
        let routines = collect_routine_attention_items(
            &app.live_routines.routines,
            &app.live_bots.bots,
            &covered,
            t,
        );
        let mut work = BTreeMap::new();
        let mut mail = Vec::new();
        let mut children: HashMap<Key, Vec<Child>> = HashMap::new();
        let mut grouped: BTreeMap<Sender, Vec<&InboxItem>> = BTreeMap::new();
        let archived_tasks: HashSet<_> = app.live_tasks.archived_task_ids().collect();
        let mut unread_bots = HashSet::new();
        for item in app.live_inbox.visible_items() {
            let session = item.session_id.as_str();
            if !app.live_inbox.visible_in_overview(
                item,
                index.archived.get(session).copied().unwrap_or(false),
                index
                    .sessions
                    .get(session)
                    .and_then(|s| s.live.source.task_id.as_deref()),
                &archived_tasks,
            ) {
                continue;
            }
            grouped.entry(item.sender()).or_default().push(item);
        }
        for (&sid, &s) in &index.sessions {
            if s.is_draft()
                || should_hide_session_in_overview(
                    sid,
                    s.waiting,
                    &app.live_bots.bots,
                    &app.live_bots.requests,
                )
            {
                continue;
            }
            let key = index.session(sid);
            if !matches!(&key, Key::Session(id) if id == sid) {
                if matches!(key, Key::Session(_)) {
                    children.entry(key).or_default().push(Child {
                        id: sid.to_owned(),
                        title: s.title.clone(),
                        agent: s.agent,
                        phase: session_state(s),
                        unread: s.unread,
                    });
                }
                continue;
            }
            let bot = matches!(
                s.live.source.origin.as_deref(),
                Some("bot_work" | "bot_main")
            ) || s.live.source.bot_id.is_some()
                || index.main_sessions.contains(sid);
            let phase = session_state(s);
            let subtitle = if s.is_starting() {
                t.tr("Starting", "正在启动").to_owned()
            } else if phase == Phase::Cut && s.host_info.interruption.is_none() {
                t.tr("Failed", "执行出错").to_owned()
            } else {
                s.host_info
                    .background_digest
                    .clone()
                    .filter(|x| !x.is_empty())
                    .unwrap_or_else(|| phase.label(t).to_owned())
            };
            work.insert(
                key.clone(),
                Work {
                    key,
                    kind: if bot { Kind::Bot } else { Kind::Chat },
                    phase,
                    title: s.title.clone(),
                    subtitle,
                    agent: s.agent,
                    project: Project::session(app, s),
                    updated: s.host_info.updated_at.unwrap_or(0),
                    started: s.host_info.turn_started_at.or_else(|| {
                        s.started_at
                            .map(|at| (at.unix_timestamp_nanos() / 1_000_000) as i64)
                    }),
                    progress: s.progress,
                    unread: s.unread,
                    stop: (s.running || s.waiting)
                        && s.live.source.origin.as_deref() != Some("bot_work"),
                    archive: !matches!(phase, Phase::Run | Phase::Wait)
                        && s.live.source.origin.as_deref() != Some("bot_main")
                        && !s.subagent_read_only(),
                    children: vec![],
                    requests: vec![],
                    messages: vec![],
                },
            );
        }
        for (key, mut subs) in children {
            if let Some(w) = work.get_mut(&key) {
                subs.sort_by(|a, b| a.phase.cmp(&b.phase).then_with(|| a.id.cmp(&b.id)));
                if let Some(sub) = subs.iter().find(|s| s.phase == Phase::Wait) {
                    w.phase = Phase::Wait;
                    w.archive = false;
                    w.subtitle = if t.zh {
                        format!("子会话「{}」等你处理", sub.title)
                    } else {
                        format!("{} needs you", sub.title)
                    };
                } else if subs.iter().any(|s| s.phase == Phase::Run) && w.phase > Phase::Run {
                    w.phase = Phase::Run;
                    w.archive = false;
                    w.subtitle = Phase::Run.label(t).to_owned();
                }
                w.unread |= subs.iter().any(|s| s.unread);
                w.children = subs;
            }
        }
        for task in app.live_tasks.overview_tasks() {
            let key = Key::Task(task.id.clone());
            let phase = task_state(task);
            let mut requests = Vec::new();
            if phase == Phase::Wait {
                requests.push(LiveQueueKey::Task(task.id.clone()));
            }
            work.insert(
                key.clone(),
                Work {
                    key,
                    kind: Kind::Flow,
                    phase,
                    title: task.title.clone(),
                    subtitle: task_status(task, t),
                    agent: "KanbanIcon",
                    project: Project::new(
                        app,
                        task.project_path.as_deref(),
                        Some(&task.project_name),
                    ),
                    started: Some(task.created_at),
                    updated: task.updated_at,
                    unread: task.unread,
                    progress: (task.step_total > 0).then_some((task.step_done, task.step_total)),
                    stop: task.status == TaskStatus::Running,
                    archive: task.status != TaskStatus::Running,
                    children: vec![],
                    requests,
                    messages: vec![],
                },
            );
        }
        for rt in &app.live_routines.routines {
            let key = Key::Routine(rt.id.clone());
            let active = rt.active_run.as_ref();
            let run = active.or(rt.last_run.as_ref());
            let phase = if active.is_some_and(|r| r.status == "waiting") {
                Phase::Wait
            } else if rt.unseen.failed > 0 {
                Phase::Cut
            } else if active.is_some_and(|r| r.is_active()) {
                Phase::Run
            } else if rt.unseen.ended > 0 {
                Phase::Done
            } else {
                Phase::Idle
            };
            let subtitle = if rt.unseen.failed > 1 && phase == Phase::Cut {
                if t.zh {
                    format!("连续 {} 次失败", rt.unseen.failed)
                } else {
                    format!("Failed {} times", rt.unseen.failed)
                }
            } else {
                run.and_then(|r| r.summary.clone())
                    .unwrap_or_else(|| phase.label(t).to_owned())
            };
            work.insert(
                key.clone(),
                Work {
                    key,
                    kind: Kind::Routine,
                    phase,
                    title: rt.name.clone(),
                    subtitle,
                    agent: mark(&rt.agent_id),
                    project: Project::new(
                        app,
                        rt.project_path.as_deref(),
                        rt.project_name.as_deref(),
                    ),
                    started: run.and_then(|r| r.started_at),
                    updated: run
                        .and_then(|r| r.ended_at.or(r.started_at))
                        .unwrap_or_default(),
                    progress: None,
                    unread: rt.unseen.total() > 0,
                    stop: false,
                    archive: false,
                    children: vec![],
                    requests: vec![],
                    messages: vec![],
                },
            );
        }
        for b in &app.live_bots.bots {
            let key = index.bot(&b.id);
            let deliveries = app.bot_space_needs_you_summary(&b.id).delivery_choices;
            let at = b
                .chats
                .iter()
                .filter(|c| !c.archived)
                .map(|c| c.updated_at as i64)
                .max()
                .unwrap_or_default();
            let sender = Sender {
                kind: SenderKind::Bot,
                id: b.id.clone(),
            };
            let muted = app.live_inbox.is_muted(&sender);
            let w = work.entry(key.clone()).or_insert_with(|| {
                Work::empty(
                    key,
                    Kind::Bot,
                    b.name.clone(),
                    mark(&b.agent_id),
                    Project::new(app, None, None),
                    at,
                )
            });
            w.kind = Kind::Bot;
            w.archive = false;
            if deliveries > 0 && !muted {
                let label = if t.zh {
                    format!("查看 {deliveries} 项改动")
                } else {
                    format!("Review {deliveries} changes")
                };
                w.wait(LiveQueueKey::Bot(format!("delivery:{}", b.id)), &label, at);
            }
            if b.unread && !muted {
                w.unread = true;
                unread_bots.insert(b.id.as_str());
            }
        }
        for req in &app.live_bots.requests {
            if req.archived || !req.is_active() {
                continue;
            }
            let Some(sid) = &req.session_id else { continue };
            if index.sessions.contains_key(sid.as_str()) {
                continue;
            }
            let key = Key::Session(sid.clone());
            let mut w = Work::empty(
                key.clone(),
                Kind::Bot,
                req.title.clone(),
                mark(&req.agent_id),
                Project::new(app, None, Some(&req.project_name)),
                0,
            );
            w.phase = Phase::Run;
            w.subtitle = req
                .summary
                .clone()
                .unwrap_or_else(|| Phase::Run.label(t).to_owned());
            work.insert(key, w);
        }
        for att in &bots {
            let key = match &att.kind {
                OverviewBotAttentionKind::WorkApproval {
                    session_id: Some(sid),
                    ..
                } => index.session(sid),
                _ => index.bot(&att.bot_id),
            };
            let w = work.entry(key.clone()).or_insert_with(|| {
                Work::empty(
                    key,
                    Kind::Bot,
                    att.bot_name.clone(),
                    mark(&att.agent_id),
                    Project::new(app, None, None),
                    0,
                )
            });
            w.wait(LiveQueueKey::Bot(att.key.clone()), &att.title, 0);
        }
        for rt in &routines {
            if let Some(w) = work.get_mut(&Key::Routine(rt.routine_id.clone())) {
                w.wait(
                    LiveQueueKey::Routine(rt.key.clone()),
                    "",
                    rt.started_at.unwrap_or_default(),
                );
            }
        }
        for rem in app.live_reminders.due_reminders() {
            let key = index.session(&rem.session_id);
            let title = rem
                .note
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| t.tr("Session reminder", "会话提醒"));
            let w = work.entry(key.clone()).or_insert_with(|| {
                Work::empty(
                    key,
                    Kind::Chat,
                    title.to_owned(),
                    "Clock01Icon",
                    Project::new(app, None, None),
                    rem.at,
                )
            });
            w.wait(LiveQueueKey::Reminder(rem.id.clone()), title, rem.at);
        }
        for perm in &permissions {
            let s = &app.sessions[perm.session_idx];
            let Some(sid) = s.live.session_key() else {
                continue;
            };
            let key = index.session(sid);
            let w = work.entry(key.clone()).or_insert_with(|| {
                Work::empty(
                    key,
                    Kind::Chat,
                    s.title.clone(),
                    s.agent,
                    Project::session(app, s),
                    s.host_info.updated_at.unwrap_or_default(),
                )
            });
            w.phase = Phase::Wait;
            w.archive = false;
            // A painted permission always takes precedence over a workflow or inbox message.
            if !matches!(w.requests.first(), Some(LiveQueueKey::Permission(_))) {
                w.subtitle = perm.prompt.clone();
            }
            let pos = w
                .requests
                .iter()
                .take_while(|r| matches!(r, LiveQueueKey::Permission(_)))
                .count();
            w.requests
                .insert(pos, LiveQueueKey::Permission(perm.key.clone()));
        }

        let mut messages = Vec::new();
        for (sender, mut items) in grouped {
            items.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| b.id.cmp(&a.id))
            });
            let muted = app.live_inbox.is_muted(&sender);
            let bot_unread =
                sender.kind == SenderKind::Bot && unread_bots.contains(sender.id.as_str());
            let Some(lead) = featured(&items, muted, bot_unread, now) else {
                continue;
            };
            let item = lead.item;
            let key = index.sender(&sender, item);
            let project = if sender.kind == SenderKind::Bot {
                Project::new(app, None, None)
            } else if let Some(w) = work.get(&key) {
                w.project.clone()
            } else {
                Project::new(
                    app,
                    item.project_path.as_deref(),
                    item.project_name.as_deref(),
                )
            };
            let source = work.get(&key).map(|w| w.title.clone()).unwrap_or_else(|| {
                if item.task_title.is_empty() {
                    super::inbox_agent_label(item, t).to_owned()
                } else {
                    item.task_title.clone()
                }
            });
            let agent = super::inbox_agent_mark(item);
            if lead.waiting {
                let kind = match sender.kind {
                    SenderKind::Task => Kind::Flow,
                    SenderKind::Routine => Kind::Routine,
                    SenderKind::Bot => Kind::Bot,
                    SenderKind::Session => Kind::Chat,
                };
                let w = work.entry(key.clone()).or_insert_with(|| {
                    Work::empty(
                        key.clone(),
                        kind,
                        source.clone(),
                        agent,
                        project.clone(),
                        item.created_at,
                    )
                });
                w.wait(
                    LiveQueueKey::Inbox(item.id.clone()),
                    &item.title,
                    item.updated_at,
                );
            }
            let row_key = Key::Sender(sender.clone());
            let mut ids = vec![item.id.clone()];
            ids.extend(
                items
                    .iter()
                    .filter(|m| m.id != item.id)
                    .map(|m| m.id.clone()),
            );
            if let Some(w) = work.get_mut(&key) {
                w.unread |= lead.unread;
                w.updated = w.updated.max(item.created_at);
                if w.phase == Phase::Idle && lead.unread {
                    w.subtitle = item.title.clone();
                }
                w.messages.extend(ids.iter().cloned());
            }
            let held = lead.later.is_none() && ui.held_news.as_ref() == Some(&row_key) && !muted;
            let group = if lead.unread || held {
                Group::News
            } else {
                Group::Seen
            };
            let archived = index
                .archived
                .get(item.session_id.as_str())
                .copied()
                .unwrap_or(item.details.session_archived.unwrap_or(false));
            let source = if archived {
                format!("{} · {}", source, t.tr("Archived", "已归档"))
            } else {
                source
            };
            messages.push((
                key,
                Mail {
                    key: row_key,
                    group,
                    title: item.title.clone(),
                    source,
                    project,
                    agent,
                    at: item.created_at,
                    unread: lead.unread,
                    muted,
                    later: lead.later,
                    targets: ids.into_iter().map(LiveQueueKey::Inbox).collect(),
                },
            ));
        }
        for (key, row) in messages {
            if work.get(&key).is_none_or(|w| w.phase != Phase::Wait) {
                mail.push(row);
            }
        }
        mail.retain(|row| work.get(&row.key).is_none_or(|w| w.phase != Phase::Wait));
        for w in work.values_mut() {
            if w.phase == Phase::Idle && (w.unread || ui.visited.contains(&w.key)) {
                w.phase = Phase::Done;
                if w.subtitle.is_empty() || w.subtitle == Phase::Idle.label(t) {
                    w.subtitle = Phase::Done.label(t).to_owned()
                }
            }
            if w.phase != Phase::Wait {
                continue;
            }
            let mut targets = w.requests.clone();
            let queued: HashSet<_> = w
                .requests
                .iter()
                .filter_map(|target| {
                    if let LiveQueueKey::Inbox(id) = target {
                        Some(id)
                    } else {
                        None
                    }
                })
                .collect();
            targets.extend(
                w.messages
                    .iter()
                    .filter(|id| !queued.contains(*id))
                    .cloned()
                    .map(LiveQueueKey::Inbox),
            );
            mail.push(Mail {
                key: w.key.clone(),
                group: Group::Waiting,
                title: if w.subtitle.is_empty() {
                    w.title.clone()
                } else {
                    w.subtitle.clone()
                },
                source: w.title.clone(),
                project: w.project.clone(),
                agent: w.agent,
                at: w.updated,
                unread: true,
                muted: false,
                later: None,
                targets,
            });
        }
        work.retain(|_, w| w.phase != Phase::Idle || w.kind == Kind::Chat);
        order_mail(&mut mail);
        let active = work
            .values()
            .filter(|w| w.phase != Phase::Idle)
            .map(|w| w.project.path.as_str())
            .collect::<HashSet<_>>();
        let quiet = app.live.as_ref().map_or(0, |live| {
            live.projects
                .iter()
                .filter(|p| !active.contains(p.path.as_str()))
                .count()
        });
        Self {
            work,
            mail,
            permissions,
            bots,
            routines,
            quiet,
        }
    }

    pub(super) fn count(&self, kind: Kind) -> usize {
        self.work
            .values()
            .filter(|w| w.phase != Phase::Idle && (kind == Kind::All || kind == w.kind))
            .count()
    }

    pub(super) fn kinds(&self) -> Vec<Kind> {
        Kind::ORDER
            .into_iter()
            .filter(|k| *k == Kind::All || self.work.values().any(|w| w.kind == *k))
            .collect()
    }

    pub(super) fn projects(&self) -> Vec<(&Project, usize)> {
        let mut counts = HashMap::new();
        for m in &self.mail {
            let (_, count) = counts
                .entry(&m.project.path)
                .or_insert((&m.project, 0usize));
            *count += 1;
        }
        let mut out: Vec<_> = counts.into_values().collect();
        out.sort_by(|(a, x), (b, y)| {
            a.path
                .is_empty()
                .cmp(&b.path.is_empty())
                .then_with(|| y.cmp(x))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.path.cmp(&b.path))
        });
        out
    }

    pub(super) fn filtered_mail(&self, filter: Option<&str>) -> Vec<&Mail> {
        self.mail
            .iter()
            .filter(|m| filter.is_none_or(|p| p == m.project.path))
            .collect()
    }

    pub(super) fn groups(&self, kind: Kind) -> Vec<Section<'_>> {
        let mut groups = BTreeMap::new();
        for w in self
            .work
            .values()
            .filter(|w| w.phase != Phase::Idle && (kind == Kind::All || kind == w.kind))
        {
            let group = groups.entry(&w.project.path).or_insert_with(|| Section {
                project: &w.project,
                waiting: 0,
                running: 0,
                latest: 0,
                rows: vec![],
            });
            group.rows.push(w);
            group.waiting += usize::from(w.phase == Phase::Wait);
            group.running += usize::from(w.phase == Phase::Run);
            group.latest = group.latest.max(w.updated);
        }
        let mut out: Vec<_> = groups.into_values().collect();
        for section in &mut out {
            section.rows.sort_by(|a, b| {
                a.phase
                    .cmp(&b.phase)
                    .then_with(|| b.updated.cmp(&a.updated))
                    .then_with(|| a.key.cmp(&b.key))
            });
        }
        out.sort_by(|a, b| {
            a.project
                .path
                .is_empty()
                .cmp(&b.project.path.is_empty())
                .then_with(|| a.rows[0].phase.cmp(&b.rows[0].phase))
                .then_with(|| b.latest.cmp(&a.latest))
                .then_with(|| a.project.path.cmp(&b.project.path))
        });
        out
    }
}

pub(super) struct Section<'a> {
    pub(super) project: &'a Project,
    pub(super) waiting: usize,
    pub(super) running: usize,
    latest: i64,
    pub(super) rows: Vec<&'a Work>,
}

impl Work {
    fn empty(
        key: Key,
        kind: Kind,
        title: String,
        agent: &'static str,
        project: Project,
        updated: i64,
    ) -> Self {
        Self {
            key,
            kind,
            title,
            agent,
            project,
            updated,
            phase: Phase::Idle,
            subtitle: String::new(),
            started: None,
            progress: None,
            unread: false,
            stop: false,
            archive: false,
            children: vec![],
            requests: vec![],
            messages: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, kind: &str, later: Option<i64>, unread: bool) -> InboxItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "sessionId": "s", "status": "open", "kind": kind, "renderKind": "report",
            "title": id, "createdAt": 1, "updatedAt": 2, "unread": unread, "laterAt": later,
        }))
        .unwrap()
    }

    #[test]
    fn sender_prioritizes_actions_then_news_then_earliest_snooze() {
        let later = message("later", "hand_off", Some(500), true);
        let soon = message("soon", "failed", Some(200), true);
        let info = message("info", "report", None, true);
        let rows = [&later, &info, &soon];
        let news = featured(&rows, false, false, 100).unwrap();
        assert!(news.unread && !news.waiting && news.later.is_none());
        assert_eq!(news.item.id, "info");
        let due = featured(&rows, false, false, 200).unwrap();
        assert!(due.waiting);
        assert_eq!(due.item.id, "soon");
        let muted = featured(&rows, true, true, 100).unwrap();
        assert_eq!(muted.later, Some(200));
        assert!(!muted.unread && !muted.waiting);
        assert!(featured(&[&later], false, true, 100).unwrap().unread);
    }
}
