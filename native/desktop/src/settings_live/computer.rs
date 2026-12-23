mod view;

use crate::Workbench;
use gpui::Context;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComputerBarPlacement {
    Hidden,
    Inline,
    Global { jump_row: Option<usize> },
}

pub(crate) fn resolve_computer_bar_placement(
    holding: bool,
    on_chat_page: bool,
    has_overlay: bool,
    hold_row: Option<usize>,
    active_row: usize,
) -> ComputerBarPlacement {
    if !holding {
        return ComputerBarPlacement::Hidden;
    }
    if on_chat_page && !has_overlay && hold_row == Some(active_row) {
        return ComputerBarPlacement::Inline;
    }
    let jump_row = hold_row.filter(|&row_ix| row_ix != active_row || !on_chat_page || has_overlay);
    ComputerBarPlacement::Global { jump_row }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComputerControlOp {
    Stop,
    TakeOver,
    HandBack,
    Show,
}

impl ComputerControlOp {
    fn action_name(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::TakeOver => "takeOver",
            Self::HandBack => "handBack",
            Self::Show => "show",
        }
    }

    fn remote_action_name(self) -> Option<&'static str> {
        match self {
            Self::Stop => Some("stop"),
            Self::TakeOver => Some("take-over"),
            Self::HandBack => Some("hand-back"),
            Self::Show => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ComputerHoldState {
    pub(crate) session_id: Option<String>,
    pub(crate) agent_id: Option<String>,
    pub(crate) agent_name: Option<String>,
    pub(crate) app: Option<String>,
    pub(crate) window_title: Option<String>,
    pub(crate) has_window: bool,
    pub(crate) paused: bool,
    pub(crate) source_host_name: Option<String>,
    pub(crate) source_session_id: Option<String>,
    pub(crate) target_host_name: Option<String>,
}

impl ComputerHoldState {
    fn apply_fields(&mut self, value: &Value) {
        if let Some(session_id) = non_empty_str(&value["sessionId"]) {
            if self.session_id.as_deref() != Some(session_id.as_str()) {
                // Switching to a different holding session clears stale metadata from the previous hold.
                *self = Self::default();
            }
            self.session_id = Some(session_id);
        }
        if let Some(agent_id) = non_empty_str(&value["agentId"]) {
            self.agent_id = Some(agent_id);
        }
        if let Some(agent_name) = non_empty_str(&value["agentName"]) {
            self.agent_name = Some(agent_name);
        }
        if value.get("app").is_some() {
            self.app = non_empty_str(&value["app"]);
        }
        if value.get("windowTitle").is_some() {
            self.window_title = non_empty_str(&value["windowTitle"]);
        }
        if let Some(has_window) = value["hasWindow"].as_bool() {
            self.has_window = has_window;
        } else if value.get("window").is_some() {
            self.has_window = value["window"].is_object();
            if let Some(title) = non_empty_str(&value["window"]["title"]) {
                self.window_title = Some(title);
            }
        }
        if let Some(control) = value["control"].as_str() {
            self.paused = control == "you";
        } else if let Some(paused) = value["paused"].as_bool() {
            self.paused = paused;
        }
        if value.get("sourceHostName").is_some() {
            self.source_host_name = non_empty_str(&value["sourceHostName"]);
        }
        if value.get("sourceSessionId").is_some() {
            self.source_session_id = non_empty_str(&value["sourceSessionId"]);
        }
        if value.get("targetHostName").is_some() {
            self.target_host_name = non_empty_str(&value["targetHostName"]);
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    holding: bool,
    hold: ComputerHoldState,
    stop_token: Option<u32>,
    control_token: Option<(u32, ComputerControlOp, Option<String>)>,
    status_token: Option<u32>,
    last_error: Option<String>,
    last_receipt: Option<String>,
}

fn non_empty_str(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn default_stop_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "Control+Alt+Command+."
    } else {
        "Control+Alt+Shift+."
    }
}

pub(super) fn format_stop_shortcut_label(shortcut: &str) -> String {
    let mac = cfg!(target_os = "macos");
    let parts: Vec<&str> = shortcut
        .split('+')
        .map(|part| match part {
            "Control" if mac => "⌃",
            "Control" => "Ctrl",
            "Alt" if mac => "⌥",
            "Shift" if mac => "⇧",
            "Command" if mac => "⌘",
            "Command" => "Super",
            other => other,
        })
        .collect();
    if mac { parts.concat() } else { parts.join("+") }
}

fn control_error_text(op: ComputerControlOp, code: &str, zh: bool) -> String {
    if code == "conflict" {
        return if zh {
            "当前占用电脑的会话已变化，已刷新控制状态。".into()
        } else {
            "The session holding the computer changed. Refreshed control state.".into()
        };
    }
    if code == "not_found" {
        return if zh {
            "电脑控制已结束。".into()
        } else {
            "Computer use has already ended.".into()
        };
    }
    if code == "operation_restricted" {
        return match (op, zh) {
            (ComputerControlOp::Show, true) => {
                "无法切换窗口：仅本机桌面窗口支持定位显示，或系统权限未开启。".into()
            }
            (ComputerControlOp::Show, false) => {
                "Cannot focus target window: only available on the local desktop when OS permissions are granted.".into()
            }
            (_, true) => "当前会话不允许该电脑控制操作（请检查系统权限或远端主机状态）。".into(),
            (_, false) => {
                "Computer control action is restricted (check OS permissions or remote host state)."
                    .into()
            }
        };
    }
    match (op, zh) {
        (ComputerControlOp::Stop, true) => "未能停止电脑操作。".into(),
        (ComputerControlOp::Stop, false) => "Could not stop computer use.".into(),
        (ComputerControlOp::TakeOver, true) => "未能接管当前应用控制权。".into(),
        (ComputerControlOp::TakeOver, false) => "Could not take over app control.".into(),
        (ComputerControlOp::HandBack, true) => "未能将控制权交回给智能体。".into(),
        (ComputerControlOp::HandBack, false) => "Could not hand control back to the agent.".into(),
        (ComputerControlOp::Show, true) => "未能将目标应用窗口切到前台。".into(),
        (ComputerControlOp::Show, false) => {
            "Could not bring the target app window to front.".into()
        }
    }
}

fn control_receipt_text(op: ComputerControlOp, app: Option<&str>, zh: bool) -> String {
    let target = app.unwrap_or(if zh { "电脑" } else { "the computer" });
    match (op, zh) {
        (ComputerControlOp::TakeOver, true) => format!("已接管 {target}，智能体已暂停。"),
        (ComputerControlOp::TakeOver, false) => {
            format!("You took over {target}; the agent is waiting.")
        }
        (ComputerControlOp::HandBack, true) => format!("已将 {target} 交还给智能体。"),
        (ComputerControlOp::HandBack, false) => format!("Handed {target} back to the agent."),
        (ComputerControlOp::Show, true) => format!("已将 {target} 窗口切到前台。"),
        (ComputerControlOp::Show, false) => format!("Brought {target} to the front."),
        (ComputerControlOp::Stop, true) => "已停止电脑操作。".into(),
        (ComputerControlOp::Stop, false) => "Stopped computer use.".into(),
    }
}

impl Workbench {
    pub(crate) fn configured_stop_shortcut(&self) -> &str {
        let value = self.settings.computer_stop_shortcut.as_str();
        if value.is_empty() {
            default_stop_shortcut()
        } else {
            value
        }
    }

    pub(crate) fn has_desktop_viewers(&self) -> bool {
        self.live_sharing
            .snapshot
            .as_ref()
            .is_some_and(|s| s.viewer_count > 0 || s.controller.is_some())
    }

    pub(crate) fn computer_stop_shortcut(&self) -> Option<&str> {
        (self.live_settings.computer.holding || self.has_desktop_viewers())
            .then(|| self.configured_stop_shortcut())
    }

    pub(crate) fn computer_hold_active(&self) -> bool {
        self.live_settings.computer.holding
    }

    pub(crate) fn computer_hold_paused(&self) -> bool {
        self.live_settings.computer.hold.paused
    }

    pub(crate) fn computer_hold_app(&self) -> Option<&str> {
        self.live_settings.computer.hold.app.as_deref()
    }

    pub(crate) fn computer_hold_state(&self) -> &ComputerHoldState {
        &self.live_settings.computer.hold
    }

    pub(crate) fn computer_control_busy(&self) -> bool {
        self.live_settings.computer.stop_token.is_some()
            || self.live_settings.computer.control_token.is_some()
    }

    pub(crate) fn computer_control_error(&self) -> Option<&str> {
        self.live_settings.computer.last_error.as_deref()
    }

    pub(crate) fn computer_control_receipt(&self) -> Option<&str> {
        self.live_settings.computer.last_receipt.as_deref()
    }

    pub(crate) fn computer_bar_placement(&self) -> ComputerBarPlacement {
        resolve_computer_bar_placement(
            self.computer_hold_active(),
            self.page == crate::Page::Chat,
            self.overlay.is_some(),
            self.computer_hold_session_row(),
            self.active,
        )
    }

    /// Whether the active hold belongs to the currently visible chat session with no modal overlay,
    /// in which case it renders inline above the composer instead of in the root floating bar.
    pub(crate) fn computer_hold_shown_inline(&self) -> bool {
        self.computer_bar_placement() == ComputerBarPlacement::Inline
    }

    pub(crate) fn dismiss_computer_control_error(&mut self, cx: &mut Context<Self>) {
        if self.live_settings.computer.last_error.take().is_some() {
            cx.notify();
        }
    }

    /// Resolves the local session row index that owns the active computer hold, if any.
    /// Returns `None` for incoming paired-host agent holds or when the session is not loaded.
    pub(crate) fn computer_hold_session_row(&self) -> Option<usize> {
        let hold_sid = self.live_settings.computer.hold.session_id.as_deref()?;
        self.sessions.iter().enumerate().find_map(|(idx, session)| {
            (session.session_available() && session.live.session_key() == Some(hold_sid))
                .then_some(idx)
        })
    }

    pub(crate) fn can_show_computer_app(&self) -> bool {
        let hold = &self.live_settings.computer.hold;
        self.live_settings.computer.holding
            && !self.is_remote_workspace()
            && hold.target_host_name.is_none()
            && (hold.has_window || hold.app.is_some())
    }

    pub(crate) fn refresh_computer_hold_status(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_settings.computer.status_token.is_some()
        {
            return;
        }
        let target_row = self.computer_hold_session_row().unwrap_or(self.active);
        if let Some(token) =
            self.send_service("computer", target_row, json!({ "action": "status" }), cx)
        {
            self.live_settings.computer.status_token = Some(token);
        }
    }

    pub(crate) fn stop_computer_use(&mut self, cx: &mut Context<Self>) {
        if self.has_desktop_viewers() {
            self.stop_live_sharing(cx);
        }
        if self.live_settings.computer.holding {
            if self.live_settings.computer.hold.target_host_name.is_some() {
                self.stop_session_computer_use(cx);
            } else if self.live_settings.computer.stop_token.is_none() {
                self.live_settings.computer.stop_token = self.send_service(
                    "settings",
                    self.active,
                    json!({"action":"stopComputer"}),
                    cx,
                );
                if self.live_settings.computer.stop_token.is_none() {
                    self.notice(
                        self.theme
                            .tr("Could not stop computer use.", "未能停止电脑操作。"),
                        cx,
                    );
                }
            }
        }
    }

    pub(crate) fn send_computer_control(&mut self, op: ComputerControlOp, cx: &mut Context<Self>) {
        if !self.live_settings.computer.holding || self.computer_control_busy() {
            return;
        }
        let hold = self.live_settings.computer.hold.clone();
        if op == ComputerControlOp::Show
            && (self.is_remote_workspace() || hold.target_host_name.is_some())
        {
            let msg = control_error_text(op, "operation_restricted", self.theme.zh);
            self.live_settings.computer.last_error = Some(msg.clone());
            self.notice(&msg, cx);
            cx.notify();
            return;
        }
        // When stopping without a known holding sessionId (for example before status hydration),
        // route through `settings.stopComputer` which stops `LocalComputer.hold` directly so we
        // can never stop an unrelated active row.
        if op == ComputerControlOp::Stop && hold.session_id.is_none() {
            self.stop_computer_use(cx);
            return;
        }
        let target_row = self.computer_hold_session_row().unwrap_or(self.active);
        let payload = if hold.target_host_name.is_some()
            && let Some(remote_action) = op.remote_action_name()
        {
            if let Some(sid) = hold.session_id.as_deref() {
                json!({
                    "action": "remoteControl",
                    "remoteAction": remote_action,
                    "sessionId": sid,
                })
            } else {
                json!({
                    "action": "remoteControl",
                    "remoteAction": remote_action,
                })
            }
        } else if let Some(sid) = hold.session_id.as_deref() {
            json!({
                "action": op.action_name(),
                "sessionId": sid,
            })
        } else {
            json!({ "action": op.action_name() })
        };

        self.live_settings.computer.last_error = None;
        if let Some(token) = self.send_service("computer", target_row, payload, cx) {
            self.live_settings.computer.control_token = Some((token, op, hold.session_id));
            cx.notify();
        } else {
            let msg = control_error_text(op, "request_failed", self.theme.zh);
            self.live_settings.computer.last_error = Some(msg.clone());
            self.notice(&msg, cx);
            cx.notify();
        }
    }

    pub(crate) fn take_over_computer_use(&mut self, cx: &mut Context<Self>) {
        self.send_computer_control(ComputerControlOp::TakeOver, cx);
    }

    pub(crate) fn hand_back_computer_use(&mut self, cx: &mut Context<Self>) {
        self.send_computer_control(ComputerControlOp::HandBack, cx);
    }

    pub(crate) fn show_computer_app(&mut self, cx: &mut Context<Self>) {
        self.send_computer_control(ComputerControlOp::Show, cx);
    }

    pub(crate) fn stop_session_computer_use(&mut self, cx: &mut Context<Self>) {
        self.send_computer_control(ComputerControlOp::Stop, cx);
    }

    pub(crate) fn receive_computer_control(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            return self.receive_computer_status(0, result, cx);
        }
        if self.live_settings.computer.status_token == Some(token) {
            self.live_settings.computer.status_token = None;
            if let Ok(value) = result
                && value["ok"] == true
            {
                let held = value["held"].as_bool().unwrap_or(false);
                self.live_settings.computer.holding = held;
                if held {
                    self.live_settings.computer.hold.apply_fields(value);
                } else {
                    self.live_settings.computer.hold = ComputerHoldState::default();
                    self.live_settings.computer.last_error = None;
                }
            }
            cx.notify();
            return true;
        }
        let Some((pending, op, _target_sid)) = self.live_settings.computer.control_token.clone()
        else {
            return false;
        };
        if pending != token {
            return false;
        }
        self.live_settings.computer.control_token = None;
        let zh = self.theme.zh;
        match result {
            Ok(value) if value["ok"] == true => {
                self.live_settings.computer.last_error = None;
                let app_label = self
                    .live_settings
                    .computer
                    .hold
                    .app
                    .clone()
                    .or_else(|| non_empty_str(&value["hold"]["app"]));
                match op {
                    ComputerControlOp::TakeOver => {
                        self.live_settings.computer.hold.paused = true;
                        if let Some(app) = non_empty_str(&value["hold"]["app"]) {
                            self.live_settings.computer.hold.app = Some(app);
                        }
                    }
                    ComputerControlOp::HandBack => {
                        self.live_settings.computer.hold.paused = false;
                        if let Some(app) = non_empty_str(&value["hold"]["app"]) {
                            self.live_settings.computer.hold.app = Some(app);
                        }
                    }
                    ComputerControlOp::Stop => {
                        self.live_settings.computer.holding = false;
                        self.live_settings.computer.hold = ComputerHoldState::default();
                    }
                    ComputerControlOp::Show => {}
                }
                let receipt = control_receipt_text(op, app_label.as_deref(), zh);
                self.live_settings.computer.last_receipt = Some(receipt.clone());
                self.notice(&receipt, cx);
            }
            Ok(_) => {
                let msg = control_error_text(op, "request_failed", zh);
                self.live_settings.computer.last_error = Some(msg.clone());
                self.notice(&msg, cx);
            }
            Err(code) => {
                if code == "not_found" {
                    self.live_settings.computer.holding = false;
                    self.live_settings.computer.hold = ComputerHoldState::default();
                } else if code == "conflict" {
                    self.refresh_computer_hold_status(cx);
                }
                let msg = control_error_text(op, code, zh);
                self.live_settings.computer.last_error = Some(msg.clone());
                self.notice(&msg, cx);
            }
        }
        cx.notify();
        true
    }

    pub(super) fn receive_computer_status(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut needs_hydrate = false;
        {
            let state = &mut self.live_settings.computer;
            if token == 0 {
                let Ok(value) = result else {
                    return false;
                };
                if value["event"] != "computerHold" {
                    return false;
                }
                let Some(held) = value["held"].as_bool() else {
                    return false;
                };
                state.holding = held;
                if held {
                    state.hold.apply_fields(value);
                    state.last_receipt = None;
                    needs_hydrate = state.hold.session_id.is_none();
                } else {
                    state.hold = ComputerHoldState::default();
                    state.control_token = None;
                    state.last_error = None;
                    state.last_receipt = None;
                }
            } else if state.stop_token == Some(token) {
                state.stop_token = None;
                if matches!(result, Ok(value) if value["stopped"] == true) {
                    state.holding = false;
                    state.hold = ComputerHoldState::default();
                    state.last_error = None;
                    let receipt =
                        control_receipt_text(ComputerControlOp::Stop, None, self.theme.zh);
                    state.last_receipt = Some(receipt.clone());
                    self.notice(&receipt, cx);
                } else {
                    self.notice(
                        self.theme
                            .tr("Could not stop computer use.", "未能停止电脑操作。"),
                        cx,
                    );
                }
            } else {
                return false;
            }
        }
        if needs_hydrate {
            self.refresh_computer_hold_status(cx);
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computer_control_op_names_and_errors_are_explicit() {
        assert_eq!(ComputerControlOp::Stop.action_name(), "stop");
        assert_eq!(ComputerControlOp::TakeOver.action_name(), "takeOver");
        assert_eq!(ComputerControlOp::HandBack.action_name(), "handBack");
        assert_eq!(ComputerControlOp::Show.action_name(), "show");
        assert_eq!(
            ComputerControlOp::TakeOver.remote_action_name(),
            Some("take-over")
        );
        assert_eq!(
            ComputerControlOp::HandBack.remote_action_name(),
            Some("hand-back")
        );
        assert_eq!(ComputerControlOp::Stop.remote_action_name(), Some("stop"));
        assert_eq!(ComputerControlOp::Show.remote_action_name(), None);
        assert!(
            control_error_text(ComputerControlOp::Show, "operation_restricted", false)
                .contains("local desktop")
        );
        assert!(
            control_error_text(ComputerControlOp::Show, "operation_restricted", true)
                .contains("本机桌面")
        );
        assert!(
            control_error_text(ComputerControlOp::TakeOver, "conflict", false).contains("changed")
        );
        assert!(control_error_text(ComputerControlOp::Stop, "not_found", true).contains("结束"));
    }

    #[test]
    fn hold_state_applies_full_and_partial_wire_payloads() {
        let mut hold = ComputerHoldState::default();
        hold.apply_fields(&json!({
            "event": "computerHold",
            "held": true,
            "sessionId": "sess-bg-2",
            "agentId": "claude-code",
            "agentName": "Claude Code",
            "app": "Finder",
            "windowTitle": "Desktop",
            "hasWindow": true,
            "control": "you",
            "sourceHostName": "Studio Mac",
            "sourceSessionId": "remote-42",
            "targetHostName": null
        }));
        assert_eq!(hold.session_id.as_deref(), Some("sess-bg-2"));
        assert_eq!(hold.agent_name.as_deref(), Some("Claude Code"));
        assert_eq!(hold.app.as_deref(), Some("Finder"));
        assert_eq!(hold.window_title.as_deref(), Some("Desktop"));
        assert!(hold.has_window);
        assert!(hold.paused);
        assert_eq!(hold.source_host_name.as_deref(), Some("Studio Mac"));
        assert_eq!(hold.source_session_id.as_deref(), Some("remote-42"));
        assert_eq!(hold.target_host_name, None);

        // Switching back to agent control clears paused without wiping unrelated fields.
        hold.apply_fields(&json!({
            "control": "agent",
            "app": "Notes"
        }));
        assert!(!hold.paused);
        assert_eq!(hold.app.as_deref(), Some("Notes"));
        assert_eq!(hold.session_id.as_deref(), Some("sess-bg-2"));

        // Changing sessionId resets stale remote/window fields from the previous hold.
        hold.apply_fields(&json!({
            "sessionId": "sess-local-3",
            "agentName": "Codex",
            "app": "Terminal",
            "control": "agent"
        }));
        assert_eq!(hold.session_id.as_deref(), Some("sess-local-3"));
        assert_eq!(hold.agent_name.as_deref(), Some("Codex"));
        assert_eq!(hold.app.as_deref(), Some("Terminal"));
        assert_eq!(hold.source_host_name, None);
        assert_eq!(hold.source_session_id, None);
        assert_eq!(hold.window_title, None);
        assert!(!hold.has_window);
    }

    #[test]
    fn formats_stop_shortcut_and_receipts_in_both_locales() {
        let formatted = format_stop_shortcut_label("Control+Alt+Shift+.");
        if cfg!(target_os = "macos") {
            assert_eq!(formatted, "⌃⌥⇧.");
        } else {
            assert_eq!(formatted, "Ctrl+Alt+Shift+.");
        }
        assert!(
            control_receipt_text(ComputerControlOp::TakeOver, Some("Safari"), false)
                .contains("Safari")
        );
        assert!(
            control_receipt_text(ComputerControlOp::HandBack, Some("Safari"), true)
                .contains("交还")
        );
    }

    #[test]
    fn computer_bar_placement_is_mutually_exclusive_between_inline_and_global() {
        assert_eq!(
            resolve_computer_bar_placement(false, true, false, Some(0), 0),
            ComputerBarPlacement::Hidden
        );
        // Active chat session with no overlay -> inline above composer only (no duplicate global bar).
        assert_eq!(
            resolve_computer_bar_placement(true, true, false, Some(2), 2),
            ComputerBarPlacement::Inline
        );
        // Background chat session -> global bar with View session jump target.
        assert_eq!(
            resolve_computer_bar_placement(true, true, false, Some(1), 2),
            ComputerBarPlacement::Global { jump_row: Some(1) }
        );
        // Active session holds computer while user opened Settings overlay -> global bar can jump back.
        assert_eq!(
            resolve_computer_bar_placement(true, true, true, Some(2), 2),
            ComputerBarPlacement::Global { jump_row: Some(2) }
        );
        // Active session holds computer while user is on Overview/Bots -> global bar can jump back.
        assert_eq!(
            resolve_computer_bar_placement(true, false, false, Some(2), 2),
            ComputerBarPlacement::Global { jump_row: Some(2) }
        );
        // Incoming paired-host remote agent hold (no local session row) -> global bar without jump button.
        assert_eq!(
            resolve_computer_bar_placement(true, true, false, None, 2),
            ComputerBarPlacement::Global { jump_row: None }
        );
    }
}
