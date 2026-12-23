//! GPUI modal dialog for live session handoff (switch agent), local &
//! cross-host delegation, and native conversation branches (Pi).
use super::{
    ActionKind, DelegateTarget, HandoffSnapshot, HandoffTab, State, SwitchBackgroundConfirm,
    SwitchTarget,
    branch_bar::{self, BranchTreeSpec},
    cross_host::{self, DelegateScope},
    error_label, session_bindable,
};
use crate::{
    Workbench,
    host::live,
    sidebar::agent_mark_color,
    ui::{Theme, col, dialog_shadow, icon, row, scrollbar},
};
use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, KeyDownEvent, MouseButton, Role, Stateful, div,
    prelude::*, px,
};
use gpui_component::input::Textarea;

pub(super) fn render(this: &Workbench, w: f32, h: f32, cx: &mut Context<Workbench>) -> AnyElement {
    let t = this.theme;
    let dialog_w = (w - 32.).clamp(320., 560.);
    let dialog_h = (h * 0.84).clamp(320., 640.);
    let narrow = dialog_w < 430.;
    let state = &this.live_handoff;
    let title = t.tr("Handoff & branches", "会话交接与分支");

    let body: AnyElement = if this.live.is_none() {
        notice_panel(
            "InformationCircleIcon",
            t.c("text-disabled"),
            t.tr(
                "Handoff is only available in local service mode.",
                "会话交接与分支仅在本机服务模式下可用。",
            ),
            None,
            false,
            t,
            cx,
        )
    } else if !this.services_ready() {
        let error = this.live.as_ref().and_then(|l| l.error.as_deref());
        notice_panel(
            if error.is_some() {
                "Alert02Icon"
            } else {
                "Clock01Icon"
            },
            t.c(if error.is_some() {
                "danger"
            } else {
                "text-disabled"
            }),
            live::label(error.unwrap_or("connecting"), t),
            None,
            false,
            t,
            cx,
        )
    } else if this
        .sessions
        .get(this.active)
        .is_none_or(|session| !session_bindable(session))
    {
        notice_panel(
            "AlertCircleIcon",
            t.c("tone-amber"),
            t.tr(
                "Open a saved, active session before handing off.",
                "请先打开已保存且未归档的活动会话后再交接或委派。",
            ),
            Some(t.tr(
                "Draft or archived sessions cannot start handoffs, delegations, or branch switches.",
                "草稿或已归档会话无法执行交接、委派或分支切换。",
            )),
            false,
            t,
            cx,
        )
    } else if state.snapshot.is_none() && state.load_error.is_some() {
        let code = state.load_error.as_deref().unwrap_or("request_failed");
        notice_panel(
            "Alert02Icon",
            t.c("danger"),
            t.tr(
                "Couldn't load handoff options from the local host.",
                "无法从本机服务加载交接与分支选项。",
            ),
            Some(error_label(code, t)),
            true,
            t,
            cx,
        )
    } else if let Some(snap) = &state.snapshot {
        render_loaded(this, state, snap, narrow, t, cx)
    } else {
        notice_panel(
            "Clock01Icon",
            t.c("text-disabled"),
            t.tr(
                "Loading available agents and branches…",
                "正在读取可用智能体与会话分支…",
            ),
            None,
            false,
            t,
            cx,
        )
    };

    col()
        .id("handoff-dialog")
        .role(Role::Dialog)
        .aria_label(title)
        .relative()
        .w(px(dialog_w))
        .max_h(px(dialog_h))
        .p(px(18.))
        .gap(px(12.))
        .bg(t.c("shell-card"))
        .text_color(t.c("shell-ink"))
        .text_size(px(t.ui))
        .rounded(px(12.))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(dialog_shadow(t))
        .overflow_hidden()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if crate::keys::is_ime_preedit(&event.keystroke) || this.is_handoff_composing(cx) {
                return;
            }
            if event.keystroke.key == "escape" {
                window.prevent_default();
                cx.stop_propagation();
                if this.live_handoff.confirm.is_some() && this.live_handoff.action_pending.is_none()
                {
                    this.cancel_handoff_confirm(cx);
                } else {
                    this.dismiss(window, cx);
                }
            }
        }))
        .child(render_header(this, state, title, t, cx))
        .child(body)
        .into_any_element()
}

fn render_header(
    this: &Workbench,
    state: &State,
    title: &'static str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let busy = state.loading || state.action_pending.is_some();
    let can_refresh = this.live.is_some()
        && this.services_ready()
        && !busy
        && this
            .sessions
            .get(this.active)
            .is_some_and(|s| session_bindable(s) && s.live.current());
    let current_mark = state
        .snapshot
        .as_ref()
        .map(|snap| live::mark(&snap.session.agent_id));
    let subtitle = state.snapshot.as_ref().map(|snap| {
        let name = snap
            .session
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| t.tr("Current session", "当前会话"));
        if t.zh {
            format!("{name} · 当前智能体：{}", snap.session.agent_name)
        } else {
            format!("{name} · Current agent: {}", snap.session.agent_name)
        }
    });

    row()
        .flex_shrink_0()
        .w_full()
        .justify_between()
        .items_start()
        .gap(px(8.))
        .child(
            col()
                .min_w_0()
                .flex_1()
                .gap(px(2.))
                .child(
                    row()
                        .gap(px(7.))
                        .child(icon(
                            current_mark.unwrap_or("GitCompareIcon"),
                            16.,
                            current_mark
                                .map(|m| agent_mark_color(m, t))
                                .unwrap_or_else(|| t.c("text-secondary")),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(t.ui + 2.))
                                .child(title),
                        ),
                )
                .when_some(subtitle, |c, text| {
                    c.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("text-tertiary"))
                            .child(text),
                    )
                }),
        )
        .child(
            row()
                .gap(px(4.))
                .flex_shrink_0()
                .child(
                    icon_button(
                        "handoff-refresh",
                        "RefreshIcon",
                        t.tr("Refresh", "刷新"),
                        !can_refresh,
                        t,
                    )
                    .when(can_refresh, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.request_handoff_inspect(cx);
                        }))
                    }),
                )
                .child(
                    icon_button(
                        "handoff-close",
                        "Cancel01Icon",
                        t.tr("Close", "关闭"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                ),
        )
}

fn render_loaded(
    this: &Workbench,
    state: &State,
    snap: &HandoffSnapshot,
    narrow: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let mut content = col()
        .id("handoff-scroll")
        .w_full()
        .min_h_0()
        .flex_1()
        .gap(px(12.))
        .overflow_y_scroll()
        .track_scroll(&state.scroll);

    if let Some(code) = state.action_error.as_deref() {
        content = content.child(banner(
            "Alert02Icon",
            t.c("danger"),
            t.c("bg-subtle"),
            t.c("danger"),
            error_label(code, t),
            t,
        ));
    }

    if let Some(plan) = &state.confirm {
        content = content.child(render_confirm_card(state, plan, t, cx));
    } else {
        match state.tab {
            HandoffTab::SwitchAgent => {
                content = content.child(render_switch_tab(this, state, snap, narrow, t, cx));
            }
            HandoffTab::Delegate => {
                content = content.child(render_delegate_tab(this, state, snap, narrow, t, cx));
            }
            HandoffTab::Branches => {
                content = content.child(render_branches_tab(this, state, snap, t, cx));
            }
        }
    }

    col()
        .min_h_0()
        .flex_1()
        .w_full()
        .gap(px(12.))
        .child(render_tabs(state, snap, narrow, t, cx))
        .child(
            col()
                .relative()
                .min_h_0()
                .flex_1()
                .w_full()
                .child(content)
                .child(scrollbar("handoff-bar", &state.scroll, t)),
        )
        .into_any_element()
}

fn render_tabs(
    state: &State,
    snap: &HandoffSnapshot,
    narrow: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let busy = state.action_pending.is_some();
    let branches_label = if snap.branches.supported && snap.branches.branch_count > 0 {
        if t.zh {
            format!("分支 ({})", snap.branches.branch_count)
        } else {
            format!("Branches ({})", snap.branches.branch_count)
        }
    } else {
        t.tr("Branches", "会话分支").to_owned()
    };

    let tabs = [
        (
            HandoffTab::SwitchAgent,
            "handoff-tab-switch",
            "GitCompareIcon",
            if narrow {
                t.tr("Switch", "切换")
            } else {
                t.tr("Switch agent", "切换智能体")
            }
            .to_owned(),
        ),
        (
            HandoffTab::Delegate,
            "handoff-tab-delegate",
            "Share08Icon",
            if narrow {
                t.tr("Delegate", "委派")
            } else {
                t.tr("Delegate", "委派子会话")
            }
            .to_owned(),
        ),
        (
            HandoffTab::Branches,
            "handoff-tab-branches",
            "GitBranchIcon",
            branches_label,
        ),
    ];

    let mut bar = row()
        .flex_shrink_0()
        .w_full()
        .p(px(3.))
        .gap(px(4.))
        .rounded(px(9.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"));

    for (tab, id, glyph, label) in tabs {
        let active = state.tab == tab;
        bar = bar.child(
            row()
                .id(id)
                .role(Role::Tab)
                .aria_label(label.clone())
                .aria_selected(active)
                .flex_1()
                .min_w_0()
                .h(px(28.))
                .px(px(8.))
                .gap(px(6.))
                .justify_center()
                .rounded(px(6.))
                .text_size(px(t.ui - 0.5))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    t.c("text-primary")
                } else {
                    t.c("text-secondary")
                })
                .when(active, |d| {
                    d.bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                })
                .when(!active && !busy, |d| {
                    d.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
                })
                .when(!busy, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        this.set_handoff_tab(tab, cx);
                    }))
                })
                .child(icon(
                    glyph,
                    13.5,
                    if active {
                        t.c("text-primary")
                    } else {
                        t.c("text-tertiary")
                    },
                ))
                .child(div().min_w_0().truncate().child(label)),
        );
    }
    bar
}

fn render_switch_tab(
    this: &Workbench,
    state: &State,
    snap: &HandoffSnapshot,
    narrow: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut wrap = col().w_full().gap(px(10.));
    wrap = wrap.child(
        div()
            .text_size(px(t.ui - 1.))
            .text_color(t.c("text-tertiary"))
            .child(t.tr(
                "Hand this session over to another local agent for the next turn. Permissions and external model routing remain unchanged.",
                "将当前会话交接给另一个本机智能体继续下一轮对话；原有权限边界与外部模型路由保持不变。",
            )),
    );

    if snap.session.has_background_work {
        wrap = wrap.child(banner(
            "AlertCircleIcon",
            t.c("tone-amber"),
            t.c("tray-warn-bg"),
            t.c("tone-amber-edge"),
            t.tr(
                "Background work is still active in this session. Switching agents will stop it.",
                "当前会话仍有后台任务在运行，切换智能体时会停止这些后台任务。",
            ),
            t,
        ));
    }

    if !snap.session.idle {
        wrap = wrap.child(banner(
            "AlertCircleIcon",
            t.c("tone-amber"),
            t.c("tray-warn-bg"),
            t.c("tone-amber-edge"),
            t.tr(
                "Wait for this session to become idle before switching agents.",
                "请等待当前会话静止后再切换智能体。",
            ),
            t,
        ));
    }

    if snap.session.rewound {
        wrap = wrap.child(banner(
            "AlertCircleIcon",
            t.c("tone-amber"),
            t.c("tray-warn-bg"),
            t.c("tone-amber-edge"),
            t.tr(
                "Switching agents is disabled while this session has a pending rewind.",
                "会话处于回退待继续状态时无法切换智能体。",
            ),
            t,
        ));
    }

    if snap.switch_agent.targets.is_empty() {
        let msg = match snap.switch_agent.reason.as_deref() {
            Some("subagent") => t.tr(
                "Subagent sessions cannot switch agents.",
                "子智能体会话不支持切换智能体。",
            ),
            Some("rewound") => t.tr(
                "Resolve the pending rewind before switching agents.",
                "请先处理会话回退后再切换智能体。",
            ),
            Some("busy") => t.tr(
                "Wait for this session to become idle before switching agents.",
                "请等待当前会话静止后再切换智能体。",
            ),
            _ => t.tr(
                "No other local agents are available to take over this session.",
                "暂无其他可用的本机智能体可接管此会话。",
            ),
        };
        return wrap.child(inline_empty(msg, t));
    }

    let mut list = col().w_full().gap(px(5.));
    for (idx, target) in snap.switch_agent.targets.iter().enumerate() {
        list = list.child(switch_target_row(state, target, idx, t, cx));
    }
    wrap = wrap.child(list);

    let summarize = state.summarize;
    let summarize_label = t.tr(
        "Summarize prior conversation before switching",
        "切换前先总结已有对话上下文",
    );
    wrap = wrap.child(
        row()
            .id("handoff-summarize-toggle")
            .role(Role::CheckBox)
            .aria_label(summarize_label)
            .aria_toggled(summarize.into())
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .gap(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_handoff_summarize(cx)))
            .child(icon(
                if summarize {
                    "CheckmarkCircle02Icon"
                } else {
                    "InformationCircleIcon"
                },
                14.5,
                if summarize {
                    t.c("control-on")
                } else {
                    t.c("text-tertiary")
                },
            ))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("text-secondary"))
                    .child(summarize_label),
            ),
    );

    let selected_target = state.selected_switch_agent.as_deref().and_then(|id| {
        snap.switch_agent
            .targets
            .iter()
            .find(|t| t.id == id && t.selectable())
    });
    let can_submit = snap.switch_agent.can_switch
        && selected_target.is_some()
        && !state.current_draft().trim().is_empty()
        && state.action_pending.is_none();
    let submitting = matches!(
        state.action_pending.as_ref(),
        Some(p) if p.kind == ActionKind::SwitchAgent
    );
    let cta = if submitting {
        t.tr("Switching…", "正在切换…").to_owned()
    } else if snap.session.has_background_work {
        t.tr("Review handoff", "预览并确认交接").to_owned()
    } else if let Some(target) = selected_target {
        if t.zh {
            format!("切换给 {}", target.name)
        } else {
            format!("Switch to {}", target.name)
        }
    } else {
        t.tr("Switch agent", "切换智能体").to_owned()
    };

    wrap = wrap.child(render_message_editor(
        this,
        MessageEditorSpec {
            label: t.tr("First message for the new agent", "发给新智能体的首条指令"),
            cta,
            can_submit,
            narrow,
            action: MessageEditorAction::SwitchAgent,
        },
        cx,
    ));

    wrap
}

fn switch_target_row(
    state: &State,
    target: &SwitchTarget,
    idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let selectable = target.selectable();
    let selected = selectable && state.selected_switch_agent.as_deref() == Some(target.id.as_str());
    let badge = match target.state.as_str() {
        "available" => (t.tr("Ready", "就绪"), t.c("text-tertiary")),
        "unchecked" => (t.tr("Available", "可用"), t.c("text-tertiary")),
        "auth_required" => (t.tr("Sign in required", "需先登录"), t.c("tone-amber")),
        _ => (t.tr("Unavailable", "不可用"), t.c("danger")),
    };
    let mark = live::mark(&target.id);
    let target_id = target.id.clone();

    row()
        .id(("handoff-switch-target", idx))
        .role(Role::RadioButton)
        .aria_label(target.name.clone())
        .aria_toggled(selected.into())
        .w_full()
        .min_h(px(38.))
        .px(px(10.))
        .py(px(6.))
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(if selected {
            t.c("control-on")
        } else {
            t.c("border-subtle")
        })
        .bg(if selected {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .when(!selectable, |d| d.opacity(0.55))
        .when(selectable, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_handoff_agent(target_id.clone(), cx);
                }))
        })
        .child(icon(mark, 16., agent_mark_color(mark, t)))
        .child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(target.name.clone()),
                )
                .when(target.harness_name != target.name, |c| {
                    c.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("text-tertiary"))
                            .child(target.harness_name.clone()),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(t.ui - 1.5))
                .text_color(badge.1)
                .child(badge.0),
        )
        .when(selected, |d| {
            d.child(icon("Tick02Icon", 14., t.c("control-on")))
        })
}

fn render_delegate_tab(
    this: &Workbench,
    state: &State,
    snap: &HandoffSnapshot,
    narrow: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let busy = state.action_pending.is_some();
    let menu_state = this.cross_host_delegation_menu_state(this.active);
    let online_hosts = snap
        .cross_host
        .hosts
        .iter()
        .filter(|h| h.selectable)
        .count()
        .max(menu_state.online_count);
    let cross_host_label = if online_hosts > 0 {
        if t.zh {
            format!("其他电脑 ({online_hosts} 在线)")
        } else {
            format!("Another computer ({online_hosts} online)")
        }
    } else if menu_state.all_offline {
        t.tr("Another computer (offline)", "其他电脑（离线）")
            .to_owned()
    } else {
        t.tr("Another computer", "其他电脑").to_owned()
    };

    let scope_bar = row()
        .w_full()
        .p(px(3.))
        .gap(px(4.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .child(scope_button(
            "handoff-delegate-scope-local",
            "Share08Icon",
            t.tr("This computer", "本机同项目").to_owned(),
            state.cross_host.scope == DelegateScope::Local,
            busy,
            t,
            cx.listener(|this, _, _, cx| {
                this.set_delegate_scope(DelegateScope::Local, cx);
            }),
        ))
        .child(scope_button(
            "handoff-delegate-scope-remote",
            "ComputerIcon",
            cross_host_label,
            state.cross_host.scope == DelegateScope::CrossHost,
            busy,
            t,
            cx.listener(|this, _, _, cx| {
                this.set_delegate_scope(DelegateScope::CrossHost, cx);
            }),
        ));

    if state.cross_host.scope == DelegateScope::CrossHost {
        return col().w_full().gap(px(10.)).child(scope_bar).child(
            cross_host::render_cross_host_panel(this, snap, narrow, t, cx),
        );
    }

    let mut wrap = col().w_full().gap(px(10.)).child(scope_bar);
    wrap = wrap.child(
        div()
            .text_size(px(t.ui - 1.))
            .text_color(t.c("text-tertiary"))
            .child(t.tr(
                "Start a delegated child session in the same project. Permission ceiling is inherited automatically by the host.",
                "在当前项目下启动委派子会话，权限上限由本机服务自动继承并校验，完成后向当前会话回报。",
            )),
    );

    if menu_state.visible {
        let active_id = this.active;
        let hint = if menu_state.all_offline {
            t.tr("No paired computers online", "暂无在线的已配对电脑")
        } else {
            t.tr(
                "Delegate to another paired computer…",
                "派发到其他已配对电脑…",
            )
        };
        wrap = wrap.child(
            row()
                .id("handoff-open-cross-host-shortcut")
                .role(Role::Button)
                .aria_label(hint)
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .gap(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .when(menu_state.disabled || busy, |d| d.opacity(0.55))
                .when(!menu_state.disabled && !busy, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_cross_host_delegation(active_id, window, cx);
                        }))
                })
                .child(icon("ComputerIcon", 14.5, t.c("text-secondary")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(hint),
                )
                .when(!menu_state.disabled, |r| {
                    r.child(icon("ArrowUpRight01Icon", 13., t.c("text-tertiary")))
                }),
        );
    }

    if let Some(err) = snap.delegate.error.as_deref() {
        return wrap
            .child(banner(
                "Alert02Icon",
                t.c("danger"),
                t.c("bg-subtle"),
                t.c("danger"),
                error_label(err, t),
                t,
            ))
            .child(retry_row(t, cx));
    }

    if !snap.session.idle {
        wrap = wrap.child(banner(
            "AlertCircleIcon",
            t.c("tone-amber"),
            t.c("tray-warn-bg"),
            t.c("tone-amber-edge"),
            t.tr(
                "Wait for this session to become idle before delegating locally.",
                "请等待当前会话静止后再发起本机委派。",
            ),
            t,
        ));
    }

    if snap.session.rewound {
        wrap = wrap.child(banner(
            "AlertCircleIcon",
            t.c("tone-amber"),
            t.c("tray-warn-bg"),
            t.c("tone-amber-edge"),
            t.tr(
                "Delegation is disabled while this session has a pending rewind.",
                "会话处于回退待继续状态时无法发起委派。",
            ),
            t,
        ));
    }

    if !snap.delegate.can_delegate && snap.delegate.targets.is_empty() {
        let reason = match snap.delegate.reason.as_deref() {
            Some("nested_session") => t.tr(
                "Child sessions cannot delegate further. Open the top-level session to delegate.",
                "子会话不支持继续嵌套委派，请返回顶层会话发起委派。",
            ),
            Some("not_user_session") => t.tr(
                "Only user sessions can manually delegate tasks.",
                "仅用户会话支持手动委派任务。",
            ),
            Some("rewound") => t.tr(
                "Resolve the pending rewind before delegating.",
                "请先处理会话回退后再发起委派。",
            ),
            Some("archived") | Some("project_archived") => t.tr(
                "Restore this session and its project before delegating.",
                "请先恢复归档的会话与项目后再委派。",
            ),
            Some("busy") => t.tr(
                "Wait for this session to become idle before delegating.",
                "请等待当前会话静止后再发起委派。",
            ),
            _ => t.tr(
                "Delegation is not supported for this session by the current host.",
                "当前主机能力或会话状态不支持任务委派。",
            ),
        };
        return wrap.child(inline_empty(reason, t));
    }

    if snap.delegate.targets.is_empty() {
        return wrap.child(inline_empty(
            t.tr(
                "No local agents are installed for delegation.",
                "暂无已安装的可委派本机智能体。",
            ),
            t,
        ));
    }

    let mut list = col().w_full().gap(px(5.));
    for (idx, target) in snap.delegate.targets.iter().enumerate() {
        list = list.child(delegate_target_row(state, target, idx, t, cx));
    }
    wrap = wrap.child(list);

    let selected_target = state.selected_delegate_agent.as_deref().and_then(|id| {
        snap.delegate
            .targets
            .iter()
            .find(|t| t.id == id && t.selectable())
    });
    if selected_target.is_some_and(|target| target.inherited_mode_full_access) {
        wrap = wrap.child(banner(
            "AlertCircleIcon",
            t.c("danger"),
            t.c("bg-subtle"),
            t.c("danger"),
            t.tr(
                "The delegated child session inherits Full Access from this session.",
                "受委派子会话将继承当前会话的完全访问权限模式。",
            ),
            t,
        ));
    }

    let can_submit = snap.delegate.can_delegate
        && selected_target.is_some()
        && !state.current_draft().trim().is_empty()
        && state.action_pending.is_none();
    let submitting = matches!(
        state.action_pending.as_ref(),
        Some(p) if p.kind == ActionKind::Delegate
    );
    let cta = if submitting {
        t.tr("Delegating…", "正在委派…").to_owned()
    } else if let Some(target) = selected_target {
        if t.zh {
            format!("委派给 {}", target.name)
        } else {
            format!("Delegate to {}", target.name)
        }
    } else {
        t.tr("Delegate", "发起委派").to_owned()
    };

    wrap = wrap.child(render_message_editor(
        this,
        MessageEditorSpec {
            label: t.tr(
                "Task prompt for the delegated agent",
                "发给受委派智能体的任务说明",
            ),
            cta,
            can_submit,
            narrow,
            action: MessageEditorAction::LocalDelegate,
        },
        cx,
    ));

    wrap
}

fn delegate_target_row(
    state: &State,
    target: &DelegateTarget,
    idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let selectable = target.selectable();
    let selected =
        selectable && state.selected_delegate_agent.as_deref() == Some(target.id.as_str());
    let trailing = match target.status.as_str() {
        "needs_sign_in" => Some((
            t.tr("Sign in required", "需先登录").to_owned(),
            t.c("tone-amber"),
        )),
        "installing" => Some((
            t.tr("Installing…", "正在安装…").to_owned(),
            t.c("text-tertiary"),
        )),
        "failed" => Some((t.tr("Unavailable", "不可用").to_owned(), t.c("danger"))),
        _ => target.inherited_mode_name.clone().map(|name| {
            let color = if target.inherited_mode_full_access {
                t.c("danger")
            } else {
                t.c("text-tertiary")
            };
            (name, color)
        }),
    };
    let mark = live::mark(&target.id);
    let target_id = target.id.clone();

    row()
        .id(("handoff-delegate-target", idx))
        .role(Role::RadioButton)
        .aria_label(target.name.clone())
        .aria_toggled(selected.into())
        .w_full()
        .min_h(px(38.))
        .px(px(10.))
        .py(px(6.))
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(if selected {
            t.c("control-on")
        } else {
            t.c("border-subtle")
        })
        .bg(if selected {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .when(!selectable, |d| d.opacity(0.55))
        .when(selectable, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_handoff_agent(target_id.clone(), cx);
                }))
        })
        .child(icon(mark, 16., agent_mark_color(mark, t)))
        .child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(target.name.clone()),
                        )
                        .when(target.is_current, |r| {
                            r.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(t.ui - 2.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Current", "当前")),
                            )
                        }),
                )
                .when(target.harness_name != target.name, |c| {
                    c.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("text-tertiary"))
                            .child(target.harness_name.clone()),
                    )
                }),
        )
        .when_some(trailing, |r, (text, color)| {
            r.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(t.ui - 1.5))
                    .text_color(color)
                    .child(text),
            )
        })
        .when(selected, |d| {
            d.child(icon("Tick02Icon", 14., t.c("control-on")))
        })
}

fn scope_button(
    id: &'static str,
    glyph: &'static str,
    label: String,
    active: bool,
    busy: bool,
    t: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Tab)
        .aria_label(label.clone())
        .aria_selected(active)
        .flex_1()
        .min_w_0()
        .h(px(26.))
        .px(px(8.))
        .gap(px(6.))
        .justify_center()
        .rounded(px(6.))
        .text_size(px(t.ui - 1.))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if active {
            t.c("text-primary")
        } else {
            t.c("text-secondary")
        })
        .when(active, |d| {
            d.bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
        })
        .when(!active && !busy, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(on_click)
        })
        .child(icon(
            glyph,
            13.,
            if active {
                t.c("text-primary")
            } else {
                t.c("text-tertiary")
            },
        ))
        .child(div().min_w_0().truncate().child(label))
}

fn render_branches_tab(
    this: &Workbench,
    state: &State,
    snap: &HandoffSnapshot,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let wrap = col().w_full().gap(px(10.));

    if !snap.branches.supported && snap.branches.error.is_none() {
        let msg = if snap.branches.reason.as_deref() == Some("subagent") {
            t.tr(
                "Subagent sessions do not expose native branches.",
                "子智能体会话不支持原生分支切换。",
            )
        } else {
            t.tr(
                "The current agent harness does not support native in-session branches (available for Pi).",
                "当前智能体不支持会话内原生分支（仅支持具备原生分支能力的 Pi 等智能体）。",
            )
        };
        return wrap.child(inline_empty(msg, t));
    }

    let blocked = this
        .sessions
        .get(this.active)
        .and_then(|session| branch_bar::block_reason(session, &snap.branches));
    let switching_id = state.branch_bar.switching_id.as_deref();
    wrap.child(branch_bar::render_branch_tree_list(
        BranchTreeSpec {
            index: this.active,
            branches: &snap.branches,
            blocked,
            switching_id,
            load_error: snap.branches.error.as_deref(),
            id_prefix: "handoff-branch-node",
        },
        t,
        cx,
    ))
}

#[derive(Clone, Copy)]
enum MessageEditorAction {
    SwitchAgent,
    LocalDelegate,
}

struct MessageEditorSpec {
    label: &'static str,
    cta: String,
    can_submit: bool,
    narrow: bool,
    action: MessageEditorAction,
}

fn render_message_editor(
    this: &Workbench,
    spec: MessageEditorSpec,
    cx: &mut Context<Workbench>,
) -> Div {
    let state = &this.live_handoff;
    let t = this.theme;
    let has_composer_draft =
        state.current_draft().trim().is_empty() && !this.composer.value(cx).trim().is_empty();

    let header = row()
        .w_full()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("text-secondary"))
                .child(spec.label),
        )
        .when(has_composer_draft, |r| {
            r.child(
                button(
                    "handoff-use-composer-draft",
                    t.tr("Use composer draft", "载入输入框草稿"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.copy_composer_draft_into_handoff(window, cx);
                })),
            )
        });

    let editor = state.input.as_ref().map(|ent| {
        col()
            .w_full()
            .min_h(px(84.))
            .p(px(6.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-default"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Textarea::new(ent)
                    .appearance(false)
                    .bordered(false)
                    .h(px(76.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-ink")),
            )
    });

    let action = spec.action;
    let footer = row()
        .w_full()
        .when(spec.narrow, |r| r.flex_wrap())
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_size(px(t.ui - 2.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Draft is preserved if you switch tabs or retry.",
                    "切换标签或失败时会自动保留草稿。",
                )),
        )
        .child(
            button("handoff-review-btn", spec.cta, true, !spec.can_submit, t).when(
                spec.can_submit,
                |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| match action {
                        MessageEditorAction::SwitchAgent => this.submit_switch_agent(cx),
                        MessageEditorAction::LocalDelegate => this.submit_local_delegation(cx),
                    }))
                },
            ),
        );

    col()
        .w_full()
        .gap(px(6.))
        .pt(px(4.))
        .child(header)
        .when_some(editor, |c, area| c.child(area))
        .child(footer)
}

fn render_confirm_card(
    state: &State,
    plan: &SwitchBackgroundConfirm,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let busy = state.action_pending.is_some();
    let target_line = if t.zh {
        format!("目标智能体：{}", plan.agent_name)
    } else {
        format!("Target agent: {}", plan.agent_name)
    };
    let impact_line = match (t.zh, plan.summarize) {
        (true, true) => {
            "当前会话仍有后台任务在运行。切换将先总结上下文并由目标智能体接管，同时停止后台任务；权限与外部模型路由不变。"
        }
        (true, false) => {
            "当前会话仍有后台任务在运行。切换将由目标智能体接管并发送下方消息，同时停止后台任务；权限与外部模型路由不变。"
        }
        (false, true) => {
            "Active background work is still running in this session. Switching summarizes prior context and stops background work. Permissions and model routing stay unchanged."
        }
        (false, false) => {
            "Active background work is still running in this session. Switching hands the session to the target agent and stops background work. Permissions and model routing stay unchanged."
        }
    };
    let confirm_label = if matches!(
        state.action_pending.as_ref(),
        Some(p) if p.kind == ActionKind::SwitchAgent
    ) {
        t.tr("Switching…", "正在切换…")
    } else {
        t.tr("Stop background work & switch", "停止后台任务并切换")
    };

    col()
        .w_full()
        .p(px(14.))
        .gap(px(10.))
        .rounded(px(10.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(t.ui + 0.5))
                .child(t.tr(
                    "Stop background work to switch agent?",
                    "停止后台任务并切换智能体？",
                )),
        )
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(target_line),
        )
        .child(
            div()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-secondary"))
                .child(impact_line),
        )
        .child(
            col()
                .w_full()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Message preview", "本次发送内容预览")),
                )
                .child(
                    div()
                        .w_full()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(t.ui - 0.5))
                        .text_color(t.c("text-primary"))
                        .child(plan.text.clone()),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(px(8.))
                .pt(px(2.))
                .child(
                    button(
                        "handoff-confirm-back",
                        t.tr("Back", "返回修改"),
                        false,
                        busy,
                        t,
                    )
                    .when(!busy, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.cancel_handoff_confirm(cx)))
                    }),
                )
                .child(
                    button("handoff-confirm-submit", confirm_label, true, busy, t).when(
                        !busy,
                        |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_handoff_action(cx);
                            }))
                        },
                    ),
                ),
        )
}

fn notice_panel(
    glyph: &'static str,
    color: Hsla,
    title: &'static str,
    detail: Option<&'static str>,
    allow_retry: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    col()
        .w_full()
        .py(px(28.))
        .px(px(16.))
        .gap(px(8.))
        .items_center()
        .justify_center()
        .child(icon(glyph, 22., color))
        .child(
            div()
                .max_w(px(380.))
                .text_center()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(title),
        )
        .when_some(detail, |c, text| {
            c.child(
                div()
                    .max_w(px(380.))
                    .text_center()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("text-tertiary"))
                    .child(text),
            )
        })
        .when(allow_retry, |c| c.child(retry_row(t, cx)))
        .into_any_element()
}

fn retry_row(t: Theme, cx: &mut Context<Workbench>) -> Div {
    row().justify_center().pt(px(4.)).child(
        button("handoff-retry", t.tr("Retry", "重试"), true, false, t).on_click(cx.listener(
            |this, _, _, cx| {
                this.request_handoff_inspect(cx);
            },
        )),
    )
}

fn inline_empty(text: &'static str, t: Theme) -> Div {
    div()
        .w_full()
        .px(px(12.))
        .py(px(18.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .text_center()
        .text_size(px(t.ui - 0.5))
        .text_color(t.c("text-tertiary"))
        .child(text)
}

fn banner(
    glyph: &'static str,
    icon_color: Hsla,
    bg: Hsla,
    border: Hsla,
    text: &'static str,
    t: Theme,
) -> Div {
    row()
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .gap(px(8.))
        .rounded(px(8.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(icon(glyph, 14.5, icon_color))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-primary"))
                .child(text),
        )
}

fn icon_button(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .w(px(26.))
        .h(px(26.))
        .justify_center()
        .rounded(px(6.))
        .when(disabled, |d| d.opacity(0.4))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .tab_stop(true)
                .focusable()
                .hover(|s| s.bg(t.c("bg-hover")))
                .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        })
        .child(icon(glyph, 14., t.c("text-secondary")))
}

fn button(
    id: &'static str,
    label: impl Into<String>,
    primary: bool,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    let label = label.into();
    row()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(28.))
        .px(px(11.))
        .rounded(px(7.))
        .flex_shrink_0()
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(t.ui - 0.5))
        .bg(if primary {
            t.c("control-on")
        } else {
            t.c("bg-surface")
        })
        .border_1()
        .border_color(if primary {
            t.c("control-on")
        } else {
            t.c("border-default")
        })
        .text_color(if primary {
            t.c("hud-ink")
        } else {
            t.c("text-primary")
        })
        .when(disabled, |d| d.opacity(0.45))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .tab_stop(true)
                .focusable()
                .hover(|s| {
                    if primary {
                        s.opacity(0.9)
                    } else {
                        s.bg(t.c("bg-hover"))
                    }
                })
                .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
        })
        .child(label)
}
