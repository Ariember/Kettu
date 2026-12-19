//! The host owns the PTY and scrollback. Keep only its current viewport and
//! requests for this connection, indexed by the desktop's stable session row.
use crate::{Pane, Workbench};
use gpui::{Context, Entity, FocusHandle, Focusable as _, Subscription, Window};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, rc::Rc};

#[derive(Default)]
pub(crate) struct State {
    pub panels: HashMap<usize, Panel>,
    pub background_busy: usize,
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
        }
    }
}

struct Pending {
    action: Action,
    terminal: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Info {
    pub terminal: String,
    pub name: String,
    pub exit_code: Option<i32>,
    pub busy: bool,
    pub cols: u16,
    pub rows: u16,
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
    pub size: Option<(u16, u16)>,
    pub preserved_drafts: usize,
    pub reclaimed_notice: usize,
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
        self.preserved_drafts = 0;
        self.reclaimed_notice = 0;
        inputs
    }

    fn begin_restricted_retry(&mut self, session: Option<&str>) -> bool {
        if !self.remote || !self.restricted || !self.pending.is_empty() {
            return false;
        }
        self.restricted = false;
        self.error = None;
        self.new_requested = false;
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
    // binds the host identity. Events never create tabs or change a binding.
    #[cfg(test)]
    fn receive(&mut self, token: u32, result: Result<Value, String>) -> Option<Action> {
        let mut dropped_inputs = Vec::new();
        self.receive_inner(token, result, &mut dropped_inputs)
    }

    fn receive_inner(
        &mut self,
        token: u32,
        result: Result<Value, String>,
        dropped_inputs: &mut Vec<Entity<TextInput>>,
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
                if request.action == Action::Search
                    && let Some(search) = self.search.as_mut()
                {
                    search.pending = false;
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
                        self.error = Some(Action::List);
                        return Some(Action::List);
                    };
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
                    for info in tabs {
                        self.selected = Some(self.add(info));
                    }
                    self.focus_requested = !self.tabs.is_empty();
                }
                Action::Create { split } => {
                    let Ok(info) = serde_json::from_value::<Info>(value["tab"].clone()) else {
                        self.error = Some(request.action);
                        return Some(request.action);
                    };
                    let id = self.add(info);
                    if split && self.selected.is_some() {
                        self.split = Some(id);
                        self.right = true;
                    } else {
                        self.selected = Some(id);
                        self.right = false;
                    }
                    self.focus_requested = true;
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
                    tab.info = frame.info;
                    tab.screen = Rc::new(frame.screen);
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
        let visible = id == self.active && self.terminal_visible();
        let Some(row) = self.sessions.get(id) else {
            return;
        };
        let workspace = row.workspace_folder();
        let draft = row.live.is_draft();
        let session = row.live.session_key();
        let remote = self.is_remote_workspace();
        let Some(panel) = self.live_terminal.panels.get_mut(&id) else {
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
            return;
        }
        let mut dropped_inputs = Vec::new();
        let Some(action) = panel.receive_inner(token, result, &mut dropped_inputs) else {
            return;
        };
        let restricted = panel.restricted;
        let reclaimed = std::mem::take(&mut panel.reclaimed_notice);
        let empty_tabs = panel.tabs.is_empty();
        let no_error = panel.error.is_none();
        if !visible {
            panel.focus_requested = false;
            panel.new_requested = false;
        }
        for input in dropped_inputs {
            input.update(cx, |state, _| state.marked.clear());
        }
        if restricted && id == self.active {
            self.clear_terminal_selection(cx);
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
        mut data: Value,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let row = &self.sessions[id];
        let workspace = row.workspace_folder();
        let draft = row.live.is_draft();
        let session = row.live.session_key();
        let remote = self.is_remote_workspace();
        let is_kill = matches!(action, Action::Kill { .. });
        let Some(panel) = self.live_terminal.panels.get(&id) else {
            return;
        };
        if panel.restricted {
            return;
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
            return;
        };
        let terminal = if let Some(tab) = tab {
            let Some(tab) = panel.tab(tab) else { return };
            if action == Action::Restart && tab.info.exit_code.is_none() {
                return;
            }
            let terminal = &tab.info.terminal;
            if panel.pending.values().any(|p| {
                p.terminal.as_ref() == Some(terminal)
                    && (matches!(p.action, Action::Kill { .. })
                        || (matches!(action, Action::Resize | Action::Restart)
                            && p.action == action))
            }) {
                return;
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
                panel.error = Some(action);
            }
        }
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
}
