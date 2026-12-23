//! Native harness providers (`status.providers` with `agents.providerAction`),
//! read-only `status.modelProviders`, and `status.balance` cards for Settings > Agents.
use super::*;
use crate::settings_live::{LiveAgentPanel, LiveProviderBalance};

fn format_balance(b: &LiveProviderBalance) -> String {
    if b.currency.eq_ignore_ascii_case("USD") {
        format!("${:.2}", b.amount)
    } else if b.currency.eq_ignore_ascii_case("CNY") {
        format!("¥{:.2}", b.amount)
    } else {
        format!("{:.2} {}", b.amount, b.currency)
    }
}

pub(super) fn render(
    this: &Workbench,
    agent: &AgentViewItem,
    panel: &LiveAgentPanel,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let t = this.theme;
    let controls = &this.live_settings.agents_extra.controls;
    let busy = controls.provider_action_token.is_some();
    let mut section = col().gap(px(10.));
    let mut has_any = false;

    if let Some(providers) = &panel.providers {
        has_any = true;
        let mut list = card(t, false);
        if providers.is_empty() {
            list = list.child(
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("No providers configured yet.", "暂未配置提供商。")),
            );
        }
        for (p_idx, provider) in providers.iter().enumerate() {
            let methods: String = provider
                .methods
                .iter()
                .map(|m| m.label.as_str())
                .collect::<Vec<_>>()
                .join(" · ");
            let mut header_actions = row().gap(px(6.)).flex_wrap();
            if let Some(login_key) = provider.login_key.clone() {
                let agent_id = agent.id.clone();
                let provider_id = provider.id.clone();
                let copy_agent_id = agent.id.clone();
                let copy_key = login_key.clone();
                let label = if provider.accounts.is_empty() {
                    t.tr("Sign in", "登录")
                } else {
                    t.tr("Sign in again", "重新登录")
                };
                header_actions = header_actions
                    .child(
                        secondary_btn(
                            t,
                            ("provider-terminal-signin", p_idx),
                            label,
                            Some("ComputerTerminal01Icon"),
                            cx,
                            move |this, window, cx| {
                                if !busy {
                                    this.open_live_provider_sign_in(
                                        &agent_id,
                                        &provider_id,
                                        &login_key,
                                        window,
                                        cx,
                                    );
                                }
                            },
                        )
                        .when(busy, |el| el.opacity(0.5)),
                    )
                    .child(
                        ghost_btn(
                            t,
                            ("provider-copy-signin", p_idx),
                            t.tr("Copy command", "复制命令"),
                            cx,
                            move |this, _, cx| {
                                if !busy {
                                    this.copy_live_provider_sign_in(&copy_agent_id, &copy_key, cx);
                                }
                            },
                        )
                        .when(busy, |el| el.opacity(0.5)),
                    );
            }
            if provider.can_set_key {
                let agent_id = agent.id.clone();
                let provider_id = provider.id.clone();
                let provider_name = provider.name.clone();
                header_actions = header_actions.child(
                    secondary_btn(
                        t,
                        ("provider-set-key", p_idx),
                        t.tr("Set API key", "设置 API 密钥"),
                        None,
                        cx,
                        move |this, window, cx| {
                            if !busy {
                                this.open_provider_key_draft(
                                    &agent_id,
                                    &provider_id,
                                    &provider_name,
                                    window,
                                    cx,
                                );
                            }
                        },
                    )
                    .when(busy, |el| el.opacity(0.5)),
                );
            }

            let mut block = col()
                .gap(px(8.))
                .px(px(16.))
                .py(px(12.))
                .when(p_idx > 0, |el| {
                    el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                })
                .child(
                    row()
                        .justify_between()
                        .gap(px(12.))
                        .flex_wrap()
                        .child(row_label(
                            t,
                            &provider.name,
                            (!methods.is_empty()).then_some(methods.as_str()),
                        ))
                        .child(header_actions),
                );

            if let Some(draft) = &controls.provider_key_draft
                && draft.agent_id == agent.id
                && draft.provider_id == provider.id
            {
                let save_agent = draft.agent_id.clone();
                let save_provider = draft.provider_id.clone();
                let input = draft.input.clone();
                let key_ready = !busy && !input.read(cx).value().trim().is_empty();
                let key_heading = if t.zh {
                    format!("为 {} 设置 API 密钥", draft.provider_name)
                } else {
                    format!("API key for {}", draft.provider_name)
                };
                block = block.child(
                    col()
                        .gap(px(6.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(key_heading)),
                        )
                        .child(
                            row()
                                .gap(px(8.))
                                .child(
                                    row()
                                        .flex_1()
                                        .h(px(30.))
                                        .px(px(10.))
                                        .rounded(px(7.))
                                        .bg(t.c("bg-surface"))
                                        .border_1()
                                        .border_color(t.c("border-default"))
                                        .child(
                                            Input::new(&input)
                                                .disabled(busy)
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .px_0()
                                                .py_0()
                                                .w_full(),
                                        ),
                                )
                                .child(secondary_btn(
                                    t,
                                    ("provider-key-cancel", p_idx),
                                    t.tr("Cancel", "取消"),
                                    None,
                                    cx,
                                    |this, _, cx| {
                                        this.live_settings
                                            .agents_extra
                                            .controls
                                            .provider_key_draft = None;
                                        cx.notify();
                                    },
                                ))
                                .child(
                                    primary_btn(
                                        t,
                                        ("provider-key-save", p_idx),
                                        t.tr("Save", "保存"),
                                        None,
                                        cx,
                                        move |this, _, cx| {
                                            if !key_ready {
                                                return;
                                            }
                                            let key = this
                                                .live_settings
                                                .agents_extra
                                                .controls
                                                .provider_key_draft
                                                .as_ref()
                                                .map(|d| d.input.read(cx).value().trim().to_owned())
                                                .unwrap_or_default();
                                            if !key.is_empty() {
                                                this.run_live_provider_action(
                                                    &save_agent,
                                                    &save_provider,
                                                    "set-key",
                                                    None,
                                                    Some(&key),
                                                    cx,
                                                );
                                            }
                                        },
                                    )
                                    .when(!key_ready, |el| el.opacity(0.5).cursor_default()),
                                ),
                        )
                        .when_some(draft.error.as_ref(), |el, err| {
                            el.child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("danger"))
                                    .child(SharedString::from(err.clone())),
                            )
                        }),
                );
            }

            if provider.accounts.is_empty() {
                block = block.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-faint"))
                        .child(t.tr("Not connected", "未连接")),
                );
            } else {
                let mut acc_list = col().gap(px(6.));
                for (a_idx, account) in provider.accounts.iter().enumerate() {
                    let mut row_btns = row().gap(px(6.)).flex_shrink_0();
                    if account.active {
                        row_btns = row_btns.child(status_pill(
                            t,
                            PillTone::Success,
                            t.tr("Active", "当前使用"),
                        ));
                    } else if let Some(cid) = account.id.clone() {
                        let aid = agent.id.clone();
                        let pid = provider.id.clone();
                        row_btns = row_btns.child(
                            secondary_btn(
                                t,
                                ("provider-activate", p_idx * 32 + a_idx),
                                t.tr("Use", "切换"),
                                None,
                                cx,
                                move |this, _, cx| {
                                    if !busy {
                                        this.run_live_provider_action(
                                            &aid,
                                            &pid,
                                            "activate",
                                            Some(&cid),
                                            None,
                                            cx,
                                        );
                                    }
                                },
                            )
                            .when(busy, |el| el.opacity(0.5)),
                        );
                    }
                    if let Some(cid) = account.id.clone() {
                        let aid = agent.id.clone();
                        let pid = provider.id.clone();
                        row_btns = row_btns.child(
                            ghost_btn(
                                t,
                                ("provider-logout", p_idx * 32 + a_idx),
                                t.tr("Sign out", "退出登录"),
                                cx,
                                move |this, _, cx| {
                                    if !busy {
                                        this.run_live_provider_action(
                                            &aid,
                                            &pid,
                                            "logout",
                                            Some(&cid),
                                            None,
                                            cx,
                                        );
                                    }
                                },
                            )
                            .when(busy, |el| el.opacity(0.5)),
                        );
                    }
                    acc_list = acc_list.child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(7.))
                            .bg(t.c("bg-app"))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(t.ui - 0.5))
                                            .text_color(t.c("shell-ink"))
                                            .child(SharedString::from(account.label.clone())),
                                    )
                                    .when(account.needs_auth, |el| {
                                        el.child(status_pill(
                                            t,
                                            PillTone::Warning,
                                            t.tr("Needs sign-in", "需重新登录"),
                                        ))
                                    }),
                            )
                            .child(row_btns),
                    );
                }
                block = block.child(acc_list);
            }

            if let Some(usage) = &provider.usage {
                let show_left = this.settings.usage_show_left;
                if !usage.limits.is_empty() {
                    let mut lim_list = col().gap(px(6.));
                    for limit in &usage.limits {
                        let pct = limit
                            .used_percent
                            .map(|u| shown_percent(u, show_left))
                            .unwrap_or(0.);
                        let reset_desc = limit.resets_at.and_then(|r| format_reset_time(r, t));
                        lim_list = lim_list.child(
                            row()
                                .justify_between()
                                .gap(px(12.))
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(7.))
                                .bg(t.c("bg-app"))
                                .child(row_label(
                                    t,
                                    &window_short_label(limit, t),
                                    reset_desc.as_deref(),
                                ))
                                .child(long_meter(t, pct, &limit.level)),
                        );
                    }
                    block = block.child(lim_list);
                }
                if !usage.balances.is_empty() {
                    let mut bal_row = row().gap(px(12.)).flex_wrap();
                    for bal in &usage.balances {
                        bal_row = bal_row.child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(format!(
                                    "{}: {}",
                                    bal.label,
                                    format_balance(bal)
                                ))),
                        );
                    }
                    block = block.child(bal_row);
                }
                if let Some(err) = usage.error.as_deref() {
                    block = block.child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("danger"))
                            .child(SharedString::from(err.to_owned())),
                    );
                }
            }

            list = list.child(block);
        }

        let connected_count = providers.iter().filter(|p| !p.accounts.is_empty()).count();
        let refresh_agent_id = agent.id.clone();
        let refresh_btn = ghost_btn(
            t,
            "btn-refresh-native-providers",
            t.tr("Refresh", "刷新"),
            cx,
            move |this, _, cx| {
                if this.live_settings.agents_action_token.is_none() {
                    this.run_live_agent_action(
                        "refreshAccount",
                        json!({"action": "agentRefreshAccount", "agentId": refresh_agent_id}),
                        cx,
                    );
                    this.load_live_agent_panel(&refresh_agent_id, cx);
                }
            },
        )
        .when(busy, |el| el.opacity(0.5));

        section = section
            .child(group_head(
                t,
                t.tr("Connected providers", "已连接提供商"),
                (connected_count > 0).then_some(connected_count),
                Some(refresh_btn.into_any_element()),
                None,
            ))
            .child(list)
            .when_some(controls.provider_action_error.get(&agent.id), |el, err| {
                el.child(
                    div()
                        .px(px(2.))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(err.clone())),
                )
            });
    } else if let Some(model_providers) = &panel.model_providers {
        has_any = true;
        let terminal_key = agent
            .sign_in_methods
            .iter()
            .find_map(|m| (m.kind == "terminal").then_some(m.key.as_deref()).flatten())
            .map(str::to_owned);
        let add_btn = terminal_key.map(|key| {
            let aid = agent.id.clone();
            ghost_btn(
                t,
                "btn-model-providers-add",
                t.setting("agents.providers.add"),
                cx,
                move |this, window, cx| {
                    this.open_agent_login_terminal(&aid, &key, window, cx);
                },
            )
            .into_any_element()
        });
        let mp_body: AnyElement = if model_providers.is_empty() {
            div()
                .mt(px(8.))
                .px(px(2.))
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("shell-muted"))
                .child(t.setting("agents.providers.none"))
                .into_any_element()
        } else {
            let mut mp_card = card(t, false);
            for (idx, mp) in model_providers.iter().enumerate() {
                let count_text = if t.zh {
                    format!("{} 个模型", mp.models)
                } else if mp.models == 1 {
                    "1 model".to_owned()
                } else {
                    format!("{} models", mp.models)
                };
                mp_card = mp_card.child(
                    row()
                        .min_h(px(44.))
                        .px(px(16.))
                        .py(px(8.))
                        .justify_between()
                        .when(idx > 0, |el| {
                            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                        })
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .text_color(t.c("shell-ink"))
                                .child(SharedString::from(mp.id.clone())),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(count_text)),
                        ),
                );
            }
            mp_card.into_any_element()
        };
        let hint_text = t
            .setting("agents.modelProviders.hint")
            .replace("{{name}}", &agent.harness_name);
        section = section
            .child(group_head(
                t,
                t.tr("Harness model providers", "工具内置模型提供商"),
                (!model_providers.is_empty()).then_some(model_providers.len()),
                add_btn,
                None,
            ))
            .child(mp_body)
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-muted"))
                    .child(SharedString::from(hint_text)),
            );
    }

    if let Some(balance) = &panel.balance
        && (!balance.balances.is_empty() || balance.error.is_some())
    {
        has_any = true;
        let mut b_card = card(t, false);
        for (idx, item) in balance.balances.iter().enumerate() {
            b_card = b_card.child(
                row()
                    .min_h(px(44.))
                    .px(px(16.))
                    .py(px(8.))
                    .justify_between()
                    .when(idx > 0, |el| {
                        el.border_t(px(0.5)).border_color(t.c("border-subtle"))
                    })
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("shell-ink"))
                            .child(SharedString::from(item.label.clone())),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(SharedString::from(format_balance(item))),
                    ),
            );
        }
        if let Some(err) = &balance.error {
            b_card = b_card.child(
                div()
                    .px(px(16.))
                    .py(px(10.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(err.clone())),
            );
        }
        section = section
            .child(group_head(t, t.tr("Balance", "余额"), None, None, None))
            .child(b_card);
    }

    has_any.then_some(section)
}
