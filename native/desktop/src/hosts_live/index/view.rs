//! GPUI views for multi-host workspace resource aggregation:
//! - `sessions` (Background): compact collapsible host groups for the sidebar
//! - Global pages & Global Search (`PageChannel::Search`): collapsible per-host cards
//!   with keyboard Enter/Space activation and automatic `Overlay::Find` dismissal.
use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px,
};

use super::{
    COMPACT_FOLD_LIMIT, PageCache, PageChannel, PageKey, ScopedRemoteHost, TargetAction,
    TargetActivation, WorkspaceItem, WorkspaceKind,
};
use crate::{
    Workbench,
    hosts_live::{
        HostConnState, RelayProblem, StopReason,
        incoming::now_unix_ms,
        platform_icon, safe_error_message, via_label,
        view::{activate_button, activate_stop_button},
    },
    settings::controls,
    sidebar::activity_time::{compact_now_label, format_compact_ago},
    ui::{Theme, col, icon, row},
};

fn kind_icon(kind: WorkspaceKind) -> &'static str {
    match kind {
        WorkspaceKind::Sessions | WorkspaceKind::Conversations => "BubbleChatIcon",
        WorkspaceKind::Tasks => "Layers01Icon",
        WorkspaceKind::Routines => "TimeScheduleIcon",
        WorkspaceKind::Artifacts => "StackStarIcon",
        WorkspaceKind::Bots => "BotIcon",
        WorkspaceKind::Plugins => "Store01Icon",
        WorkspaceKind::Workflows => "FlowIcon",
        WorkspaceKind::Projects => "Folder01Icon",
        WorkspaceKind::Search => "Search01Icon",
        WorkspaceKind::PluginResult => "PuzzleIcon",
    }
}

fn kind_badge_label(t: Theme, kind: WorkspaceKind) -> &'static str {
    match kind {
        WorkspaceKind::Sessions => t.tr("Session", "会话"),
        WorkspaceKind::Tasks => t.tr("Task", "任务"),
        WorkspaceKind::Routines => t.tr("Routine", "例程"),
        WorkspaceKind::Artifacts => t.tr("Artifact", "作品"),
        WorkspaceKind::Bots => "Bot",
        WorkspaceKind::Plugins => t.tr("Plugin", "插件"),
        WorkspaceKind::Workflows => t.tr("Workflow", "工作流"),
        WorkspaceKind::Conversations => t.tr("Conversation", "对话"),
        WorkspaceKind::Projects => t.tr("Project", "项目"),
        WorkspaceKind::Search => t.tr("Result", "结果"),
        WorkspaceKind::PluginResult => t.tr("Plugin", "插件"),
    }
}

fn empty_label(t: Theme, kind: WorkspaceKind) -> &'static str {
    match kind {
        WorkspaceKind::Sessions => t.tr("No sessions", "暂无会话"),
        WorkspaceKind::Tasks => t.tr("No tasks", "暂无任务"),
        WorkspaceKind::Routines => t.tr("No routines", "暂无例程"),
        WorkspaceKind::Artifacts => t.tr("No artifacts", "暂无作品"),
        WorkspaceKind::Bots => t.tr("No Bots", "暂无 Bot"),
        WorkspaceKind::Plugins => t.tr("No installed plugins", "暂无已安装插件"),
        WorkspaceKind::Workflows => t.tr("No workflows", "暂无工作流"),
        WorkspaceKind::Conversations => t.tr("No matching conversations", "未找到匹配的对话"),
        WorkspaceKind::Projects => t.tr("No projects", "暂无项目"),
        WorkspaceKind::Search => t.tr("No matches", "无匹配结果"),
        WorkspaceKind::PluginResult => t.tr("No plugin results", "暂无插件结果"),
    }
}

fn format_item_status(t: Theme, item: &WorkspaceItem) -> Option<String> {
    if item.archived {
        return Some(t.tr("Archived", "已归档").to_owned());
    }
    let raw = item
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    if raw == "archived" {
        Some(t.tr("Archived", "已归档").to_owned())
    } else {
        Some(raw.to_owned())
    }
}

fn host_state_text(t: Theme, host: &ScopedRemoteHost, now_ms: i64) -> String {
    match host.state {
        HostConnState::Online => host
            .via
            .as_deref()
            .map(|v| via_label(t, v))
            .unwrap_or_else(|| t.setting("hosts.state.online").to_owned()),
        HostConnState::Connecting => t.setting("hosts.state.connecting").to_owned(),
        HostConnState::Stopped => match host.stop_reason {
            Some(StopReason::Removed) => t.setting("hosts.state.removed").to_owned(),
            Some(StopReason::UpdateClient) => t.setting("hosts.state.update_client").to_owned(),
            Some(StopReason::UpdateHost) => t.setting("hosts.state.update_host").to_owned(),
            Some(StopReason::OtherAccount) => t.setting("hosts.state.other_account").to_owned(),
            None => t.setting("hosts.state.offline").to_owned(),
        },
        HostConnState::Offline => match host.relay_problem {
            Some(RelayProblem::Unreachable) => {
                t.setting("hosts.state.relay.unreachable").to_owned()
            }
            Some(RelayProblem::WrongAccount) => {
                t.setting("hosts.state.relay.wrong_account").to_owned()
            }
            Some(RelayProblem::SignedOut) => t.setting("hosts.state.relay.signed_out").to_owned(),
            _ => {
                if let Some(at) = host.last_online_at {
                    let ago = format_compact_ago(at, now_ms, compact_now_label(t));
                    t.setting("hosts.state.offlineSince")
                        .replace("{{ago}}", &ago)
                } else {
                    t.setting("hosts.state.offline").to_owned()
                }
            }
        },
    }
}

fn host_status_dot_color(t: Theme, host: &ScopedRemoteHost) -> gpui::Hsla {
    match host.state {
        HostConnState::Online => t.c("success"),
        HostConnState::Connecting => t.c("control-on"),
        HostConnState::Stopped => t.c("settings-warn-ink"),
        HostConnState::Offline => t.c("shell-faint"),
    }
}

fn host_count_label(page: Option<&PageCache>) -> Option<String> {
    let page = page?;
    if !page.loaded && page.items.is_empty() {
        return None;
    }
    let count = page.total.unwrap_or(page.items.len());
    Some(count.to_string())
}

fn item_time_label(t: Theme, updated_at: Option<i64>, now_ms: i64) -> Option<String> {
    let at = updated_at?;
    if at <= 0 {
        return None;
    }
    Some(format_compact_ago(at, now_ms, compact_now_label(t)))
}

fn item_subtitle(item: &WorkspaceItem) -> Option<String> {
    let project = item
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let desc = item
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (project, desc) {
        (Some(p), Some(d)) => Some(format!("{p} · {d}")),
        (Some(p), None) => Some(p.to_owned()),
        (None, Some(d)) => Some(d.to_owned()),
        (None, None) => None,
    }
}

fn compact_ghost_action(
    t: Theme,
    id: impl Into<gpui::ElementId>,
    label: &str,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_activate: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> gpui::Stateful<Div> {
    activate_button(t, id, label, cx, move |this, window, cx| {
        if !disabled {
            on_activate(this, window, cx);
        }
    })
    .h(px(24.))
    .px(px(8.))
    .rounded(px(6.))
    .text_size(px(t.ui - 1.))
    .font_weight(FontWeight::MEDIUM)
    .text_color(t.c("shell-muted"))
    .when(!disabled, |el| {
        el.hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
    })
    .when(disabled, |el| el.opacity(0.5).cursor_default())
    .child(SharedString::from(label.to_owned()))
}

fn compact_secondary_action<const STOP: bool>(
    t: Theme,
    id: impl Into<gpui::ElementId>,
    label: &str,
    leading_icon: Option<&'static str>,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_activate: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> gpui::Stateful<Div> {
    let base = if STOP {
        activate_stop_button(t, id, label, cx, move |this, window, cx| {
            if !disabled {
                on_activate(this, window, cx);
            }
        })
    } else {
        activate_button(t, id, label, cx, move |this, window, cx| {
            if !disabled {
                on_activate(this, window, cx);
            }
        })
    };
    base.h(px(24.))
        .px(px(8.))
        .gap(px(4.))
        .rounded(px(6.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(t.ui - 1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("shell-ink"))
        .when(!disabled, |el| {
            el.hover(|s| s.bg(t.c("shell-hover")).border_color(t.c("border-strong")))
        })
        .when(disabled, |el| el.opacity(0.5).cursor_default())
        .when_some(leading_icon, |el, ic| {
            el.child(icon(ic, 12., t.c("shell-muted")))
        })
        .child(SharedString::from(label.to_owned()))
}

impl Workbench {
    pub(super) fn render_workspace_index_view(
        &self,
        kind: WorkspaceKind,
        channel: PageChannel,
        query: &str,
        include_archived: bool,
        remotes: &[ScopedRemoteHost],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if kind == WorkspaceKind::Sessions && channel == PageChannel::Background {
            self.render_sidebar_remote_sessions(remotes, cx)
                .into_any_element()
        } else {
            self.render_page_remote_groups(kind, channel, query, include_archived, remotes, cx)
                .into_any_element()
        }
    }

    fn render_sidebar_remote_sessions(
        &self,
        remotes: &[ScopedRemoteHost],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let now_ms = now_unix_ms();
        let mut root = col().w_full().gap(px(4.)).pt(px(6.));

        let flat = super::flat_sidebar_scope(
            self.settings.flat_sidebar,
            WorkspaceKind::Sessions,
            PageChannel::Background,
            self.workspace_includes_local(),
            remotes.len(),
        );
        let order = if flat {
            super::flat_sidebar_order(remotes)
        } else {
            (0..remotes.len()).collect()
        };

        for host_idx in order {
            let host = &remotes[host_idx];
            let expanded = self.live_hosts.index.is_host_expanded(
                &host.id,
                WorkspaceKind::Sessions,
                PageChannel::Background,
                host.online,
            );
            let key = PageKey::new(
                host.id.clone(),
                WorkspaceKind::Sessions,
                PageChannel::Background,
                "",
            );
            let page = self
                .live_hosts
                .index
                .pages
                .get(&key)
                .filter(|page| page.generation == host.generation);
            if flat && host.online && page.is_some_and(|page| !page.items.is_empty()) {
                root = root
                    .child(self.render_sidebar_host_body(host_idx, host, page, now_ms, true, cx));
                continue;
            }
            let unread_count = page.map_or(0, |p| p.items.iter().filter(|i| i.unread).count());
            let state_label = host_state_text(t, host, now_ms);
            let toggle_id = host.id.clone();
            let online = host.online;
            let open_host_id = host.id.clone();
            let open_gen = host.generation;

            let open_btn = activate_stop_button(
                t,
                ("ws-side-open-host", host_idx),
                t.tr("Open computer", "打开该电脑"),
                cx,
                move |this, window, cx| {
                    this.activate_workspace_index_target(
                        TargetActivation {
                            host_id: open_host_id.clone(),
                            generation: open_gen,
                            action: TargetAction::Workspace {
                                kind: WorkspaceKind::Sessions.as_str().to_owned(),
                                id: String::new(),
                            },
                            close_find: false,
                        },
                        window,
                        cx,
                    );
                },
            )
            .size(px(22.))
            .justify_center()
            .rounded(px(5.))
            .hover(|s| s.bg(t.c("shell-hover")))
            .child(icon("ArrowUpRight01Icon", 12., t.c("shell-muted")));

            if flat {
                // Keep offline, empty and failed computers identifiable even without group heads.
                root = root.child(
                    row()
                        .w_full()
                        .px(px(8.))
                        .min_h(px(26.))
                        .gap(px(6.))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .bg(host_status_dot_color(t, host)),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(host.name.clone()))
                        .child(state_label)
                        .when(host.online, |el| el.child(open_btn)),
                );
                if host.online {
                    root = root.child(
                        self.render_sidebar_host_body(host_idx, host, page, now_ms, true, cx),
                    );
                }
                continue;
            }

            let header = activate_button(
                t,
                ("ws-side-host-head", host_idx),
                &host.name,
                cx,
                move |this, _, cx| {
                    this.live_hosts.index.toggle_host_expanded(
                        &toggle_id,
                        WorkspaceKind::Sessions,
                        PageChannel::Background,
                        online,
                    );
                    cx.notify();
                },
            )
            .aria_expanded(expanded)
            .w_full()
            .min_h(px(28.))
            .px(px(8.))
            .py(px(4.))
            .gap(px(6.))
            .rounded(px(7.))
            .hover(|s| s.bg(t.c("shell-hover")))
            .child(icon(
                if expanded {
                    "ArrowDown01Icon"
                } else {
                    "ArrowRight01Icon"
                },
                12.,
                t.c("shell-faint"),
            ))
            .child(
                row()
                    .flex_none()
                    .when(!host.online, |el| el.opacity(0.6))
                    .child(icon(platform_icon(&host.platform), 13., t.c("shell-muted"))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui - 0.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .when(!host.online, |el| el.opacity(0.65))
                    .child(SharedString::from(host.name.clone())),
            )
            .when(unread_count > 0, |el| {
                el.child(
                    row()
                        .h(px(16.))
                        .px(px(5.))
                        .rounded(px(999.))
                        .bg(t.c("control-on-tint"))
                        .text_size(px(t.ui - 2.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("control-on"))
                        .child(unread_count.to_string()),
                )
            })
            .child(
                row()
                    .flex_shrink_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(host_status_dot_color(t, host)),
                    )
                    .child(
                        div()
                            .max_w(px(88.))
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(state_label)),
                    ),
            )
            .when(host.online, |el| el.child(open_btn));

            let mut group = col().w_full().child(header);
            if expanded {
                group = group
                    .child(self.render_sidebar_host_body(host_idx, host, page, now_ms, false, cx));
            }
            root = root.child(group);
        }

        root
    }

    fn render_sidebar_host_body(
        &self,
        host_idx: usize,
        host: &ScopedRemoteHost,
        page: Option<&PageCache>,
        now_ms: i64,
        flat: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut body = col()
            .w_full()
            .when(!flat, |el| el.pl(px(14.)))
            .pr(px(4.))
            .gap(px(1.));

        if !host.online {
            return body.child(
                div()
                    .px(px(8.))
                    .py(px(5.))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(if host.state == HostConnState::Connecting {
                        t.tr("Connecting…", "正在连接…")
                    } else {
                        t.tr("Offline", "离线")
                    }),
            );
        }

        let Some(page) = page else {
            return body.child(
                div()
                    .px(px(8.))
                    .py(px(5.))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading…", "正在加载…")),
            );
        };

        if page.loading && page.items.is_empty() {
            return body.child(
                div()
                    .px(px(8.))
                    .py(px(5.))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading…", "正在加载…")),
            );
        }

        if let Some(code) = page.error.as_deref()
            && page.items.is_empty()
        {
            let retry_host = host.id.clone();
            return body.child(
                row()
                    .px(px(8.))
                    .py(px(5.))
                    .gap(px(6.))
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("danger"))
                            .child(safe_error_message(t, code)),
                    )
                    .child(compact_ghost_action(
                        t,
                        ("ws-side-retry", host_idx),
                        t.tr("Retry", "重试"),
                        false,
                        cx,
                        move |this, _, cx| {
                            this.refresh_workspace_host(
                                &retry_host,
                                WorkspaceKind::Sessions,
                                PageChannel::Background,
                                "",
                                false,
                                cx,
                            );
                        },
                    )),
            );
        }

        if page.items.is_empty() {
            return body.child(
                div()
                    .px(px(8.))
                    .py(px(5.))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(empty_label(t, WorkspaceKind::Sessions)),
            );
        }

        let expanded_all = self.live_hosts.index.is_rows_expanded(&host.id);
        let visible_len = if expanded_all || page.items.len() <= COMPACT_FOLD_LIMIT {
            page.items.len()
        } else {
            COMPACT_FOLD_LIMIT
        };

        for (item_idx, item) in page.items.iter().take(visible_len).enumerate() {
            let host_id = host.id.clone();
            let expected_gen = host.generation;
            let item_id = item.id.clone();
            let target_kind = item.resolved_target(WorkspaceKind::Sessions).to_owned();
            let title = if item.title.trim().is_empty() {
                item.id.clone()
            } else {
                item.title.clone()
            };
            let meta = item
                .project
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| item_time_label(t, item.updated_at, now_ms));

            let label = if flat {
                format!("{} · {}", title, host.name)
            } else {
                title.clone()
            };
            let item_key = host_idx * 1_000_000 + item_idx;
            body = body.child(
                activate_button(
                    t,
                    ("ws-side-item", item_key),
                    &label,
                    cx,
                    move |this, window, cx| {
                        this.activate_workspace_index_target(
                            TargetActivation {
                                host_id: host_id.clone(),
                                generation: expected_gen,
                                action: TargetAction::Workspace {
                                    kind: target_kind.clone(),
                                    id: item_id.clone(),
                                },
                                close_find: false,
                            },
                            window,
                            cx,
                        );
                    },
                )
                .w_full()
                .min_h(px(27.))
                .px(px(8.))
                .py(px(3.))
                .gap(px(6.))
                .rounded(px(6.))
                .hover(|s| s.bg(t.c("shell-hover")))
                .child(if item.unread {
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(t.c("control-on"))
                        .into_any_element()
                } else {
                    icon("BubbleChatIcon", 12., t.c("shell-faint")).into_any_element()
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(if item.unread {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(t.c("shell-ink"))
                        .child(SharedString::from(title)),
                )
                .when(flat, |el| {
                    let computer = host.id.clone();
                    let generation = host.generation;
                    let open = format!("{} · {}", t.tr("Open computer", "打开该电脑"), host.name);
                    el.child(
                        activate_stop_button(
                            t,
                            ("ws-flat-host", item_key),
                            &open,
                            cx,
                            move |this, window, cx| {
                                this.activate_workspace_index_target(
                                    TargetActivation {
                                        host_id: computer.clone(),
                                        generation,
                                        action: TargetAction::Workspace {
                                            kind: WorkspaceKind::Sessions.as_str().to_owned(),
                                            id: String::new(),
                                        },
                                        close_find: false,
                                    },
                                    window,
                                    cx,
                                );
                            },
                        )
                        .flex_none()
                        .max_w(px(86.))
                        .px(px(4.))
                        .py(px(2.))
                        .gap(px(3.))
                        .rounded(px(4.))
                        .bg(t.c("shell-chip"))
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .text_color(t.c("shell-muted"))
                        .text_size(px(t.ui - 2.))
                        .child(icon(platform_icon(&host.platform), 11., t.c("shell-muted")))
                        .child(div().min_w_0().truncate().child(host.name.clone())),
                    )
                })
                .when_some(meta, |el, text| {
                    el.child(
                        div()
                            .max_w(px(if flat { 54. } else { 76. }))
                            .flex_shrink_0()
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(text)),
                    )
                }),
            );
        }

        if page.items.len() > COMPACT_FOLD_LIMIT {
            let hidden = page.items.len() - COMPACT_FOLD_LIMIT;
            let fold_host = host.id.clone();
            let fold_label = if expanded_all {
                t.tr("Show less", "收起").to_owned()
            } else if t.zh {
                format!("展开其余 {hidden} 项")
            } else {
                format!("Show {hidden} more")
            };
            let fold_label = if flat {
                format!("{fold_label} · {}", host.name)
            } else {
                fold_label
            };
            body = body.child(row().px(px(4.)).pt(px(2.)).child(compact_ghost_action(
                t,
                ("ws-side-fold", host_idx),
                &fold_label,
                false,
                cx,
                move |this, _, cx| {
                    this.live_hosts.index.toggle_rows_expanded(&fold_host);
                    cx.notify();
                },
            )));
        }

        if page.next.is_some() && (expanded_all || page.items.len() <= COMPACT_FOLD_LIMIT) {
            let more_host = host.id.clone();
            let loading_more = page.loading_more;
            let label = if loading_more {
                t.tr("Loading…", "加载中…")
            } else {
                t.tr("Load more", "加载更多")
            };
            let label = if flat {
                format!("{label} · {}", host.name)
            } else {
                label.to_owned()
            };
            body = body.child(row().px(px(4.)).pt(px(2.)).child(compact_ghost_action(
                t,
                ("ws-side-more", host_idx),
                &label,
                loading_more,
                cx,
                move |this, _, cx| {
                    this.load_more_workspace_host(
                        &more_host,
                        WorkspaceKind::Sessions,
                        PageChannel::Background,
                        "",
                        false,
                        cx,
                    );
                },
            )));
        }

        body
    }

    fn render_page_remote_groups(
        &self,
        kind: WorkspaceKind,
        channel: PageChannel,
        query: &str,
        include_archived: bool,
        remotes: &[ScopedRemoteHost],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let now_ms = now_unix_ms();
        let close_find = channel == PageChannel::Search;
        let mut stack = col().w_full().gap(px(10.)).mb(px(14.));

        for (host_idx, host) in remotes.iter().enumerate() {
            let expanded =
                self.live_hosts
                    .index
                    .is_host_expanded(&host.id, kind, channel, host.online);
            let key =
                PageKey::new_with_archived(host.id.clone(), kind, channel, query, include_archived);
            let page = self.live_hosts.index.pages.get(&key);
            let count = host_count_label(page);
            let state_label = host_state_text(t, host, now_ms);
            let toggle_id = host.id.clone();
            let online = host.online;
            let open_host_id = host.id.clone();
            let open_gen = host.generation;
            let refresh_host_id = host.id.clone();
            let refresh_query = query.to_owned();
            let loading = page.is_some_and(|p| p.loading);

            let mut header_actions = row()
                .flex_shrink_0()
                .gap(px(6.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if host.online {
                header_actions = header_actions
                    .child(
                        activate_stop_button(
                            t,
                            ("ws-page-refresh", host_idx),
                            t.tr("Refresh", "刷新"),
                            cx,
                            move |this, _, cx| {
                                if !loading {
                                    this.refresh_workspace_host(
                                        &refresh_host_id,
                                        kind,
                                        channel,
                                        &refresh_query,
                                        include_archived,
                                        cx,
                                    );
                                }
                            },
                        )
                        .size(px(24.))
                        .justify_center()
                        .rounded(px(6.))
                        .when(!loading, |el| el.hover(|s| s.bg(t.c("shell-hover"))))
                        .when(loading, |el| el.opacity(0.45).cursor_default())
                        .child(icon(
                            "RefreshIcon",
                            13.,
                            t.c("shell-muted"),
                        )),
                    )
                    .child(compact_secondary_action::<true>(
                        t,
                        ("ws-page-open-host", host_idx),
                        t.tr("Open", "打开"),
                        Some("ArrowUpRight01Icon"),
                        false,
                        cx,
                        move |this, window, cx| {
                            this.activate_workspace_index_target(
                                TargetActivation {
                                    host_id: open_host_id.clone(),
                                    generation: open_gen,
                                    action: TargetAction::Workspace {
                                        kind: kind.open_host_kind().to_owned(),
                                        id: String::new(),
                                    },
                                    close_find,
                                },
                                window,
                                cx,
                            );
                        },
                    ));
            }

            let header = activate_button(
                t,
                ("ws-page-host-head", host_idx),
                &host.name,
                cx,
                move |this, _, cx| {
                    this.live_hosts
                        .index
                        .toggle_host_expanded(&toggle_id, kind, channel, online);
                    cx.notify();
                },
            )
            .aria_expanded(expanded)
            .w_full()
            .min_h(px(42.))
            .px(px(14.))
            .py(px(8.))
            .gap(px(8.))
            .hover(|s| s.bg(t.c("shell-hover")))
            .child(icon(
                if expanded {
                    "ArrowDown01Icon"
                } else {
                    "ArrowRight01Icon"
                },
                14.,
                t.c("shell-faint"),
            ))
            .child(
                row()
                    .flex_none()
                    .when(!host.online, |el| el.opacity(0.6))
                    .child(icon(platform_icon(&host.platform), 15., t.c("shell-muted"))),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-strong"))
                    .when(!host.online, |el| el.opacity(0.65))
                    .child(SharedString::from(host.name.clone())),
            )
            .when_some(count, |el, n| {
                el.child(controls::status_pill(t, controls::PillTone::Neutral, &n))
            })
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(host_status_dot_color(t, host)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(SharedString::from(state_label)),
                    ),
            )
            .child(header_actions);

            let mut card = controls::card(t, false).mt(px(0.)).child(header);
            if expanded {
                card = card.child(
                    div()
                        .border_t(px(0.5))
                        .border_color(t.c("border-subtle"))
                        .child(self.render_page_host_body(
                            host_idx,
                            kind,
                            channel,
                            query,
                            include_archived,
                            host,
                            page,
                            now_ms,
                            cx,
                        )),
                );
            }
            stack = stack.child(card);
        }

        stack
    }

    #[allow(clippy::too_many_arguments)]
    fn render_page_host_body(
        &self,
        host_idx: usize,
        kind: WorkspaceKind,
        channel: PageChannel,
        query: &str,
        include_archived: bool,
        host: &ScopedRemoteHost,
        page: Option<&PageCache>,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let close_find = channel == PageChannel::Search;

        if !host.online {
            let note = if host.state == HostConnState::Connecting {
                t.tr(
                    "Connecting to this computer. Items will appear automatically.",
                    "正在连接该电脑，连上后将自动加载。",
                )
            } else if host.state == HostConnState::Stopped {
                t.tr(
                    "Connection to this computer is stopped. Check Settings › Remote.",
                    "与该电脑的连接已停止，请在设置 › 远程控制中检查。",
                )
            } else {
                t.tr(
                    "This computer is offline. Items load automatically once it reconnects.",
                    "该电脑当前离线，重新连上后会自动加载。",
                )
            };
            return col().px(px(14.)).py(px(12.)).child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(note),
            );
        }

        let Some(page) = page else {
            return col().px(px(14.)).py(px(12.)).child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading…", "正在加载…")),
            );
        };

        if page.loading && page.items.is_empty() {
            return col().px(px(14.)).py(px(12.)).child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading…", "正在加载…")),
            );
        }

        if let Some(code) = page.error.as_deref()
            && page.items.is_empty()
        {
            let retry_host = host.id.clone();
            let retry_query = query.to_owned();
            return row()
                .px(px(14.))
                .py(px(12.))
                .gap(px(10.))
                .justify_between()
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(icon("AlertCircleIcon", 15., t.c("danger")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("danger"))
                                .child(safe_error_message(t, code)),
                        ),
                )
                .child(compact_secondary_action::<false>(
                    t,
                    ("ws-page-retry", host_idx),
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    false,
                    cx,
                    move |this, _, cx| {
                        this.refresh_workspace_host(
                            &retry_host,
                            kind,
                            channel,
                            &retry_query,
                            include_archived,
                            cx,
                        );
                    },
                ));
        }

        if page.items.is_empty() {
            return col().px(px(14.)).py(px(12.)).child(
                div()
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-muted"))
                    .child(empty_label(t, kind)),
            );
        }

        let mut list = col().w_full();
        for (item_idx, item) in page.items.iter().enumerate() {
            let host_id = host.id.clone();
            let expected_gen = host.generation;
            let item_id = item.id.clone();
            let target_str = item.resolved_target(kind);
            let target_kind = WorkspaceKind::parse(target_str).unwrap_or(kind);
            let target_owned = target_str.to_owned();
            let title = if item.title.trim().is_empty() {
                item.id.clone()
            } else {
                item.title.clone()
            };
            let subtitle = item_subtitle(item);
            let ago = item_time_label(t, item.updated_at, now_ms);
            let status = format_item_status(t, item);
            let archived_session = item.archived && target_kind == WorkspaceKind::Sessions;
            let plugin_target = if target_kind == WorkspaceKind::PluginResult {
                item.plugin_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|plugin_id| crate::host::remote::RemotePluginSearchTarget {
                        plugin_id: plugin_id.to_owned(),
                        entry_id: item.entry_id.clone().unwrap_or_default(),
                        row_id: item.row_id.clone().unwrap_or_default(),
                        open_home: item.open_home,
                        view: item.view.clone(),
                        params: item.params.clone(),
                        url: item.url.clone(),
                    })
            } else {
                None
            };

            let row_el = activate_button(
                t,
                ("ws-page-item", host_idx * 1_000_000 + item_idx),
                &title,
                cx,
                move |this, window, cx| {
                    let action = if let Some(plugin) = plugin_target.clone() {
                        TargetAction::PluginSearchResult(plugin)
                    } else if archived_session {
                        TargetAction::ArchivedSession {
                            session_id: item_id.clone(),
                        }
                    } else {
                        TargetAction::Workspace {
                            kind: target_owned.clone(),
                            id: item_id.clone(),
                        }
                    };
                    this.activate_workspace_index_target(
                        TargetActivation {
                            host_id: host_id.clone(),
                            generation: expected_gen,
                            action,
                            close_find,
                        },
                        window,
                        cx,
                    );
                },
            )
            .w_full()
            .min_h(px(44.))
            .px(px(14.))
            .py(px(8.))
            .gap(px(10.))
            .when(item_idx > 0, |el| {
                el.border_t(px(0.5)).border_color(t.c("border-subtle"))
            })
            .hover(|s| s.bg(t.c("shell-hover")))
            .child(
                row()
                    .flex_none()
                    .gap(px(6.))
                    .when(item.unread, |el| {
                        el.child(div().size(px(6.)).rounded_full().bg(t.c("control-on")))
                    })
                    .child(icon(kind_icon(target_kind), 15., t.c("shell-muted"))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.ui))
                                    .font_weight(if item.unread {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(t.c("shell-strong"))
                                    .child(SharedString::from(title)),
                            )
                            .when(kind == WorkspaceKind::Search, |el| {
                                el.child(controls::status_pill(
                                    t,
                                    controls::PillTone::Neutral,
                                    kind_badge_label(t, target_kind),
                                ))
                            })
                            .when_some(status, |el, st| {
                                el.child(controls::status_pill(t, controls::PillTone::Neutral, &st))
                            }),
                    )
                    .when_some(subtitle, |el, text| {
                        el.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 1.))
                                .line_height(px(16.))
                                .text_color(t.c("shell-muted"))
                                .child(SharedString::from(text)),
                        )
                    }),
            )
            .when_some(ago, |el, text| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-muted"))
                        .child(SharedString::from(text)),
                )
            })
            .child(icon("ArrowRight01Icon", 14., t.c("shell-faint")));

            list = list.child(row_el);
        }

        if let Some(code) = page.error.as_deref() {
            let retry_host = host.id.clone();
            let retry_query = query.to_owned();
            list = list.child(
                row()
                    .px(px(14.))
                    .py(px(8.))
                    .gap(px(8.))
                    .justify_between()
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("danger"))
                            .child(safe_error_message(t, code)),
                    )
                    .child(compact_ghost_action(
                        t,
                        ("ws-page-retry-inline", host_idx),
                        t.tr("Retry", "重试"),
                        false,
                        cx,
                        move |this, _, cx| {
                            this.refresh_workspace_host(
                                &retry_host,
                                kind,
                                channel,
                                &retry_query,
                                include_archived,
                                cx,
                            );
                        },
                    )),
            );
        }

        if page.next.is_some() {
            let more_host = host.id.clone();
            let more_query = query.to_owned();
            let loading_more = page.loading_more;
            let label = if loading_more {
                t.tr("Loading…", "加载中…")
            } else {
                t.tr("Load more", "加载更多")
            };
            list = list.child(
                row()
                    .px(px(14.))
                    .py(px(8.))
                    .justify_center()
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .child(compact_secondary_action::<false>(
                        t,
                        ("ws-page-load-more", host_idx),
                        label,
                        None,
                        loading_more,
                        cx,
                        move |this, _, cx| {
                            this.load_more_workspace_host(
                                &more_host,
                                kind,
                                channel,
                                &more_query,
                                include_archived,
                                cx,
                            );
                        },
                    )),
            );
        }

        list
    }
}
