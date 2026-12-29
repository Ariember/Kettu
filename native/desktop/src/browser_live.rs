//! Session-level external desktop browser state, Share Tab picker, focused-session sync,
//! and takeover/handback controls for GPUI (`action: "sessionBrowser"` over local `"settings"`).

#[cfg(windows)]
mod builtin;
#[cfg(all(windows, any(test, feature = "visual-tests")))]
pub(crate) mod fixture;
mod view;

use crate::{Page, Workbench, actions::Overlay};
use gpui::{Context, ScrollHandle, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const MAX_TARGET_ID_LEN: usize = 256;
const MAX_LABEL_LEN: usize = 200;
const MAX_URL_LEN: usize = 2_048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Engine {
    #[default]
    Builtin,
    Extension,
    Autoconnect,
}

impl Engine {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Extension => "extension",
            Self::Autoconnect => "autoconnect",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ControlKind {
    #[default]
    Idle,
    Agent,
    You,
    Asks,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct ControlAsk {
    #[serde(default)]
    pub(crate) reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct ControlState {
    #[serde(default)]
    pub(crate) kind: ControlKind,
    #[serde(default)]
    pub(crate) ask: Option<ControlAsk>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TabOwner {
    Agent,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionTab {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) owner: TabOwner,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TabChoice {
    pub(crate) target_id: String,
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) already_shared: bool,
    pub(crate) owned_by_kettu: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExtensionProfile {
    pub(crate) instance_id: String,
    pub(crate) browser: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) extension: String,
    pub(crate) preferred: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overview {
    #[serde(default)]
    pub(crate) profiles: Vec<ExtensionProfile>,
    #[serde(default)]
    pub(crate) direct_connected: bool,
    #[serde(default)]
    pub(crate) direct_browser: Option<String>,
    #[serde(default)]
    pub(crate) direct_port: Option<u16>,
    #[serde(default)]
    pub(crate) pending_shared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionSnapshot {
    action: String,
    #[serde(default)]
    pub(crate) row_id: Option<usize>,
    pub(crate) engine: Engine,
    pub(crate) connected: bool,
    #[serde(default)]
    pub(crate) browser_name: Option<String>,
    #[serde(default)]
    pub(crate) profile_name: Option<String>,
    #[serde(default)]
    pub(crate) instance_id: Option<String>,
    #[serde(default)]
    pub(crate) control: ControlState,
    #[serde(default)]
    pub(crate) agent_tab: Option<String>,
    #[serde(default)]
    pub(crate) tabs: Vec<SessionTab>,
    #[serde(default)]
    pub(crate) private_tab_count: usize,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) profiles: Vec<ExtensionProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TabChoicesReply {
    action: String,
    command: String,
    tabs: Vec<TabChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalNotice {
    kind: String,
    #[serde(default)]
    tab_title: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AskOutcome {
    Done,
    Skipped,
}

impl AskOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Overview,
    State {
        row_id: usize,
    },
    ListTabs {
        row_id: usize,
    },
    ShareTab {
        row_id: usize,
        target_id: String,
        make_active: bool,
    },
    RevokeTab {
        row_id: usize,
        target_id: String,
    },
    FocusTab {
        row_id: usize,
        target_id: String,
    },
    CloseTab {
        row_id: usize,
        target_id: String,
    },
    SetEngine {
        row_id: usize,
        engine: Engine,
        instance_id: Option<String>,
    },
    TakeOver {
        row_id: usize,
    },
    HandBack {
        row_id: usize,
    },
    AnswerAsk {
        row_id: usize,
        outcome: AskOutcome,
    },
    FocusSession {
        focused: bool,
        title: Option<String>,
        agent_name: Option<String>,
        read_only: bool,
    },
}

fn valid_id(text: &str, max_len: usize) -> bool {
    !text.is_empty() && text.len() <= max_len && !text.chars().any(char::is_control)
}

fn valid_text(text: &str, max_len: usize) -> bool {
    text.chars().count() <= max_len && !text.chars().any(char::is_control)
}

pub(crate) fn short_browser_name(name: &str) -> String {
    let trimmed = name.trim();
    let stripped = trimmed
        .strip_prefix("Google ")
        .or_else(|| trimmed.strip_prefix("Microsoft "))
        .unwrap_or(trimmed);
    stripped
        .strip_suffix(" Browser")
        .unwrap_or(stripped)
        .trim()
        .to_string()
}

impl Overview {
    pub(crate) fn parse(data: &Value) -> Option<Self> {
        let overview = Self::deserialize(data).ok()?;
        if !overview.profiles.iter().all(|profile| {
            valid_id(&profile.instance_id, MAX_TARGET_ID_LEN)
                && valid_text(&profile.browser, MAX_LABEL_LEN)
                && valid_text(&profile.name, MAX_LABEL_LEN)
        }) {
            return None;
        }
        Some(overview)
    }

    pub(crate) fn any_connected(&self) -> bool {
        !self.profiles.is_empty() || self.direct_connected
    }
}

impl SessionSnapshot {
    pub(crate) fn parse(data: &Value) -> Option<Self> {
        let snapshot = Self::deserialize(data).ok()?;
        if snapshot.action != "sessionBrowser"
            || snapshot
                .agent_tab
                .as_deref()
                .is_some_and(|id| !valid_id(id, MAX_TARGET_ID_LEN))
            || snapshot
                .instance_id
                .as_deref()
                .is_some_and(|id| !valid_id(id, MAX_TARGET_ID_LEN))
            || !snapshot.tabs.iter().all(|tab| {
                valid_id(&tab.id, MAX_TARGET_ID_LEN)
                    && valid_text(&tab.title, MAX_LABEL_LEN)
                    && valid_text(&tab.url, MAX_URL_LEN)
            })
            || !snapshot.profiles.iter().all(|profile| {
                valid_id(&profile.instance_id, MAX_TARGET_ID_LEN)
                    && valid_text(&profile.browser, MAX_LABEL_LEN)
                    && valid_text(&profile.name, MAX_LABEL_LEN)
            })
        {
            return None;
        }
        Some(snapshot)
    }
}

pub(crate) fn request_payload(action: &Action) -> Option<Value> {
    match action {
        Action::Overview => Some(json!({
            "action": "sessionBrowser",
            "command": "overview",
        })),
        Action::State { .. } => Some(json!({
            "action": "sessionBrowser",
            "command": "state",
        })),
        Action::ListTabs { .. } => Some(json!({
            "action": "sessionBrowser",
            "command": "listTabs",
        })),
        Action::ShareTab {
            target_id,
            make_active,
            ..
        } => {
            if !valid_id(target_id, MAX_TARGET_ID_LEN) {
                return None;
            }
            Some(json!({
                "action": "sessionBrowser",
                "command": "shareTab",
                "targetId": target_id,
                "makeActive": make_active,
            }))
        }
        Action::RevokeTab { target_id, .. } => {
            if !valid_id(target_id, MAX_TARGET_ID_LEN) {
                return None;
            }
            Some(json!({
                "action": "sessionBrowser",
                "command": "revokeTab",
                "targetId": target_id,
            }))
        }
        Action::FocusTab { target_id, .. } => {
            if !valid_id(target_id, MAX_TARGET_ID_LEN) {
                return None;
            }
            Some(json!({
                "action": "sessionBrowser",
                "command": "focusTab",
                "targetId": target_id,
            }))
        }
        Action::CloseTab { target_id, .. } => {
            if !valid_id(target_id, MAX_TARGET_ID_LEN) {
                return None;
            }
            Some(json!({
                "action": "sessionBrowser",
                "command": "closeTab",
                "targetId": target_id,
            }))
        }
        Action::SetEngine {
            engine,
            instance_id,
            ..
        } => {
            if let Some(id) = instance_id.as_deref()
                && !valid_id(id, MAX_TARGET_ID_LEN)
            {
                return None;
            }
            let mut body = json!({
                "action": "sessionBrowser",
                "command": "setEngine",
                "engine": engine.as_str(),
            });
            if let Some(id) = instance_id {
                body["instanceId"] = json!(id);
            }
            Some(body)
        }
        Action::TakeOver { .. } => Some(json!({
            "action": "sessionBrowser",
            "command": "takeOver",
        })),
        Action::HandBack { .. } => Some(json!({
            "action": "sessionBrowser",
            "command": "handBack",
        })),
        Action::AnswerAsk { outcome, .. } => Some(json!({
            "action": "sessionBrowser",
            "command": "answerAsk",
            "outcome": outcome.as_str(),
        })),
        Action::FocusSession {
            focused,
            title,
            agent_name,
            read_only,
        } => Some(json!({
            "action": "sessionBrowser",
            "command": "focusSession",
            "focused": focused,
            "title": title,
            "agentName": agent_name,
            "readOnly": read_only,
        })),
    }
}

enum ReceiveEffect {
    None,
    RefreshTabs(usize),
    Notice(ExternalNotice),
}

#[derive(Default)]
pub(crate) struct State {
    #[cfg(windows)]
    builtin: builtin::Browser,
    sessions: HashMap<usize, SessionSnapshot>,
    pub(crate) overview: Overview,
    overview_requested: bool,
    pub(crate) open_row: Option<usize>,
    pub(crate) picker_tabs: Vec<TabChoice>,
    pub(crate) loading_tabs: bool,
    pub(crate) error: Option<String>,
    pub(crate) scroll: ScrollHandle,
    in_flight: HashMap<u32, Action>,
    last_focus_key: Option<String>,
}

impl State {
    pub(crate) fn session(&self, row_id: usize) -> Option<&SessionSnapshot> {
        self.sessions.get(&row_id)
    }

    pub(crate) fn close_panel(&mut self) -> bool {
        if self.open_row.take().is_some() {
            self.picker_tabs.clear();
            self.loading_tabs = false;
            self.error = None;
            return true;
        }
        false
    }

    pub(crate) fn drop_row(&mut self, row_id: usize) {
        #[cfg(windows)]
        self.builtin.drop_row(row_id);
        self.sessions.remove(&row_id);
        if self.open_row == Some(row_id) {
            self.close_panel();
        }
        self.last_focus_key = None;
    }

    pub(crate) fn disconnect(&mut self) {
        #[cfg(windows)]
        {
            self.builtin = Default::default();
        }
        self.sessions.clear();
        self.overview = Overview::default();
        self.overview_requested = false;
        self.open_row = None;
        self.picker_tabs.clear();
        self.loading_tabs = false;
        self.error = None;
        self.in_flight.clear();
        self.last_focus_key = None;
    }

    fn receive_inner(
        &mut self,
        row_id: usize,
        token: u32,
        data: &Result<Value, String>,
    ) -> (bool, ReceiveEffect) {
        if token == 0 {
            let Ok(value) = data else {
                return (false, ReceiveEffect::None);
            };
            match value.get("event").and_then(Value::as_str) {
                Some("sessionBrowser") => {
                    if let Some(snapshot) = value.get("snapshot").and_then(SessionSnapshot::parse) {
                        let target_row = snapshot.row_id.unwrap_or(row_id);
                        self.overview.profiles = snapshot.profiles.clone();
                        self.overview_requested = true;
                        self.sessions.insert(target_row, snapshot);
                        if self.open_row == Some(target_row) {
                            return (true, ReceiveEffect::RefreshTabs(target_row));
                        }
                    }
                    return (true, ReceiveEffect::None);
                }
                Some("sessionBrowserOverview") => {
                    if let Some(overview) = value.get("overview").and_then(Overview::parse) {
                        self.overview = overview;
                        self.overview_requested = true;
                    }
                    return (true, ReceiveEffect::None);
                }
                Some("sessionBrowserNotice") => {
                    if let Some(notice) = value
                        .get("notice")
                        .and_then(|v| ExternalNotice::deserialize(v).ok())
                    {
                        return (true, ReceiveEffect::Notice(notice));
                    }
                    return (true, ReceiveEffect::None);
                }
                _ => return (false, ReceiveEffect::None),
            }
        }

        let Some(action) = self.in_flight.remove(&token) else {
            return (false, ReceiveEffect::None);
        };

        let Ok(value) = data else {
            if matches!(action, Action::ListTabs { .. }) {
                self.loading_tabs = false;
                self.picker_tabs.clear();
            }
            if !matches!(action, Action::FocusSession { .. }) {
                self.error = data.as_ref().err().cloned();
            }
            return (true, ReceiveEffect::None);
        };

        match action {
            Action::Overview => {
                if let Some(overview) = Overview::parse(value) {
                    self.overview = overview;
                    self.overview_requested = true;
                } else {
                    self.error = Some("invalid_session_browser_snapshot".into());
                }
                (true, ReceiveEffect::None)
            }
            Action::ListTabs { row_id: target_row } => {
                self.loading_tabs = false;
                if self.open_row != Some(target_row) {
                    return (true, ReceiveEffect::None);
                }
                if let Ok(reply) = TabChoicesReply::deserialize(value)
                    && reply.action == "sessionBrowser"
                    && reply.command == "listTabs"
                    && reply.tabs.iter().all(|tab| {
                        valid_id(&tab.target_id, MAX_TARGET_ID_LEN)
                            && valid_text(&tab.title, MAX_LABEL_LEN)
                            && valid_text(&tab.url, MAX_URL_LEN)
                    })
                {
                    self.picker_tabs = reply.tabs;
                    self.error = None;
                } else {
                    self.picker_tabs.clear();
                    self.error = Some("invalid_tab_list".to_string());
                }
                (true, ReceiveEffect::None)
            }
            Action::FocusSession { .. } => (true, ReceiveEffect::None),
            Action::SetEngine {
                row_id: target_row, ..
            }
            | Action::ShareTab {
                row_id: target_row, ..
            }
            | Action::RevokeTab {
                row_id: target_row, ..
            }
            | Action::CloseTab {
                row_id: target_row, ..
            } => {
                if let Some(snapshot) = SessionSnapshot::parse(value) {
                    self.overview.profiles = snapshot.profiles.clone();
                    self.overview_requested = true;
                    let resolved = snapshot.row_id.unwrap_or(target_row);
                    self.sessions.insert(resolved, snapshot);
                    self.error = None;
                    let effect = if self.open_row == Some(resolved) {
                        ReceiveEffect::RefreshTabs(resolved)
                    } else {
                        ReceiveEffect::None
                    };
                    (true, effect)
                } else {
                    self.error = Some("invalid_session_browser_snapshot".to_string());
                    (true, ReceiveEffect::None)
                }
            }
            Action::State { row_id: target_row }
            | Action::FocusTab {
                row_id: target_row, ..
            }
            | Action::TakeOver { row_id: target_row }
            | Action::HandBack { row_id: target_row }
            | Action::AnswerAsk {
                row_id: target_row, ..
            } => {
                if let Some(snapshot) = SessionSnapshot::parse(value) {
                    self.overview.profiles = snapshot.profiles.clone();
                    self.overview_requested = true;
                    let resolved = snapshot.row_id.unwrap_or(target_row);
                    self.sessions.insert(resolved, snapshot);
                    self.error = None;
                } else {
                    self.error = Some("invalid_session_browser_snapshot".to_string());
                }
                (true, ReceiveEffect::None)
            }
        }
    }
}

impl Workbench {
    pub(crate) fn local_external_browser_available(&self) -> bool {
        self.live.is_some() && !self.is_remote_workspace() && self.services_ready()
    }

    pub(crate) fn ensure_session_browser_overview(&mut self, cx: &mut Context<Self>) {
        if !self.local_external_browser_available() || self.session_browser.overview_requested {
            return;
        }
        self.request_session_browser(self.active, Action::Overview, cx);
    }

    pub(crate) fn request_session_browser(
        &mut self,
        row_id: usize,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        if !self.local_external_browser_available() || row_id >= self.sessions.len() {
            return;
        }
        let Some(payload) = request_payload(&action) else {
            return;
        };
        // Probe once per connection. Opening the panel always
        // refreshes explicitly, including after a failed background probe.
        if matches!(action, Action::Overview) {
            self.session_browser.overview_requested = true;
        }
        if matches!(action, Action::ListTabs { .. }) {
            self.session_browser.loading_tabs = true;
        }
        if let Some(token) = self.send_service("settings", row_id, payload, cx) {
            self.session_browser.in_flight.insert(token, action);
            cx.notify();
        } else if matches!(action, Action::ListTabs { .. }) {
            self.session_browser.loading_tabs = false;
        }
    }

    pub(crate) fn toggle_session_browser_panel(
        &mut self,
        row_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_split(row_id, window, cx);
        if self.session_browser.open_row == Some(row_id) {
            self.session_browser.close_panel();
            cx.notify();
            return;
        }
        self.session_browser.open_row = Some(row_id);
        self.focus.focus(window, cx);
        self.session_browser.picker_tabs.clear();
        self.session_browser.error = None;
        self.request_session_browser(row_id, Action::Overview, cx);
        self.request_session_browser(row_id, Action::State { row_id }, cx);
        self.request_session_browser(row_id, Action::ListTabs { row_id }, cx);
        cx.notify();
    }

    pub(crate) fn close_session_browser_panel(&mut self, cx: &mut Context<Self>) -> bool {
        if self.session_browser.close_panel() {
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn sync_session_browser_focus(&mut self, cx: &mut Context<Self>) {
        if !self.local_external_browser_available() {
            return;
        }
        let in_chat = self.page == Page::Chat && self.overlay != Some(Overlay::Settings);
        let (row_id, action, key) = if in_chat && let Some(session) = self.sessions.get(self.active)
        {
            let read_only = session.live.source.origin.as_deref() == Some("bot_work");
            let title = (!session.is_draft() && !session.title.trim().is_empty())
                .then(|| session.title.clone());
            let agent_name = if !session.live.agent_id.is_empty() {
                Some(session.live.agent_id.clone())
            } else {
                Some(session.agent.to_string())
            };
            let key = format!(
                "1|{}|{}|{}|{}|{}",
                self.active,
                session.live.session_key().unwrap_or("draft"),
                title.as_deref().unwrap_or(""),
                agent_name.as_deref().unwrap_or(""),
                if read_only { "1" } else { "0" }
            );
            (
                self.active,
                Action::FocusSession {
                    focused: true,
                    title,
                    agent_name,
                    read_only,
                },
                key,
            )
        } else {
            (
                self.active.min(self.sessions.len().saturating_sub(1)),
                Action::FocusSession {
                    focused: false,
                    title: None,
                    agent_name: None,
                    read_only: false,
                },
                "0".to_string(),
            )
        };
        if self.session_browser.last_focus_key.as_deref() == Some(key.as_str()) {
            return;
        }
        self.session_browser.last_focus_key = Some(key);
        self.request_session_browser(row_id, action, cx);
    }

    pub(crate) fn receive_session_browser(
        &mut self,
        row_id: usize,
        token: u32,
        data: &Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        #[cfg(windows)]
        if self.receive_builtin_browser(row_id, token, data, _window, cx) {
            return true;
        }
        let (handled, effect) = self.session_browser.receive_inner(row_id, token, data);
        if !handled {
            return false;
        }
        match effect {
            ReceiveEffect::None => {}
            ReceiveEffect::RefreshTabs(target_row) => {
                if self.session_browser.open_row == Some(target_row) {
                    self.request_session_browser(
                        target_row,
                        Action::ListTabs { row_id: target_row },
                        cx,
                    );
                }
            }
            ReceiveEffect::Notice(notice) => {
                let t = self.theme;
                let text = match notice.kind.as_str() {
                    "shared" => format!(
                        "{} {}",
                        t.tr("Shared browser tab:", "已共享浏览器标签："),
                        notice.tab_title
                    ),
                    "pending-shared" => format!(
                        "{} {}",
                        t.tr(
                            "Staged browser tab for your next session:",
                            "已暂存浏览器标签，将在下个对话中自动绑定："
                        ),
                        notice.tab_title
                    ),
                    "revoked" => format!(
                        "{} {}",
                        t.tr("Disconnected shared tab:", "已收回共享标签："),
                        notice.tab_title
                    ),
                    "rejected" => match notice.reason.as_deref() {
                        Some("bot-isolated") => t
                            .tr(
                                "Isolated Bot sessions cannot access your external desktop browser.",
                                "隔离 Bot 会话无法访问外部桌面浏览器。",
                            )
                            .to_string(),
                        Some("protected-page") => t
                            .tr(
                                "Internal browser pages cannot be shared with agents.",
                                "浏览器内部页面无法共享给智能体。",
                            )
                            .to_string(),
                        _ => t
                            .tr(
                                "Could not share that browser tab.",
                                "无法共享该浏览器标签。",
                            )
                            .to_string(),
                    },
                    _ => String::new(),
                };
                if !text.is_empty() {
                    self.notice(text, cx);
                }
            }
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_row_scoped_session_browser_commands() {
        let share = request_payload(&Action::ShareTab {
            row_id: 2,
            target_id: "ext:inst-1:42".into(),
            make_active: true,
        })
        .expect("valid shareTab request");
        assert_eq!(share["action"], "sessionBrowser");
        assert_eq!(share["command"], "shareTab");
        assert_eq!(share["targetId"], "ext:inst-1:42");
        assert_eq!(share["makeActive"], true);

        let ask = request_payload(&Action::AnswerAsk {
            row_id: 2,
            outcome: AskOutcome::Skipped,
        })
        .expect("valid answerAsk request");
        assert_eq!(ask["outcome"], "skipped");

        let mut state = State {
            open_row: Some(2),
            ..State::default()
        };
        state.in_flight.insert(7, Action::ListTabs { row_id: 2 });
        let reply = json!({
            "action": "sessionBrowser",
            "command": "listTabs",
            "rowId": 2,
            "sessionId": "row:2",
            "tabs": [{
                "targetId": "ext:inst-1:42",
                "title": "Docs",
                "url": "https://example.com/docs",
                "alreadyShared": false,
                "ownedByKettu": false,
                "inKettuGroup": false
            }]
        });
        let (handled, _) = state.receive_inner(2, 7, &Ok(reply));
        assert!(handled);
        assert_eq!(state.picker_tabs.len(), 1);
        assert_eq!(state.picker_tabs[0].target_id, "ext:inst-1:42");

        let push = json!({
            "event": "sessionBrowser",
            "rowId": 2,
            "snapshot": {
                "action": "sessionBrowser",
                "rowId": 2,
                "sessionId": "row:2",
                "engine": "extension",
                "connected": true,
                "browserName": "Google Chrome",
                "browserVersion": "145.0",
                "profileName": "Work",
                "instanceId": "inst-1",
                "control": {
                    "kind": "asks",
                    "since": 1234,
                    "ask": { "reason": "Complete sign-in", "target": "example.com" }
                },
                "agentTab": "ext:inst-1:42",
                "tabs": [{
                    "id": "ext:inst-1:42",
                    "title": "Docs",
                    "url": "https://example.com/docs",
                    "owner": "user",
                    "shared": true,
                    "attached": true,
                    "inKettuGroup": true
                }],
                "privateTabCount": 3,
                "error": null,
                "profiles": [{
                    "instanceId": "inst-1",
                    "browser": "Google Chrome",
                    "name": "Work",
                    "extension": "1.1.0",
                    "preferred": true,
                    "activeTabs": 1
                }]
            }
        });
        let (handled, effect) = state.receive_inner(2, 0, &Ok(push));
        assert!(handled);
        assert!(matches!(effect, ReceiveEffect::RefreshTabs(2)));
        let snap = state.session(2).expect("snapshot stored");
        assert_eq!(snap.engine, Engine::Extension);
        assert_eq!(snap.control.kind, ControlKind::Asks);
        assert_eq!(
            snap.control.ask.as_ref().map(|a| a.reason.as_str()),
            Some("Complete sign-in")
        );
        assert_eq!(snap.tabs.len(), 1);
        assert_eq!(snap.private_tab_count, 3);
    }

    #[test]
    fn parses_overview_push_and_rejects_control_characters() {
        let mut state = State::default();
        let overview_push = json!({
            "event": "sessionBrowserOverview",
            "overview": {
                "profiles": [{
                    "instanceId": "inst-edge",
                    "browser": "Microsoft Edge",
                    "name": "Personal",
                    "extension": "1.1.0",
                    "preferred": true,
                    "activeTabs": 0
                }],
                "directConnected": false,
                "directBrowser": "Google Chrome",
                "directPort": 9222,
                "pendingShared": true
            }
        });
        let (handled, _) = state.receive_inner(0, 0, &Ok(overview_push));
        assert!(handled);
        assert!(state.overview.any_connected());
        assert!(state.overview.pending_shared);
        assert_eq!(short_browser_name("Google Chrome"), "Chrome");
        assert_eq!(short_browser_name("Microsoft Edge"), "Edge");

        assert!(
            request_payload(&Action::ShareTab {
                row_id: 0,
                target_id: "tab\n1".into(),
                make_active: true,
            })
            .is_none()
        );
        assert!(
            SessionSnapshot::parse(&json!({
                "action": "sessionBrowser",
                "engine": "extension",
                "connected": true,
                "instanceId": "bad\u{0000}id"
            }))
            .is_none()
        );
    }
}
