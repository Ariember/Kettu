//! Enterprise session lifecycle state and Workbench actions:
//! - `sessions.prepare` / `sessions.discard` (new-session pre-warming)
//! - `sessions.attachEarly` + streaming-draft awareness (typing-triggered wake & draft sync)
//! - `sessions.dispatchRemote` (manual cross-host / cross-project delegation modal + outcome)
//! - `sessions.close` (guarded runtime release with `sessions.runningWork` pre-flight check)
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Entity, Window};
use gpui_component::input::{InputState, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, host::live};

use super::PendingOp;

pub(crate) const ATTACH_EARLY_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PreparedOption {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) category: Option<String>,
    pub(crate) value: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PreparedSession {
    pub(crate) prepared_handle: String,
    pub(crate) commands_handle: String,
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) project_path: Option<String>,
    #[serde(default)]
    pub(crate) command_count: u32,
    #[serde(default)]
    pub(crate) options: Vec<PreparedOption>,
    #[serde(default)]
    pub(crate) notices: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum PreparedPhase {
    #[default]
    Idle,
    Opening {
        token: u32,
        agent_id: String,
        project_path: Option<String>,
    },
    Ready(PreparedSession),
    Failed {
        agent_id: String,
        project_path: Option<String>,
        error: String,
    },
}

impl PreparedPhase {
    pub(crate) fn matches_target(&self, agent_id: &str, project_path: Option<&str>) -> bool {
        match self {
            Self::Idle => false,
            Self::Opening {
                agent_id: a,
                project_path: p,
                ..
            }
            | Self::Failed {
                agent_id: a,
                project_path: p,
                ..
            } => a == agent_id && p.as_deref() == project_path,
            Self::Ready(session) => {
                session.agent_id == agent_id && session.project_path.as_deref() == project_path
            }
        }
    }

    pub(crate) fn ready(&self) -> Option<&PreparedSession> {
        match self {
            Self::Ready(session) => Some(session),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StreamingDraftRow {
    pub(crate) has_text: bool,
    pub(crate) while_streaming: bool,
    pub(crate) char_count: usize,
    pub(crate) last_attach_at: Option<Instant>,
    pub(crate) attached_once: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DispatchPermissionMode {
    #[default]
    Default,
    FullAccess,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DispatchProjectOption {
    pub(crate) path: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DispatchAgentOption {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) state: String,
}

impl DispatchAgentOption {
    pub(crate) fn needs_sign_in(&self) -> bool {
        self.state == "needs_sign_in"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DispatchHostChoice {
    pub(crate) host_id: Option<String>,
    pub(crate) name: String,
    pub(crate) platform: Option<String>,
    pub(crate) online: bool,
}

pub(crate) struct DispatchRemoteModal {
    pub(crate) origin_id: usize,
    pub(crate) origin_handle: String,
    pub(crate) origin_title: String,
    pub(crate) target_host_id: Option<String>,
    pub(crate) target_project_path: Option<String>,
    pub(crate) target_agent_id: Option<String>,
    pub(crate) permission_mode: DispatchPermissionMode,
    pub(crate) use_worktree: bool,
    pub(crate) include_context: bool,
    pub(crate) task_input: Entity<TextareaState>,
    pub(crate) remote_path_input: Entity<InputState>,
    pub(crate) context_preview: String,
    pub(crate) loading_targets: bool,
    pub(crate) submitting: bool,
    pub(crate) error: Option<String>,
    pub(crate) local_projects: Vec<DispatchProjectOption>,
    pub(crate) local_agents: Vec<DispatchAgentOption>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DispatchRemoteOutcome {
    pub(crate) origin_id: usize,
    pub(crate) target_host_label: String,
    pub(crate) target_title: String,
    pub(crate) target_row_id: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClosePrompt {
    pub(crate) session_id: usize,
    pub(crate) handle: String,
    pub(crate) turn: bool,
    pub(crate) waiting: u32,
    pub(crate) tasks: u32,
    pub(crate) unverified: bool,
}

#[derive(Default)]
pub(crate) struct LifecycleState {
    pub(crate) prepared: PreparedPhase,
    pub(crate) new_session_visible: bool,
    pub(crate) streaming_drafts: BTreeMap<usize, StreamingDraftRow>,
    pub(crate) last_reported_drafts: Vec<String>,
    pub(crate) dispatch_modal: Option<DispatchRemoteModal>,
    pub(crate) dispatch_outcome: Option<DispatchRemoteOutcome>,
    pub(crate) close_prompt: Option<ClosePrompt>,
}

impl LifecycleState {
    pub(crate) fn disconnect(&mut self) {
        self.prepared = PreparedPhase::Idle;
        self.new_session_visible = false;
        self.streaming_drafts.clear();
        self.last_reported_drafts.clear();
        self.dispatch_modal = None;
        self.dispatch_outcome = None;
        self.close_prompt = None;
    }

    pub(crate) fn drop_session(&mut self, id: usize) {
        self.streaming_drafts.remove(&id);
        if self
            .dispatch_modal
            .as_ref()
            .is_some_and(|m| m.origin_id == id)
        {
            self.dispatch_modal = None;
        }
        if self
            .dispatch_outcome
            .as_ref()
            .is_some_and(|o| o.origin_id == id)
        {
            self.dispatch_outcome = None;
        }
        if self
            .close_prompt
            .as_ref()
            .is_some_and(|p| p.session_id == id)
        {
            self.close_prompt = None;
        }
    }

    pub(crate) fn can_attach_early(&self, id: usize, force: bool, now: Instant) -> bool {
        if force {
            return true;
        }
        self.streaming_drafts
            .get(&id)
            .and_then(|row| row.last_attach_at)
            .is_none_or(|prev| now.saturating_duration_since(prev) >= ATTACH_EARLY_COOLDOWN)
    }

    pub(crate) fn record_attach_attempt(&mut self, id: usize, now: Instant) {
        self.streaming_drafts.entry(id).or_default().last_attach_at = Some(now);
    }

    pub(crate) fn dismiss_top_dialog(&mut self) -> bool {
        if let Some(modal) = self.dispatch_modal.as_ref() {
            if !modal.submitting {
                self.dispatch_modal = None;
            }
            return true;
        }
        self.close_prompt.take().is_some()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePrepareReply {
    pub(super) action: String,
    #[serde(default)]
    pub(super) prepared: Option<PreparedSession>,
    #[serde(default)]
    pub(super) adopted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireAttachEarlyReply {
    pub(super) action: String,
    #[serde(default)]
    pub(super) attached: bool,
    #[serde(default)]
    pub(super) throttled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireListDispatchTargetsReply {
    pub(super) action: String,
    #[serde(default)]
    pub(super) projects: Vec<DispatchProjectOption>,
    #[serde(default)]
    pub(super) agents: Vec<DispatchAgentOption>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireDispatchRemoteReply {
    pub(super) action: String,
    pub(super) delegation_id: String,
    #[serde(default)]
    pub(super) target_host_id: Option<String>,
    #[serde(default)]
    pub(super) target_title: String,
    #[serde(default)]
    pub(super) session: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WireInspectCloseReply {
    pub(super) action: String,
    pub(super) handle: String,
    #[serde(default)]
    pub(super) turn: bool,
    #[serde(default)]
    pub(super) waiting: u32,
    #[serde(default)]
    pub(super) tasks: u32,
    #[serde(default)]
    pub(super) unverified: bool,
}

pub(super) fn compose_dispatch_prompt(
    task: &str,
    include_context: bool,
    context_preview: &str,
) -> String {
    let trimmed_task = task.trim();
    if !include_context {
        return trimmed_task.to_owned();
    }
    let trimmed_ctx = context_preview.trim();
    if trimmed_ctx.is_empty() {
        return trimmed_task.to_owned();
    }
    format!("{trimmed_task}\n\n---\nContext from origin session:\n{trimmed_ctx}")
}

impl Workbench {
    pub(crate) fn dispatch_host_choices(&self) -> Vec<DispatchHostChoice> {
        let t = self.theme;
        let mut out = vec![DispatchHostChoice {
            host_id: None,
            name: t.tr("This computer", "本机").to_owned(),
            platform: None,
            online: true,
        }];
        if let Some(snap) = self.live_hosts.snapshot.as_ref() {
            for host in &snap.hosts {
                if host.is_removed() {
                    continue;
                }
                out.push(DispatchHostChoice {
                    host_id: Some(host.id.clone()),
                    name: host.name.clone(),
                    platform: Some(host.platform.clone()),
                    online: host.online,
                });
            }
        }
        out
    }

    pub(crate) fn draft_prepare_target(&self, id: usize) -> Option<(&str, Option<&str>)> {
        let session = self.sessions.get(id)?;
        if !session.live.is_draft() {
            return None;
        }
        let agent_id = session.live.checked.as_ref()?.id.as_str();
        let project_path = if session.project.trim().is_empty() || session.live.is_scratch() {
            None
        } else {
            Some(session.project.as_str())
        };
        Some((agent_id, project_path))
    }

    pub(crate) fn draft_preparation(&self, id: usize) -> Option<&PreparedPhase> {
        let (agent, project) = self.draft_prepare_target(id)?;
        let phase = &self.session_controls.lifecycle.prepared;
        phase.matches_target(agent, project).then_some(phase)
    }

    /// Pre-warms a prepared session for `agent_id` and optional `project_path` via `sessions.prepare`.
    pub(crate) fn prepare_session(
        &mut self,
        agent_id: &str,
        project_path: Option<&str>,
        parent_id: Option<usize>,
        replace: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if agent_id.trim().is_empty() || !self.services_ready() {
            return false;
        }
        if !replace
            && self
                .session_controls
                .lifecycle
                .prepared
                .matches_target(agent_id, project_path)
        {
            return !matches!(
                self.session_controls.lifecycle.prepared,
                PreparedPhase::Failed { .. }
            );
        }
        let mut payload = json!({
            "action": "prepare",
            "agentId": agent_id,
            "projectPath": project_path,
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(pid) = parent_id
                && let Some(parent_handle) = self.active_session_handle(pid)
            {
                obj.insert("parentHandle".into(), json!(parent_handle));
            }
            if replace {
                obj.insert("replace".into(), json!(true));
            }
        }
        let Some(token) = self.send_service("sessions", 0, payload, cx) else {
            self.session_controls.lifecycle.prepared = PreparedPhase::Failed {
                agent_id: agent_id.to_owned(),
                project_path: project_path.map(str::to_owned),
                error: "request_failed".into(),
            };
            cx.notify();
            return false;
        };
        self.session_controls.lifecycle.prepared = PreparedPhase::Opening {
            token,
            agent_id: agent_id.to_owned(),
            project_path: project_path.map(str::to_owned),
        };
        self.session_controls.track(
            token,
            PendingOp::Prepare {
                agent_id: agent_id.to_owned(),
                project_path: project_path.map(str::to_owned),
            },
        );
        cx.notify();
        true
    }

    /// Pre-warms the currently selected agent + project on draft row `id`.
    pub(crate) fn prepare_for_draft_row(
        &mut self,
        id: usize,
        replace: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.native_host() {
            return false;
        }
        let Some((agent_id, project_path)) = self.draft_prepare_target(id) else {
            return false;
        };
        let agent_id = agent_id.to_owned();
        let project_path = project_path.map(str::to_owned);
        self.prepare_session(&agent_id, project_path.as_deref(), None, replace, cx)
    }

    /// Discards the currently held prepared session via `sessions.discard`.
    pub(crate) fn discard_prepared_session(&mut self, cx: &mut Context<Self>) -> bool {
        let handle = self
            .session_controls
            .lifecycle
            .prepared
            .ready()
            .map(|p| p.prepared_handle.clone());
        self.session_controls.lifecycle.prepared = PreparedPhase::Idle;
        // The local broker never prewarms an agent on an empty draft.
        if (handle.is_none() && self.native_host()) || !self.services_ready() {
            cx.notify();
            return false;
        }
        let payload = match handle.as_deref() {
            Some(h) => json!({ "action": "discard", "preparedHandle": h }),
            None => json!({ "action": "discard" }),
        };
        let Some(token) = self.send_service("sessions", 0, payload, cx) else {
            cx.notify();
            return false;
        };
        self.session_controls
            .track(token, PendingOp::DiscardPrepared);
        cx.notify();
        true
    }

    /// Asks the host to attach an idle-released session early via `sessions.attachEarly`.
    /// When `force` is false, throttles passive typing requests to once per 60 seconds.
    pub(crate) fn attach_early_session(
        &mut self,
        id: usize,
        force: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        if !self.services_ready() {
            return false;
        }
        let now = Instant::now();
        if !self
            .session_controls
            .lifecycle
            .can_attach_early(id, force, now)
        {
            return false;
        }
        self.session_controls
            .lifecycle
            .record_attach_attempt(id, now);
        let payload = json!({
            "action": "attachEarly",
            "handle": handle,
            "force": force,
        });
        let Some(token) = self.send_service("sessions", id, payload, cx) else {
            return false;
        };
        self.session_controls.track(
            token,
            PendingOp::AttachEarly {
                id,
                explicit: force,
            },
        );
        cx.notify();
        true
    }

    /// Tracks composer text changes for streaming drafts, passive early-attach on idle sessions,
    /// new-session pre-warming, and `sessions.reportDrafts` synchronization.
    pub(crate) fn note_session_draft_activity(
        &mut self,
        id: usize,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let has_text = !text.trim().is_empty();
        if session.live.is_draft() {
            if has_text && self.services_ready() {
                self.prepare_for_draft_row(id, false, cx);
            }
            return;
        }
        let is_streaming = session.running || session.waiting;
        let row = self
            .session_controls
            .lifecycle
            .streaming_drafts
            .entry(id)
            .or_default();
        let began = has_text && !row.has_text;
        row.has_text = has_text;
        row.while_streaming = has_text && is_streaming;
        row.char_count = text.chars().count();

        if began && !is_streaming {
            self.attach_early_session(id, false, cx);
        }

        if self.services_ready() {
            let mut handles = self.active_draft_handles();
            if has_text
                && let Some(h) = self.active_session_handle(id)
                && !handles.contains(&h)
            {
                handles.push(h);
            }
            handles.sort();
            handles.dedup();
            if handles != self.session_controls.lifecycle.last_reported_drafts {
                self.session_controls.lifecycle.last_reported_drafts = handles.clone();
                if let Some(token) = self.send_service(
                    "sessions",
                    0,
                    json!({ "action": "reportDrafts", "handles": handles }),
                    cx,
                ) {
                    self.session_controls.track(token, PendingOp::ReportDrafts);
                }
            }
        }
    }

    /// Opens the manual cross-host / cross-project delegation dialog (`sessions.dispatchRemote`).
    #[allow(dead_code)]
    pub(crate) fn open_dispatch_remote_dialog(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        let t = self.theme;
        let origin_title = session.title.clone();
        let origin_project = session.project.clone();
        let origin_agent = session.live.agent_id.clone();

        let composer_text = if id == self.active {
            self.composer.value(cx)
        } else {
            session.draft.clone()
        };
        let task_placeholder = t.tr(
            "Describe the task to dispatch...",
            "描述要外派执行的任务...",
        );
        let task_input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(3, 6)
                .placeholder(task_placeholder);
            if !composer_text.trim().is_empty() {
                state.set_value(composer_text.clone(), window, cx);
            }
            state
        });
        let path_placeholder = t.tr(
            "Remote project folder (leave blank for scratch)",
            "目标电脑项目路径（留空则使用临时目录）",
        );
        let remote_path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(path_placeholder));

        let local_projects: Vec<DispatchProjectOption> = self
            .live
            .as_ref()
            .map(|l| {
                l.projects
                    .iter()
                    .filter(|p| !p.missing)
                    .map(|p| DispatchProjectOption {
                        path: p.path.clone(),
                        name: p.name.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let local_agents: Vec<DispatchAgentOption> = self
            .live
            .as_ref()
            .map(|l| {
                l.agents()
                    .iter()
                    .filter(|a| {
                        matches!(
                            a.state,
                            live::Availability::Available
                                | live::Availability::Unchecked
                                | live::Availability::AuthRequired
                        )
                    })
                    .map(|a| DispatchAgentOption {
                        id: a.id.clone(),
                        name: a.name.clone(),
                        state: if a.state == live::Availability::AuthRequired {
                            "needs_sign_in".into()
                        } else {
                            "ready".into()
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();

        let default_project = local_projects
            .iter()
            .find(|p| p.path != origin_project)
            .or_else(|| local_projects.first())
            .map(|p| p.path.clone());
        let default_agent = local_agents
            .iter()
            .find(|a| a.id == origin_agent && !a.needs_sign_in())
            .or_else(|| local_agents.iter().find(|a| !a.needs_sign_in()))
            .or_else(|| local_agents.first())
            .map(|a| a.id.clone());

        let context_preview = if t.zh {
            format!("来源会话：{origin_title}（项目：{origin_project}）")
        } else {
            format!("Origin session: {origin_title} (Project: {origin_project})")
        };

        self.session_controls.lifecycle.dispatch_modal = Some(DispatchRemoteModal {
            origin_id: id,
            origin_handle: handle.clone(),
            origin_title,
            target_host_id: None,
            target_project_path: default_project,
            target_agent_id: default_agent,
            permission_mode: DispatchPermissionMode::Default,
            use_worktree: false,
            include_context: false,
            task_input,
            remote_path_input,
            context_preview,
            loading_targets: true,
            submitting: false,
            error: None,
            local_projects,
            local_agents,
        });

        if self.services_ready()
            && let Some(token) = self.send_service(
                "sessions",
                id,
                json!({ "action": "listDispatchTargets", "handle": handle }),
                cx,
            )
        {
            self.session_controls
                .track(token, PendingOp::ListDispatchTargets { id });
        } else if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() {
            modal.loading_targets = false;
        }
        cx.notify();
        true
    }

    pub(crate) fn dismiss_dispatch_remote_dialog(&mut self, cx: &mut Context<Self>) {
        self.session_controls.lifecycle.dispatch_modal = None;
        cx.notify();
    }

    pub(crate) fn select_dispatch_host(&mut self, host_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() {
            modal.target_host_id = host_id;
            modal.error = None;
            cx.notify();
        }
    }

    pub(crate) fn select_dispatch_project(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() {
            modal.target_project_path = path;
            modal.error = None;
            cx.notify();
        }
    }

    pub(crate) fn select_dispatch_agent(&mut self, agent_id: String, cx: &mut Context<Self>) {
        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() {
            modal.target_agent_id = Some(agent_id);
            modal.error = None;
            cx.notify();
        }
    }

    pub(crate) fn set_dispatch_permission_mode(
        &mut self,
        mode: DispatchPermissionMode,
        cx: &mut Context<Self>,
    ) {
        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() {
            modal.permission_mode = mode;
            cx.notify();
        }
    }

    pub(crate) fn toggle_dispatch_worktree(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() {
            modal.use_worktree = !modal.use_worktree;
            cx.notify();
        }
    }

    pub(crate) fn toggle_dispatch_context(&mut self, cx: &mut Context<Self>) {
        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() {
            modal.include_context = !modal.include_context;
            cx.notify();
        }
    }

    pub(crate) fn submit_dispatch_remote(&mut self, cx: &mut Context<Self>) -> bool {
        let t = self.theme;
        let hosts = self.dispatch_host_choices();
        let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() else {
            return false;
        };
        if modal.submitting {
            return false;
        }
        let task_text = modal.task_input.read(cx).value().trim().to_owned();
        if task_text.is_empty() {
            modal.error = Some(
                t.tr("Enter a task description first.", "请先输入任务说明。")
                    .to_owned(),
            );
            cx.notify();
            return false;
        }
        let Some(agent_id) = modal.target_agent_id.clone() else {
            modal.error = Some(
                t.tr("Choose a target agent first.", "请先选择目标智能体。")
                    .to_owned(),
            );
            cx.notify();
            return false;
        };
        let chosen_host = hosts
            .iter()
            .find(|h| h.host_id == modal.target_host_id)
            .cloned();
        if let Some(h) = chosen_host.as_ref()
            && !h.online
        {
            modal.error = Some(
                t.tr(
                    "The selected computer is offline.",
                    "所选电脑当前离线，无法外派。",
                )
                .to_owned(),
            );
            cx.notify();
            return false;
        }
        let target_project_path = if modal.target_host_id.is_none() {
            modal.target_project_path.clone()
        } else {
            let raw = modal.remote_path_input.read(cx).value().trim().to_owned();
            (!raw.is_empty()).then_some(raw)
        };
        let target_project_name = target_project_path.as_deref().and_then(|path| {
            modal
                .local_projects
                .iter()
                .find(|p| p.path == path)
                .map(|p| p.name.clone())
        });
        let target_agent_name = modal
            .local_agents
            .iter()
            .find(|a| a.id == agent_id)
            .map(|a| a.name.clone());
        let prompt_text =
            compose_dispatch_prompt(&task_text, modal.include_context, &modal.context_preview);
        let origin_id = modal.origin_id;
        let origin_handle = modal.origin_handle.clone();
        let target_host_id = modal.target_host_id.clone();
        let target_host_label = chosen_host
            .as_ref()
            .map(|h| h.name.clone())
            .unwrap_or_else(|| t.tr("This computer", "本机").to_owned());
        let target_host_platform = chosen_host.and_then(|h| h.platform);
        let mode = match modal.permission_mode {
            DispatchPermissionMode::Default => None,
            DispatchPermissionMode::FullAccess => Some("full-access"),
        };
        let use_worktree = modal.use_worktree && target_project_path.is_some();
        modal.submitting = true;
        modal.error = None;

        let mut payload = json!({
            "action": "dispatchRemote",
            "handle": origin_handle,
            "targetHostId": target_host_id,
            "targetProjectPath": target_project_path,
            "targetAgentId": agent_id,
            "taskText": task_text,
            "promptText": prompt_text,
            "worktree": use_worktree,
            "language": if t.zh { "zh-CN" } else { "en" },
        });
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("targetHostName".into(), json!(target_host_label));
            if let Some(plat) = target_host_platform {
                obj.insert("targetHostPlatform".into(), json!(plat));
            }
            if let Some(pname) = target_project_name {
                obj.insert("targetProjectName".into(), json!(pname));
            }
            if let Some(aname) = target_agent_name {
                obj.insert("targetAgentName".into(), json!(aname));
            }
            if let Some(m) = mode {
                obj.insert("mode".into(), json!(m));
            }
        }

        if !self.send_control(
            origin_id,
            payload,
            PendingOp::DispatchRemote {
                origin_id,
                target_host_label,
            },
            cx,
        ) {
            if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut() {
                modal.submitting = false;
            }
            return false;
        }
        true
    }

    pub(crate) fn open_dispatched_session(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(row_id) = self
            .session_controls
            .lifecycle
            .dispatch_outcome
            .as_ref()
            .and_then(|o| o.target_row_id)
        else {
            return false;
        };
        self.open_session(row_id, window, cx);
        self.session_controls.lifecycle.dispatch_outcome = None;
        cx.notify();
        true
    }

    pub(crate) fn dismiss_dispatch_outcome(&mut self, cx: &mut Context<Self>) {
        self.session_controls.lifecycle.dispatch_outcome = None;
        cx.notify();
    }

    /// Guarded `sessions.close` flow: inspects `sessions.runningWork` first; confirms if a turn
    /// or background tasks are active (or inspection failed), otherwise closes directly.
    #[allow(dead_code)]
    pub(crate) fn request_close_session(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        if self.sessions.get(id).is_some_and(|s| s.live.is_child()) {
            self.notice(
                self.theme.tr(
                    "Sub-sessions close with their parent session.",
                    "子会话会随父会话一同关闭。",
                ),
                cx,
            );
            return false;
        }
        self.send_control(
            id,
            json!({ "action": "inspectClose", "handle": handle }),
            PendingOp::InspectClose { id, handle },
            cx,
        )
    }

    pub(crate) fn confirm_close_session(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let handle = if let Some(prompt) = self.session_controls.lifecycle.close_prompt.take()
            && prompt.session_id == id
        {
            prompt.handle
        } else {
            let Some(h) = self.active_session_handle(id) else {
                return false;
            };
            h
        };
        self.send_control(
            id,
            json!({ "action": "closeSession", "handle": handle }),
            PendingOp::CloseSession { id },
            cx,
        )
    }

    pub(crate) fn dismiss_close_dialog(&mut self, cx: &mut Context<Self>) {
        self.session_controls.lifecycle.close_prompt = None;
        cx.notify();
    }

    pub(super) fn handle_prepared_changed_event(&mut self, data: &Value) {
        let Some(raw) = data.get("prepared") else {
            return;
        };
        let phase = &mut self.session_controls.lifecycle.prepared;
        if raw.is_null() {
            // The previous session may exit while its replacement is still opening.
            let PreparedPhase::Ready(current) = phase else {
                return;
            };
            *phase = if data["exited"] == true {
                PreparedPhase::Failed {
                    agent_id: current.agent_id.clone(),
                    project_path: current.project_path.clone(),
                    error: "agent_unavailable".into(),
                }
            } else {
                PreparedPhase::Idle
            };
        } else if let Ok(prep) = serde_json::from_value::<PreparedSession>(raw.clone())
            && phase.matches_target(&prep.agent_id, prep.project_path.as_deref())
        {
            *phase = PreparedPhase::Ready(prep);
        }
    }
}
