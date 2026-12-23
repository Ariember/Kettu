//! Login methods are advertised by the active harness. Only a host-held
//! method can launch a new terminal or hand off to the system browser.
use super::*;
use crate::settings_live::LiveSharedAccountState;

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
    let controls_state = &extra.controls;
    let panel = controls_state.panels.get(&agent.id);
    let can_clear = panel.is_some_and(|p| p.can_clear_credentials);
    let credential_expired = panel.is_some_and(|p| p.credential_expired);
    let clearing = controls_state.clear_credentials_token.is_some();
    let credentials_cleared = controls_state.credentials_cleared_for.as_deref() == Some(&agent.id);
    let busy = this.live_settings.agents_action_token.is_some() || clearing;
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
    let mut environment = col().gap(px(10.));
    let mut variables = 0usize;
    let env_busy = busy || controls_state.env_saving.is_some();
    let can_edit_env = !this.is_remote_workspace();
    for (index, method) in agent.sign_in_methods.iter().enumerate() {
        if method.kind == "env" {
            for variable in &method.variables {
                let var_idx = variables;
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
                let env_key = (agent.id.clone(), variable.name.clone());
                let draft = can_edit_env
                    .then(|| controls_state.env_drafts.get(&env_key))
                    .flatten();
                let saving_this = controls_state
                    .env_saving
                    .as_ref()
                    .is_some_and(|(_, a, v)| a == &agent.id && v == &variable.name);
                let env_err = controls_state.env_errors.get(&env_key).cloned();
                let env_desc = variable.set.then(|| {
                    t.setting("agents.key.envSet")
                        .replace("{{name}}", &agent.name)
                });

                let mut var_block = col().gap(px(6.)).child(
                    row()
                        .gap(px(8.))
                        .justify_between()
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(8.))
                                .child(icon("ComputerTerminal01Icon", 14., color))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(this.settings.code_family())
                                        .text_size(px(t.ui - 0.5))
                                        .text_color(t.c("shell-ink"))
                                        .child(variable.name.clone()),
                                ),
                        )
                        .child(status_pill(t, tone, label)),
                );
                if let Some(desc) = env_desc {
                    var_block = var_block.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(desc)),
                    );
                }
                if let Some(draft) = draft {
                    let input = draft.input.clone();
                    let ready = !env_busy && !input.read(cx).value().trim().is_empty();
                    let save_agent = agent.id.clone();
                    let save_var = variable.name.clone();
                    let clear_agent = agent.id.clone();
                    let clear_var = variable.name.clone();
                    let mut action_row = row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            row()
                                .flex_1()
                                .min_w(px(160.))
                                .h(px(30.))
                                .px(px(10.))
                                .rounded(px(7.))
                                .bg(t.c("bg-app"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .child(
                                    Input::new(&input)
                                        .disabled(env_busy)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .px_0()
                                        .py_0()
                                        .w_full()
                                        .text_size(px(t.ui - 0.5)),
                                ),
                        )
                        .child(
                            secondary_btn(
                                t,
                                ("agent-env-save", var_idx),
                                if saving_this {
                                    t.tr("Saving…", "保存中…")
                                } else {
                                    t.setting("agents.key.save")
                                },
                                None,
                                cx,
                                move |this, _, cx| {
                                    if !ready {
                                        return;
                                    }
                                    let val = this
                                        .live_settings
                                        .agents_extra
                                        .controls
                                        .env_drafts
                                        .get(&(save_agent.clone(), save_var.clone()))
                                        .map(|d| d.input.read(cx).value().trim().to_owned())
                                        .unwrap_or_default();
                                    if !val.is_empty() {
                                        this.save_live_agent_env(
                                            &save_agent,
                                            &save_var,
                                            Some(val),
                                            cx,
                                        );
                                    }
                                },
                            )
                            .when(!ready, |el| el.opacity(0.5).cursor_default()),
                        );
                    if variable.set {
                        action_row = action_row.child(
                            ghost_btn(
                                t,
                                ("agent-env-clear", var_idx),
                                t.setting("agents.key.clear"),
                                cx,
                                move |this, _, cx| {
                                    if !env_busy {
                                        this.save_live_agent_env(
                                            &clear_agent,
                                            &clear_var,
                                            None,
                                            cx,
                                        );
                                    }
                                },
                            )
                            .when(env_busy, |el| el.opacity(0.5).cursor_default()),
                        );
                    }
                    var_block = var_block.child(action_row);
                }
                if let Some(err) = env_err {
                    var_block = var_block.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("danger"))
                            .child(SharedString::from(err)),
                    );
                }
                environment = environment.child(var_block);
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
    if can_clear && !pending {
        let id = agent.id.clone();
        controls = controls.child(
            danger_btn(
                t,
                "btn-agent-clear-credentials",
                if clearing {
                    t.tr("Clearing…", "正在清除…")
                } else {
                    t.tr(
                        "Clear local expired credentials & sign in again",
                        "清除本地过期凭据并重新登录",
                    )
                },
                false,
                cx,
                move |this, _, cx| {
                    if !clearing {
                        this.clear_live_agent_credentials(&id, cx);
                    }
                },
            )
            .when(busy, |el| el.opacity(0.5).cursor_default()),
        );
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
    if credential_expired || credentials_cleared {
        let note = if credentials_cleared {
            if t.zh {
                format!("已清除 {} 的本地过期凭据，请重新登录。", agent.name)
            } else {
                format!(
                    "Cleared local expired credentials for {}. Sign in again to continue.",
                    agent.name
                )
            }
        } else if t.zh {
            format!("{} 当前登录凭据已过期（401）。", agent.name)
        } else {
            format!("{} sign-in credentials expired (401).", agent.name)
        };
        let post_clear_term = controls_state
            .post_clear_terminal
            .as_ref()
            .filter(|(id, _)| id == &agent.id)
            .cloned();
        card = card.child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .px(px(16.))
                .py(px(10.))
                .when(!first, |el| {
                    el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .text_color(if credentials_cleared {
                            t.c("shell-muted")
                        } else {
                            t.c("danger")
                        })
                        .child(SharedString::from(note)),
                )
                .when_some(post_clear_term, |el, (term_id, term_key)| {
                    el.child(primary_btn(
                        t,
                        "btn-post-clear-terminal",
                        t.tr("Open sign-in terminal", "打开登录终端"),
                        Some("ComputerTerminal01Icon"),
                        cx,
                        move |this, window, cx| {
                            this.live_settings.agents_extra.controls.post_clear_terminal = None;
                            this.open_agent_login_terminal(&term_id, &term_key, window, cx);
                        },
                    ))
                }),
        );
        first = false;
    }
    if agent.shares_sign_in || panel.is_some_and(|p| p.shares_sign_in) {
        let shared_state = controls_state.shared_account.get(&agent.id);
        let check_id = agent.id.clone();
        let (desc, action_row) = match shared_state {
            Some(LiveSharedAccountState::Detected(account)) => {
                let accept_id = agent.id.clone();
                let accept_acct = account.clone();
                let desc = if t.zh {
                    format!("检测到外部应用已将共享登录切换为 {account}。")
                } else {
                    format!("An external app switched the shared sign-in to {account}.")
                };
                (
                    desc,
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(primary_btn(
                            t,
                            "btn-accept-shared-account",
                            t.tr("Continue with this account", "使用此账号继续"),
                            None,
                            cx,
                            move |this, _, cx| {
                                this.check_live_shared_account(&accept_id, Some(&accept_acct), cx);
                            },
                        ))
                        .child(secondary_btn(
                            t,
                            "btn-recheck-shared-account",
                            t.tr("Check again", "重新检测"),
                            None,
                            cx,
                            move |this, _, cx| {
                                this.check_live_shared_account(&check_id, None, cx);
                            },
                        )),
                )
            }
            Some(LiveSharedAccountState::Clear) => (
                t.tr(
                    "Shared sign-in matches the account Kettu expects.",
                    "共享登录账号与当前一致。",
                )
                .to_owned(),
                row().child(secondary_btn(
                    t,
                    "btn-check-shared-account",
                    t.tr("Check shared account", "检测共享账号"),
                    None,
                    cx,
                    move |this, _, cx| this.check_live_shared_account(&check_id, None, cx),
                )),
            ),
            Some(LiveSharedAccountState::Error(err)) => (
                err.clone(),
                row().child(secondary_btn(
                    t,
                    "btn-check-shared-account",
                    t.tr("Retry check", "重新检测"),
                    None,
                    cx,
                    move |this, _, cx| this.check_live_shared_account(&check_id, None, cx),
                )),
            ),
            Some(LiveSharedAccountState::Checking) => (
                t.tr("Checking shared sign-in…", "正在检测共享登录状态…")
                    .to_owned(),
                row().child(
                    secondary_btn(
                        t,
                        "btn-check-shared-account",
                        t.tr("Checking…", "检测中…"),
                        None,
                        cx,
                        |_, _, _| {},
                    )
                    .opacity(0.5),
                ),
            ),
            None => (
                t.tr(
                    "This agent shares its sign-in with the vendor’s own app.",
                    "该智能体与厂商自带应用共享登录凭据。",
                )
                .to_owned(),
                row().child(secondary_btn(
                    t,
                    "btn-check-shared-account",
                    t.tr("Check shared account", "检测共享账号"),
                    None,
                    cx,
                    move |this, _, cx| {
                        this.check_live_shared_account(&check_id, None, cx);
                    },
                )),
            ),
        };
        card = card.child(setting_row(
            t,
            "agent-detail-shared-account",
            state,
            first,
            t.tr("Shared sign-in", "共享登录检测"),
            Some(&desc),
            action_row,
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
