//! Upstream-aligned Overview row facts, Bot/Routine aggregation, deduplication,
//! source labeling (`formatOverviewSourceLabel`), and unified jump target routing
//! (`resolveOverviewRowOpenAction` / `openOverviewRow`).

use std::collections::HashSet;

use gpui::{Context, Window};

use super::LiveFilter;
use crate::{
    Page, Workbench,
    bots_live::{LiveBot, LiveBotRequest, LiveDetailTab},
    inbox_live::InboxItem,
    routines_live::{RoutineRunLink, WireRoutine},
    ui::Theme,
};

/// Source attribution for an Overview row (Bot or Routine), mirroring upstream `OverviewRowSource`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OverviewRowSource {
    Bot {
        bot_id: String,
        bot_name: String,
        is_main: bool,
        chat_id: Option<String>,
        archived_chat: bool,
    },
    Routine {
        routine_id: String,
        routine_name: String,
        bot_id: Option<String>,
        bot_name: Option<String>,
    },
}

/// Canonical navigation target resolved for clicking/opening any Overview row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OverviewOpenTarget {
    BotChat {
        bot_id: String,
        chat_id: Option<String>,
    },
    BotWork {
        bot_id: String,
        session_id: Option<String>,
    },
    BotSettings {
        bot_id: String,
    },
    RoutineRun {
        routine_id: String,
        run_id: String,
        session_id: String,
        archived: bool,
        bot_id: Option<String>,
    },
    RoutineDetail {
        routine_id: String,
        bot_id: Option<String>,
    },
    Session {
        session_idx: Option<usize>,
        session_id: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OverviewBotAttentionKind {
    WorkApproval {
        status: String,
        session_id: Option<String>,
        project_name: String,
        workspace: bool,
        summary: Option<String>,
    },
    AuthReview {
        grant_asks: usize,
        grant_holds: usize,
        first_label: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OverviewBotAttention {
    pub(super) key: String,
    pub(super) bot_id: String,
    pub(super) bot_name: String,
    pub(super) bot_handle: String,
    pub(super) agent_id: String,
    pub(super) title: String,
    pub(super) kind: OverviewBotAttentionKind,
}

impl OverviewBotAttention {
    pub(super) fn filter_bucket(&self) -> LiveFilter {
        match &self.kind {
            OverviewBotAttentionKind::WorkApproval { status, .. }
                if status == "approval_timeout" =>
            {
                LiveFilter::Failure
            }
            OverviewBotAttentionKind::WorkApproval { .. }
            | OverviewBotAttentionKind::AuthReview { .. } => LiveFilter::Approval,
        }
    }

    pub(super) fn open_target(&self) -> OverviewOpenTarget {
        match &self.kind {
            OverviewBotAttentionKind::WorkApproval { session_id, .. } => {
                OverviewOpenTarget::BotWork {
                    bot_id: self.bot_id.clone(),
                    session_id: session_id.clone(),
                }
            }
            OverviewBotAttentionKind::AuthReview { .. } => OverviewOpenTarget::BotSettings {
                bot_id: self.bot_id.clone(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OverviewRoutineAttention {
    pub(super) key: String,
    pub(super) routine_id: String,
    pub(super) run_id: String,
    pub(super) routine_name: String,
    pub(super) bot_id: Option<String>,
    pub(super) bot_name: Option<String>,
    pub(super) agent_id: String,
    pub(super) project_name: String,
    pub(super) session_id: Option<String>,
    pub(super) session_archived: bool,
    pub(super) started_at: Option<i64>,
}

impl OverviewRoutineAttention {
    pub(super) fn open_target(&self) -> OverviewOpenTarget {
        if let Some(session_id) = self.session_id.clone() {
            OverviewOpenTarget::RoutineRun {
                routine_id: self.routine_id.clone(),
                run_id: self.run_id.clone(),
                session_id,
                archived: self.session_archived,
                bot_id: self.bot_id.clone(),
            }
        } else {
            OverviewOpenTarget::RoutineDetail {
                routine_id: self.routine_id.clone(),
                bot_id: self.bot_id.clone(),
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PanoramaBotJob {
    pub(super) bot_id: String,
    pub(super) bot_name: String,
    pub(super) agent_id: String,
    pub(super) title: String,
    pub(super) project_name: String,
    pub(super) status: String,
    pub(super) session_id: Option<String>,
}

impl PanoramaBotJob {
    pub(super) fn open_target(&self) -> OverviewOpenTarget {
        OverviewOpenTarget::BotWork {
            bot_id: self.bot_id.clone(),
            session_id: self.session_id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PanoramaRoutineJob {
    pub(super) routine_id: String,
    pub(super) run_id: String,
    pub(super) routine_name: String,
    pub(super) bot_id: Option<String>,
    pub(super) bot_name: Option<String>,
    pub(super) agent_id: String,
    pub(super) project_name: String,
    pub(super) status: String,
    pub(super) session_id: Option<String>,
    pub(super) session_archived: bool,
}

impl PanoramaRoutineJob {
    pub(super) fn open_target(&self) -> OverviewOpenTarget {
        if let Some(session_id) = self.session_id.clone() {
            OverviewOpenTarget::RoutineRun {
                routine_id: self.routine_id.clone(),
                run_id: self.run_id.clone(),
                session_id,
                archived: self.session_archived,
                bot_id: self.bot_id.clone(),
            }
        } else {
            OverviewOpenTarget::RoutineDetail {
                routine_id: self.routine_id.clone(),
                bot_id: self.bot_id.clone(),
            }
        }
    }
}

pub(super) fn bot_name_by_id<'a>(bots: &'a [LiveBot], bot_id: &str) -> Option<&'a str> {
    bots.iter()
        .find(|b| b.id == bot_id)
        .map(|b| b.name.as_str())
        .filter(|s| !s.trim().is_empty())
}

/// Port of upstream `formatOverviewSourceLabel` (`features/overview/model.ts`).
pub(super) fn format_overview_source_label(
    source: &OverviewRowSource,
    title: &str,
    t: Theme,
) -> String {
    let trimmed_title = title.trim();
    match source {
        OverviewRowSource::Routine {
            routine_name,
            bot_name,
            ..
        } => {
            let rname = routine_name.trim();
            let bname = bot_name.as_deref().map(str::trim).unwrap_or("");
            if !rname.is_empty() && rname != trimmed_title {
                if !bname.is_empty() {
                    if t.zh {
                        format!("定时任务 · {rname} · {bname}")
                    } else {
                        format!("Routine · {rname} · {bname}")
                    }
                } else if t.zh {
                    format!("定时任务 · {rname}")
                } else {
                    format!("Routine · {rname}")
                }
            } else if !bname.is_empty() {
                if t.zh {
                    format!("定时任务 · {bname}")
                } else {
                    format!("Routine · {bname}")
                }
            } else {
                t.tr("Routine", "定时任务").to_owned()
            }
        }
        OverviewRowSource::Bot {
            bot_name, is_main, ..
        } => {
            let bname = bot_name.trim();
            if *is_main {
                if !bname.is_empty() && !trimmed_title.starts_with(bname) {
                    format!("Bot · {bname}")
                } else {
                    "Bot".to_owned()
                }
            } else if !bname.is_empty() {
                format!("Bot · {bname}")
            } else {
                "Bot".to_owned()
            }
        }
    }
}

/// Resolves whether a live `Session` belongs to a Bot main chat, Bot work request, or Routine run.
pub(super) fn resolve_session_source(
    session_id: &str,
    bots: &[LiveBot],
    requests: &[LiveBotRequest],
    routines: &[WireRoutine],
) -> Option<OverviewRowSource> {
    for bot in bots {
        if let Some(chat) = bot
            .chats
            .iter()
            .find(|c| c.session_id.as_deref() == Some(session_id))
        {
            return Some(OverviewRowSource::Bot {
                bot_id: bot.id.clone(),
                bot_name: bot.name.clone(),
                is_main: true,
                chat_id: Some(chat.id.clone()),
                archived_chat: chat.archived,
            });
        }
        if bot.main_session_id.as_deref() == Some(session_id) {
            return Some(OverviewRowSource::Bot {
                bot_id: bot.id.clone(),
                bot_name: bot.name.clone(),
                is_main: true,
                chat_id: bot.default_chat_id.clone(),
                archived_chat: false,
            });
        }
    }

    if let Some(req) = requests
        .iter()
        .find(|r| r.session_id.as_deref() == Some(session_id))
    {
        let bot_name = bot_name_by_id(bots, &req.bot_id)
            .unwrap_or(&req.bot_id)
            .to_owned();
        return Some(OverviewRowSource::Bot {
            bot_id: req.bot_id.clone(),
            bot_name,
            is_main: false,
            chat_id: None,
            archived_chat: req.archived,
        });
    }

    for routine in routines {
        let active_match = routine
            .active_run
            .as_ref()
            .is_some_and(|r| r.session_id.as_deref() == Some(session_id));
        let last_match = routine
            .last_run
            .as_ref()
            .is_some_and(|r| r.session_id.as_deref() == Some(session_id));
        if active_match || last_match {
            let bot_name = routine
                .bot_id
                .as_deref()
                .and_then(|bid| bot_name_by_id(bots, bid))
                .map(str::to_owned);
            return Some(OverviewRowSource::Routine {
                routine_id: routine.id.clone(),
                routine_name: routine.name.clone(),
                bot_id: routine.bot_id.clone(),
                bot_name,
            });
        }
    }

    None
}

/// Port of upstream visibility guards in `overviewRows` (`model.ts` L294 & L318):
/// hides archived Bot main chats and private/hidden Bot work sessions unless waiting on user.
pub(super) fn should_hide_session_in_overview(
    session_id: &str,
    is_waiting: bool,
    bots: &[LiveBot],
    requests: &[LiveBotRequest],
) -> bool {
    for bot in bots {
        if let Some(chat) = bot
            .chats
            .iter()
            .find(|c| c.session_id.as_deref() == Some(session_id))
        {
            return chat.archived;
        }
    }
    if !is_waiting
        && let Some(req) = requests
            .iter()
            .find(|r| r.session_id.as_deref() == Some(session_id))
    {
        if req.archived {
            return true;
        }
        if let Some(bot) = bots.iter().find(|b| b.id == req.bot_id)
            && (bot.collab.private || !bot.show_work_in_projects)
        {
            return true;
        }
    }
    false
}

/// Resolves the click navigation target for a live session row in Overview.
pub(super) fn resolve_session_open_target(
    session_idx: usize,
    session_id: Option<&str>,
    bots: &[LiveBot],
    requests: &[LiveBotRequest],
    routines: &[WireRoutine],
) -> OverviewOpenTarget {
    if let Some(sid) = session_id
        && let Some(source) = resolve_session_source(sid, bots, requests, routines)
    {
        match source {
            OverviewRowSource::Bot {
                bot_id,
                is_main: true,
                chat_id,
                archived_chat: false,
                ..
            } => {
                return OverviewOpenTarget::BotChat { bot_id, chat_id };
            }
            OverviewRowSource::Routine {
                routine_id, bot_id, ..
            } => {
                if let Some(routine) = routines.iter().find(|r| r.id == routine_id)
                    && let Some(run) = routine
                        .active_run
                        .as_ref()
                        .filter(|r| r.session_id.as_deref() == Some(sid))
                        .or_else(|| {
                            routine
                                .last_run
                                .as_ref()
                                .filter(|r| r.session_id.as_deref() == Some(sid))
                        })
                {
                    return OverviewOpenTarget::RoutineRun {
                        routine_id,
                        run_id: run.id.clone(),
                        session_id: sid.to_owned(),
                        archived: run.session_archived,
                        bot_id,
                    };
                }
            }
            _ => {}
        }
    }
    OverviewOpenTarget::Session {
        session_idx: Some(session_idx),
        session_id: session_id.map(str::to_owned),
    }
}

/// Resolves the navigation target for an Inbox item, routing Bot chats/work and Routine runs
/// cleanly even when the backing session is not loaded in the sidebar.
pub(super) fn resolve_inbox_open_target(
    item: &InboxItem,
    loaded_session_idx: Option<usize>,
    bots: &[LiveBot],
    requests: &[LiveBotRequest],
    routines: &[WireRoutine],
) -> OverviewOpenTarget {
    if let Some(source) = resolve_session_source(&item.session_id, bots, requests, routines) {
        match source {
            OverviewRowSource::Bot {
                bot_id,
                is_main: true,
                chat_id,
                ..
            } => return OverviewOpenTarget::BotChat { bot_id, chat_id },
            OverviewRowSource::Bot {
                bot_id,
                is_main: false,
                ..
            } => {
                return OverviewOpenTarget::BotWork {
                    bot_id,
                    session_id: Some(item.session_id.clone()),
                };
            }
            OverviewRowSource::Routine {
                routine_id, bot_id, ..
            } => {
                if let Some(routine) = routines.iter().find(|r| r.id == routine_id)
                    && let Some(run) = routine
                        .active_run
                        .as_ref()
                        .filter(|r| r.session_id.as_deref() == Some(item.session_id.as_str()))
                        .or_else(|| {
                            routine.last_run.as_ref().filter(|r| {
                                r.session_id.as_deref() == Some(item.session_id.as_str())
                            })
                        })
                {
                    return OverviewOpenTarget::RoutineRun {
                        routine_id,
                        run_id: run.id.clone(),
                        session_id: item.session_id.clone(),
                        archived: run.session_archived,
                        bot_id,
                    };
                }
                return OverviewOpenTarget::RoutineDetail { routine_id, bot_id };
            }
        }
    }
    if let Some(id) = item.routine_id.as_ref() {
        return OverviewOpenTarget::RoutineDetail {
            routine_id: id.clone(),
            bot_id: routines
                .iter()
                .find(|rt| &rt.id == id)
                .and_then(|rt| rt.bot_id.clone()),
        };
    }
    if let Some(bot_id) = item.bot_id.as_deref() {
        let chat_id = bots.iter().find(|b| b.id == bot_id).and_then(|b| {
            b.chats
                .iter()
                .find(|c| c.session_id.as_deref() == Some(item.session_id.as_str()))
                .map(|c| c.id.clone())
                .or_else(|| b.default_chat_id.clone())
        });
        return OverviewOpenTarget::BotChat {
            bot_id: bot_id.to_owned(),
            chat_id,
        };
    }
    OverviewOpenTarget::Session {
        session_idx: loaded_session_idx,
        session_id: Some(item.session_id.clone()),
    }
}

fn bot_main_session_covered(bot: &LiveBot, covered_sessions: &HashSet<&str>) -> bool {
    if bot
        .main_session_id
        .as_deref()
        .is_some_and(|sid| covered_sessions.contains(sid))
    {
        return true;
    }
    bot.chats.iter().any(|c| {
        !c.archived
            && c.session_id
                .as_deref()
                .is_some_and(|sid| covered_sessions.contains(sid))
    })
}

/// Collects deduplicated Bot attention items (waiting work approvals & pending access/hold
/// authorizations) without duplicating anything already surfaced by live permissions or Inbox.
pub(super) fn collect_bot_attention_items(
    bots: &[LiveBot],
    requests: &[LiveBotRequest],
    covered_sessions: &HashSet<&str>,
    t: Theme,
) -> Vec<OverviewBotAttention> {
    let mut out = Vec::new();

    // 1. Bot work requests awaiting user approval or timed out waiting for approval.
    for req in requests {
        if req.archived || !matches!(req.status.as_str(), "waiting_user" | "approval_timeout") {
            continue;
        }
        if req
            .session_id
            .as_deref()
            .is_some_and(|sid| covered_sessions.contains(sid))
        {
            continue;
        }
        let bot = bots.iter().find(|b| b.id == req.bot_id);
        // Upstream `coveredByWaitingMain`: if the Bot's main chat already holds a waiting
        // permission/inbox item, do not double-count the escalated work request.
        if req.status == "waiting_user"
            && let Some(b) = bot
            && bot_main_session_covered(b, covered_sessions)
        {
            continue;
        }
        let bot_name = bot.map_or_else(|| req.bot_id.clone(), |b| b.name.clone());
        let bot_handle = bot.map_or_else(String::new, |b| b.handle.clone());
        out.push(OverviewBotAttention {
            key: format!("botreq:{}", req.id),
            bot_id: req.bot_id.clone(),
            bot_name,
            bot_handle,
            agent_id: req.agent_id.clone(),
            title: req.title.clone(),
            kind: OverviewBotAttentionKind::WorkApproval {
                status: req.status.clone(),
                session_id: req.session_id.clone(),
                project_name: req.project_name.clone(),
                workspace: req.workspace,
                summary: req.summary.clone(),
            },
        });
    }

    // 2. Bot grant asks and held grant upgrades awaiting explicit confirmation.
    for bot in bots {
        let uncovered_asks: Vec<_> = bot
            .grant_asks
            .iter()
            .filter(|ask| {
                ask.session_id.is_empty() || !covered_sessions.contains(ask.session_id.as_str())
            })
            .collect();
        let asks_count = uncovered_asks.len();
        let holds_count = bot.grant_holds.len();
        let total = asks_count + holds_count;
        if total == 0 {
            continue;
        }
        let first_label = uncovered_asks
            .first()
            .and_then(|ask| {
                ask.ssh_alias
                    .as_deref()
                    .or(ask.project_name.as_deref())
                    .or(ask.handoff_handle.as_deref())
                    .filter(|s| !s.is_empty())
                    .or((!ask.host_name.is_empty()).then_some(ask.host_name.as_str()))
            })
            .or_else(|| bot.grant_holds.first().map(|h| h.label.as_str()))
            .unwrap_or(&bot.name)
            .to_owned();
        let title = if t.zh {
            format!("{} 有 {total} 项授权待确认", bot.name)
        } else if total == 1 {
            format!("{} has 1 authorization awaiting review", bot.name)
        } else {
            format!("{} has {total} authorizations awaiting review", bot.name)
        };
        out.push(OverviewBotAttention {
            key: format!("botauth:{}", bot.id),
            bot_id: bot.id.clone(),
            bot_name: bot.name.clone(),
            bot_handle: bot.handle.clone(),
            agent_id: bot.agent_id.clone(),
            title,
            kind: OverviewBotAttentionKind::AuthReview {
                grant_asks: asks_count,
                grant_holds: holds_count,
                first_label,
            },
        });
    }

    out
}

/// Collects deduplicated Routine runs waiting for user approval (`active_run.status == "waiting"`).
pub(super) fn collect_routine_attention_items(
    routines: &[WireRoutine],
    bots: &[LiveBot],
    covered_sessions: &HashSet<&str>,
    t: Theme,
) -> Vec<OverviewRoutineAttention> {
    let mut out = Vec::new();
    for routine in routines {
        let Some(run) = routine.active_run.as_ref() else {
            continue;
        };
        if run.status != "waiting" {
            continue;
        }
        if run
            .session_id
            .as_deref()
            .is_some_and(|sid| covered_sessions.contains(sid))
        {
            continue;
        }
        let routine_name = if routine.name.trim().is_empty() {
            t.tr("Untitled routine", "未命名定时任务").to_owned()
        } else {
            routine.name.trim().to_owned()
        };
        let bot_name = routine
            .bot_id
            .as_deref()
            .and_then(|bid| bot_name_by_id(bots, bid))
            .map(str::to_owned);
        let project_name = routine
            .project_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| t.tr("No project", "无项目"))
            .to_owned();
        out.push(OverviewRoutineAttention {
            key: format!("routine:{}:{}", routine.id, run.id),
            routine_id: routine.id.clone(),
            run_id: run.id.clone(),
            routine_name,
            bot_id: routine.bot_id.clone(),
            bot_name,
            agent_id: routine.agent_id.clone(),
            project_name,
            session_id: run.session_id.clone(),
            session_archived: run.session_archived,
            started_at: run.started_at,
        });
    }
    out
}

/// Collects active Bot work jobs and running Routine jobs for Panorama `Running now`,
/// returning `(bot_jobs, routine_jobs, claimed_session_ids)` so live sessions never double-count.
pub(super) fn collect_panorama_live_jobs(
    bots: &[LiveBot],
    requests: &[LiveBotRequest],
    routines: &[WireRoutine],
    waiting_sessions: &HashSet<&str>,
    t: Theme,
) -> (
    Vec<PanoramaBotJob>,
    Vec<PanoramaRoutineJob>,
    HashSet<String>,
) {
    let mut bot_jobs = Vec::new();
    let mut routine_jobs = Vec::new();
    let mut claimed_sessions = HashSet::new();

    // 1. Active Bot work requests (`running` / `queued` / `received` / `waiting_host`).
    for req in requests {
        if req.archived
            || !matches!(
                req.status.as_str(),
                "running" | "queued" | "received" | "waiting_host"
            )
        {
            continue;
        }
        let bot = bots.iter().find(|b| b.id == req.bot_id);
        let hidden_non_running = req.status != "running"
            && bot.is_some_and(|b| b.collab.private || !b.show_work_in_projects);
        if hidden_non_running {
            continue;
        }
        if let Some(sid) = req.session_id.as_deref() {
            if waiting_sessions.contains(sid) {
                continue;
            }
            claimed_sessions.insert(sid.to_owned());
        }
        let bot_name = bot.map_or_else(|| req.bot_id.clone(), |b| b.name.clone());
        let project_name = if req.workspace {
            t.tr("Bot workspace", "Bot 工作区").to_owned()
        } else if !req.project_name.trim().is_empty() {
            req.project_name.clone()
        } else {
            t.tr("No project", "无项目").to_owned()
        };
        bot_jobs.push(PanoramaBotJob {
            bot_id: req.bot_id.clone(),
            bot_name,
            agent_id: req.agent_id.clone(),
            title: req.title.clone(),
            project_name,
            status: req.status.clone(),
            session_id: req.session_id.clone(),
        });
    }

    // 2. Running Routines (`starting` / `running`, never duplicating `waiting` or claimed sessions).
    for routine in routines {
        let Some(run) = routine.active_run.as_ref() else {
            continue;
        };
        if !matches!(run.status.as_str(), "starting" | "running") {
            continue;
        }
        if let Some(sid) = run.session_id.as_deref() {
            if waiting_sessions.contains(sid) || claimed_sessions.contains(sid) {
                continue;
            }
            claimed_sessions.insert(sid.to_owned());
        }
        let routine_name = if routine.name.trim().is_empty() {
            t.tr("Untitled routine", "未命名定时任务").to_owned()
        } else {
            routine.name.trim().to_owned()
        };
        let bot_name = routine
            .bot_id
            .as_deref()
            .and_then(|bid| bot_name_by_id(bots, bid))
            .map(str::to_owned);
        let project_name = routine
            .project_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| t.tr("No project", "无项目"))
            .to_owned();
        routine_jobs.push(PanoramaRoutineJob {
            routine_id: routine.id.clone(),
            run_id: run.id.clone(),
            routine_name,
            bot_id: routine.bot_id.clone(),
            bot_name,
            agent_id: routine.agent_id.clone(),
            project_name,
            status: run.status.clone(),
            session_id: run.session_id.clone(),
            session_archived: run.session_archived,
        });
    }

    (bot_jobs, routine_jobs, claimed_sessions)
}

impl Workbench {
    /// Unified Overview navigation executor mirroring upstream `openOverviewRow`.
    pub(super) fn open_overview_target(
        &mut self,
        target: OverviewOpenTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            OverviewOpenTarget::BotChat { bot_id, chat_id } => {
                self.navigate(Page::Bots, window, cx);
                self.ensure_live_bots_loaded(cx);
                self.select_live_bot(bot_id, window, cx);
                self.live_bots.detail_tab = LiveDetailTab::Chat;
                if let Some(cid) = chat_id {
                    self.select_live_bot_chat(cid, window, cx);
                }
                cx.notify();
            }
            OverviewOpenTarget::BotWork { bot_id, session_id } => {
                if let Some(sid) = session_id
                    && self.open_live_bot_session_in_thread(&sid, window, cx)
                {
                    return;
                }
                self.navigate(Page::Bots, window, cx);
                self.ensure_live_bots_loaded(cx);
                self.select_live_bot(bot_id, window, cx);
                self.live_bots.detail_tab = LiveDetailTab::Work;
                cx.notify();
            }
            OverviewOpenTarget::BotSettings { bot_id } => {
                self.navigate(Page::Bots, window, cx);
                self.ensure_live_bots_loaded(cx);
                self.select_live_bot(bot_id, window, cx);
                self.live_bots.detail_tab = LiveDetailTab::Overview;
                cx.notify();
            }
            OverviewOpenTarget::RoutineRun {
                routine_id,
                run_id,
                session_id,
                archived,
                bot_id,
            } => {
                if archived {
                    if let Some(bid) = bot_id {
                        self.navigate(Page::Bots, window, cx);
                        self.ensure_live_bots_loaded(cx);
                        self.select_live_bot(bid, window, cx);
                        self.live_bots.detail_tab = LiveDetailTab::Overview;
                        self.open_live_bot_routine_detail(routine_id, window, cx);
                    } else {
                        self.navigate(Page::Routines, window, cx);
                        self.ensure_live_routines_loaded(cx);
                        self.open_live_routine_linked_session(
                            RoutineRunLink {
                                routine_id: &routine_id,
                                run_id: &run_id,
                                session_id: &session_id,
                                archived: true,
                                mark_seen: true,
                            },
                            window,
                            cx,
                        );
                    }
                } else {
                    self.open_live_routine_linked_session(
                        RoutineRunLink {
                            routine_id: &routine_id,
                            run_id: &run_id,
                            session_id: &session_id,
                            archived: false,
                            mark_seen: true,
                        },
                        window,
                        cx,
                    );
                }
            }
            OverviewOpenTarget::RoutineDetail { routine_id, bot_id } => {
                if let Some(bid) = bot_id {
                    self.navigate(Page::Bots, window, cx);
                    self.ensure_live_bots_loaded(cx);
                    self.select_live_bot(bid, window, cx);
                    self.live_bots.detail_tab = LiveDetailTab::Overview;
                    self.open_live_bot_routine_detail(routine_id, window, cx);
                } else {
                    self.navigate(Page::Routines, window, cx);
                    self.ensure_live_routines_loaded(cx);
                    self.open_live_routine_detail(&routine_id, window, cx);
                }
            }
            OverviewOpenTarget::Session {
                session_idx,
                session_id,
            } => {
                if let Some(idx) = session_idx {
                    self.open_session(idx, window, cx);
                } else if let Some(sid) = session_id
                    && !self.open_linked_session(&sid, window, cx)
                {
                    self.open_inbox_session(&sid, window, cx);
                }
            }
        }
    }

    /// Routes an Inbox item's linked session cleanly across Bot chats, Bot work, Routine runs,
    /// and regular sessions without failing on sessions not preloaded in the sidebar.
    pub(super) fn open_overview_inbox_item(
        &mut self,
        item: &InboxItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let loaded_idx = self.sessions.iter().position(|s| {
            s.can_open_thread() && s.live.session_key() == Some(item.session_id.as_str())
        });
        let target = resolve_inbox_open_target(
            item,
            loaded_idx,
            &self.live_bots.bots,
            &self.live_bots.requests,
            &self.live_routines.routines,
        );
        self.open_overview_target(target, window, cx);
    }

    pub(super) fn open_overview_session_row(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session_id = self
            .sessions
            .get(session_idx)
            .and_then(|s| s.live.session_key())
            .map(str::to_owned);
        let target = resolve_session_open_target(
            session_idx,
            session_id.as_deref(),
            &self.live_bots.bots,
            &self.live_bots.requests,
            &self.live_routines.routines,
        );
        self.open_overview_target(target, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bots_live::{LiveBotGrantAsk, LiveBotGrantHold},
        inbox_live::{InboxKind, InboxRenderKind, InboxStatus},
        routines_live::{WireRun, WireSchedule, WireScope, WireUnseen},
    };

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn make_bot(id: &str, name: &str, main_sid: Option<&str>) -> LiveBot {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "handle": id,
            "agentId": "codex",
            "model": null,
            "effort": null,
            "mainSessionId": main_sid,
            "defaultChatId": "chat-main",
            "chats": [
                {
                    "id": "chat-main",
                    "kind": "main",
                    "sessionId": main_sid,
                    "title": "Main",
                    "isDefault": true,
                    "archived": false
                },
                {
                    "id": "chat-arch",
                    "kind": "thread",
                    "sessionId": "sess-archived-chat",
                    "title": "Old",
                    "isDefault": false,
                    "archived": true
                }
            ]
        }))
        .expect("bot")
    }

    fn make_req(id: &str, bot_id: &str, status: &str, sid: Option<&str>) -> LiveBotRequest {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "botId": bot_id,
            "title": format!("Req {id}"),
            "status": status,
            "sourceKind": "main",
            "projectName": "kettu",
            "workspace": false,
            "extraFolder": false,
            "remoteHost": false,
            "agentId": "codex",
            "level": "write",
            "sessionId": sid,
            "summary": null,
            "errorKind": null,
            "archived": false
        }))
        .expect("req")
    }

    fn make_routine(
        id: &str,
        name: &str,
        bot_id: Option<&str>,
        run: Option<WireRun>,
    ) -> WireRoutine {
        WireRoutine {
            id: id.into(),
            name: name.into(),
            prompt: "Check".into(),
            agent_id: "codex".into(),
            project_path: Some("/repo/kettu".into()),
            project_name: Some("kettu".into()),
            enabled: true,
            state: "on".into(),
            schedule: WireSchedule::Every {
                minutes: 60,
                from: 0,
            },
            scope: WireScope {
                level: "read".into(),
                web: false,
            },
            allow_subsessions: false,
            report_policy: None,
            time_limit_minutes: 30,
            kept_run_sessions: 10,
            next_run_at: None,
            pause: None,
            active_run: run,
            last_run: None,
            unseen: WireUnseen::default(),
            runs: 1,
            sessions: 1,
            bot_id: bot_id.map(str::to_owned),
            inherit_bot_agent: false,
            read_roots: vec![],
            read_roots_count: 0,
            permission_mode: None,
            options_count: 0,
        }
    }

    fn make_run(id: &str, routine_id: &str, status: &str, sid: Option<&str>) -> WireRun {
        WireRun {
            id: id.into(),
            routine_id: routine_id.into(),
            trigger: "schedule".into(),
            scheduled_for: None,
            count: 1,
            status: status.into(),
            reason: None,
            session_id: sid.map(str::to_owned),
            session_title: None,
            session_archived: false,
            started_at: Some(1_000),
            ended_at: None,
            working_ms: 0,
            stop_reason: None,
            has_error: false,
            summary: None,
            changed_files_count: 0,
        }
    }

    #[test]
    fn bot_attention_dedups_against_covered_work_and_waiting_bot_main() {
        let mut bot = make_bot("bot-1", "Dev Manager", Some("sess-main"));
        bot.grant_asks.push(
            serde_json::from_value::<LiveBotGrantAsk>(serde_json::json!({
                "kind": "project",
                "sessionId": "sess-covered-ask",
                "entryId": "e1",
                "hostName": "PC",
                "projectName": "kettu",
                "level": "write"
            }))
            .expect("grant ask"),
        );
        bot.grant_holds.push(LiveBotGrantHold {
            id: "hold-1".into(),
            kind: "ssh".into(),
            label: "prod-box".into(),
            was: None,
            target_id: Some("srv-1".into()),
        });

        let req_covered_direct = make_req("r1", "bot-1", "waiting_user", Some("sess-work-1"));
        let req_covered_by_main = make_req("r2", "bot-1", "waiting_user", Some("sess-work-2"));
        let req_timeout = make_req("r3", "bot-1", "approval_timeout", Some("sess-work-3"));

        let covered = HashSet::from(["sess-work-1", "sess-main", "sess-covered-ask"]);
        let items = collect_bot_attention_items(
            &[bot],
            &[req_covered_direct, req_covered_by_main, req_timeout],
            &covered,
            test_theme(false),
        );
        // r1 skipped (direct session covered), r2 skipped (main chat covered),
        // r3 kept (approval_timeout), plus 1 AuthReview (only hold-1 since ask session is covered).
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].key, "botreq:r3");
        assert_eq!(items[0].filter_bucket(), LiveFilter::Failure);
        assert_eq!(items[1].key, "botauth:bot-1");
        assert!(matches!(
            items[1].kind,
            OverviewBotAttentionKind::AuthReview {
                grant_asks: 0,
                grant_holds: 1,
                ..
            }
        ));
    }

    #[test]
    fn panorama_live_jobs_claim_sessions_and_exclude_waiting_routines() {
        let mut private_bot = make_bot("bot-priv", "Secret Bot", Some("sess-priv-main"));
        private_bot.collab.private = true;
        let public_bot = make_bot("bot-pub", "Release Bot", Some("sess-pub-main"));

        let req_pub_run = make_req("r-run", "bot-pub", "running", Some("sess-bot-run"));
        let req_priv_queued = make_req("r-pq", "bot-priv", "queued", Some("sess-priv-q"));
        let routine_run = make_routine(
            "rt-1",
            "Nightly Check",
            Some("bot-pub"),
            Some(make_run("run-1", "rt-1", "running", Some("sess-rt-1"))),
        );
        let routine_wait = make_routine(
            "rt-2",
            "Deploy Gate",
            None,
            Some(make_run("run-2", "rt-2", "waiting", Some("sess-rt-wait"))),
        );

        let waiting = HashSet::from(["sess-rt-wait"]);
        let (bot_jobs, routine_jobs, claimed) = collect_panorama_live_jobs(
            &[private_bot, public_bot],
            &[req_pub_run, req_priv_queued],
            &[routine_run, routine_wait],
            &waiting,
            test_theme(false),
        );

        assert_eq!(bot_jobs.len(), 1);
        assert_eq!(bot_jobs[0].title, "Req r-run");
        assert_eq!(routine_jobs.len(), 1);
        assert_eq!(routine_jobs[0].routine_id, "rt-1");
        assert_eq!(routine_jobs[0].bot_name.as_deref(), Some("Release Bot"));
        assert!(claimed.contains("sess-bot-run"));
        assert!(claimed.contains("sess-rt-1"));
        assert!(!claimed.contains("sess-rt-wait"));
    }

    #[test]
    fn session_visibility_source_labels_and_routing_match_upstream() {
        let mut bot = make_bot("bot-1", "Release Owl", Some("sess-main"));
        bot.show_work_in_projects = false;
        let work_req = make_req("rw-1", "bot-1", "running", Some("sess-work-1"));
        let routine = make_routine(
            "rt-1",
            "Daily Audit",
            Some("bot-1"),
            Some(make_run("run-1", "rt-1", "running", Some("sess-rt-1"))),
        );

        // Archived Bot chat hidden; non-waiting hidden Bot work hidden; waiting Bot work visible.
        assert!(should_hide_session_in_overview(
            "sess-archived-chat",
            false,
            std::slice::from_ref(&bot),
            std::slice::from_ref(&work_req)
        ));
        assert!(should_hide_session_in_overview(
            "sess-work-1",
            false,
            std::slice::from_ref(&bot),
            std::slice::from_ref(&work_req)
        ));
        assert!(!should_hide_session_in_overview(
            "sess-work-1",
            true,
            std::slice::from_ref(&bot),
            std::slice::from_ref(&work_req)
        ));

        // Bot main chat resolves to BotChat target; routine run resolves to RoutineRun.
        assert_eq!(
            resolve_session_open_target(
                0,
                Some("sess-main"),
                std::slice::from_ref(&bot),
                std::slice::from_ref(&work_req),
                std::slice::from_ref(&routine)
            ),
            OverviewOpenTarget::BotChat {
                bot_id: "bot-1".into(),
                chat_id: Some("chat-main".into()),
            }
        );
        assert_eq!(
            resolve_session_open_target(
                1,
                Some("sess-rt-1"),
                std::slice::from_ref(&bot),
                std::slice::from_ref(&work_req),
                std::slice::from_ref(&routine)
            ),
            OverviewOpenTarget::RoutineRun {
                routine_id: "rt-1".into(),
                run_id: "run-1".into(),
                session_id: "sess-rt-1".into(),
                archived: false,
                bot_id: Some("bot-1".into()),
            }
        );

        // Source label formatting avoids duplicating title.
        let rt_src = resolve_session_source(
            "sess-rt-1",
            std::slice::from_ref(&bot),
            std::slice::from_ref(&work_req),
            std::slice::from_ref(&routine),
        )
        .expect("routine source");
        assert_eq!(
            format_overview_source_label(&rt_src, "Check build", test_theme(false)),
            "Routine · Daily Audit · Release Owl"
        );
        assert_eq!(
            format_overview_source_label(&rt_src, "Daily Audit", test_theme(true)),
            "定时任务 · Release Owl"
        );

        // Inbox item with bot_id routes to BotChat even when session is not in sidebar.
        let inbox_bot = InboxItem {
            id: "ibx-1".into(),
            session_id: "sess-main".into(),
            routine_id: None,
            details: Default::default(),
            task_id: None,
            project_path: None,
            project_name: None,
            agent_id: Some("codex".into()),
            agent_name: None,
            harness: None,
            bot_id: Some("bot-1".into()),
            kind: InboxKind::HandOff,
            render_kind: InboxRenderKind::Question,
            title: "Need decision".into(),
            context: None,
            task_title: String::new(),
            created_at: 1,
            updated_at: 2,
            unread: true,
            later_at: None,
            status: InboxStatus::Open,
            options: vec![],
            facts: vec![],
            suggestions: vec![],
            link: None,
            artifacts: vec![],
            done: None,
            auto_generated: false,
        };
        assert_eq!(
            resolve_inbox_open_target(&inbox_bot, None, &[bot], &[work_req], &[routine]),
            OverviewOpenTarget::BotChat {
                bot_id: "bot-1".into(),
                chat_id: Some("chat-main".into()),
            }
        );
    }
}
