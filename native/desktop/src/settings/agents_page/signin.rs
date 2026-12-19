//! Login methods are advertised by the active harness. Only a host-held
//! method can launch a new terminal or hand off to the system browser.
use super::*;

impl Workbench {
    fn choose_agent_sign_in(
        &mut self,
        agent_id: &str,
        key: &str,
        terminal: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.live_settings.agents_action_token.is_some() {
            return;
        }
        if terminal {
            self.open_agent_login_terminal(agent_id, key, window, cx);
        } else {
            self.run_live_agent_action_for(
                "authenticate",
                Some(agent_id.to_owned()),
                json!({"action":"agentAuthenticate","agentId":agent_id,"key":key,"confirmed":true}),
                cx,
            );
        }
    }

    fn cancel_agent_sign_in(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.live_settings.agents_extra.auth_cancel.is_some() {
            return;
        }
        let payload = json!({"action":"agentCancelSignIn","agentId":id});
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.auth_cancel = Some(token);
            cx.notify();
        } else {
            self.notice(
                self.theme.tr("Could not cancel sign-in.", "取消登录失败。"),
                cx,
            );
        }
    }

    fn logout_agent(&mut self, id: &str, confirmed: bool, cx: &mut Context<Self>) {
        if self.live_settings.agents_action_token.is_some() {
            return;
        }
        self.live_settings.agents_extra.confirm_logout = None;
        self.run_live_agent_action_for(
            "logout",
            Some(id.to_owned()),
            json!({"action":"agentLogout","agentId":id,"confirmed":confirmed}),
            cx,
        );
    }
}

pub(super) fn rows(
    this: &Workbench,
    agent: &AgentViewItem,
    mut card: Div,
    mut first: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = this.settings.row_state();
    let extra = &this.live_settings.agents_extra;
    let busy = this.live_settings.agents_action_token.is_some();
    let pending = this.live_settings.active_agent_action() == Some("authenticate")
        && extra.action_target.as_deref() == Some(&agent.id);
    let mut controls = row().flex_wrap().gap(px(8.));
    let mut has_controls = false;
    let mut has_terminal = false;
    if pending {
        let id = agent.id.clone();
        controls = controls
            .child(status_pill(
                t,
                PillTone::Neutral,
                t.tr("Signing in…", "正在登录…"),
            ))
            .child(secondary_btn(
                t,
                "cancel-agent-sign-in",
                t.tr("Cancel", "取消"),
                None,
                cx,
                move |this, _, cx| this.cancel_agent_sign_in(&id, cx),
            ));
        has_controls = true;
    }
    let mut environment = col().gap(px(6.));
    let mut variables = 0usize;
    for (index, method) in agent.sign_in_methods.iter().enumerate() {
        if method.kind == "env" {
            for variable in &method.variables {
                let label = if variable.set {
                    t.tr("Set", "已设置")
                } else if variable.optional {
                    t.tr("Optional", "可选")
                } else {
                    t.tr("Not set", "未设置")
                };
                let (tone, color) = if variable.set {
                    (PillTone::Success, t.c("success"))
                } else {
                    (PillTone::Neutral, t.c("shell-faint"))
                };
                environment = environment.child(
                    row()
                        .gap(px(8.))
                        .child(icon("ComputerTerminal01Icon", 14., color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .text_color(t.c("shell-ink"))
                                .child(variable.name.clone()),
                        )
                        .child(status_pill(t, tone, label)),
                );
                variables += 1;
            }
            continue;
        }
        let terminal = method.kind == "terminal";
        let Some(key) = method.key.clone() else {
            continue;
        };
        if pending || (method.kind != "agent" && !terminal) {
            continue;
        }
        has_terminal |= terminal;
        let id = agent.id.clone();
        let click =
            move |this: &mut Workbench, window: &mut gpui::Window, cx: &mut Context<Workbench>| {
                this.choose_agent_sign_in(&id, &key, terminal, window, cx)
            };
        let label = if terminal && agent.signed_in && agent.sign_in_methods.len() == 1 {
            t.setting("agents.signInAgain")
        } else {
            &method.name
        };
        let button = if !has_controls && agent.state == "sign_in" {
            primary_btn(t, ("agent-login", index), label, None, cx, click)
        } else {
            secondary_btn(t, ("agent-login", index), label, None, cx, click)
        };
        controls = controls.child(button.when(busy, |s| s.opacity(0.5).cursor_default()));
        has_controls = true;
    }
    if agent.can_logout && agent.signed_in && !pending {
        let id = agent.id.clone();
        let shared = agent.shares_sign_in;
        controls = controls.child(danger_btn(
            t,
            "btn-agent-logout",
            t.setting("agents.signOut"),
            false,
            cx,
            move |this, _, cx| {
                if shared {
                    this.live_settings.agents_extra.confirm_logout = Some(id.clone());
                    cx.notify();
                } else {
                    this.logout_agent(&id, false, cx);
                }
            },
        ));
        has_controls = true;
    }
    if let Some(auth) = &agent.google_sign_in {
        let available = auth.key.is_some() && !busy && extra.google_cancel.is_none();
        let label = t.setting(if agent.signed_in {
            "agents.antigravity.switchAccountButton"
        } else {
            "agents.antigravity.signInButton"
        });
        let id = agent.id.clone();
        let click =
            move |this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| {
                if available {
                    this.open_google_login(&id, window, cx);
                }
            };
        let button = if agent.state == "sign_in" {
            primary_btn(t, "google-sign-in", label, None, cx, click)
        } else {
            secondary_btn(t, "google-sign-in", label, None, cx, click)
        };
        controls = controls.child(button.when(!available, |el| el.opacity(0.5).cursor_default()));
        has_controls = true;
        if auth.key.is_none() {
            let warning = t.setting("agents.antigravity.versionTooOld").replace(
                "{{minVersion}}",
                auth.minimum.as_deref().unwrap_or_default(),
            );
            card = card.child(setting_row(
                t,
                "agent-google-version",
                state,
                first,
                &t.setting("agents.antigravity.versionTooOldTitle")
                    .replace("{{version}}", agent.version.as_deref().unwrap_or_default()),
                Some(&warning),
                secondary_btn(
                    t,
                    "google-harness",
                    t.setting("agents.antigravity.updateHarnessButton"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.settings.open_section(SectionId::Harnesses);
                        this.settings.subpage = Some(SubPage::HarnessDetail("antigravity".into()));
                        cx.notify();
                    },
                ),
            ));
            first = false;
        }
    }
    if variables > 0 {
        let method = agent
            .sign_in_methods
            .iter()
            .find(|method| method.kind == "env")
            .unwrap();
        card = card.child(setting_block_row(
            t,
            ("agent-detail-environment", state, first),
            (&method.name, method.description.as_deref()),
            None,
            environment,
        ));
        first = false;
    }
    if has_controls {
        // A harness may offer multiple login methods, including both TRAE
        // account flows. Let them wrap within the full width of the card.
        card = card.child(setting_block_row(
            t,
            ("agent-detail-signin", state, first),
            (
                t.setting("agents.signInRow"),
                if agent.google_sign_in.is_some() {
                    Some(
                        t.setting(if agent.isolation_mode.as_deref() == Some("file") {
                            "agents.antigravity.signInHintFile"
                        } else {
                            "agents.antigravity.signInHintKeychain"
                        }),
                    )
                } else {
                    has_terminal.then(|| t.setting("agents.signInRowHint"))
                },
            ),
            None,
            controls,
        ));
    }
    if agent.shares_sign_in
        && agent.can_logout
        && agent.signed_in
        && extra.confirm_logout.as_deref() == Some(&agent.id)
    {
        let id = agent.id.clone();
        let title = t
            .setting("agents.signOutShared.title")
            .replace("{{name}}", &agent.name);
        let description = t
            .setting("agents.signOutShared.body")
            .replace("{{name}}", &agent.name);
        card = card.child(setting_block_row(
            t,
            ("agent-detail-signout", state, false),
            (&title, Some(&description)),
            None,
            row()
                .gap(px(8.))
                .flex_wrap()
                .child(secondary_btn(
                    t,
                    "cancel-agent-logout",
                    t.tr("Cancel", "取消"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.live_settings.agents_extra.confirm_logout = None;
                        cx.notify();
                    },
                ))
                .child(danger_btn(
                    t,
                    "confirm-agent-logout",
                    t.setting("agents.signOutShared.confirm"),
                    true,
                    cx,
                    move |this, _, cx| this.logout_agent(&id, true, cx),
                )),
        ));
    }
    card
}
