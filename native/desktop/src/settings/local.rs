//! Live sections use the workbench's normal navigation, cards and controls.
//! Never seed account, usage or tool rows from the sample projects.
mod client;
mod controls;
mod devtools;
mod system;

use super::{
    SectionId, SubPage, TokenUnit,
    controls::{
        PillTone, card, danger_btn, empty_state_card, first_group_head, ghost_btn, group_head,
        page_header, secondary_btn, segmented, setting_row, status_pill, switch_btn,
    },
};
use crate::{
    Page, Workbench,
    ui::{col, row},
};
use gpui::{Context, Div, Entity, Window, div, prelude::*, px};
use gpui_component::input::InputState;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveRoute {
    Account,
    CloudSync,
    Browser,
    Usage,
    Agents,
    Roles,
    Admin,
    Memory,
    Providers,
    Remote,
    Workflows,
    Bots,
    Devtools,
    Advanced,
    Updates,
    About,
    SharedPage,
}

fn route_for(section: SectionId, subpage: Option<&SubPage>) -> LiveRoute {
    use SectionId::*;
    match section {
        Account if subpage == Some(&SubPage::CloudSync) => LiveRoute::CloudSync,
        Account => LiveRoute::Account,
        Browser => LiveRoute::Browser,
        Usage => LiveRoute::Usage,
        Agents => LiveRoute::Agents,
        Roles => LiveRoute::Roles,
        Harnesses | Permissions | Storage | Artifacts => LiveRoute::Admin,
        Memory => LiveRoute::Memory,
        Providers => LiveRoute::Providers,
        Remote => LiveRoute::Remote,
        Workflows => LiveRoute::Workflows,
        Bots => LiveRoute::Bots,
        Devtools => LiveRoute::Devtools,
        Advanced => LiveRoute::Advanced,
        Updates => LiveRoute::Updates,
        About => LiveRoute::About,
        General | Appearance | Conversation | Notifications | Shortcuts => LiveRoute::SharedPage,
    }
}

pub(super) fn section(
    this: &mut Workbench,
    title_input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    match route_for(this.settings.section, this.settings.subpage.as_ref()) {
        LiveRoute::Account => Some(this.render_live_account(cx)),
        LiveRoute::CloudSync => Some(client::cloud_sync(this, cx)),
        LiveRoute::Browser => Some(client::browser(this, cx)),
        LiveRoute::Usage => Some(usage(this, cx)),
        LiveRoute::Agents => Some(super::agents_page::render_live_agents_page(
            this,
            title_input,
            window,
            cx,
        )),
        LiveRoute::Roles => Some(this.render_live_roles_settings(window, cx)),
        LiveRoute::Admin => Some(this.render_live_admin_settings(window, cx)),
        LiveRoute::Memory => Some(this.render_live_memory_settings(window, cx)),
        LiveRoute::Providers => Some(this.render_live_providers_settings(window, cx)),
        LiveRoute::Remote => Some(this.render_live_access_settings(window, cx)),
        LiveRoute::Workflows => Some(workflows(this, cx)),
        LiveRoute::Bots => Some(bots(this, cx)),
        LiveRoute::Devtools => Some(devtools::render(this, window, cx)),
        LiveRoute::Advanced => Some(system::advanced(this, cx)),
        LiveRoute::Updates => Some(system::updates(this, cx)),
        LiveRoute::About => Some(system::about(this, cx)),
        LiveRoute::SharedPage => None,
    }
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
    let mut sources_card = card(t, false).child(setting_row(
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
        sources_card = sources_card.child(setting_row(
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
    let logs_section = (s.usage_local_scan && status.is_some()).then(|| {
        let st = status.unwrap();
        let sync_action = if busy {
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
        let mut logs_card = card(t, false);
        if st.logs.is_empty() {
            logs_card = logs_card.child(setting_row(
                t,
                "usage-logs",
                s.row_state(),
                true,
                t.tr("Agent logs", "智能体日志"),
                Some(t.tr(
                    "No local agent log files scanned yet.",
                    "暂未扫描到本机智能体日志文件。",
                )),
                status_pill(t, PillTone::Neutral, "0"),
            ));
        } else {
            for (idx, log) in st.logs.iter().enumerate() {
                let name = this
                    .live
                    .as_ref()
                    .and_then(|live| live.agents().iter().find(|a| a.id == log.agent_id))
                    .map_or(log.agent_id.as_str(), |a| a.name.as_str());
                logs_card = logs_card.child(
                    row()
                        .px(px(16.))
                        .py(px(10.))
                        .gap(px(8.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                        .child(if log.failed {
                            t.tr("Import failed", "导入失败").to_owned()
                        } else {
                            format!("{} {}", log.rows, t.tr("requests", "次请求"))
                        }),
                );
            }
        }
        col()
            .child(group_head(
                t,
                t.tr("Agent logs", "智能体日志"),
                Some(st.logs.len()),
                Some(sync_action),
                None,
            ))
            .child(logs_card)
    });
    let danger_section = (status.is_some_and(|v| v.recorded) && !busy).then(|| {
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
        col()
            .child(group_head(t, t.tr("Danger", "危险操作"), None, None, None))
            .child(card(t, false).child(setting_row(
                t,
                "usage-record",
                s.row_state(),
                true,
                t.tr("Kettu usage record", "Kettu 用量记录"),
                Some(t.tr(
                    "Clearing permanently removes Kettu’s record. Agent logs stay on disk.",
                    "清除后无法恢复 Kettu 的用量记录。智能体日志会保留在磁盘上。",
                )),
                clear,
            )))
    });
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
            t.tr("Sources", "数据来源"),
            None,
            Some(open.into_any_element()),
            None,
        ))
        .child(sources_card)
        .when_some(logs_section, |el, logs| el.child(logs))
        .child(group_head(t, t.tr("Display", "显示"), None, None, None))
        .child(meters)
        .when_some(danger_section, |el, danger| el.child(danger))
}

fn workflows(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let s = &this.settings;
    col()
        .child(page_header(
            t,
            s.section.title(t),
            t.tr(
                "Multi-step workflow definitions and active tasks on this computer.",
                "本机上的多步骤工作流定义与正在进行的任务。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Workflows and tasks", "工作流与任务"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "workflows-open-library",
                    s.row_state(),
                    true,
                    t.tr("Workflow library", "工作流库"),
                    Some(t.tr(
                        "Browse, edit YAML, validate, and start workflows from your host library.",
                        "浏览、编辑 YAML、校验并从本机工作流库启动工作流。",
                    )),
                    secondary_btn(
                        t,
                        "live-settings-open-workflows",
                        t.tr("Open workflows", "打开工作流库"),
                        Some("FlowIcon"),
                        cx,
                        |this, window, cx| {
                            this.close_settings(window, cx);
                            this.open_live_workflows(window, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "workflows-open-tasks",
                    s.row_state(),
                    false,
                    t.tr("Tasks", "任务"),
                    Some(t.tr(
                        "Review running, waiting, and completed multi-step workflow tasks.",
                        "查看并处理运行中、待处理或已完成的编排任务。",
                    )),
                    secondary_btn(
                        t,
                        "live-settings-open-tasks",
                        t.tr("Open tasks", "打开任务"),
                        Some("Layers01Icon"),
                        cx,
                        |this, window, cx| {
                            this.close_settings(window, cx);
                            this.open_live_tasks(None, window, cx);
                        },
                    ),
                )),
        )
}

fn bots(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let s = &this.settings;
    col()
        .child(page_header(
            t,
            s.section.title(t),
            t.tr(
                "Bots on this computer and the work sessions they run.",
                "这台电脑上的 Bot，以及它们开的工作会话。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Bots on this computer", "这台电脑上的 Bot"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "bots-open-board",
            s.row_state(),
            true,
            t.tr("Manage Bots", "管理 Bots"),
            Some(t.tr(
                "Open the Bots page to inspect live Bots, chats, requests, and status.",
                "打开 Bots 页面查看并管理本机 Bot、对话、请求与运行状态。",
            )),
            secondary_btn(
                t,
                "live-settings-open-bots",
                t.tr("Open Bots", "打开 Bots"),
                Some("BotIcon"),
                cx,
                |this, window, cx| {
                    this.close_settings(window, cx);
                    this.navigate(Page::Bots, window, cx);
                },
            ),
        )))
}

#[cfg(test)]
mod tests {
    use super::{LiveRoute, route_for};
    use crate::settings::{SectionId, SubPage, catalog::ALL_SECTIONS};

    #[test]
    fn live_routes_cover_every_host_app_and_isolated_section() {
        use SectionId::*;
        for &section in ALL_SECTIONS {
            let route = route_for(section, None);
            match section {
                Harnesses | Permissions | Storage | Artifacts => {
                    assert_eq!(route, LiveRoute::Admin);
                }
                General | Appearance | Conversation | Notifications | Shortcuts => {
                    assert_eq!(route, LiveRoute::SharedPage);
                }
                _ => {
                    assert_ne!(
                        route,
                        LiveRoute::SharedPage,
                        "live section {section:?} must not fall back to preview pages"
                    );
                }
            }
        }
        assert_eq!(route_for(Account, None), LiveRoute::Account);
        assert_eq!(
            route_for(Account, Some(&SubPage::CloudSync)),
            LiveRoute::CloudSync
        );
        assert_eq!(route_for(Browser, None), LiveRoute::Browser);
        assert_eq!(route_for(Devtools, None), LiveRoute::Devtools);
        assert_eq!(route_for(Advanced, None), LiveRoute::Advanced);
        assert_eq!(route_for(Updates, None), LiveRoute::Updates);
        assert_eq!(route_for(About, None), LiveRoute::About);
    }
}
