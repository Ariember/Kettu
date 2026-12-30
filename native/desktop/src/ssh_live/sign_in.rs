//! Interactive SSH sign-in prompts (`ssh.signInOffer` / `ssh.signInAsk` / `ssh.signInEnded`).
//! Answers are sent once via `answerSignIn` and dropped immediately without persisting or logging.
use std::collections::VecDeque;

use gpui::{
    AppContext as _, Context, Div, Entity, Focusable, MouseButton, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    settings::controls::{ghost_btn, primary_btn},
    ui::{Theme, col, row},
};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SignInPrompt {
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) echo: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SignInAsk {
    pub(crate) ask_id: String,
    pub(crate) round: u32,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    pub(crate) server: String,
    pub(crate) address: String,
    #[serde(default)]
    pub(crate) jump_for: Option<String>,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) instructions: String,
    #[serde(default)]
    pub(crate) prompts: Vec<SignInPrompt>,
}

pub(crate) struct SignInRequest {
    focus: gpui::FocusHandle,
    pub(crate) ask: SignInAsk,
    pub(crate) sent: bool,
    pub(crate) inputs: Vec<Entity<InputState>>,
    pub(crate) _subscriptions: Vec<Subscription>,
}

#[derive(Default)]
pub(crate) struct SignInState {
    pub(crate) queue: VecDeque<SignInRequest>,
    pub(crate) answer_token: Option<(u32, String, u32)>,
}

impl SignInState {
    pub(crate) fn current(&self) -> Option<&SignInRequest> {
        self.queue.front()
    }

    pub(crate) fn is_composing(&self, window: &Window, cx: &Context<Workbench>) -> bool {
        self.current().is_some_and(|req| {
            req.inputs.iter().any(|input| {
                input.read(cx).focus_handle(cx).is_focused(window) && input.read(cx).is_composing()
            })
        })
    }

    fn focus_current(&self, window: &mut Window, cx: &mut Context<Workbench>) {
        if let Some(req) = self.current() {
            if (req.ask.session_id.is_none() || req.ask.round > 1)
                && let Some(first) = req.inputs.first()
            {
                first.update(cx, |s, cx| s.focus(window, cx));
            } else {
                req.focus.focus(window, cx);
            }
        }
    }

    pub(crate) fn remove(&mut self, ask_id: &str) -> Option<SignInRequest> {
        let pos = self.queue.iter().position(|r| r.ask.ask_id == ask_id)?;
        self.queue.remove(pos)
    }
}

fn valid_ssh_answer(value: &str) -> bool {
    value.len() <= 1000 && !value.chars().any(char::is_control)
}

fn build_prompt_inputs(
    prompts: &[SignInPrompt],
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> (Vec<Entity<InputState>>, Vec<Subscription>) {
    let mut inputs = Vec::with_capacity(prompts.len());
    let mut subs = Vec::with_capacity(prompts.len());
    for prompt in prompts {
        let masked = !prompt.echo;
        let input = cx.new(|cx| InputState::new(window, cx).masked(masked));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing()
                {
                    this.answer_ssh_sign_in(false, window, cx);
                }
            },
        );
        inputs.push(input);
        subs.push(sub);
    }
    (inputs, subs)
}

impl Workbench {
    pub(super) fn handle_ssh_sign_in_event(
        &mut self,
        event_kind: &str,
        data: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event_kind {
            "signInOffer" => {
                if let Some(ask_id) = data["askId"].as_str().filter(|s| !s.is_empty())
                    && self.services_ready()
                    && !self.is_remote_workspace()
                {
                    let _ = self.send_service(
                        "ssh",
                        0,
                        json!({ "action": "claimSignIn", "askId": ask_id }),
                        cx,
                    );
                }
                true
            }
            "signInAsk" => {
                let Ok(ask) = serde_json::from_value::<SignInAsk>(data["ask"].clone()) else {
                    return true;
                };
                let (inputs, subs) = build_prompt_inputs(&ask.prompts, window, cx);
                let focus = cx.focus_handle();
                let foreground = self
                    .live_ssh
                    .sign_in
                    .current()
                    .is_none_or(|entry| entry.ask.ask_id == ask.ask_id);
                let next = SignInRequest {
                    focus,
                    ask,
                    sent: false,
                    inputs,
                    _subscriptions: subs,
                };
                if let Some(existing) = self
                    .live_ssh
                    .sign_in
                    .queue
                    .iter_mut()
                    .find(|entry| entry.ask.ask_id == next.ask.ask_id)
                {
                    *existing = next;
                } else {
                    self.live_ssh.sign_in.queue.push_back(next);
                }
                if foreground {
                    self.live_ssh.sign_in.focus_current(window, cx);
                }
                cx.notify();
                true
            }
            "signInEnded" => {
                let Some(ask_id) = data["askId"].as_str() else {
                    return true;
                };
                let reason = data["reason"].as_str().unwrap_or("");
                let was_front = self
                    .live_ssh
                    .sign_in
                    .current()
                    .is_some_and(|entry| entry.ask.ask_id == ask_id);
                if let Some(removed) = self.live_ssh.sign_in.remove(ask_id) {
                    if was_front {
                        self.live_ssh.sign_in.focus_current(window, cx);
                    }
                    let server = removed.ask.server;
                    let t = self.theme;
                    match reason {
                        "rejected" => {
                            let msg = if t.zh {
                                format!("{server} 没有接受这次登录")
                            } else {
                                format!("{server} did not accept the sign-in")
                            };
                            self.notice(&msg, cx);
                        }
                        "timeout" => {
                            let msg = if t.zh {
                                format!("登录 {server} 超时")
                            } else {
                                format!("The sign-in to {server} timed out")
                            };
                            self.notice(&msg, cx);
                        }
                        _ => {}
                    }
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn receive_ssh_sign_in_answer(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((expected, ask_id, round)) = self.live_ssh.sign_in.answer_token.clone() else {
            return false;
        };
        if token != expected {
            return false;
        }
        self.live_ssh.sign_in.answer_token = None;
        let accepted = result
            .as_ref()
            .ok()
            .and_then(|v| v["accepted"].as_bool())
            .unwrap_or(false);
        if !accepted
            && self
                .live_ssh
                .sign_in
                .current()
                .is_some_and(|entry| entry.ask.ask_id == ask_id && entry.ask.round == round)
        {
            self.live_ssh.sign_in.queue.pop_front();
            self.live_ssh.sign_in.focus_current(window, cx);
            self.notice(
                self.theme.tr(
                    "Could not submit the sign-in. Connect again.",
                    "未能提交登录答复，请重新连接。",
                ),
                cx,
            );
        }
        true
    }

    pub(crate) fn answer_ssh_sign_in(
        &mut self,
        cancel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.live_ssh.sign_in.queue.front() else {
            return;
        };
        if current.sent && !cancel {
            return;
        }
        let ask_id = current.ask.ask_id.clone();
        let round = current.ask.round;
        let answers: Value = if cancel {
            Value::Null
        } else {
            let values: Vec<String> = current
                .inputs
                .iter()
                .map(|input| input.read(cx).value().to_string())
                .collect();
            if values.iter().any(|v| !valid_ssh_answer(v)) {
                self.notice(
                    self.theme.tr(
                        "The answer is too long or contains a control character.",
                        "登录答复过长或包含控制字符。",
                    ),
                    cx,
                );
                return;
            }
            json!(values)
        };
        let Some(tok) = self.send_service(
            "ssh",
            0,
            json!({
                "action": "answerSignIn",
                "askId": ask_id,
                "round": round,
                "answers": answers,
            }),
            cx,
        ) else {
            self.notice(
                self.theme
                    .tr("Could not reach the SSH service.", "无法连接 SSH 服务。"),
                cx,
            );
            return;
        };
        if cancel {
            self.live_ssh.sign_in.queue.pop_front();
            self.live_ssh.sign_in.focus_current(window, cx);
        } else if let Some(front) = self.live_ssh.sign_in.queue.front_mut() {
            front.sent = true;
            front.inputs.clear();
            front._subscriptions.clear();
            self.live_ssh.sign_in.answer_token = Some((tok, ask_id, round));
        }
        cx.notify();
    }

    /// Renders the active interactive SSH sign-in prompt (if any), clearly framing server-provided
    /// text separately from Kettu controls. Can be mounted inside Settings or as a global modal.
    pub(crate) fn render_ssh_sign_in_panel(&self, t: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let req = self.live_ssh.sign_in.current()?;
        let ask = &req.ask;
        let heading = if t.zh {
            format!("{} 要求你登录", ask.server)
        } else {
            format!("{} asks you to sign in", ask.server)
        };
        let mut server_box = col()
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(
                div()
                    .text_size(px(t.ui - 2.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "From the server, not from Oinas",
                        "以下文字来自服务器，不是 Oinas 写的",
                    )),
            );
        if !ask.title.is_empty() {
            server_box = server_box.child(
                div()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(SharedString::from(ask.title.clone())),
            );
        }
        if !ask.instructions.is_empty() {
            server_box = server_box.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-ink"))
                    .child(SharedString::from(ask.instructions.clone())),
            );
        }
        for (idx, prompt) in ask.prompts.iter().enumerate() {
            let label = if prompt.text.is_empty() {
                t.tr("Answer", "回答").to_owned()
            } else {
                prompt.text.clone()
            };
            if let Some(input) = req.inputs.get(idx) {
                server_box = server_box.child(
                    col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(label)),
                        )
                        .child(
                            div()
                                .h(px(30.))
                                .px(px(9.))
                                .rounded(px(7.))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .flex()
                                .items_center()
                                .font_family("JetBrains Mono")
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Input::new(input)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .px_0()
                                        .py_0()
                                        .w_full(),
                                ),
                        ),
                );
            }
        }
        let mut card = col()
            .p(px(14.))
            .gap(px(10.))
            .rounded(px(10.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("accent"))
            .child(
                div()
                    .text_size(px(t.ui + 0.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-ink"))
                    .child(SharedString::from(heading)),
            );
        if ask.address != ask.server {
            card = card.child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(ask.address.clone())),
            );
        }
        if let Some(jump_for) = ask.jump_for.as_deref() {
            let line = if t.zh {
                format!("它是连接 {jump_for} 途中的跳板机。")
            } else {
                format!("It is the jump host on the way to {jump_for}.")
            };
            card = card.child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(line)),
            );
        }
        card = card
            .child(server_box)
            .child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "Your answer goes to this server once. Oinas does not save it or show it to an agent.",
                        "你填的内容只发给这台服务器一次，Oinas 不保存，也不会给智能体看。",
                    )),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .child(ghost_btn(
                        t,
                        "btn-ssh-signin-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, window, cx| this.answer_ssh_sign_in(true, window, cx),
                    ))
                    .child(
                        primary_btn(
                            t,
                            "btn-ssh-signin-submit",
                            if req.sent {
                                t.tr("Waiting for the server", "正在等服务器回应")
                            } else {
                                t.tr("Sign in", "登录")
                            },
                            None,
                            cx,
                            |this, window, cx| this.answer_ssh_sign_in(false, window, cx),
                        )
                        .when(req.sent, |el| el.opacity(0.5).cursor_default()),
                    ),
            );
        Some(card)
    }

    pub(crate) fn render_ssh_sign_in_modal(&self, cx: &mut Context<Self>) -> Option<Div> {
        crate::settings::themes::secure_dialog(|| self.ssh_dialog(cx))
    }

    fn ssh_dialog(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Some(current) = self.live_ssh.sign_in.current() else {
            return self.ssh_settings_modal(cx);
        };
        let panel = self.render_ssh_sign_in_panel(self.theme, cx)?;
        Some(
            div()
                .occlude()
                .track_focus(&current.focus)
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(self.theme.c("scrim"))
                .p(px(20.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .id("ssh-sign-in-body")
                        .w_full()
                        .max_w(px(460.))
                        .max_h(gpui::relative(1.))
                        .overflow_y_scroll()
                        .child(panel),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_answers_match_the_hosts_utf8_byte_limit_and_control_filter() {
        assert!(valid_ssh_answer(""));
        assert!(valid_ssh_answer(&"a".repeat(1000)));
        assert!(valid_ssh_answer(&"密".repeat(333)));
        assert!(!valid_ssh_answer(&"密".repeat(334)));
        assert!(!valid_ssh_answer("a\r\n"));
        assert!(!valid_ssh_answer("a\u{0085}"));
    }

    #[test]
    fn deserializes_sign_in_ask_and_tracks_queue_removal() {
        let ask: SignInAsk = serde_json::from_value(json!({
            "askId": "ask-1",
            "round": 1,
            "sessionId": null,
            "server": "prod-api",
            "address": "deploy@10.0.0.10",
            "jumpFor": "db-1",
            "title": "Duo Two-Factor",
            "instructions": "Enter passcode",
            "prompts": [{ "text": "Passcode: ", "echo": false }],
            "waitMs": 90000
        }))
        .unwrap();
        assert_eq!(ask.ask_id, "ask-1");
        assert_eq!(ask.round, 1);
        assert_eq!(ask.prompts.len(), 1);
        assert!(!ask.prompts[0].echo);
        assert_eq!(ask.jump_for.as_deref(), Some("db-1"));
    }
}
