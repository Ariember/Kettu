//! Live side-chat target agent selection and explicit queue steering for GPUI `--live` mode
//! (`sessions.sideAgents`, `sessions.sideSteer`).
use std::collections::BTreeMap;

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, host::live, session::FAKE_AGENT, sidechat::Route, ui::Theme};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SideAgentOption {
    pub(crate) agent_id: String,
    pub(crate) name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LoadStatus {
    #[default]
    Idle,
    Loading,
    Loaded,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SteerOutcome {
    Steered,
    Queued,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SideOverrides {
    pub(crate) agent_id: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) fast: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowState {
    pub(crate) session_key: String,
    pub(crate) status: LoadStatus,
    pub(crate) list_token: Option<u32>,
    pub(crate) agents: Vec<SideAgentOption>,
    pub(crate) list_error: Option<String>,
    pub(crate) selected_agent: Option<String>,
    pub(crate) selected_model: Option<String>,
    pub(crate) selected_effort: Option<String>,
    pub(crate) selected_fast: Option<bool>,
    pub(crate) picker_open: bool,
    pub(crate) stale: bool,
    pub(crate) steering: Option<(u32, String)>,
    pub(crate) steer_error: Option<String>,
}

impl RowState {
    fn new(session_key: String) -> Self {
        Self {
            session_key,
            ..Self::default()
        }
    }

    pub(crate) fn agent_name(&self, agent_id: &str) -> Option<&str> {
        self.agents
            .iter()
            .find(|item| item.agent_id == agent_id)
            .map(|item| item.name.as_str())
    }

    pub(crate) fn allows_agent(&self, agent_id: &str) -> bool {
        self.agents.iter().any(|item| item.agent_id == agent_id)
    }

    pub(crate) fn effective_selected_agent(
        &self,
        route: Route,
        answer_agent: Option<&str>,
    ) -> Option<String> {
        if let Some(selected) = self.selected_agent.as_deref()
            && self.allows_agent(selected)
        {
            return Some(selected.to_owned());
        }
        if route == Route::None
            && let Some(persisted) = answer_agent
            && self.allows_agent(persisted)
        {
            return Some(persisted.to_owned());
        }
        None
    }

    #[allow(dead_code)]
    pub(crate) fn effective_overrides(
        &self,
        route: Route,
        answer_agent: Option<&str>,
    ) -> SideOverrides {
        SideOverrides {
            agent_id: self.effective_selected_agent(route, answer_agent),
            model: self.selected_model.clone(),
            effort: self.selected_effort.clone(),
            fast: self.selected_fast,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum ServiceReply {
    List {
        #[serde(rename = "ownAgentId")]
        own_agent_id: String,
        agents: Vec<SideAgentOption>,
    },
    Steer {
        entry: String,
        outcome: SteerOutcome,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    Invalidated,
    AgentsChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Ignored,
    Updated,
    RefreshNow,
    Steered(SteerOutcome),
    SteerFailed,
}

#[derive(Default)]
pub(crate) struct State {
    rows: BTreeMap<usize, RowState>,
}

impl State {
    pub(crate) fn row_for(&self, id: usize, session_key: &str) -> Option<&RowState> {
        self.rows
            .get(&id)
            .filter(|row| row.session_key == session_key)
    }

    fn row_for_mut(&mut self, id: usize, session_key: &str) -> &mut RowState {
        let replace = self
            .rows
            .get(&id)
            .is_none_or(|row| row.session_key != session_key);
        if replace {
            self.rows.insert(id, RowState::new(session_key.to_owned()));
        }
        self.rows.get_mut(&id).expect("row initialized")
    }

    fn needs_initial_load(&self, id: usize, session_key: &str) -> bool {
        self.row_for(id, session_key)
            .is_none_or(|row| row.status == LoadStatus::Idle)
    }

    fn begin_list(&mut self, id: usize, session_key: &str, token: u32) -> bool {
        if token == 0 {
            return false;
        }
        let row = self.row_for_mut(id, session_key);
        row.status = LoadStatus::Loading;
        row.list_token = Some(token);
        row.list_error = None;
        row.stale = false;
        true
    }

    fn record_list_send_failure(&mut self, id: usize, session_key: &str, code: &str) {
        let row = self.row_for_mut(id, session_key);
        row.status = LoadStatus::Failed;
        row.list_token = None;
        row.list_error = Some(code.to_owned());
    }

    fn select_agent(&mut self, id: usize, session_key: &str, agent_id: Option<String>) -> bool {
        let Some(row) = self
            .rows
            .get_mut(&id)
            .filter(|row| row.session_key == session_key)
        else {
            return false;
        };
        match agent_id {
            None => {
                row.selected_agent = None;
                row.selected_model = None;
                row.picker_open = false;
                true
            }
            Some(target) => {
                if !row.allows_agent(&target) {
                    return false;
                }
                if row.selected_agent.as_deref() != Some(target.as_str()) {
                    row.selected_model = None;
                    row.selected_effort = None;
                    row.selected_fast = None;
                }
                row.selected_agent = Some(target);
                row.picker_open = false;
                true
            }
        }
    }

    #[allow(dead_code)]
    fn set_overrides(
        &mut self,
        id: usize,
        session_key: &str,
        model: Option<Option<String>>,
        effort: Option<Option<String>>,
        fast: Option<Option<bool>>,
    ) -> bool {
        let row = self.row_for_mut(id, session_key);
        let mut changed = false;
        if let Some(next_model) = model {
            let normalized = next_model.and_then(|v| {
                let trimmed = v.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            });
            if row.selected_model != normalized {
                row.selected_model = normalized;
                changed = true;
            }
        }
        if let Some(next_effort) = effort {
            let normalized = next_effort.and_then(|v| {
                let trimmed = v.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            });
            if row.selected_effort != normalized {
                row.selected_effort = normalized;
                changed = true;
            }
        }
        if let Some(next_fast) = fast
            && row.selected_fast != next_fast
        {
            row.selected_fast = next_fast;
            changed = true;
        }
        changed
    }

    #[allow(dead_code)]
    fn reset_overrides(&mut self, id: usize, session_key: &str) -> bool {
        let Some(row) = self
            .rows
            .get_mut(&id)
            .filter(|row| row.session_key == session_key)
        else {
            return false;
        };
        let had_any = row.selected_agent.is_some()
            || row.selected_model.is_some()
            || row.selected_effort.is_some()
            || row.selected_fast.is_some();
        row.selected_agent = None;
        row.selected_model = None;
        row.selected_effort = None;
        row.selected_fast = None;
        had_any
    }

    fn toggle_picker(&mut self, id: usize, session_key: &str) -> (bool, bool) {
        for (&other_id, other) in &mut self.rows {
            if other_id != id {
                other.picker_open = false;
            }
        }
        let row = self.row_for_mut(id, session_key);
        row.picker_open = !row.picker_open;
        let should_refresh = row.picker_open
            && (row.stale || matches!(row.status, LoadStatus::Idle | LoadStatus::Failed));
        (row.picker_open, should_refresh)
    }

    fn close_picker(&mut self, id: usize) -> bool {
        let Some(row) = self.rows.get_mut(&id) else {
            return false;
        };
        if !row.picker_open {
            return false;
        }
        row.picker_open = false;
        true
    }

    fn begin_steer(&mut self, id: usize, session_key: &str, entry: String, token: u32) -> bool {
        if token == 0 {
            return false;
        }
        let row = self.row_for_mut(id, session_key);
        if row.steering.is_some() {
            return false;
        }
        row.steering = Some((token, entry));
        row.steer_error = None;
        true
    }

    fn record_steer_send_failure(&mut self, id: usize, session_key: &str, code: &str) {
        let row = self.row_for_mut(id, session_key);
        row.steering = None;
        row.steer_error = Some(code.to_owned());
    }

    fn clear_steer_error(&mut self, id: usize, session_key: &str) -> bool {
        let Some(row) = self
            .rows
            .get_mut(&id)
            .filter(|row| row.session_key == session_key)
        else {
            return false;
        };
        if row.steer_error.is_none() {
            return false;
        }
        row.steer_error = None;
        true
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        bound_session_key: Option<&str>,
        is_active: bool,
        result: Result<Value, String>,
    ) -> ApplyOutcome {
        if token == 0 {
            let Ok(value) = result else {
                return ApplyOutcome::Ignored;
            };
            let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
                return ApplyOutcome::Ignored;
            };
            return match event {
                PushEvent::Invalidated => {
                    if self.rows.remove(&id).is_some() {
                        ApplyOutcome::Updated
                    } else {
                        ApplyOutcome::Ignored
                    }
                }
                PushEvent::AgentsChanged => {
                    let Some(row) = self.rows.get_mut(&id) else {
                        return ApplyOutcome::Ignored;
                    };
                    if bound_session_key != Some(row.session_key.as_str()) {
                        self.rows.remove(&id);
                        return ApplyOutcome::Updated;
                    }
                    row.stale = true;
                    if is_active && row.picker_open && row.status != LoadStatus::Loading {
                        ApplyOutcome::RefreshNow
                    } else {
                        ApplyOutcome::Updated
                    }
                }
            };
        }

        let Some(row) = self.rows.get_mut(&id) else {
            return ApplyOutcome::Ignored;
        };
        if bound_session_key != Some(row.session_key.as_str()) {
            self.rows.remove(&id);
            return ApplyOutcome::Ignored;
        }

        if row.list_token == Some(token) {
            row.list_token = None;
            match result {
                Ok(value) => match serde_json::from_value::<ServiceReply>(value) {
                    Ok(ServiceReply::List {
                        own_agent_id,
                        agents,
                    }) if !own_agent_id.trim().is_empty() => {
                        row.agents = agents;
                        row.status = LoadStatus::Loaded;
                        row.list_error = None;
                        row.stale = false;
                        if let Some(selected) = row.selected_agent.as_deref()
                            && !row.allows_agent(selected)
                        {
                            row.selected_agent = None;
                        }
                        return ApplyOutcome::Updated;
                    }
                    _ => {
                        row.status = LoadStatus::Failed;
                        row.list_error = Some("request_failed".to_owned());
                        return ApplyOutcome::Updated;
                    }
                },
                Err(code) => {
                    row.status = LoadStatus::Failed;
                    row.list_error = Some(normalize_code(code));
                    return ApplyOutcome::Updated;
                }
            }
        }

        if let Some((steer_token, entry_id)) = row.steering.as_ref()
            && *steer_token == token
        {
            let expected_entry = entry_id.clone();
            row.steering = None;
            match result {
                Ok(value) => match serde_json::from_value::<ServiceReply>(value) {
                    Ok(ServiceReply::Steer { entry, outcome }) if entry == expected_entry => {
                        row.steer_error = None;
                        return ApplyOutcome::Steered(outcome);
                    }
                    _ => {
                        row.steer_error = Some("request_failed".to_owned());
                        return ApplyOutcome::SteerFailed;
                    }
                },
                Err(code) => {
                    row.steer_error = Some(normalize_code(code));
                    return ApplyOutcome::SteerFailed;
                }
            }
        }

        ApplyOutcome::Ignored
    }
}

fn normalize_code(code: String) -> String {
    if code.trim().is_empty() {
        "request_failed".to_owned()
    } else {
        code
    }
}

pub(crate) fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "Side queue or session changed. Refresh before retrying.",
            "侧聊队列或会话状态已变化，请刷新后再试。",
        ),
        "session_busy" => t.tr(
            "Another side-chat action is already in progress.",
            "另一项侧聊操作正在进行中。",
        ),
        "session_not_started" | "session_closed" => t.tr(
            "Session is not active. Reopen it to load side agents.",
            "当前会话未激活，请重新打开后再加载侧聊智能体。",
        ),
        "operation_restricted" => t.tr(
            "Side agent selection is unavailable for this session.",
            "当前会话不支持侧聊智能体选择。",
        ),
        "not_found" => t.tr(
            "The queued question is no longer pending.",
            "该排队问题已不在队列中。",
        ),
        "disconnected" => t.tr(
            "Host services are disconnected. Reconnect before retrying.",
            "主机服务已断开，请重新连接后再试。",
        ),
        "agent_unavailable" => t.tr(
            "Selected agent is currently unavailable.",
            "所选智能体当前不可用。",
        ),
        other => live::label(other, t),
    }
}

impl Workbench {
    pub(crate) fn live_side_session_key(&self, id: usize) -> Option<String> {
        self.live.as_ref()?;
        let session = self.sessions.get(id)?;
        if session.archived
            || session.agent == FAKE_AGENT
            || !session.live.current()
            || session.live.changing()
        {
            return None;
        }
        session.live.session_key().map(str::to_owned)
    }

    pub(crate) fn sideagents_row(&self, id: usize) -> Option<&RowState> {
        let key = self.live_side_session_key(id)?;
        self.live_sideagents.row_for(id, &key)
    }

    pub(crate) fn effective_side_ask_agent(&self, id: usize) -> Option<String> {
        let key = self.live_side_session_key(id)?;
        let row = self.live_sideagents.row_for(id, &key)?;
        let chat = &self.sessions.get(id)?.side_chat.chat;
        row.effective_selected_agent(chat.route, chat.answer_agent.as_deref())
    }

    pub(crate) fn resolve_retry_side_agent(
        &self,
        id: usize,
        entry_agent: Option<&str>,
    ) -> Option<String> {
        let key = self.live_side_session_key(id)?;
        let row = self.live_sideagents.row_for(id, &key)?;
        if let Some(agent) = entry_agent
            && row.allows_agent(agent)
        {
            return Some(agent.to_owned());
        }
        let chat = &self.sessions.get(id)?.side_chat.chat;
        row.effective_selected_agent(chat.route, chat.answer_agent.as_deref())
    }

    pub(crate) fn ensure_sideagents_loaded(&mut self, id: usize, cx: &mut Context<Self>) {
        if id != self.active || !self.services_ready() {
            return;
        }
        let Some(key) = self.live_side_session_key(id) else {
            return;
        };
        if !self.live_sideagents.needs_initial_load(id, &key) {
            return;
        }
        self.refresh_sideagents(id, cx);
    }

    pub(crate) fn refresh_sideagents(&mut self, id: usize, cx: &mut Context<Self>) {
        if id != self.active {
            return;
        }
        let Some(key) = self.live_side_session_key(id) else {
            return;
        };
        if self
            .live_sideagents
            .row_for(id, &key)
            .is_some_and(|row| row.status == LoadStatus::Loading)
        {
            return;
        }
        if !self.services_ready() {
            self.live_sideagents
                .record_list_send_failure(id, &key, "disconnected");
            cx.notify();
            return;
        }
        let Some(token) = self.send_service("sideagents", id, json!({ "action": "list" }), cx)
        else {
            self.live_sideagents
                .record_list_send_failure(id, &key, "disconnected");
            cx.notify();
            return;
        };
        if self.live_sideagents.begin_list(id, &key, token) {
            cx.notify();
        }
    }

    pub(crate) fn toggle_side_agent_picker(&mut self, id: usize, cx: &mut Context<Self>) {
        if id != self.active {
            return;
        }
        let Some(key) = self.live_side_session_key(id) else {
            return;
        };
        let (_, should_refresh) = self.live_sideagents.toggle_picker(id, &key);
        if should_refresh {
            self.refresh_sideagents(id, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn close_side_agent_picker(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.live_sideagents.close_picker(id) {
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub(crate) fn effective_side_overrides(&self, id: usize) -> SideOverrides {
        let Some(key) = self.live_side_session_key(id) else {
            return SideOverrides::default();
        };
        let Some(row) = self.live_sideagents.row_for(id, &key) else {
            return SideOverrides::default();
        };
        let Some(chat) = self.sessions.get(id).map(|s| &s.side_chat.chat) else {
            return SideOverrides::default();
        };
        row.effective_overrides(chat.route, chat.answer_agent.as_deref())
    }

    #[allow(dead_code)]
    pub(crate) fn set_side_overrides(
        &mut self,
        id: usize,
        model: Option<Option<String>>,
        effort: Option<Option<String>>,
        fast: Option<Option<bool>>,
        cx: &mut Context<Self>,
    ) {
        if id != self.active {
            return;
        }
        let Some(key) = self.live_side_session_key(id) else {
            return;
        };
        if self
            .live_sideagents
            .set_overrides(id, &key, model, effort, fast)
        {
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub(crate) fn reset_side_overrides(&mut self, id: usize, cx: &mut Context<Self>) {
        if id != self.active {
            return;
        }
        let Some(key) = self.live_side_session_key(id) else {
            return;
        };
        if self.live_sideagents.reset_overrides(id, &key) {
            cx.notify();
        }
    }

    pub(crate) fn select_side_agent(
        &mut self,
        id: usize,
        agent_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if id != self.active {
            return;
        }
        let Some(key) = self.live_side_session_key(id) else {
            return;
        };
        if self.live_sideagents.select_agent(id, &key, agent_id) {
            cx.notify();
        }
    }

    pub(crate) fn clear_side_steer_error(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(key) = self.live_side_session_key(id) else {
            return;
        };
        if self.live_sideagents.clear_steer_error(id, &key) {
            cx.notify();
        }
    }

    pub(crate) fn steer_side_queue(&mut self, id: usize, entry: &str, cx: &mut Context<Self>) {
        if id != self.active {
            return;
        }
        let Some(key) = self.live_side_session_key(id) else {
            return;
        };
        let exists = self
            .sessions
            .get(id)
            .is_some_and(|session| session.side_chat.chat.queue.iter().any(|q| q.id == entry));
        if !exists {
            self.live_sideagents
                .record_steer_send_failure(id, &key, "conflict");
            cx.notify();
            return;
        }
        if self
            .live_sideagents
            .row_for(id, &key)
            .is_some_and(|row| row.steering.is_some())
        {
            return;
        }
        if !self.services_ready() {
            self.live_sideagents
                .record_steer_send_failure(id, &key, "disconnected");
            cx.notify();
            return;
        }
        let Some(token) = self.send_service(
            "sideagents",
            id,
            json!({ "action": "steer", "entry": entry }),
            cx,
        ) else {
            self.live_sideagents
                .record_steer_send_failure(id, &key, "disconnected");
            cx.notify();
            return;
        };
        if self
            .live_sideagents
            .begin_steer(id, &key, entry.to_owned(), token)
        {
            cx.notify();
        }
    }

    pub(crate) fn receive_sideagents(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bound_key = self.live_side_session_key(id);
        let is_active = id == self.active;
        match self.live_sideagents.apply_response(
            id,
            token,
            bound_key.as_deref(),
            is_active,
            result,
        ) {
            ApplyOutcome::Ignored => {}
            ApplyOutcome::Updated => {
                cx.notify();
            }
            ApplyOutcome::RefreshNow => {
                self.refresh_sideagents(id, cx);
            }
            ApplyOutcome::Steered(outcome) => {
                let message = match outcome {
                    SteerOutcome::Steered => self.theme.tr(
                        "Steered into the active side answer.",
                        "已插队发送至当前侧聊回答。",
                    ),
                    SteerOutcome::Queued => self.theme.tr(
                        "Moved to the front of the side queue.",
                        "已移至侧聊队列首位。",
                    ),
                };
                self.notice(message, cx);
                cx.notify();
            }
            ApplyOutcome::SteerFailed => {
                let code = bound_key
                    .as_deref()
                    .and_then(|key| self.live_sideagents.row_for(id, key))
                    .and_then(|row| row.steer_error.as_deref())
                    .unwrap_or("request_failed");
                self.notice(error_label(code, self.theme), cx);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, name: &str) -> SideAgentOption {
        SideAgentOption {
            agent_id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn list_response_requires_matching_row_token_and_session_key() {
        let mut state = State::default();
        assert!(state.needs_initial_load(1, "sess-a"));
        assert!(state.begin_list(1, "sess-a", 10));
        assert!(!state.needs_initial_load(1, "sess-a"));

        // Wrong token is ignored.
        assert_eq!(
            state.apply_response(
                1,
                99,
                Some("sess-a"),
                true,
                Ok(json!({
                    "action": "list",
                    "ownAgentId": "codex",
                    "agents": [{ "agentId": "claude-code", "name": "Claude Code" }]
                })),
            ),
            ApplyOutcome::Ignored
        );
        assert_eq!(
            state.row_for(1, "sess-a").unwrap().status,
            LoadStatus::Loading
        );

        // Matching token loads agents and clears error.
        assert_eq!(
            state.apply_response(
                1,
                10,
                Some("sess-a"),
                true,
                Ok(json!({
                    "action": "list",
                    "ownAgentId": "codex",
                    "agents": [{ "agentId": "claude-code", "name": "Claude Code" }]
                })),
            ),
            ApplyOutcome::Updated
        );
        let row = state.row_for(1, "sess-a").unwrap();
        assert_eq!(row.status, LoadStatus::Loaded);
        assert_eq!(row.agents, vec![agent("claude-code", "Claude Code")]);
        assert!(state.select_agent(1, "sess-a", Some("claude-code".into())));
        assert!(!state.select_agent(1, "sess-a", Some("unlisted".into())));

        // Switching the row to another session drops stale state instead of misapplying it.
        assert!(state.begin_list(1, "sess-a", 11));
        assert_eq!(
            state.apply_response(
                1,
                11,
                Some("sess-b"),
                true,
                Ok(json!({
                    "action": "list",
                    "ownAgentId": "codex",
                    "agents": [{ "agentId": "opencode", "name": "OpenCode" }]
                })),
            ),
            ApplyOutcome::Ignored
        );
        assert!(state.row_for(1, "sess-a").is_none());
        assert!(state.row_for(1, "sess-b").is_none());
    }

    #[test]
    fn list_failure_is_distinct_from_empty_and_prunes_removed_selection_on_refresh() {
        let mut state = State::default();
        assert!(state.begin_list(0, "sess-1", 1));
        assert_eq!(
            state.apply_response(0, 1, Some("sess-1"), true, Err("agent_unavailable".into())),
            ApplyOutcome::Updated
        );
        let failed = state.row_for(0, "sess-1").unwrap();
        assert_eq!(failed.status, LoadStatus::Failed);
        assert_eq!(failed.list_error.as_deref(), Some("agent_unavailable"));

        // Retry succeeds with Claude + OpenCode.
        assert!(state.begin_list(0, "sess-1", 2));
        assert_eq!(
            state.apply_response(
                0,
                2,
                Some("sess-1"),
                true,
                Ok(json!({
                    "action": "list",
                    "ownAgentId": "copilot",
                    "agents": [
                        { "agentId": "claude-code", "name": "Claude Code" },
                        { "agentId": "opencode", "name": "OpenCode" }
                    ]
                })),
            ),
            ApplyOutcome::Updated
        );
        assert!(state.select_agent(0, "sess-1", Some("opencode".into())));
        assert_eq!(
            state
                .row_for(0, "sess-1")
                .unwrap()
                .effective_selected_agent(Route::None, None)
                .as_deref(),
            Some("opencode")
        );

        // Next refresh removes opencode -> selected_agent is cleared automatically.
        assert!(state.begin_list(0, "sess-1", 3));
        assert_eq!(
            state.apply_response(
                0,
                3,
                Some("sess-1"),
                true,
                Ok(json!({
                    "action": "list",
                    "ownAgentId": "copilot",
                    "agents": [{ "agentId": "claude-code", "name": "Claude Code" }]
                })),
            ),
            ApplyOutcome::Updated
        );
        let updated = state.row_for(0, "sess-1").unwrap();
        assert_eq!(updated.selected_agent, None);
        assert_eq!(
            updated
                .effective_selected_agent(Route::None, Some("claude-code"))
                .as_deref(),
            Some("claude-code")
        );
    }

    #[test]
    fn steer_tracks_pending_token_and_push_events_invalidate_or_refresh() {
        let mut state = State::default();
        assert!(state.begin_list(2, "sess-2", 5));
        state.apply_response(
            2,
            5,
            Some("sess-2"),
            true,
            Ok(json!({
                "action": "list",
                "ownAgentId": "codex",
                "agents": [{ "agentId": "claude-code", "name": "Claude Code" }]
            })),
        );

        assert!(state.begin_steer(2, "sess-2", "q-1".into(), 6));
        assert!(!state.begin_steer(2, "sess-2", "q-2".into(), 7));
        assert_eq!(
            state.apply_response(
                2,
                6,
                Some("sess-2"),
                true,
                Ok(json!({ "action": "steer", "entry": "q-1", "outcome": "steered" })),
            ),
            ApplyOutcome::Steered(SteerOutcome::Steered)
        );
        assert!(state.row_for(2, "sess-2").unwrap().steering.is_none());

        assert!(state.begin_steer(2, "sess-2", "q-2".into(), 8));
        assert_eq!(
            state.apply_response(2, 8, Some("sess-2"), true, Err("conflict".into())),
            ApplyOutcome::SteerFailed
        );
        assert_eq!(
            state.row_for(2, "sess-2").unwrap().steer_error.as_deref(),
            Some("conflict")
        );

        // Push agentsChanged triggers immediate refresh only when picker is open on active row.
        assert_eq!(
            state.apply_response(
                2,
                0,
                Some("sess-2"),
                true,
                Ok(json!({ "event": "agentsChanged" })),
            ),
            ApplyOutcome::Updated
        );
        assert!(state.row_for(2, "sess-2").unwrap().stale);
        let (opened, should_refresh) = state.toggle_picker(2, "sess-2");
        assert!(opened);
        assert!(should_refresh);
        assert_eq!(
            state.apply_response(
                2,
                0,
                Some("sess-2"),
                true,
                Ok(json!({ "event": "agentsChanged" })),
            ),
            ApplyOutcome::RefreshNow
        );

        // Push invalidated drops the row completely.
        assert_eq!(
            state.apply_response(
                2,
                0,
                Some("sess-2"),
                true,
                Ok(json!({ "event": "invalidated" })),
            ),
            ApplyOutcome::Updated
        );
        assert!(state.row_for(2, "sess-2").is_none());
    }

    #[test]
    fn side_overrides_track_model_effort_fast_and_reset_on_agent_switch() {
        let mut state = State::default();
        assert!(state.begin_list(0, "sess-ov", 1));
        state.apply_response(
            0,
            1,
            Some("sess-ov"),
            true,
            Ok(json!({
                "action": "list",
                "ownAgentId": "codex",
                "agents": [
                    { "agentId": "claude-code", "name": "Claude Code" },
                    { "agentId": "opencode", "name": "OpenCode" }
                ]
            })),
        );
        assert!(state.set_overrides(
            0,
            "sess-ov",
            Some(Some("  gpt-5.4  ".into())),
            Some(Some("high".into())),
            Some(Some(true)),
        ));
        let ov = state
            .row_for(0, "sess-ov")
            .unwrap()
            .effective_overrides(Route::Codex, None);
        assert_eq!(ov.agent_id, None);
        assert_eq!(ov.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(ov.effort.as_deref(), Some("high"));
        assert_eq!(ov.fast, Some(true));

        // Switching to a different cross-agent clears incompatible model/effort/fast overrides.
        assert!(state.select_agent(0, "sess-ov", Some("claude-code".into())));
        let switched = state
            .row_for(0, "sess-ov")
            .unwrap()
            .effective_overrides(Route::Codex, None);
        assert_eq!(switched.agent_id.as_deref(), Some("claude-code"));
        assert_eq!(switched.model, None);
        assert_eq!(switched.effort, None);
        assert_eq!(switched.fast, None);

        assert!(state.reset_overrides(0, "sess-ov"));
        assert!(!state.reset_overrides(0, "sess-ov"));
    }
}
