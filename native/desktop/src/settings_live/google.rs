//! Antigravity's two-step sign-in is local. The service holds the OAuth URL
//! and starts the CLI. The callback lives only in a short-lived masked input.
use std::collections::BTreeMap;

use gpui::{Context, Entity, FocusHandle, Subscription, Window, prelude::*};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use super::localize_agent_error;
use crate::Workbench;

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct GoogleSignIn {
    pub(crate) key: Option<String>,
    pub(crate) minimum: Option<String>,
    pub(crate) fallback: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GoogleStep {
    Start,
    Open,
    Copy,
    Finish,
    Restart,
    Terminal,
}

impl GoogleStep {
    fn op(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Open => "open",
            Self::Copy => "copy",
            Self::Finish => "finish",
            Self::Restart | Self::Terminal => "cancel",
        }
    }
}

pub(crate) struct GoogleDialog {
    pub(crate) agent_id: String,
    pub(crate) name: String,
    pub(crate) isolated: bool,
    pub(crate) auth: GoogleSignIn,
    pub(crate) input: Entity<InputState>,
    pub(crate) focus: FocusHandle,
    previous: Option<FocusHandle>,
    _events: Subscription,
    flow: u32,
    pub(crate) pending: Option<(u32, GoogleStep)>,
    pub(crate) origin: Option<String>,
    pub(crate) opened: bool,
    pub(crate) copied: bool,
    pub(crate) error: Option<String>,
    pub(crate) expanded: bool,
    pub(crate) shell: &'static str,
}

impl GoogleDialog {
    fn message(&self, op: &str) -> Value {
        json!({"action":"agentGoogleLogin","op":op,"agentId":self.agent_id,"flow":self.flow})
    }
}

fn valid_code(value: &str) -> bool {
    value.encode_utf16().count() <= 8192
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

impl Workbench {
    pub(crate) fn open_google_login(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready()
            || self.live.is_none()
            || self.is_remote_workspace()
            || self.live_settings.agents_extra.google.is_some()
            || self.live_settings.agents_extra.google_cancel.is_some()
        {
            return;
        }
        let Some(agent) = self
            .live_settings
            .agents_overview
            .as_ref()
            .and_then(|list| {
                list.agents
                    .iter()
                    .find(|a| a.id == id && !a.disabled && a.harness_id == "antigravity")
            })
        else {
            return;
        };
        let Some(auth) = agent.google_sign_in.clone().filter(|a| a.key.is_some()) else {
            return;
        };
        let name = agent.name.clone();
        let isolated = agent.isolation_mode.as_deref() == Some("file");
        let t = self.theme;
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t.setting("agents.antigravity.loginDialog.step2Placeholder"))
                .validate(|value, _| valid_code(value))
        });
        let events = cx.subscribe_in(
            &input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if state.read(cx).is_composing() {
                    return;
                }
                match event {
                    InputEvent::PressEnter { .. } => {
                        this.google_step(GoogleStep::Finish, window, cx)
                    }
                    InputEvent::Change => cx.notify(),
                    _ => (),
                }
            },
        );
        focus.focus(window, cx);
        let shell = ["powershell", "cmd", "posix"]
            .into_iter()
            .find(|key| (*key == "posix" || cfg!(windows)) && auth.fallback.contains_key(*key))
            .unwrap_or("posix");
        self.live_settings.agents_extra.google = Some(GoogleDialog {
            agent_id: id.to_owned(),
            name,
            isolated,
            auth,
            input,
            focus,
            previous,
            _events: events,
            flow: 0,
            pending: None,
            origin: None,
            opened: false,
            copied: false,
            error: None,
            expanded: false,
            shell,
        });
        self.google_step(GoogleStep::Start, window, cx);
    }

    pub(crate) fn google_step(
        &mut self,
        step: GoogleStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let extra = &mut self.live_settings.agents_extra;
        let Some(dialog) = &mut extra.google else {
            return;
        };
        if dialog.pending.is_some() || self.live.is_none() {
            return;
        }
        if step == GoogleStep::Start {
            extra.google_seq = extra.google_seq.wrapping_add(1).max(1);
            dialog.flow = extra.google_seq;
            dialog.opened = false;
            dialog.copied = false;
            dialog.origin = None;
            dialog
                .input
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        let mut request = dialog.message(step.op());
        match step {
            GoogleStep::Start => {
                request["key"] = json!(dialog.auth.key);
                request["confirmed"] = json!(true);
            }
            GoogleStep::Finish => {
                let input = dialog.input.read(cx);
                let value = input.value();
                if dialog.origin.is_none()
                    || input.is_composing()
                    || value.trim().is_empty()
                    || !valid_code(&value)
                {
                    return;
                }
                request["code"] = json!(value.trim());
            }
            GoogleStep::Open | GoogleStep::Copy if dialog.origin.is_none() => return,
            GoogleStep::Terminal if !dialog.auth.fallback.contains_key(dialog.shell) => return,
            _ => {}
        }
        let token = self.send_service("settings", self.active, request, cx);
        if let Some(dialog) = &mut self.live_settings.agents_extra.google {
            dialog.pending = token.map(|token| (token, step));
            dialog.error = token
                .is_none()
                .then(|| localize_agent_error("request_failed", None, self.theme));
        }
        cx.notify();
    }

    pub(crate) fn close_google_login(
        &mut self,
        cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.live_settings.agents_extra.google.take() else {
            return;
        };
        dialog
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        if cancel && self.live.is_some() && !self.is_remote_workspace() {
            let token = self.send_service("settings", self.active, dialog.message("cancel"), cx);
            self.live_settings.agents_extra.google_cancel = token;
            if token.is_none() {
                self.notice(
                    self.theme.tr("Could not cancel sign-in.", "取消登录失败。"),
                    cx,
                );
            }
        }
        if let Some(previous) = dialog.previous {
            previous.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn receive_google_login(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let extra = &mut self.live_settings.agents_extra;
        if extra.google_cancel == Some(token) {
            extra.google_cancel = None;
            if result.is_err() {
                self.notice(
                    self.theme.tr("Could not cancel sign-in.", "取消登录失败。"),
                    cx,
                );
            }
            cx.notify();
            return true;
        }
        let Some(dialog) = &mut extra.google else {
            return false;
        };
        let Some((_, step)) = dialog.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        match result {
            Err(reason) => dialog.error = Some(localize_agent_error(reason, None, self.theme)),
            Ok(result) => match step {
                GoogleStep::Start => {
                    dialog.origin = result
                        .get("origin")
                        .and_then(Value::as_str)
                        .filter(|origin| *origin == "https://accounts.google.com")
                        .map(str::to_owned);
                    if dialog.origin.is_none() {
                        dialog.error =
                            Some(localize_agent_error("request_failed", None, self.theme));
                    }
                }
                GoogleStep::Open => {
                    dialog.opened = true;
                    dialog.input.update(cx, |state, cx| state.focus(window, cx));
                }
                GoogleStep::Copy => dialog.copied = true,
                GoogleStep::Finish => {
                    self.close_google_login(false, window, cx);
                    self.refresh_live_agents_overview(cx);
                }
                GoogleStep::Restart => self.google_step(GoogleStep::Start, window, cx),
                GoogleStep::Terminal => {
                    if let Some(key) = dialog.auth.fallback.get(dialog.shell).cloned() {
                        let id = dialog.agent_id.clone();
                        self.close_google_login(false, window, cx);
                        self.open_agent_login_terminal(&id, &key, window, cx);
                    }
                }
            },
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::valid_code;

    #[test]
    fn only_single_line_google_callbacks_fit_the_host_input_limit() {
        assert!(valid_code("http://localhost:8033/?code=auth&state=state"));
        assert!(valid_code(&"x".repeat(8192)));
        assert!(!valid_code("one\ntwo"));
        assert!(!valid_code("a\u{202e}b"));
        assert!(!valid_code(&"x".repeat(8193)));
    }
}
