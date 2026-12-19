//! The host owns the PTY and scrollback. Keep only its current viewport and
//! requests for this connection, indexed by the desktop's stable session row.
use crate::{Pane, Workbench};
use gpui::{Context, Entity, FocusHandle, Focusable as _, Subscription, Window};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, rc::Rc};

pub(crate) mod reply;

#[derive(Default)]
pub(crate) struct State {
    pub panels: HashMap<usize, Panel>,
    pub background_busy: usize,
    pub reply: reply::State,
}

impl State {
    pub(crate) fn receive_background_busy(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
    ) -> bool {
        if token != 0 {
            return false;
        }
        let Ok(value) = result else {
            return false;
        };
        if value.get("action").and_then(Value::as_str) != Some("background") {
            return false;
        }
        if let Some(count) = value
            .get("busyCount")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
        {
            self.background_busy = count;
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    List,
    Create { split: bool },
    Input,
    Resize,
    Scroll,
    Search,
    Restart,
    Kill { close_panel: bool },
    Rename,
    RunReply,
    TakeOver,
    HandBack,
    RevokeAccess,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Create { .. } => "create",
            Self::Input => "input",
            Self::Resize => "resize",
            Self::Scroll => "scroll",
            Self::Search => "search",
            Self::Restart => "restart",
            Self::Kill { .. } => "kill",
            Self::Rename => "rename",
            Self::RunReply => "runReply",
            Self::TakeOver => "takeOver",
            Self::HandBack => "handBack",
            Self::RevokeAccess => "revokeAccess",
        }
    }

    fn is_local_agent_action(self) -> bool {
        matches!(
            self,
            Self::RunReply | Self::TakeOver | Self::HandBack | Self::RevokeAccess
        )
    }

    fn is_control_action(self) -> bool {
        matches!(self, Self::TakeOver | Self::HandBack | Self::RevokeAccess)
    }
}

fn default_on_null<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Opener {
    #[default]
    User,
    Reply,
    Agent,
}

#[derive(Deserialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Control {
    #[default]
    Idle,
    Agent,
    You,
    Asks,
}

struct Pending {
    action: Action,
    terminal: Option<String>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Info {
    pub terminal: String,
    pub name: String,
    pub exit_code: Option<i32>,
    pub busy: bool,
    pub cols: u16,
    pub rows: u16,
    #[serde(default, deserialize_with = "default_on_null")]
    pub opener: Opener,
    #[serde(default, deserialize_with = "default_on_null")]
    pub agent_allowed: bool,
    #[serde(default, deserialize_with = "default_on_null")]
    pub agent_asks: bool,
    #[serde(default, deserialize_with = "default_on_null")]
    pub control: Control,
    #[serde(default, deserialize_with = "default_on_null")]
    pub waiting_password: bool,
}

impl Info {
    pub(crate) fn is_agent_exclusive(&self) -> bool {
        self.control == Control::Agent
    }

    pub(crate) fn blocks_user_input(&self) -> bool {
        self.control == Control::Agent && !self.waiting_password
    }

    pub(crate) fn is_shared_user_terminal(&self) -> bool {
        self.opener == Opener::User && self.agent_allowed
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TruncatedReason {
    Timeout,
    Matches,
    Line,
}

#[derive(Deserialize, Default, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SearchScreen {
    pub total: usize,
    pub current: usize,
    pub invalid_regex: bool,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub truncated_reason: Option<TruncatedReason>,
    #[serde(default)]
    pub highlights: Vec<(usize, usize, usize, bool)>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Screen {
    pub lines: Vec<String>,
    pub runs: Vec<(usize, usize, usize, i32, i32, bool)>,
    pub top: usize,
    pub base: usize,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    #[serde(default)]
    pub search: Option<SearchScreen>,
}

pub(crate) struct Search {
    pub tab: usize,
    pub input: Entity<InputState>,
    pub _subscription: Subscription,
    pub query: String,
    pub case_sensitive: bool,
    pub regex: bool,
    pub total: usize,
    pub current: usize,
    pub invalid_regex: bool,
    pub truncated: bool,
    pub truncated_reason: Option<TruncatedReason>,
    pub pending: bool,
}

pub(crate) struct Tab {
    pub id: usize,
    pub info: Info,
    pub screen: Rc<Screen>,
    pub focus: Option<FocusHandle>,
    pub input: Option<Entity<TextInput>>,
}

#[derive(Default)]
pub(crate) struct Panel {
    project: String,
    draft: bool,
    pub remote: bool,
    session: Option<String>,
    pending: HashMap<u32, Pending>,
    next_id: usize,
    pub loaded: bool,
    pub restricted: bool,
    pub error: Option<Action>,
    pub tabs: Vec<Tab>,
    pub selected: Option<usize>,
    pub split: Option<usize>,
    pub right: bool,
    pub confirm: Option<(usize, bool)>,
    pub rename: Option<(usize, Entity<InputState>, Subscription)>,
    pub search: Option<Search>,
    pub focus_requested: bool,
    pub new_requested: bool,
    /// A selection in Settings. The actual command never leaves the local host.
    pub sign_in: Option<(String, String)>,
    pub size: Option<(u16, u16)>,
    pub preserved_drafts: usize,
    pub reclaimed_notice: usize,
    pub held_input_notice: Option<usize>,
}

impl Panel {
    pub(crate) fn matches(&self, workspace: &str, draft: bool) -> bool {
        self.project == workspace && self.draft == draft
    }

    pub(crate) fn matches_binding(
        &self,
        workspace: &str,
        draft: bool,
        session: Option<&str>,
        remote: bool,
    ) -> bool {
        self.project == workspace
            && self.draft == draft
            && self.remote == remote
            && (draft || self.session.is_none() || self.session.as_deref() == session)
    }

    fn clear_restricted_state(&mut self) -> Vec<Entity<TextInput>> {
        let inputs = self.tabs.drain(..).filter_map(|tab| tab.input).collect();
        self.loaded = false;
        self.restricted = true;
        self.session = None;
        self.error = None;
        self.pending.clear();
        self.selected = None;
        self.split = None;
        self.right = false;
        self.confirm = None;
        self.rename = None;
        self.search = None;
        self.focus_requested = false;
        self.new_requested = false;
        self.sign_in = None;
        self.preserved_drafts = 0;
        self.reclaimed_notice = 0;
        self.held_input_notice = None;
        inputs
    }

    fn begin_restricted_retry(&mut self, session: Option<&str>) -> bool {
        if !self.remote || !self.restricted || !self.pending.is_empty() {
            return false;
        }
        self.restricted = false;
        self.error = None;
        self.new_requested = false;
        self.sign_in = None;
        self.focus_requested = false;
        self.session = (!self.draft).then(|| session.map(str::to_owned)).flatten();
        true
    }

    fn is_cleanup_response(&self, token: u32, result: &Result<Value, String>) -> bool {
        if token != 0 {
            return self
                .pending
                .get(&token)
                .is_some_and(|p| matches!(p.action, Action::Kill { .. }));
        }
        let action = result
            .as_ref()
            .ok()
            .and_then(|v| v.get("action"))
            .and_then(Value::as_str);
        action == Some("removed") || (self.remote && action == Some("restricted"))
    }

    pub fn creating(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p.action, Action::Create { .. }))
    }

    pub fn restarting(&self, id: usize) -> bool {
        let Some(terminal) = self.tab(id).map(|tab| tab.info.terminal.as_str()) else {
            return false;
        };
        self.pending
            .values()
            .any(|p| p.action == Action::Restart && p.terminal.as_deref() == Some(terminal))
    }

    pub fn control_pending(&self, id: usize) -> Option<Action> {
        let terminal = self.tab(id).map(|tab| tab.info.terminal.as_str())?;
        self.pending
            .values()
            .find(|p| p.action.is_control_action() && p.terminal.as_deref() == Some(terminal))
            .map(|p| p.action)
    }

    fn upsert_tab(&mut self, info: Info) -> usize {
        if let Some(existing) = self
            .tabs
            .iter_mut()
            .find(|tab| tab.info.terminal == info.terminal)
        {
            existing.info = info;
            return existing.id;
        }
        self.add(info)
    }

    pub fn focused(&self) -> Option<usize> {
        if self.right {
            self.split.or(self.selected)
        } else {
            self.selected
        }
    }

    pub fn tab(&self, id: usize) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn select(&mut self, id: usize, allow_split: bool) {
        if self.tab(id).is_none() {
            return;
        }
        if !allow_split {
            if self.split == Some(id) {
                self.split = self.selected;
            }
            self.selected = Some(id);
            self.right = false;
            self.focus_requested = true;
            return;
        }
        if self.split == Some(id) {
            self.right = true;
        } else if self.selected == Some(id) {
            self.right = false;
        } else if self.right && self.split.is_some() {
            self.split = Some(id);
        } else {
            self.selected = Some(id);
        }
        self.focus_requested = true;
    }

    pub fn focus_side(&mut self, side_right: bool) {
        self.right = side_right && self.split.is_some();
        self.focus_requested = true;
    }

    pub fn search_focused(&self, window: &Window, cx: &Context<Workbench>) -> bool {
        self.search
            .as_ref()
            .is_some_and(|search| search.input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn rename_focused(&self, window: &Window, cx: &Context<Workbench>) -> bool {
        self.rename
            .as_ref()
            .is_some_and(|(_, input, _)| input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn any_tab_focused(&self, window: &Window) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.focus.as_ref().is_some_and(|f| f.is_focused(window)))
    }

    fn add(&mut self, info: Info) -> usize {
        self.next_id += 1;
        self.tabs.push(Tab {
            id: self.next_id,
            info,
            screen: Rc::default(),
            input: None,
            focus: None,
        });
        self.next_id
    }

    fn remove(&mut self, terminal: &str) {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.info.terminal == terminal)
        else {
            return;
        };
        let tab = self.tabs.remove(index);
        self.pending
            .retain(|_, p| p.terminal.as_deref() != Some(terminal));
        if self.confirm.is_some_and(|(id, _)| id == tab.id) {
            self.confirm = None;
        }
        if self.rename.as_ref().is_some_and(|(id, _, _)| *id == tab.id) {
            self.rename = None;
        }
        if self.search.as_ref().is_some_and(|s| s.tab == tab.id) {
            self.search = None;
        }
        if self.held_input_notice == Some(tab.id) {
            self.held_input_notice = None;
        }
        if self.split == Some(tab.id) {
            self.split = None;
            self.right = false;
        } else if self.selected == Some(tab.id) {
            self.selected = self.split.take().or_else(|| {
                self.tabs
                    .get(index)
                    .or_else(|| self.tabs.last())
                    .map(|tab| tab.id)
            });
            self.right = false;
        }
    }

    // A row can change project before it becomes a host session. A new list
    // binds the host identity. Only local loaded sessions accept `opened` pushes.
    #[cfg(test)]
    fn receive(&mut self, token: u32, result: Result<Value, String>) -> Option<Action> {
        let mut dropped_inputs = Vec::new();
        let mut reply_outcome = None;
        self.receive_inner(token, result, &mut dropped_inputs, &mut reply_outcome)
    }

    fn receive_inner(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        dropped_inputs: &mut Vec<Entity<TextInput>>,
        reply_outcome: &mut Option<Result<(String, usize, bool), String>>,
    ) -> Option<Action> {
        let value = match result {
            Ok(value) => value,
            Err(code) => {
                if token == 0 {
                    return None;
                }
                let request = self.pending.remove(&token)?;
                if self.remote && code == "operation_restricted" {
                    dropped_inputs.extend(self.clear_restricted_state());
                    return Some(request.action);
                }
                if request.action == Action::RunReply {
                    *reply_outcome = Some(Err(code));
                    return Some(Action::RunReply);
                }
                if request.action == Action::Search
                    && let Some(search) = self.search.as_mut()
                {
                    search.pending = false;
                }
                if request.action == Action::List {
                    self.sign_in = None;
                }
                self.error = Some(request.action);
                return Some(request.action);
            }
        };
        if value.get("project")?.as_str()? != self.project {
            return None;
        }
        let session = match value.get("session")? {
            Value::Null if self.draft => None,
            Value::String(key) if !self.draft && !key.is_empty() => Some(key.as_str()),
            _ => return None,
        };
        if self.loaded && self.session.as_deref() != session {
            return None;
        }
        let action = value.get("action")?.as_str()?;
        let terminal = value.get("terminal").and_then(Value::as_str);
        if token != 0 {
            let request = self.pending.get(&token)?;
            if request.action.name() != action || request.terminal.as_deref() != terminal {
                return None;
            }
            let request = self.pending.remove(&token)?;
            match request.action {
                Action::List => {
                    let Ok(tabs) = serde_json::from_value::<Vec<Info>>(value["tabs"].clone())
                    else {
                        self.sign_in = None;
                        self.error = Some(Action::List);
                        return Some(Action::List);
                    };
                    let prev_selected = self
                        .selected
                        .and_then(|id| self.tab(id))
                        .map(|tab| tab.info.terminal.clone());
                    self.preserved_drafts = value
                        .get("preservedDraftCount")
                        .and_then(Value::as_u64)
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(0);
                    self.reclaimed_notice = value
                        .get("reclaimedCount")
                        .and_then(Value::as_u64)
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(0);
                    self.session = session.map(str::to_owned);
                    self.loaded = true;
                    self.restricted = false;
                    self.error = None;
                    self.tabs.clear();
                    self.split = None;
                    self.right = false;
                    self.selected = None;
                    self.confirm = None;
                    self.rename = None;
                    self.search = None;
                    self.held_input_notice = None;
                    let mut restored = None;
                    for info in tabs {
                        let is_prev = prev_selected.as_deref() == Some(info.terminal.as_str());
                        let id = self.add(info);
                        if is_prev {
                            restored = Some(id);
                        }
                        self.selected = Some(id);
                    }
                    if let Some(id) = restored {
                        self.selected = Some(id);
                    }
                    self.focus_requested = !self.tabs.is_empty();
                }
                Action::Create { split } => {
                    let Ok(info) = serde_json::from_value::<Info>(value["tab"].clone()) else {
                        self.error = Some(request.action);
                        return Some(request.action);
                    };
                    let id = self.upsert_tab(info);
                    if split && self.selected.is_some() {
                        self.split = Some(id);
                        self.right = true;
                    } else {
                        self.selected = Some(id);
                        self.right = false;
                    }
                    self.focus_requested = true;
                }
                Action::RunReply => {
                    if self.remote || self.draft {
                        *reply_outcome = Some(Err("operation_restricted".into()));
                        return Some(Action::RunReply);
                    }
                    let Ok(info) = serde_json::from_value::<Info>(value["tab"].clone()) else {
                        *reply_outcome = Some(Err("invalid_response".into()));
                        return Some(Action::RunReply);
                    };
                    let notified = value
                        .get("notified")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let terminal_id = info.terminal.clone();
                    self.session = session.map(str::to_owned);
                    self.loaded = true;
                    self.restricted = false;
                    self.error = None;
                    let id = self.upsert_tab(info);
                    if self.split == Some(id) {
                        self.split = self.selected;
                    }
                    self.selected = Some(id);
                    self.right = false;
                    self.focus_requested = true;
                    *reply_outcome = Some(Ok((terminal_id, id, notified)));
                }
                Action::TakeOver | Action::HandBack | Action::RevokeAccess => {
                    if self.remote || self.draft {
                        self.error = Some(request.action);
                        return Some(request.action);
                    }
                    let Ok(info) = serde_json::from_value::<Info>(value["tab"].clone()) else {
                        self.error = Some(request.action);
                        return Some(request.action);
                    };
                    if Some(info.terminal.as_str()) != terminal {
                        self.error = Some(request.action);
                        return Some(request.action);
                    }
                    let tab = self
                        .tabs
                        .iter_mut()
                        .find(|t| Some(t.info.terminal.as_str()) == terminal)?;
                    let tab_id = tab.id;
                    let locked_now = info.blocks_user_input();
                    tab.info = info;
                    if locked_now && let Some(input) = tab.input.clone() {
                        dropped_inputs.push(input);
                    }
                    self.error = None;
                    if self.held_input_notice == Some(tab_id) {
                        self.held_input_notice = None;
                    }
                    if request.action == Action::TakeOver
                        && self.focused() == Some(tab_id)
                        && self.rename.is_none()
                        && self.search.is_none()
                        && self.confirm.is_none()
                    {
                        self.focus_requested = true;
                    }
                }
                Action::Restart => {
                    let Ok(info) = serde_json::from_value::<Info>(value["tab"].clone()) else {
                        self.error = Some(Action::Restart);
                        return Some(Action::Restart);
                    };
                    let tab = self
                        .tabs
                        .iter_mut()
                        .find(|t| Some(t.info.terminal.as_str()) == terminal)?;
                    let tab_id = tab.id;
                    tab.info = info;
                    tab.screen = Rc::default();
                    if let Some(search) = self.search.as_mut()
                        && search.tab == tab_id
                    {
                        search.total = 0;
                        search.current = 0;
                        search.invalid_regex = false;
                        search.truncated = false;
                        search.truncated_reason = None;
                    }
                    if self.focused() == Some(tab_id)
                        && self.rename.is_none()
                        && self.search.is_none()
                        && self.confirm.is_none()
                    {
                        self.focus_requested = true;
                    }
                }
                Action::Kill { .. } => {
                    self.remove(terminal?);
                    self.focus_requested = true;
                }
                Action::Search => {
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct Summary {
                        total: usize,
                        current: usize,
                        invalid_regex: bool,
                        #[serde(default)]
                        truncated: bool,
                        #[serde(default)]
                        truncated_reason: Option<TruncatedReason>,
                    }
                    let Ok(summary) = serde_json::from_value::<Summary>(value.clone()) else {
                        if let Some(search) = self.search.as_mut() {
                            search.pending = false;
                        }
                        self.error = Some(Action::Search);
                        return Some(Action::Search);
                    };
                    if let Some(search) = self.search.as_mut()
                        && self.tabs.iter().any(|t| {
                            t.id == search.tab && Some(t.info.terminal.as_str()) == terminal
                        })
                    {
                        let latest = !self.pending.values().any(|p| {
                            p.action == Action::Search && p.terminal.as_deref() == terminal
                        });
                        if latest {
                            search.total = summary.total;
                            search.current = summary.current;
                            search.invalid_regex = summary.invalid_regex;
                            search.truncated = summary.truncated;
                            search.truncated_reason = summary.truncated_reason;
                            search.pending = false;
                        }
                    }
                }
                Action::Resize | Action::Scroll | Action::Rename | Action::Input => return None,
            }
            Some(request.action)
        } else if action == "restricted" {
            if !self.remote || self.restricted {
                return None;
            }
            let session_matches = if self.draft {
                session.is_none()
            } else {
                self.session.is_some() && self.session.as_deref() == session
            };
            if !session_matches {
                return None;
            }
            dropped_inputs.extend(self.clear_restricted_state());
            Some(Action::List)
        } else if self.loaded {
            if action == "opened" {
                if self.remote || self.draft {
                    return None;
                }
                let info = serde_json::from_value::<Info>(value.get("tab")?.clone()).ok()?;
                let id = self.upsert_tab(info);
                if self.selected.is_none() {
                    self.selected = Some(id);
                }
                return Some(Action::Create { split: false });
            }
            let terminal = terminal?;
            match action {
                "screen" => {
                    let tab = self.tabs.iter_mut().find(|t| t.info.terminal == terminal)?;
                    #[derive(Deserialize)]
                    struct Frame {
                        #[serde(flatten)]
                        info: Info,
                        #[serde(flatten)]
                        screen: Screen,
                    }
                    let frame = serde_json::from_value::<Frame>(value).ok()?;
                    let tab_id = tab.id;
                    let screen_search = frame.screen.search.clone();
                    let locked_now = frame.info.blocks_user_input();
                    tab.info = frame.info;
                    tab.screen = Rc::new(frame.screen);
                    if locked_now && let Some(input) = tab.input.clone() {
                        dropped_inputs.push(input);
                    } else if !locked_now && self.held_input_notice == Some(tab_id) {
                        self.held_input_notice = None;
                    }
                    if let Some(screen_search) = screen_search
                        && let Some(search) = self.search.as_mut()
                        && search.tab == tab_id
                        && !search.pending
                    {
                        search.total = screen_search.total;
                        search.current = screen_search.current;
                        search.invalid_regex = screen_search.invalid_regex;
                        search.truncated = screen_search.truncated;
                        search.truncated_reason = screen_search.truncated_reason;
                    }
                    Some(Action::Input)
                }
                "removed" => {
                    self.remove(terminal);
                    Some(Action::Kill { close_panel: false })
                }
                _ => None,
            }
        } else {
            None
        }
    }
}

impl Workbench {
    pub(crate) fn receive_terminal(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_terminal.receive_background_busy(token, &result) {
            return;
        }
        let active = self.active;
        let active_session = self
            .sessions
            .get(active)
            .and_then(|s| s.live.session_key())
            .map(str::to_owned);
        let active_project = self
            .sessions
            .get(active)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned);
        let visible = id == active && self.terminal_visible();
        let Some(row) = self.sessions.get(id) else {
            let _ = self.live_terminal.reply.receive_response(
                id,
                token,
                active,
                active_session.as_deref(),
                active_project.as_deref(),
                self.is_remote_workspace(),
                Err("stale_reply".into()),
            );
            return;
        };
        let workspace = row.workspace_folder();
        let draft = row.live.is_draft();
        let session = row.live.session_key();
        let remote = self.is_remote_workspace();
        let Some(panel) = self.live_terminal.panels.get_mut(&id) else {
            let _ = self.live_terminal.reply.receive_response(
                id,
                token,
                active,
                active_session.as_deref(),
                active_project.as_deref(),
                remote,
                Err("stale_reply".into()),
            );
            return;
        };
        let allowed = match workspace {
            Some(folder) => {
                panel.matches_binding(folder, draft, session, remote)
                    || (panel.remote == remote && panel.is_cleanup_response(token, &result))
            }
            None => panel.remote == remote && panel.is_cleanup_response(token, &result),
        };
        if !allowed {
            let _ = self.live_terminal.reply.receive_response(
                id,
                token,
                active,
                active_session.as_deref(),
                active_project.as_deref(),
                remote,
                Err("stale_reply".into()),
            );
            return;
        }
        let mut dropped_inputs = Vec::new();
        let mut reply_outcome = None;
        let Some(action) =
            panel.receive_inner(token, result, &mut dropped_inputs, &mut reply_outcome)
        else {
            return;
        };
        let restricted = panel.restricted;
        let reclaimed = std::mem::take(&mut panel.reclaimed_notice);
        let empty_tabs = panel.tabs.is_empty();
        let no_error = panel.error.is_none();
        let reply_active_ok = action == Action::RunReply
            && id == active
            && !remote
            && matches!(reply_outcome, Some(Ok(_)));
        if !visible && !reply_active_ok {
            panel.focus_requested = false;
            panel.new_requested = false;
            panel.sign_in = None;
        }
        for input in dropped_inputs {
            input.update(cx, |state, _| state.marked.clear());
        }
        if restricted && id == active {
            self.clear_terminal_selection(cx);
        }
        if let Some(outcome) = reply_outcome {
            if let Some(event) = self.live_terminal.reply.receive_response(
                id,
                token,
                active,
                active_session.as_deref(),
                active_project.as_deref(),
                remote,
                outcome,
            ) {
                self.handle_reply_receive_event(event, window, cx);
            }
            return;
        }
        if !visible {
            return;
        }
        let should_close = matches!(action, Action::Kill { close_panel: true })
            && empty_tabs
            && no_error
            && !restricted;
        if should_close {
            if self.terminal_bottom_open() {
                self.hide_bottom_terminal(window, cx);
            } else if self.pane == Some(Pane::Terminal) {
                self.close_panel_tab(Pane::Terminal, window, cx);
            }
        } else if reclaimed > 0 {
            let message = if self.theme.zh {
                format!("已找回 {reclaimed} 个同项目后台终端。")
            } else if reclaimed == 1 {
                "Reclaimed 1 background terminal from this project.".to_owned()
            } else {
                format!("Reclaimed {reclaimed} background terminals from this project.")
            };
            self.notice(message, cx);
        }
        cx.notify();
    }

    pub(crate) fn load_terminals(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        let row = &self.sessions[id];
        let Some(workspace) = row.workspace_folder() else {
            return;
        };
        let draft = row.live.is_draft();
        let session = row.live.session_key();
        let remote = self.is_remote_workspace();
        let panel = self.live_terminal.panels.entry(id).or_default();
        if !panel.matches_binding(workspace, draft, session, remote) {
            *panel = Panel {
                project: workspace.to_owned(),
                draft,
                remote,
                session: (!draft).then(|| session.map(str::to_owned)).flatten(),
                ..Panel::default()
            };
        }
        if !panel.loaded && !panel.restricted && panel.error.is_none() && panel.pending.is_empty() {
            self.terminal_request(Action::List, None, json!({}), cx);
        }
    }

    pub(crate) fn retry_restricted_terminals(&mut self, cx: &mut Context<Self>) {
        let id = self.active;
        let Some(row) = self.sessions.get(id) else {
            return;
        };
        let Some(workspace) = row.workspace_folder() else {
            return;
        };
        let draft = row.live.is_draft();
        let session = row.live.session_key().map(str::to_owned);
        let remote = self.is_remote_workspace();
        let Some(panel) =
            self.live_terminal.panels.get_mut(&id).filter(|panel| {
                panel.matches_binding(workspace, draft, session.as_deref(), remote)
            })
        else {
            return;
        };
        if !panel.begin_restricted_retry(session.as_deref()) {
            return;
        }
        self.terminal_request(Action::List, None, json!({}), cx);
        cx.notify();
    }

    pub(crate) fn terminal_request(
        &mut self,
        action: Action,
        tab: Option<usize>,
        data: Value,
        cx: &mut Context<Self>,
    ) {
        let _ = self.terminal_request_token(action, tab, data, cx);
    }

    pub(super) fn terminal_request_token(
        &mut self,
        action: Action,
        tab: Option<usize>,
        mut data: Value,
        cx: &mut Context<Self>,
    ) -> Option<u32> {
        let id = self.active;
        let row = self.sessions.get(id)?;
        let workspace = row.workspace_folder();
        let draft = row.live.is_draft();
        let session = row.live.session_key();
        let remote = self.is_remote_workspace();
        if action.is_local_agent_action()
            && (self.live.is_none()
                || remote
                || draft
                || session.is_none()
                || !self.services_ready())
        {
            return None;
        }
        let is_kill = matches!(action, Action::Kill { .. });
        let panel = self.live_terminal.panels.get(&id)?;
        if panel.restricted {
            return None;
        }
        let request_workspace = if let Some(folder) = workspace
            && panel.matches_binding(folder, draft, session, remote)
        {
            folder.to_owned()
        } else if is_kill
            && panel.remote == remote
            && tab.is_some_and(|tab_id| panel.tab(tab_id).is_some())
        {
            panel.project.clone()
        } else {
            return None;
        };
        let terminal = if let Some(tab_id) = tab {
            let target = panel.tab(tab_id)?;
            // Never allow direct terminal writes while the agent holds exclusive control
            // (unless the program is waiting for the user to type a hidden password).
            if action == Action::Input && !panel.remote && target.info.blocks_user_input() {
                if let Some(panel) = self.live_terminal.panels.get_mut(&id) {
                    panel.held_input_notice = Some(tab_id);
                }
                cx.notify();
                return None;
            }
            if action == Action::Restart && target.info.exit_code.is_none() {
                return None;
            }
            let terminal = &target.info.terminal;
            if panel.pending.values().any(|p| {
                p.terminal.as_ref() == Some(terminal)
                    && (matches!(p.action, Action::Kill { .. })
                        || (action.is_control_action() && p.action.is_control_action())
                        || (matches!(action, Action::Resize | Action::Restart)
                            && p.action == action))
            }) {
                return None;
            }
            data["terminal"] = json!(terminal);
            Some(terminal.clone())
        } else {
            None
        };
        data["project"] = json!(request_workspace);
        data["action"] = json!(action.name());
        let token = self.send_service("terminal", id, data, cx);
        if let Some(panel) = self.live_terminal.panels.get_mut(&id) {
            if let Some(token) = token {
                panel.pending.insert(token, Pending { action, terminal });
            } else {
                if action == Action::Search
                    && let Some(search) = panel.search.as_mut()
                {
                    search.pending = false;
                }
                if action != Action::RunReply {
                    panel.error = Some(action);
                }
            }
        }
        token
    }
}

pub(crate) struct TextInput {
    pub workbench: gpui::WeakEntity<Workbench>,
    pub row: usize,
    pub tab: usize,
    pub focus: FocusHandle,
    pub marked: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(terminal: &str) -> Value {
        json!({"terminal":terminal, "name":"sh", "exitCode":null, "busy":false, "cols":80, "rows":24})
    }

    fn panel_with_list_request() -> Panel {
        let mut panel = Panel {
            project: "/repo".into(),
            ..Panel::default()
        };
        panel.pending.insert(
            1,
            Pending {
                action: Action::List,
                terminal: None,
            },
        );
        panel
    }

    #[test]
    fn failed_terminal_discovery_drops_pending_sign_in() {
        for failure in [
            Err("request_failed".into()),
            Ok(json!({"action":"list","project":"/repo","session":"s","tabs":"invalid"})),
        ] {
            let mut panel = panel_with_list_request();
            panel.sign_in = Some(("trae".into(), "login".into()));
            assert_eq!(panel.receive(1, failure), Some(Action::List));
            assert_eq!(panel.error, Some(Action::List));
            assert!(panel.sign_in.is_none());
            assert!(!panel.new_requested);
        }
    }

    fn loaded() -> Panel {
        let mut panel = panel_with_list_request();
        let list = json!({"action":"list","project":"/repo","session":"s","tabs":[info("pty")]});
        assert_eq!(panel.receive(1, Ok(list)), Some(Action::List));
        panel
    }

    fn screen() -> Value {
        json!({
            "action":"screen","project":"/repo","session":"s","terminal":"pty",
            "name":"sh","exitCode":null,"busy":false,"cols":80,"rows":24,
            "lines":["你好"],"runs":[[0,0,6,1,-1,true]],"top":0,"base":0,
            "cursorX":4,"cursorY":0,"applicationCursor":false,"bracketedPaste":false
        })
    }

    #[test]
    fn a_push_only_updates_the_known_project_session_and_pty() {
        let mut panel = loaded();
        assert!(!panel.matches("/other", false));
        assert!(!panel.matches("/repo", true));
        assert!(panel.receive(8, Ok(screen())).is_none());
        for field in ["project", "session", "terminal"] {
            let mut wrong = screen();
            wrong[field] = json!("another");
            assert!(panel.receive(0, Ok(wrong)).is_none());
        }
        assert!(panel.tabs[0].screen.lines.is_empty());
        assert!(panel.receive(0, Ok(screen())).is_some());
        assert_eq!(panel.tabs[0].screen.lines, ["你好"]);
        assert_eq!(panel.tabs[0].screen.runs, [(0, 0, 6, 1, -1, true)]);
    }

    #[test]
    fn removing_a_split_rejects_its_delayed_output_and_acknowledgements() {
        let mut panel = loaded();
        let first = panel.focused();
        let action = Action::Create { split: true };
        panel.pending.insert(
            2,
            Pending {
                action,
                terminal: None,
            },
        );
        let created =
            json!({"action":"create","project":"/repo","session":"s","tab":info("right")});
        assert_eq!(panel.receive(2, Ok(created.clone())), Some(action));
        assert!(panel.receive(2, Ok(created)).is_none());
        assert_eq!(panel.tabs.len(), 2);
        assert_ne!(panel.focused(), first);
        panel.pending.insert(
            3,
            Pending {
                action: Action::Input,
                terminal: Some("right".into()),
            },
        );
        let removed =
            json!({"action":"removed","project":"/repo","session":"s","terminal":"right"});
        panel.receive(0, Ok(removed));
        assert_eq!(panel.focused(), first);
        assert_eq!(panel.split, None);
        assert!(panel.receive(3, Err("not_found".into())).is_none());
        let mut late = screen();
        late["terminal"] = json!("right");
        assert!(panel.receive(0, Ok(late)).is_none());
        assert!(panel.error.is_none());
    }

    #[test]
    fn loading_empty_and_failure_are_distinct_and_only_the_issued_token_can_complete() {
        let mut panel = panel_with_list_request();
        assert!(!panel.loaded);
        let list = json!({"action":"list","project":"/repo","session":"s","tabs":[]});
        assert!(panel.receive(0, Ok(list.clone())).is_none());
        assert!(panel.receive(2, Ok(list.clone())).is_none());
        let mut stale = list.clone();
        stale["project"] = json!("/previous");
        assert!(panel.receive(1, Ok(stale)).is_none());
        assert!(!panel.loaded);
        panel.receive(1, Ok(list));
        assert!(panel.loaded && panel.tabs.is_empty() && panel.error.is_none());
        let mut failed = panel_with_list_request();
        failed.receive(1, Err("request_failed".into()));
        assert!(!failed.loaded);
        assert_eq!(failed.error, Some(Action::List));
    }

    #[test]
    fn narrow_select_promotes_split_tab_and_search_frame_deserializes() {
        let mut panel = loaded();
        let first = panel.focused().unwrap();
        let action = Action::Create { split: true };
        panel.pending.insert(
            2,
            Pending {
                action,
                terminal: None,
            },
        );
        let created =
            json!({"action":"create","project":"/repo","session":"s","tab":info("right")});
        assert_eq!(panel.receive(2, Ok(created)), Some(action));
        let second = panel.focused().unwrap();
        assert_ne!(first, second);
        panel.select(first, false);
        assert_eq!(panel.selected, Some(first));
        assert_eq!(panel.split, Some(second));
        assert!(!panel.right);
        panel.select(second, false);
        assert_eq!(panel.selected, Some(second));
        assert_eq!(panel.split, Some(first));
        assert!(!panel.right);
        let mut with_search = screen();
        with_search["search"] = json!({
            "total": 3,
            "current": 2,
            "invalidRegex": false,
            "truncated": true,
            "truncatedReason": "timeout",
            "highlights": [[0, 0, 3, true], [0, 3, 6, false]]
        });
        assert!(panel.receive(0, Ok(with_search)).is_some());
        let search = panel.tabs[0].screen.search.as_ref().unwrap();
        assert_eq!(search.total, 3);
        assert_eq!(search.current, 2);
        assert!(!search.invalid_regex);
        assert!(search.truncated);
        assert_eq!(search.truncated_reason, Some(TruncatedReason::Timeout));
        assert_eq!(search.highlights, [(0, 0, 3, true), (0, 3, 6, false)]);
    }

    #[test]
    fn worktree_panel_rejects_main_repo_frames_and_allows_cleanup_only_when_unready() {
        let mut panel = Panel {
            project: "/worktrees/repo-feat/app".into(),
            ..Panel::default()
        };
        panel.pending.insert(
            1,
            Pending {
                action: Action::List,
                terminal: None,
            },
        );
        let main_list =
            json!({"action":"list","project":"/repo","session":"s","tabs":[info("pty")]});
        assert!(panel.receive(1, Ok(main_list)).is_none());
        assert!(!panel.loaded);

        let wt_list = json!({
            "action":"list","project":"/worktrees/repo-feat/app","session":"s","tabs":[info("pty")],
            "preservedDraftCount": 2, "reclaimedCount": 0
        });
        assert_eq!(panel.receive(1, Ok(wt_list)), Some(Action::List));
        assert!(panel.loaded);
        assert_eq!(panel.preserved_drafts, 2);
        assert_eq!(panel.reclaimed_notice, 0);
        assert!(panel.matches("/worktrees/repo-feat/app", false));
        assert!(!panel.matches("/repo", false));

        // While workspace becomes unready, only removed pushes and pending kill replies pass cleanup.
        let mut late_screen = screen();
        late_screen["project"] = json!("/worktrees/repo-feat/app");
        assert!(!panel.is_cleanup_response(0, &Ok(late_screen)));
        let removed = Ok(json!({
            "action":"removed","project":"/worktrees/repo-feat/app","session":"s","terminal":"pty"
        }));
        assert!(panel.is_cleanup_response(0, &removed));

        panel.pending.insert(
            4,
            Pending {
                action: Action::Kill { close_panel: false },
                terminal: Some("pty".into()),
            },
        );
        panel.pending.insert(
            5,
            Pending {
                action: Action::Input,
                terminal: Some("pty".into()),
            },
        );
        assert!(panel.is_cleanup_response(4, &Ok(json!({}))));
        assert!(!panel.is_cleanup_response(5, &Ok(json!({}))));
        assert_eq!(
            panel.receive(0, removed),
            Some(Action::Kill { close_panel: false })
        );
        assert!(panel.tabs.is_empty());
    }

    #[test]
    fn background_busy_updates_independently_of_panel_banner_and_rejects_bad_frames() {
        let mut state = State::default();
        assert_eq!(state.background_busy, 0);
        // Non-zero tokens and malformed counts are ignored.
        assert!(
            !state.receive_background_busy(1, &Ok(json!({"action":"background","busyCount":2})))
        );
        assert_eq!(state.background_busy, 0);
        assert!(
            state.receive_background_busy(0, &Ok(json!({"action":"background","busyCount":-1})))
        );
        assert_eq!(state.background_busy, 0);
        // Host push updates count cleanly and survives panel replacement or banner dismissal.
        assert!(
            state.receive_background_busy(0, &Ok(json!({"action":"background","busyCount":2})))
        );
        assert_eq!(state.background_busy, 2);
        let mut panel = Panel {
            project: "/worktrees/repo-feat".into(),
            preserved_drafts: 2,
            ..Panel::default()
        };
        panel.preserved_drafts = 0;
        state.panels.insert(0, panel);
        assert_eq!(state.background_busy, 2);
        // Clearing back to zero removes quit protection once commands end or are reclaimed.
        assert!(
            state.receive_background_busy(0, &Ok(json!({"action":"background","busyCount":0})))
        );
        assert_eq!(state.background_busy, 0);
    }

    #[test]
    fn restart_preserves_split_position_and_name_clears_screen_and_recovers_on_error() {
        let mut panel = loaded();
        let left_id = panel.focused().unwrap();
        panel.pending.insert(
            2,
            Pending {
                action: Action::Create { split: true },
                terminal: None,
            },
        );
        let created = json!({
            "action":"create","project":"/repo","session":"s",
            "tab":{"terminal":"right","name":"runner","exitCode":1,"busy":false,"cols":80,"rows":24}
        });
        assert_eq!(
            panel.receive(2, Ok(created)),
            Some(Action::Create { split: true })
        );
        let right_id = panel.focused().unwrap();
        assert_eq!(panel.split, Some(right_id));
        assert!(panel.right);
        assert_eq!(panel.tab(right_id).unwrap().info.name, "runner");
        let mut old_screen = screen();
        old_screen["terminal"] = json!("right");
        old_screen["exitCode"] = json!(1);
        old_screen["name"] = json!("runner");
        assert!(panel.receive(0, Ok(old_screen)).is_some());
        assert_eq!(panel.tab(right_id).unwrap().screen.lines, ["你好"]);

        // Error clears pending restarting state so user can retry without losing the exited tab.
        panel.pending.insert(
            3,
            Pending {
                action: Action::Restart,
                terminal: Some("right".into()),
            },
        );
        assert!(panel.restarting(right_id));
        assert_eq!(
            panel.receive(3, Err("create_failed".into())),
            Some(Action::Restart)
        );
        assert!(!panel.restarting(right_id));
        assert_eq!(panel.error, Some(Action::Restart));
        assert_eq!(panel.tab(right_id).unwrap().info.exit_code, Some(1));

        // Successful restart clears old screen, resets exitCode, keeps name and split side, and requests focus.
        panel.error = None;
        panel.focus_requested = false;
        panel.pending.insert(
            4,
            Pending {
                action: Action::Restart,
                terminal: Some("right".into()),
            },
        );
        let restarted = json!({
            "action":"restart","project":"/repo","session":"s","terminal":"right",
            "tab":{"terminal":"right","name":"runner","exitCode":null,"busy":false,"cols":80,"rows":24}
        });
        assert_eq!(panel.receive(4, Ok(restarted)), Some(Action::Restart));
        assert!(!panel.restarting(right_id));
        assert_eq!(panel.selected, Some(left_id));
        assert_eq!(panel.split, Some(right_id));
        assert!(panel.right);
        let right = panel.tab(right_id).unwrap();
        assert_eq!(right.info.name, "runner");
        assert_eq!(right.info.exit_code, None);
        assert!(right.screen.lines.is_empty());
        assert!(panel.focus_requested);
    }

    #[test]
    fn remote_restricted_error_and_revocation_clear_state_and_allow_manual_retry() {
        let mut panel = Panel {
            project: "/repo".into(),
            remote: true,
            ..Panel::default()
        };
        panel.pending.insert(
            1,
            Pending {
                action: Action::List,
                terminal: None,
            },
        );
        let list = json!({"action":"list","project":"/repo","session":"s","tabs":[info("pty")]});
        assert_eq!(panel.receive(1, Ok(list)), Some(Action::List));
        assert!(panel.receive(0, Ok(screen())).is_some());
        let tab_id = panel.selected.unwrap();
        panel.split = Some(tab_id);
        panel.right = true;
        panel.confirm = Some((tab_id, true));
        panel.new_requested = true;
        panel.sign_in = Some(("trae".into(), "stale".into()));
        panel.focus_requested = true;
        panel.preserved_drafts = 1;
        panel.reclaimed_notice = 1;
        panel.pending.insert(
            2,
            Pending {
                action: Action::Input,
                terminal: Some("pty".into()),
            },
        );

        // Matching revocation push wipes screens, pending tabs/requests and auto-create flags.
        let revoked = json!({"action":"restricted","project":"/repo","session":"s"});
        assert_eq!(panel.receive(0, Ok(revoked)), Some(Action::List));
        assert!(panel.restricted);
        assert!(!panel.loaded);
        assert!(panel.tabs.is_empty());
        assert!(panel.pending.is_empty());
        assert_eq!(panel.selected, None);
        assert_eq!(panel.split, None);
        assert!(!panel.right);
        assert_eq!(panel.confirm, None);
        assert!(!panel.new_requested);
        assert!(panel.sign_in.is_none());
        assert!(!panel.focus_requested);
        assert_eq!(panel.error, None);
        assert_eq!(panel.preserved_drafts, 0);
        assert_eq!(panel.reclaimed_notice, 0);
        // Late replies and screens from before revocation are ignored.
        assert!(panel.receive(2, Err("request_failed".into())).is_none());
        assert!(panel.receive(0, Ok(screen())).is_none());

        // Manual retry while still unauthorized re-enters restricted cleanly.
        assert!(panel.begin_restricted_retry(Some("s")));
        panel.pending.insert(
            3,
            Pending {
                action: Action::List,
                terminal: None,
            },
        );
        assert_eq!(
            panel.receive(3, Err("operation_restricted".into())),
            Some(Action::List)
        );
        assert!(panel.restricted);
        assert!(!panel.loaded);
        assert_eq!(panel.error, None);

        // Once remote permission is restored, manual retry lists terminals again.
        assert!(panel.begin_restricted_retry(Some("s")));
        panel.pending.insert(
            4,
            Pending {
                action: Action::List,
                terminal: None,
            },
        );
        let recovered =
            json!({"action":"list","project":"/repo","session":"s","tabs":[info("pty2")]});
        assert_eq!(panel.receive(4, Ok(recovered)), Some(Action::List));
        assert!(!panel.restricted);
        assert!(panel.loaded);
        assert_eq!(panel.tabs.len(), 1);
        assert_eq!(panel.tabs[0].info.terminal, "pty2");

        // Pending kill/close request returning operation_restricted enters restricted without error.
        panel.new_requested = true;
        panel.pending.insert(
            5,
            Pending {
                action: Action::Kill { close_panel: true },
                terminal: Some("pty2".into()),
            },
        );
        assert_eq!(
            panel.receive(5, Err("operation_restricted".into())),
            Some(Action::Kill { close_panel: true })
        );
        assert!(panel.restricted);
        assert!(!panel.loaded);
        assert!(panel.tabs.is_empty());
        assert!(!panel.new_requested);
        assert_eq!(panel.error, None);
    }

    #[test]
    fn restricted_events_ignore_local_panels_stale_tokens_and_mismatched_bindings() {
        // Local panel keeps standard error semantics and ignores remote revocation pushes.
        let mut local = loaded();
        assert!(local.receive(0, Ok(screen())).is_some());
        local.pending.insert(
            2,
            Pending {
                action: Action::Create { split: false },
                terminal: None,
            },
        );
        assert_eq!(
            local.receive(2, Err("operation_restricted".into())),
            Some(Action::Create { split: false })
        );
        assert!(!local.restricted);
        assert!(local.loaded);
        assert_eq!(local.error, Some(Action::Create { split: false }));
        assert_eq!(local.tabs.len(), 1);
        let revoked = json!({"action":"restricted","project":"/repo","session":"s"});
        assert!(local.receive(0, Ok(revoked.clone())).is_none());
        assert!(!local.restricted);
        assert_eq!(local.tabs.len(), 1);

        // Remote panel rejects stale tokens, wrong workspace, wrong session and draft mismatch.
        let mut remote = Panel {
            project: "/repo".into(),
            remote: true,
            ..Panel::default()
        };
        assert!(remote.receive(0, Ok(revoked.clone())).is_none());
        remote.pending.insert(
            1,
            Pending {
                action: Action::List,
                terminal: None,
            },
        );
        let list = json!({"action":"list","project":"/repo","session":"s","tabs":[info("pty")]});
        assert_eq!(remote.receive(1, Ok(list)), Some(Action::List));
        assert!(
            remote
                .receive(99, Err("operation_restricted".into()))
                .is_none()
        );
        assert!(
            remote
                .receive(0, Err("operation_restricted".into()))
                .is_none()
        );
        for bad in [
            json!({"action":"restricted","project":"/other","session":"s"}),
            json!({"action":"restricted","project":"/repo","session":"other"}),
            json!({"action":"restricted","project":"/repo","session":null}),
        ] {
            assert!(remote.receive(0, Ok(bad)).is_none());
        }
        assert!(!remote.restricted);
        assert_eq!(remote.tabs.len(), 1);

        // Remote draft panel accepts only matching null-session revocation for its workspace.
        let mut draft = Panel {
            project: "/repo".into(),
            draft: true,
            remote: true,
            ..Panel::default()
        };
        assert!(draft.receive(0, Ok(revoked)).is_none());
        let draft_revoked = json!({"action":"restricted","project":"/repo","session":null});
        assert_eq!(draft.receive(0, Ok(draft_revoked)), Some(Action::List));
        assert!(draft.restricted);
    }

    #[test]
    fn optional_tab_metadata_defaults_to_user_idle_and_opened_push_deduplicates_local_only() {
        let mut panel = loaded();
        let tab = &panel.tabs[0].info;
        assert_eq!(tab.opener, Opener::User);
        assert_eq!(tab.control, Control::Idle);
        assert!(!tab.agent_allowed);
        assert!(!tab.agent_asks);
        assert!(!tab.waiting_password);

        // Explicit nulls also safely fall back to user/idle defaults.
        let opened = json!({
            "action": "opened",
            "project": "/repo",
            "session": "s",
            "tab": {
                "terminal": "mcp-1",
                "name": "tests",
                "exitCode": null,
                "busy": true,
                "cols": 80,
                "rows": 24,
                "opener": "agent",
                "agentAllowed": null,
                "agentAsks": false,
                "control": "agent",
                "waitingPassword": false
            }
        });
        assert_eq!(
            panel.receive(0, Ok(opened.clone())),
            Some(Action::Create { split: false })
        );
        assert_eq!(panel.tabs.len(), 2);
        let mcp_tab = panel
            .tabs
            .iter()
            .find(|t| t.info.terminal == "mcp-1")
            .unwrap();
        assert_eq!(mcp_tab.info.opener, Opener::Agent);
        assert_eq!(mcp_tab.info.control, Control::Agent);
        assert!(!mcp_tab.info.agent_allowed);

        // Duplicate `opened` push updates the same tab in place instead of creating a duplicate.
        let mut updated = opened.clone();
        updated["tab"]["control"] = json!("you");
        assert_eq!(
            panel.receive(0, Ok(updated)),
            Some(Action::Create { split: false })
        );
        assert_eq!(panel.tabs.len(), 2);
        assert_eq!(
            panel
                .tabs
                .iter()
                .find(|t| t.info.terminal == "mcp-1")
                .unwrap()
                .info
                .control,
            Control::You
        );

        // Remote and draft panels reject `opened` pushes.
        let mut remote = loaded();
        remote.remote = true;
        assert!(remote.receive(0, Ok(opened)).is_none());
        assert_eq!(remote.tabs.len(), 1);
    }

    #[test]
    fn run_reply_and_control_actions_update_selection_metadata_and_reject_remote() {
        let mut panel = loaded();
        panel.pending.insert(
            10,
            Pending {
                action: Action::RunReply,
                terminal: None,
            },
        );
        let reply_resp = json!({
            "action": "runReply",
            "project": "/repo",
            "session": "s",
            "notified": false,
            "tab": {
                "terminal": "reply-1",
                "name": "npm test",
                "exitCode": null,
                "busy": true,
                "cols": 80,
                "rows": 24,
                "opener": "reply",
                "agentAllowed": true,
                "agentAsks": false,
                "control": "agent",
                "waitingPassword": false
            }
        });
        let mut dropped = Vec::new();
        let mut reply_outcome = None;
        assert_eq!(
            panel.receive_inner(10, Ok(reply_resp), &mut dropped, &mut reply_outcome),
            Some(Action::RunReply)
        );
        let (term_id, tab_id, notified) = reply_outcome.unwrap().unwrap();
        assert_eq!(term_id, "reply-1");
        assert!(!notified);
        assert_eq!(panel.selected, Some(tab_id));
        assert!(panel.focus_requested);
        assert!(panel.tab(tab_id).unwrap().info.is_agent_exclusive());

        // TakeOver transitions control from Agent -> You and clears held_input_notice.
        panel.held_input_notice = Some(tab_id);
        panel.focus_requested = false;
        panel.pending.insert(
            11,
            Pending {
                action: Action::TakeOver,
                terminal: Some("reply-1".into()),
            },
        );
        let take_over_resp = json!({
            "action": "takeOver",
            "project": "/repo",
            "session": "s",
            "terminal": "reply-1",
            "tab": {
                "terminal": "reply-1",
                "name": "npm test",
                "exitCode": null,
                "busy": true,
                "cols": 80,
                "rows": 24,
                "opener": "reply",
                "agentAllowed": true,
                "agentAsks": false,
                "control": "you",
                "waitingPassword": true
            }
        });
        assert_eq!(
            panel.receive(11, Ok(take_over_resp)),
            Some(Action::TakeOver)
        );
        assert_eq!(panel.held_input_notice, None);
        assert!(panel.focus_requested);
        let updated = panel.tab(tab_id).unwrap();
        assert_eq!(updated.info.control, Control::You);
        assert!(updated.info.waiting_password);
        assert!(!updated.info.blocks_user_input());

        // HandBack returns control to Agent.
        panel.pending.insert(
            12,
            Pending {
                action: Action::HandBack,
                terminal: Some("reply-1".into()),
            },
        );
        let hand_back_resp = json!({
            "action": "handBack",
            "project": "/repo",
            "session": "s",
            "terminal": "reply-1",
            "tab": {
                "terminal": "reply-1",
                "name": "npm test",
                "exitCode": null,
                "busy": true,
                "cols": 80,
                "rows": 24,
                "opener": "reply",
                "agentAllowed": true,
                "agentAsks": false,
                "control": "agent",
                "waitingPassword": false
            }
        });
        assert_eq!(
            panel.receive(12, Ok(hand_back_resp)),
            Some(Action::HandBack)
        );
        assert_eq!(panel.tab(tab_id).unwrap().info.control, Control::Agent);

        // RevokeAccess clears agent_allowed on a shared user terminal.
        let user_id = panel.tabs[0].id;
        panel.tabs[0].info.agent_allowed = true;
        panel.pending.insert(
            13,
            Pending {
                action: Action::RevokeAccess,
                terminal: Some("pty".into()),
            },
        );
        let revoke_resp = json!({
            "action": "revokeAccess",
            "project": "/repo",
            "session": "s",
            "terminal": "pty",
            "tab": {
                "terminal": "pty",
                "name": "sh",
                "exitCode": null,
                "busy": false,
                "cols": 80,
                "rows": 24,
                "opener": "user",
                "agentAllowed": false,
                "agentAsks": false,
                "control": "idle",
                "waitingPassword": false
            }
        });
        assert_eq!(
            panel.receive(13, Ok(revoke_resp)),
            Some(Action::RevokeAccess)
        );
        assert!(!panel.tab(user_id).unwrap().info.agent_allowed);

        // Screen push updates waiting_password and clears held_input_notice when agent releases control.
        panel.held_input_notice = Some(tab_id);
        let mut frame = screen();
        frame["terminal"] = json!("reply-1");
        frame["control"] = json!("idle");
        frame["waitingPassword"] = json!(true);
        assert_eq!(panel.receive(0, Ok(frame)), Some(Action::Input));
        assert_eq!(panel.held_input_notice, None);
        assert_eq!(panel.tab(tab_id).unwrap().info.control, Control::Idle);
        assert!(panel.tab(tab_id).unwrap().info.waiting_password);

        // Waiting for a password still allows typing even when control is Agent.
        let mut pw_agent = screen();
        pw_agent["terminal"] = json!("reply-1");
        pw_agent["control"] = json!("agent");
        pw_agent["waitingPassword"] = json!(true);
        assert_eq!(panel.receive(0, Ok(pw_agent)), Some(Action::Input));
        let pw_info = &panel.tab(tab_id).unwrap().info;
        assert!(pw_info.is_agent_exclusive());
        assert!(!pw_info.blocks_user_input());
    }
}
