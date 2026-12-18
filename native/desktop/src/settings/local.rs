//! Live sections use the workbench's normal navigation, cards and controls.
//! Never seed account, usage or tool rows from the sample projects.
use super::{
    SectionId, TokenUnit,
    controls::{
        PillTone, card, danger_btn, empty_state_card, first_group_head, ghost_btn, group_head,
        page_header, secondary_btn, segmented, setting_row, status_pill, switch_btn,
    },
};
use crate::{
    Page, Pane, Workbench,
    host::live::Availability,
    ui::{col, row},
};
use gpui::{Context, Div, div, prelude::*, px};

pub(super) fn connection(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let failed =
        this.live_settings.failed || this.live.as_ref().is_some_and(|live| live.error.is_some());
    let action = failed.then(|| {
        secondary_btn(
            t,
            "reload-settings",
            t.tr("Retry", "重试"),
            Some("RefreshIcon"),
            cx,
            |this, window, cx| {
                if this.services_ready() {
                    this.load_live_settings(cx);
                } else {
                    this.retry_live(this.active, window, cx);
                }
            },
        )
        .into_any_element()
    });
    empty_state_card(
        t,
        "Settings01Icon",
        t.tr("Settings", "设置"),
        if failed {
            t.tr(
                "Could not load settings from this computer.",
                "无法从本机读取设置。",
            )
        } else {
            t.tr("Loading settings…", "正在载入设置…")
        },
        action,
    )
}

pub(super) fn section(this: &mut Workbench, cx: &mut Context<Workbench>) -> Option<Div> {
    use SectionId::*;
    let t = this.theme;
    let section = this.settings.section;
    let title = section.title(t);
    Some(match section {
        Account => this.render_live_account(cx),
        Devtools => developer_tools(this, cx),
        Usage => usage(this, cx),
        Agents | Harnesses => agents(this, cx),
        Permissions => col()
            .child(page_header(
                t,
                title,
                t.tr(
                    "Permissions for local agent sessions.",
                    "本机智能体会话的权限。",
                ),
            ))
            .child(card(t, true).child(setting_row(
                t,
                "permissions-strict",
                this.settings.row_state(),
                true,
                t.tr("Strict permissions", "严格权限"),
                Some(t.tr(
                    "Apply the host’s strict permission checks to agent requests.",
                    "对智能体请求启用主机的严格权限检查。",
                )),
                switch_btn(
                    t,
                    "sw-strict-host",
                    this.settings.strict_command_guard,
                    false,
                    cx,
                    |this, _, cx| {
                        this.settings.strict_command_guard = !this.settings.strict_command_guard;
                        cx.notify();
                    },
                ),
            ))),
        Browser => col()
            .child(page_header(
                t,
                title,
                t.tr("Links in conversations.", "会话中的网页链接。"),
            ))
            .child(card(t, true).child(setting_row(
                t,
                "browser-confirm-links",
                this.settings.row_state(),
                true,
                t.tr("Confirm before opening links", "打开链接前确认"),
                None,
                switch_btn(
                    t,
                    "sw-confirm-web",
                    this.settings.browser_confirm_links,
                    false,
                    cx,
                    |this, _, cx| {
                        this.settings.browser_confirm_links = !this.settings.browser_confirm_links;
                        cx.notify();
                    },
                ),
            ))),
        General | Appearance | Conversation | Shortcuts | Notifications | About => return None,
        _ => col()
            .child(page_header(t, title, ""))
            .child(empty_state_card(
                t,
                section.icon(),
                title,
                t.tr(
                    "This section is not currently supported.",
                    "当前不支持此项设置。",
                ),
                None,
            )),
    })
}

fn agents(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let s = &this.settings;
    let list = this.live.as_ref().map_or(&[][..], |live| live.agents());
    let mut rows = card(t, false);
    for (n, agent) in list.iter().enumerate() {
        let (tone, label) = match agent.state {
            Availability::Available => (PillTone::Success, t.tr("Available", "可用")),
            Availability::Unchecked => (PillTone::Neutral, t.tr("Not checked", "尚未检查")),
            Availability::AuthRequired => (PillTone::Warning, t.tr("Sign-in required", "需要登录")),
            Availability::Missing => (PillTone::Neutral, t.tr("Not installed", "未安装")),
            Availability::Unavailable => (PillTone::Warning, t.tr("Unavailable", "不可用")),
        };
        rows = rows.child(
            row()
                .id(("local-agent", n))
                .px(px(16.))
                .py(px(12.))
                .gap(px(10.))
                .when(n > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .child(crate::ui::icon(
                    crate::host::live::mark(&agent.id),
                    18.,
                    t.c("shell-ink"),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(agent.name.clone()),
                )
                .child(status_pill(t, tone, label)),
        );
    }
    if list.is_empty() {
        rows = rows.child(div().p(px(16.)).child(
            if this.live.as_ref().is_some_and(|live| live.agents.is_none()) {
                t.tr("Detecting agents…", "正在检测智能体…")
            } else {
                t.tr("No local agents detected.", "未检测到本机智能体。")
            },
        ));
    }
    let content = col()
        .child(page_header(
            t,
            s.section.title(t),
            t.tr("Agents installed on this computer.", "本机安装的智能体。"),
        ))
        .child(first_group_head(
            t,
            t.tr("Local agents", "本机智能体"),
            Some(list.len()),
            None,
            None,
        ))
        .child(rows);
    if s.section == SectionId::Harnesses {
        return content;
    }
    content
        .child(group_head(t, t.tr("Sessions", "会话"), None, None, None))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "agents-titles",
                    s.row_state(),
                    true,
                    t.tr("Generate session titles", "自动生成会话标题"),
                    Some(t.tr("Uses the configured model.", "使用已配置的模型生成标题。")),
                    switch_btn(
                        t,
                        "sw-live-titles",
                        s.auto_session_titles,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_session_titles = !this.settings.auto_session_titles;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "agents-suggestions",
                    s.row_state(),
                    false,
                    t.tr("Prompt suggestions", "提示词建议"),
                    None,
                    switch_btn(
                        t,
                        "sw-live-suggest",
                        s.prompt_suggestions,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.prompt_suggestions = !this.settings.prompt_suggestions;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "agents-continue",
                    s.row_state(),
                    false,
                    t.tr("Continue after rate limit reset", "额度恢复后继续"),
                    None,
                    switch_btn(
                        t,
                        "sw-live-continue",
                        s.plan_limit_fallback,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.plan_limit_fallback = !this.settings.plan_limit_fallback;
                            cx.notify();
                        },
                    ),
                )),
        )
}

fn developer_tools(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let s = &this.settings;
    let open = |pane: Pane, cx: &mut Context<Workbench>| {
        (!this.sessions[this.active].project.is_empty()).then(|| {
            ghost_btn(
                t,
                if pane == Pane::Git {
                    "settings-open-git"
                } else {
                    "settings-open-term"
                },
                t.tr("Open panel", "打开面板"),
                cx,
                move |this, window, cx| {
                    this.close_settings(window, cx);
                    this.navigate(Page::Chat, window, cx);
                    this.show_pane(Some(pane), cx);
                },
            )
            .into_any_element()
        })
    };
    col()
        .child(page_header(
            t,
            s.section.title(t),
            t.tr(
                "Git and terminal preferences on this computer.",
                "本机 Git 和终端偏好设置。",
            ),
        ))
        .child(first_group_head(t, "Git", None, open(Pane::Git, cx), None))
        .child(card(t, false).child(setting_row(
            t,
            "devtools-git",
            s.row_state(),
            true,
            t.tr("Fetch in the background", "在后台拉取远端信息"),
            Some(t.tr(
                "Refresh the remote status of active repositories.",
                "定期刷新活跃仓库的远端状态。",
            )),
            switch_btn(
                t,
                "sw-git-fetch",
                s.git_background_fetch,
                false,
                cx,
                |this, _, cx| {
                    this.settings.git_background_fetch = !this.settings.git_background_fetch;
                    cx.notify();
                },
            ),
        )))
        .child(group_head(
            t,
            t.tr("Terminal", "终端"),
            None,
            open(Pane::Terminal, cx),
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "devtools-terminal",
                    s.row_state(),
                    true,
                    t.tr("Terminal font size", "终端字体大小"),
                    None,
                    segmented(
                        t,
                        "seg-term-size",
                        s.terminal_font_size,
                        &[(12u8, "12 px"), (13, "13 px"), (14, "14 px")],
                        cx,
                        |this, sz, _, cx| {
                            this.settings.terminal_font_size = sz;
                            cx.notify();
                        },
                    ),
                ))
                .when(!cfg!(target_os = "macos"), |r| {
                    r.child(setting_row(
                        t,
                        "devtools-term-copy",
                        s.row_state(),
                        false,
                        t.tr(
                            "Copy and paste with Ctrl+C and Ctrl+V",
                            "使用 Ctrl+C 和 Ctrl+V 复制粘贴",
                        ),
                        Some(t.tr(
                            "Ctrl+C interrupts when there is no selection.",
                            "没有选中内容时，Ctrl+C 中断当前命令。",
                        )),
                        switch_btn(
                            t,
                            "sw-term-copy",
                            s.terminal_ctrl_c_copy,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.terminal_ctrl_c_copy =
                                    !this.settings.terminal_ctrl_c_copy;
                                cx.notify();
                            },
                        ),
                    ))
                }),
        )
}

fn usage(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let s = &this.settings;
    let status = this.live_settings.today.as_ref();
    let busy = this.live_settings.maintenance.is_some() || status.is_some_and(|v| v.scanning);
    let open = ghost_btn(
        t,
        "open-live-usage",
        t.tr("View usage", "查看用量"),
        cx,
        |this, window, cx| {
            this.close_settings(window, cx);
            this.navigate(Page::Usage, window, cx);
        },
    );
    let mut logs = card(t, false).child(setting_row(
        t,
        "usage-scan",
        s.row_state(),
        true,
        t.tr("Include usage from this computer", "包括本机其他用量"),
        Some(t.tr(
            "Read supported agents’ local usage logs.",
            "读取受支持智能体的本机用量日志。",
        )),
        switch_btn(
            t,
            "sw-live-logs",
            s.usage_local_scan,
            false,
            cx,
            |this, _, cx| {
                this.settings.usage_local_scan = !this.settings.usage_local_scan;
                cx.notify();
            },
        ),
    ));
    if this.live_settings.today_failed {
        logs = logs.child(setting_row(
            t,
            "usage-read-error",
            s.row_state(),
            false,
            t.tr("Could not read usage", "读取用量失败"),
            None,
            secondary_btn(
                t,
                "retry-live-logs",
                t.tr("Retry", "重试"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.refresh_today(cx),
            ),
        ));
    }
    if s.usage_local_scan
        && let Some(status) = status
    {
        for log in &status.logs {
            let name = this
                .live
                .as_ref()
                .and_then(|live| live.agents().iter().find(|a| a.id == log.agent_id))
                .map_or(log.agent_id.as_str(), |a| a.name.as_str());
            logs = logs.child(
                row()
                    .px(px(16.))
                    .py(px(10.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                    .child(if log.failed {
                        t.tr("Import failed", "导入失败").to_owned()
                    } else {
                        format!("{} {}", log.rows, t.tr("requests", "次请求"))
                    }),
            );
        }
        let control = if busy {
            status_pill(t, PillTone::Neutral, t.tr("Syncing…", "同步中…")).into_any_element()
        } else {
            secondary_btn(
                t,
                "sync-live-logs",
                t.tr("Sync now", "立即同步"),
                Some("RefreshIcon"),
                cx,
                |this, _, cx| this.maintain_usage(false, cx),
            )
            .into_any_element()
        };
        logs = logs.child(setting_row(
            t,
            "usage-logs",
            s.row_state(),
            false,
            t.tr("Agent logs", "智能体日志"),
            None,
            control,
        ));
    }
    if status.is_some_and(|v| v.recorded) && !busy {
        let confirm = s.confirm_clear_usage;
        let clear = row()
            .gap(px(6.))
            .when(confirm, |r| {
                r.child(ghost_btn(
                    t,
                    "cancel-usage-clear",
                    t.tr("Cancel", "取消"),
                    cx,
                    |this, _, cx| {
                        this.settings.confirm_clear_usage = false;
                        cx.notify();
                    },
                ))
            })
            .child(danger_btn(
                t,
                "clear-usage-record",
                if confirm {
                    t.tr("Confirm clear", "确认清除")
                } else {
                    t.tr("Clear record", "清除记录")
                },
                confirm,
                cx,
                move |this, _, cx| {
                    if confirm {
                        this.maintain_usage(true, cx)
                    } else {
                        this.settings.confirm_clear_usage = true;
                        cx.notify();
                    }
                },
            ));
        logs = logs.child(setting_row(
            t,
            "usage-record",
            s.row_state(),
            false,
            t.tr("Kettu usage record", "Kettu 用量记录"),
            Some(t.tr(
                "Clearing permanently removes Kettu’s record. Agent logs stay on disk.",
                "清除后无法恢复 Kettu 的用量记录。智能体日志会保留在磁盘上。",
            )),
            clear,
        ));
    }
    let mut meters = card(t, false)
        .child(setting_row(
            t,
            "usage-sidebar",
            s.row_state(),
            true,
            t.tr("Sidebar", "侧边栏"),
            None,
            segmented(
                t,
                "live-meter-style",
                s.usage_sidebar_mode,
                &[
                    (0, t.tr("Tokens", "用量")),
                    (1, t.tr("Cost", "费用")),
                    (2, t.tr("Limit", "限额")),
                    (3, t.tr("Off", "隐藏")),
                ],
                cx,
                |this, mode, _, cx| {
                    this.settings.usage_sidebar_mode = mode;
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "usage-units",
            s.row_state(),
            false,
            t.tr("Token units", "Token 单位"),
            None,
            segmented(
                t,
                "live-meter-units",
                s.usage_token_unit,
                &[
                    (TokenUnit::Compact, t.tr("Locale", "跟随语言")),
                    (TokenUnit::Kmb, "K / M / B"),
                ],
                cx,
                |this, unit, _, cx| {
                    this.settings.usage_token_unit = unit;
                    cx.notify();
                },
            ),
        ))
        .child(setting_row(
            t,
            "usage-limits",
            s.row_state(),
            false,
            t.tr("Plan limits", "套餐限额"),
            None,
            segmented(
                t,
                "live-limit-mode",
                s.usage_show_left,
                &[
                    (false, t.tr("Used", "已用")),
                    (true, t.tr("Remaining", "剩余")),
                ],
                cx,
                |this, left, _, cx| {
                    this.set_limit_display(left);
                    cx.notify();
                },
            ),
        ));
    for (n, (id, title)) in [
        ("usage-context", t.tr("Context", "上下文")),
        ("usage-quota", t.tr("Quota", "额度")),
        ("usage-reset", t.tr("Reset time", "重置时间")),
    ]
    .into_iter()
    .enumerate()
    {
        meters = meters.child(setting_row(
            t,
            id,
            s.row_state(),
            false,
            title,
            None,
            switch_btn(
                t,
                ("usage-indicator", n),
                s.usage_composer_pills[n],
                false,
                cx,
                move |this, _, cx| {
                    this.settings.usage_composer_pills[n] = !this.settings.usage_composer_pills[n];
                    cx.notify();
                },
            ),
        ));
    }
    col()
        .child(page_header(
            t,
            s.section.title(t),
            t.tr(
                "Usage sources and display preferences.",
                "用量来源与显示偏好。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Usage on this computer", "本机用量"),
            None,
            Some(open.into_any_element()),
            None,
        ))
        .child(logs)
        .child(group_head(t, t.tr("Display", "显示"), None, None, None))
        .child(meters)
}
