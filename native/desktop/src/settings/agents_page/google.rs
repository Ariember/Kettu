//! The Google handoff and callback are separate explicit user actions.
use super::*;
use crate::settings::controls::segmented_small;
use crate::settings_live::{GoogleDialog, GoogleStep};

fn hint(t: Theme, text: &str) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px((t.ui - 1.) * 1.45))
        .text_color(t.c("shell-muted"))
        .child(text.to_owned())
}

pub(super) fn verification(
    this: &Workbench,
    agent: &AgentViewItem,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let t = this.theme;
    let page = &this.live_settings.agents_extra.controls.page;
    let notice = page.models_for(&agent.id)?.verify_account.as_ref()?;
    let google = agent.harness_id == "antigravity";
    let title = t.setting(if google {
        "agents.verifyAccount.antigravityTitle"
    } else {
        "agents.verifyAccount.title"
    });
    let body = t.setting(if !google {
        "agents.verifyAccount.body"
    } else if notice.fallback {
        "agents.verifyAccount.antigravityFallbackBody"
    } else {
        "agents.verifyAccount.antigravityBody"
    });
    let mut actions = row().gap(px(8.)).flex_wrap();
    if page.opening_verification() {
        actions = actions.child(hint(t, t.tr("Opening…", "正在打开…")));
    } else {
        if notice.verify {
            let id = agent.id.clone();
            actions = actions.child(primary_btn(
                t,
                "limit-verify",
                t.setting("agents.verifyAccount.verify"),
                Some("ArrowUpRight01Icon"),
                cx,
                move |this, _, cx| this.open_limit_verification(&id, "verify", cx),
            ));
        }
        if notice.help {
            let id = agent.id.clone();
            actions = actions.child(ghost_btn(
                t,
                "limit-learn-more",
                t.setting("agents.verifyAccount.learnMore"),
                cx,
                move |this, _, cx| this.open_limit_verification(&id, "help", cx),
            ));
        }
    }
    Some(
        card(t, false)
            .mt(px(8.))
            .p(px(12.))
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("settings-warn-ink"))
                    .child(title),
            )
            .child(hint(t, &body.replace('`', "")))
            .child(actions),
    )
}

fn guide(t: Theme, kicker: &str, title: &str) -> Div {
    col()
        .gap(px(3.))
        .min_w_0()
        .flex_1()
        .child(hint(t, kicker).font_weight(FontWeight::MEDIUM))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(title.to_owned()),
        )
}

fn fallback(t: Theme, dialog: &GoogleDialog, cx: &mut Context<Workbench>) -> Div {
    let label = t.setting("agents.antigravity.loginDialog.fallbackToggle");
    let mut content = col().gap(px(8.)).child(
        row().child(
            ghost_btn(t, "google-terminal", label, cx, |this, _, cx| {
                if let Some(state) = &mut this.live_settings.agents_extra.google {
                    state.expanded = !state.expanded;
                    cx.notify();
                }
            })
            .child(crate::ui::chevron_down_up(
                "google-terminal-chev",
                dialog.expanded,
                14.,
                t.c("shell-muted"),
                t,
            )),
        ),
    );
    if dialog.expanded {
        let shells = [
            (
                "posix",
                t.setting("agents.antigravity.loginDialog.shellPosix"),
            ),
            (
                "powershell",
                t.setting("agents.antigravity.loginDialog.shellPowerShell"),
            ),
            ("cmd", t.setting("agents.antigravity.loginDialog.shellCmd")),
        ]
        .into_iter()
        .filter(|(id, _)| dialog.auth.fallback.contains_key(*id))
        .collect::<Vec<_>>();
        let switch = segmented_small(
            t,
            "google-fallback-shell",
            dialog.shell,
            &shells,
            cx,
            |this, shell, _, cx| {
                if let Some(state) = &mut this.live_settings.agents_extra.google
                    && state.pending.is_none()
                {
                    state.shell = shell;
                    cx.notify();
                }
            },
        );
        let terminal = secondary_btn(
            t,
            "google-fallback-open",
            t.setting("agents.antigravity.loginDialog.openInTerminal"),
            Some("ComputerTerminal01Icon"),
            cx,
            |this, window, cx| this.google_step(GoogleStep::Terminal, window, cx),
        );
        let copy = secondary_btn(
            t,
            "google-fallback-copy",
            t.tr("Copy command", "复制命令"),
            Some("Copy01Icon"),
            cx,
            |this, _, cx| {
                if let Some(state) = &this.live_settings.agents_extra.google
                    && state.pending.is_none()
                    && let Some(key) = state.auth.fallback.get(state.shell)
                {
                    let id = state.agent_id.clone();
                    let request =
                        json!({"action":"agentCopySignIn","agentId":id,"key":key,"confirmed":true});
                    this.run_live_agent_action_for("copySignIn", Some(id), request, cx);
                }
            },
        );
        content = content.child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(switch)
                .child(terminal)
                .child(copy),
        );
    }
    content
}

impl Workbench {
    pub(crate) fn cycle_google_login(
        &self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = &self.live_settings.agents_extra.google else {
            return false;
        };
        if backward {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        if !dialog.focus.contains_focused(window, cx) {
            dialog.focus.focus(window, cx);
            window.focus_next(cx);
        }
        true
    }

    pub(crate) fn google_login_dialog(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let state = self.live_settings.agents_extra.google.as_ref()?;
        let t = self.theme;
        let busy = state.pending.is_some();
        let starting = state
            .pending
            .is_some_and(|(_, step)| matches!(step, GoogleStep::Start | GoogleStep::Restart));
        let spinner = state
            .pending
            .is_some_and(|(_, step)| step == GoogleStep::Finish);
        let value = state.input.read(cx).value();
        let valid = !value.trim().is_empty();
        let title = t
            .setting("agents.antigravity.loginDialog.title")
            .replace("{{name}}", &state.name);
        let title_line = row()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(t.ui + 3.))
                    .child(title.clone()),
            )
            .when(state.isolated, |el| {
                el.child(status_pill(
                    t,
                    PillTone::Success,
                    t.setting("agents.antigravity.isolationBadgeShort"),
                ))
            });
        let desc = t.setting(if state.isolated {
            "agents.antigravity.loginDialog.descriptionIsolated"
        } else {
            "agents.antigravity.loginDialog.descriptionDefault"
        });
        let head = row()
            .items_start()
            .gap(px(10.))
            .px(px(18.))
            .pt(px(18.))
            .pb(px(12.))
            .child(agent_mark(&state.agent_id, 36., t))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(4.))
                    .child(title_line)
                    .child(hint(t, desc)),
            )
            .child(
                ghost_btn(t, "google-dialog-close", "", cx, |this, window, cx| {
                    this.close_google_login(true, window, cx)
                })
                .aria_label(t.tr("Close", "关闭"))
                .child(icon("Cancel01Icon", 16., t.c("shell-muted"))),
            );
        let mut body = col()
            .id("google-dialog-body")
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(16.))
            .px(px(18.))
            .py(px(10.));
        let restart = ghost_btn(
            t,
            "google-restart",
            t.setting("agents.antigravity.loginDialog.restartLink"),
            cx,
            |this, window, cx| this.google_step(GoogleStep::Restart, window, cx),
        )
        .when(busy, |s| s.opacity(0.5).cursor_default());
        if starting {
            body = body.child(guide(
                t,
                t.setting("agents.antigravity.loginDialog.starting"),
                if state.isolated {
                    t.setting("agents.antigravity.loginDialog.startingHint")
                } else {
                    ""
                },
            ));
        } else if let Some(origin) = &state.origin {
            let open_label = t.setting("agents.antigravity.loginDialog.openBrowser");
            let button = if state.opened || valid {
                secondary_btn(
                    t,
                    "google-open",
                    open_label,
                    Some("ArrowUpRight01Icon"),
                    cx,
                    |this, window, cx| this.google_step(GoogleStep::Open, window, cx),
                )
            } else {
                primary_btn(
                    t,
                    "google-open",
                    open_label,
                    Some("ArrowUpRight01Icon"),
                    cx,
                    |this, window, cx| this.google_step(GoogleStep::Open, window, cx),
                )
            };
            let first = t.setting(if state.opened {
                "agents.antigravity.loginDialog.step1KickerDone"
            } else {
                "agents.antigravity.loginDialog.step1Kicker"
            });
            let copy_label = t.setting(if state.copied {
                "agents.antigravity.loginDialog.copied"
            } else {
                "agents.antigravity.loginDialog.copyLink"
            });
            let address = row()
                .px(px(9.))
                .py(px(4.))
                .gap(px(6.))
                .rounded(px(8.))
                .bg(t.c("shell-hover"))
                .child(icon("SquareLock02Icon", 13., t.c("shell-muted")))
                .child(div().flex_1().min_w_0().truncate().child(origin.clone()))
                .child(ghost_btn(
                    t,
                    "google-copy",
                    copy_label,
                    cx,
                    |this, window, cx| this.google_step(GoogleStep::Copy, window, cx),
                ))
                .child(restart);
            body = body.child(
                col()
                    .gap(px(9.))
                    .child(
                        row()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(guide(
                                t,
                                first,
                                t.setting("agents.antigravity.loginDialog.step1Title"),
                            ))
                            .child(button),
                    )
                    .child(address),
            );
            let badge = t.setting(if valid {
                "agents.antigravity.loginDialog.codeRecognized"
            } else {
                "agents.antigravity.loginDialog.stdinBadge"
            });
            let code = row()
                .h(px(36.))
                .gap(px(8.))
                .px(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c(if valid { "success" } else { "border-default" }))
                .child(icon("Key01Icon", 14., t.c("shell-muted")))
                .child(
                    div().min_w_0().flex_1().child(
                        Input::new(&state.input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .w_full()
                            .px_0()
                            .py_0()
                            .text_size(px(t.ui)),
                    ),
                )
                .when(valid, |el| {
                    el.child(icon("Tick02Icon", 14., t.c("success")))
                });
            body = body.child(
                col()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(guide(
                                t,
                                t.setting("agents.antigravity.loginDialog.step2Kicker"),
                                t.setting("agents.antigravity.loginDialog.step2Title"),
                            ))
                            .child(status_pill(
                                t,
                                if valid {
                                    PillTone::Success
                                } else {
                                    PillTone::Neutral
                                },
                                badge,
                            )),
                    )
                    .child(code)
                    .child(hint(
                        t,
                        t.setting("agents.antigravity.loginDialog.step2Hint"),
                    )),
            );
        } else {
            body = body.child(
                row()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(
                        hint(
                            t,
                            t.setting("agents.antigravity.loginDialog.startFailedTitle"),
                        )
                        .text_color(t.c("danger")),
                    )
                    .child(restart),
            );
        }
        if !state.auth.fallback.is_empty() {
            body = body.child(fallback(t, state, cx));
        }
        if let Some(error) = &state.error {
            body = body.child(hint(t, error).text_color(t.c("danger")));
        }
        let can_submit = state.origin.is_some() && valid && !busy;
        let submit = primary_btn(
            t,
            "google-login-submit",
            if spinner {
                t.tr("Signing in…", "正在登录…")
            } else {
                t.setting("agents.antigravity.loginDialog.submit")
            },
            None,
            cx,
            |this, window, cx| this.google_step(GoogleStep::Finish, window, cx),
        )
        .when(!can_submit, |el| el.opacity(0.5).cursor_default());
        let cancel = secondary_btn(
            t,
            "google-login-cancel",
            t.tr("Cancel", "取消"),
            None,
            cx,
            |this, window, cx| this.close_google_login(true, window, cx),
        );
        let foot = row()
            .px(px(18.))
            .py(px(14.))
            .gap(px(8.))
            .flex_wrap()
            .child(icon("SquareLock02Icon", 13., t.c("shell-muted")))
            .child(
                hint(
                    t,
                    t.setting(if state.isolated {
                        "agents.antigravity.isolationBadgeShort"
                    } else {
                        "agents.antigravity.loginDialog.footerDefault"
                    }),
                )
                .min_w_0()
                .flex_1()
                .truncate(),
            )
            .child(cancel)
            .child(submit);
        let dialog = col()
            .id("google-login-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .track_focus(&state.focus)
            .w(px((width - 32.).clamp(240., 552.)))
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
                        .id("google-login-backdrop")
                        .absolute()
                        .inset_0()
                        .rounded(px(16.))
                        .bg(gpui::black().opacity(0.26))
                        .occlude()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_google_login(true, window, cx)
                        })),
                )
                .child(dialog),
        )
    }
}
