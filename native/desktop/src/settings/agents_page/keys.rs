//! Vendor keys are entered once, masked, and handed to the selected harness.
//! A fresh dialog can only see whether a key has been configured.
use super::*;
use gpui::{FocusHandle, Role, Subscription};
use gpui_component::input::InputEvent;

pub(crate) struct KeyField {
    pub(crate) input: Entity<InputState>,
    _watch: Subscription,
}

fn valid(key: &str) -> bool {
    let key = key.trim();
    !key.is_empty()
        && key.encode_utf16().count() <= 4096
        && !key.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl KeyField {
    pub(super) fn new(
        t: Theme,
        add: bool,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t.setting("agents.key.key"))
                .validate(|value, _| value.encode_utf16().count() <= 4096)
        });
        let watch = cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if input.read(cx).is_composing() {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        if add {
                            this.settings.add_agent_error = None;
                        } else if let Some(state) = &mut this.settings.agent_key {
                            state.error = None;
                        }
                        cx.notify()
                    }
                    InputEvent::PressEnter { .. } if add => this.submit_agent_form(window, cx),
                    InputEvent::PressEnter { .. } => this.save_agent_key(cx),
                    _ => {}
                }
            },
        );
        Self {
            input,
            _watch: watch,
        }
    }

    pub(super) fn valid(&self, cx: &Context<Workbench>) -> bool {
        let input = self.input.read(cx);
        !input.is_composing() && valid(&input.value())
    }

    pub(super) fn render(&self, t: Theme, harness: &str, command: Option<&str>, busy: bool) -> Div {
        let note = t
            .setting(match harness {
                "codebuddy" => "agents.key.noteCodebuddy",
                "glm" => "agents.key.noteGlm",
                _ => "agents.key.noteDeepSeek",
            })
            .replace("{{command}}", command.unwrap_or_default());
        col()
            .gap(px(6.))
            .child(
                row()
                    .h(px(34.))
                    .px(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .child(
                        Input::new(&self.input)
                            .disabled(busy)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .px_0()
                            .py_0()
                            .w_full(),
                    ),
            )
            .child(hint(t, &note))
    }
}

pub(crate) struct KeyDialog {
    pub(crate) agent_id: String,
    pub(crate) field: KeyField,
    pub(crate) error: Option<String>,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    title: String,
    warning: Option<String>,
    harness: String,
    command: Option<String>,
}

fn hint(t: Theme, text: &str) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px((t.ui - 1.) * 1.45))
        .text_color(t.c("shell-muted"))
        .child(text.to_owned())
}

pub(super) fn controls(
    t: Theme,
    agent: &AgentViewItem,
    set: bool,
    busy: bool,
    cx: &mut Context<Workbench>,
) -> (String, Div) {
    let description = t
        .setting(if set {
            "agents.key.set"
        } else {
            match agent.harness_id.as_str() {
                "deepseek" => "agents.key.notSetDeepSeek",
                "codebuddy" => "agents.key.notSetCodebuddy",
                "glm" => "agents.key.notSetGlm",
                _ => "agents.key.notSet",
            }
        })
        .replace("{{name}}", &agent.harness_name);
    let id = agent.id.clone();
    let mut buttons = row().gap(px(6.)).child(
        secondary_btn(
            t,
            "agent-set-key",
            t.setting(if set {
                "agents.key.replace"
            } else {
                "agents.key.setButton"
            }),
            None,
            cx,
            move |this, window, cx| this.open_agent_key(&id, window, cx),
        )
        .when(busy, |el| el.opacity(0.5).cursor_default()),
    );
    if set {
        let id = agent.id.clone();
        buttons=buttons.child(ghost_btn(t,"agent-clear-key",t.setting("agents.key.clear"),cx,move |this,_,cx|{
            if this.live.is_some() && !this.is_remote_workspace() && this.live_settings.agents_action_token.is_none(){
                this.run_live_agent_action_for("agentKey",Some(id.clone()),json!({"action":"agentApiKey","agentId":id,"op":"clear","confirmed":true}),cx)
            }
        }).when(busy,|el|el.opacity(0.5).cursor_default()));
    }
    (description, buttons)
}

impl Workbench {
    fn open_agent_key(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.is_remote_workspace()
            || self.live_settings.agents_action_token.is_some()
        {
            return;
        }
        let Some(agent) = self.live_settings.agents_overview.as_ref().and_then(|o| {
            o.agents
                .iter()
                .find(|a| a.id == id && a.api_key_set.is_some())
        }) else {
            return;
        };
        let t = self.theme;
        let title = t
            .setting("agents.key.title")
            .replace("{{name}}", &agent.name);
        let warning = agent.is_default.then(|| {
            t.setting(if agent.cli_command.is_some() {
                "agents.key.defaultWarning"
            } else {
                "agents.key.defaultWarningShared"
            })
            .replace("{{name}}", &agent.harness_name)
            .replace(
                "{{command}}",
                agent.cli_command.as_deref().unwrap_or_default(),
            )
        });
        let previous = window.focused(cx);
        let focus = cx.focus_handle();
        let field = KeyField::new(t, false, window, cx);
        field.input.update(cx, |state, cx| state.focus(window, cx));
        self.settings.agent_key = Some(KeyDialog {
            agent_id: id.to_owned(),
            field,
            title,
            warning,
            previous,
            focus,
            error: None,
            harness: agent.harness_id.clone(),
            command: agent.cli_command.clone(),
        });
        cx.notify();
    }

    pub(crate) fn close_agent_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.settings.agent_key.take() else {
            return;
        };
        state
            .field
            .input
            .update(cx, |field, cx| field.set_value("", window, cx));
        if let Some(previous) = state.previous {
            previous.focus(window, cx)
        }
        cx.notify()
    }

    fn save_agent_key(&mut self, cx: &mut Context<Self>) {
        if self.is_remote_workspace()
            || self.live.is_none()
            || self.live_settings.agents_action_token.is_some()
        {
            return;
        }
        let Some(state) = &self.settings.agent_key else {
            return;
        };
        if !state.field.valid(cx) {
            return;
        }
        let data = json!({"action":"agentApiKey","agentId":state.agent_id,"confirmed":true,"op":"set","key":state.field.input.read(cx).value().trim()});
        self.run_live_agent_action_for("agentKey", Some(state.agent_id.clone()), data, cx);
    }

    pub(crate) fn cycle_agent_key(
        &self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = &self.settings.agent_key else {
            return false;
        };
        if backward {
            window.focus_prev(cx)
        } else {
            window.focus_next(cx)
        }
        if !state.focus.contains_focused(window, cx) {
            state.field.input.update(cx, |s, cx| s.focus(window, cx));
        }
        true
    }

    pub(crate) fn agent_key_dialog(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = self.settings.agent_key.as_ref()?;
        let busy = self.live_settings.agents_action_token.is_some();
        let t = self.theme;
        let valid = !busy && state.field.valid(cx);
        let head = row()
            .justify_between()
            .px(px(18.))
            .pt(px(14.))
            .pb(px(10.))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(t.ui + 3.))
                    .min_w_0()
                    .truncate()
                    .child(state.title.clone()),
            )
            .child(
                ghost_btn(t, "agent-key-close", "", cx, |this, window, cx| {
                    this.close_agent_key(window, cx)
                })
                .aria_label(t.tr("Close", "关闭"))
                .child(icon("Cancel01Icon", 16., t.c("shell-muted"))),
            );
        let body = col()
            .id("agent-key-scroll")
            .min_h_0()
            .overflow_y_scroll()
            .px(px(18.))
            .gap(px(12.))
            .when_some(state.warning.as_ref(), |el, warning| {
                el.child(hint(t, warning))
            })
            .child(
                state
                    .field
                    .render(t, &state.harness, state.command.as_deref(), busy),
            )
            .when_some(state.error.as_ref(), |el, error| {
                el.child(hint(t, error).text_color(t.c("danger")))
            });
        let foot = row()
            .justify_end()
            .gap(px(8.))
            .px(px(18.))
            .py(px(14.))
            .child(secondary_btn(
                t,
                "agent-key-cancel",
                t.tr("Cancel", "取消"),
                None,
                cx,
                |this, window, cx| this.close_agent_key(window, cx),
            ))
            .child(
                primary_btn(
                    t,
                    "agent-key-save",
                    t.setting("agents.key.save"),
                    None,
                    cx,
                    |this, _, cx| this.save_agent_key(cx),
                )
                .when(!valid, |el| el.opacity(0.5).cursor_default()),
            );
        let dialog = col()
            .id("agent-key-dialog")
            .role(Role::Dialog)
            .aria_label(state.title.clone())
            .track_focus(&state.focus)
            .w(px((width - 32.).clamp(240., 520.)))
            .max_h(px((height - 36.).max(220.)))
            .rounded(px(16.))
            .text_size(px(t.ui))
            .text_color(t.c("shell-ink"))
            .bg(t.c("bg-app"))
            .shadow(crate::ui::dialog_shadow(t))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(head)
            .child(body)
            .child(foot);
        Some(
            row()
                .absolute()
                .inset_0()
                .justify_center()
                .child(
                    row()
                        .id("agent-key-backdrop")
                        .absolute()
                        .inset_0()
                        .rounded(px(16.))
                        .bg(gpui::black().opacity(0.26))
                        .occlude()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_agent_key(window, cx)),
                        ),
                )
                .child(dialog),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_must_be_a_single_bounded_value() {
        assert!(super::valid(" test-value "));
        for key in ["", "a b", "a\nb", "x\u{0}y", &"x".repeat(4097)] {
            assert!(!super::valid(key))
        }
    }
}
