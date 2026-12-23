//! Settings › Remote › Workspaces card and inline workspace editor view.
use gpui::{
    Context, Div, FontWeight, MouseButton, Role, SharedString, Window, div, prelude::*, px,
};

use super::{
    HostWorkspace, MAX_HOST_WORKSPACES, PairedHost, WORKSPACES_ROW_ID, resolved_paired_members,
    safe_workspace_error, workspace_filter_of,
};
use crate::{
    Workbench,
    hosts_live::{
        platform_icon,
        view::{BannerTone, button, render_banner, styled_input},
    },
    settings::{controls, host_os_mark},
    ui::{Theme, col, icon, row, test_target},
};

fn group_note(t: Theme, text: &str) -> Div {
    div()
        .mt(px(10.))
        .px(px(2.))
        .text_size(px(t.ui - 0.5))
        .line_height(px(18.))
        .text_color(t.c("shell-muted"))
        .child(SharedString::from(text.to_owned()))
}

fn host_glyph(host: &PairedHost) -> &'static str {
    if host.is_self {
        host_os_mark()
    } else {
        platform_icon(&host.platform)
    }
}

fn members_button_label(t: Theme, count: usize) -> String {
    let key = if !t.zh && count == 1 {
        "hosts.workspaces.membersButton_one"
    } else {
        "hosts.workspaces.membersButton_other"
    };
    t.setting(key).replace("{{count}}", &count.to_string())
}

pub(super) fn checkbox_mark(t: Theme, checked: bool, disabled: bool) -> Div {
    row()
        .size(px(16.))
        .justify_center()
        .flex_none()
        .rounded(px(4.))
        .border_1()
        .border_color(t.c(if checked {
            "shell-switch-on"
        } else {
            "border-strong"
        }))
        .bg(t.c(if checked {
            "shell-switch-on"
        } else {
            "shell-card"
        }))
        .when(disabled, |el| el.opacity(0.45))
        .when(checked, |el| {
            el.child(icon("Tick02Icon", 12., t.c("on-fill")))
        })
}

fn icon_action_btn(
    t: Theme,
    id: impl Into<gpui::ElementId>,
    label: &str,
    glyph: &'static str,
    disabled: bool,
    cx: &mut Context<Workbench>,
    on_click: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> gpui::Stateful<Div> {
    let btn = if disabled {
        row()
            .id(id)
            .role(Role::Button)
            .aria_label(SharedString::new(label))
            .opacity(0.35)
    } else {
        button(t, id, label)
            .hover(|s| s.bg(t.c("shell-hover")))
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
    };
    btn.size(px(26.))
        .justify_center()
        .rounded(px(6.))
        .child(icon(glyph, 14., t.c("shell-muted")))
}

impl Workbench {
    /// Renders the Workspaces section inside Settings › Remote (`hosts.workspaces`).
    pub(crate) fn render_host_workspaces_section(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.services_ready() {
            self.load_host_workspaces(cx);
        }

        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let state = &self.live_hosts.workspaces;
        let workspaces = state.workspaces().to_vec();
        let loaded = state.is_loaded();
        let failed = state.failed;
        let busy = state.is_busy();
        let last_error = state.last_error.clone();
        let at_limit = workspaces.len() >= MAX_HOST_WORKSPACES;
        let can_create = !at_limit && !self.is_remote_workspace() && self.live.is_some();

        let new_btn: gpui::AnyElement = if can_create {
            test_target(row(), "workspaces-new")
                .child(controls::secondary_btn(
                    t,
                    "live-workspaces-new",
                    t.setting("hosts.workspaces.newButton"),
                    Some("Add01Icon"),
                    cx,
                    |this, window, cx| this.open_create_workspace_dialog(window, cx),
                ))
                .into_any_element()
        } else {
            controls::disabled_secondary_btn_small(
                t,
                "live-workspaces-new-disabled",
                t.setting("hosts.workspaces.newButton"),
            )
            .into_any_element()
        };

        let count = (!workspaces.is_empty()).then_some(workspaces.len());
        let heading = if narrow {
            col()
                .gap(px(8.))
                .child(controls::group_head(
                    t,
                    t.setting("hosts.workspaces.group"),
                    count,
                    None,
                    None,
                ))
                .child(row().child(new_btn))
        } else {
            controls::group_head(
                t,
                t.setting("hosts.workspaces.group"),
                count,
                Some(new_btn),
                None,
            )
        };

        let mut section = col().child(heading);

        if let Some(code) = last_error.as_deref()
            && loaded
        {
            let actions = row()
                .gap(px(6.))
                .child(controls::ghost_btn_small(
                    t,
                    "live-workspaces-dismiss-error",
                    t.tr("Dismiss", "关闭"),
                    cx,
                    |this, _, cx| {
                        this.live_hosts.workspaces.last_error = None;
                        cx.notify();
                    },
                ))
                .when(!busy, |el| {
                    el.child(controls::secondary_btn_small(
                        t,
                        "live-workspaces-retry-error",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| this.refresh_host_workspaces(cx),
                    ))
                });
            section = section.child(render_banner(
                t,
                narrow,
                BannerTone {
                    bg: t.c("danger-tint"),
                    border: t.c("danger-border"),
                    fg: t.c("danger"),
                    glyph: "AlertCircleIcon",
                },
                safe_workspace_error(t, code),
                None,
                None,
                actions,
            ));
        }

        let card_inner = if !loaded && self.live.is_some() {
            if failed {
                let reason = last_error.as_deref().map_or_else(
                    || {
                        t.tr(
                            "Could not load saved workspaces from this computer.",
                            "无法读取本机保存的工作区列表。",
                        )
                    },
                    |code| safe_workspace_error(t, code),
                );
                col()
                    .py(px(20.))
                    .px(px(16.))
                    .items_center()
                    .gap(px(8.))
                    .child(icon("AlertCircleIcon", 18., t.c("danger")))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Failed to load workspaces", "读取工作区失败")),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-muted"))
                            .child(reason),
                    )
                    .child(controls::secondary_btn_small(
                        t,
                        "live-workspaces-retry-initial",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| this.refresh_host_workspaces(cx),
                    ))
            } else {
                col()
                    .py(px(20.))
                    .px(px(16.))
                    .items_center()
                    .gap(px(6.))
                    .child(icon("Layers01Icon", 18., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Loading workspaces…", "正在读取工作区…")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(t.setting("hosts.workspaces.description")),
                    )
            }
        } else if workspaces.is_empty() {
            col()
                .py(px(18.))
                .px(px(16.))
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(t.setting("hosts.workspaces.emptyTitle")),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(17.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("hosts.workspaces.emptyHint")),
                )
        } else {
            let paired_hosts = self.paired_workspace_hosts();
            let total = workspaces.len();
            let mut list = col();
            for (index, workspace) in workspaces.iter().enumerate() {
                list = list.child(self.render_workspace_row(
                    index,
                    total,
                    workspace,
                    &paired_hosts,
                    cx,
                ));
            }
            list
        };

        let anchored = self.settings.row_state().apply(
            col().id(WORKSPACES_ROW_ID).child(card_inner),
            WORKSPACES_ROW_ID,
            t,
            true,
            t.setting("hosts.workspaces.group"),
        );

        section
            .child(controls::card(t, false).child(anchored))
            .child(group_note(t, t.setting("hosts.workspaces.note")))
    }

    fn render_workspace_row(
        &self,
        index: usize,
        total: usize,
        workspace: &HostWorkspace,
        paired_hosts: &[PairedHost],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let state = &self.live_hosts.workspaces;
        let expanded = state.expanded_ids.contains(&workspace.id);
        let active_key = workspace_filter_of(&workspace.id);
        let is_active = state.active_filter.as_deref() == Some(active_key.as_str());
        let row_error = state.row_errors.get(&workspace.id).cloned();

        let members = resolved_paired_members(workspace, paired_hosts);
        let paired_member_count = members.len();
        let member_sep = t.setting("hosts.workspaces.memberSep");
        let summary = if paired_member_count > 0 {
            members
                .iter()
                .map(|host| host.name.as_str())
                .collect::<Vec<_>>()
                .join(member_sep)
        } else {
            t.setting("hosts.workspaces.noPairedMembers").to_owned()
        };

        let tile = row()
            .flex_shrink_0()
            .size(px(28.))
            .justify_center()
            .rounded(px(7.))
            .bg(t.c("control-on-tint"))
            .child(icon("Layers01Icon", 14., t.c("control-on")));

        let editing = state
            .rename_editor
            .as_ref()
            .filter(|e| e.workspace_id == workspace.id);
        let title_line: Div = if let Some(edit) = editing {
            col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(
                    styled_input(t, &edit.input, false, edit.error.is_some())
                        .h(px(28.))
                        .w(px(210.))
                        .max_w_full(),
                )
                .when_some(edit.error.as_deref(), |el, err| {
                    el.child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("danger"))
                            .child(SharedString::from(err.to_owned())),
                    )
                })
        } else {
            let rename_id = workspace.id.clone();
            let rename_label = t
                .setting("hosts.workspaces.rename")
                .replace("{{name}}", &workspace.name);
            let editable = !self.is_remote_workspace() && self.live.is_some();
            row()
                .min_w_0()
                .gap(px(6.))
                .flex_wrap()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui))
                        .line_height(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(SharedString::from(workspace.name.clone())),
                )
                .when(editable, |el| {
                    el.child(
                        button(t, ("workspace-rename", index), &rename_label)
                            .size(px(22.))
                            .rounded(px(5.))
                            .justify_center()
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.begin_workspace_rename(&rename_id, window, cx);
                            }))
                            .child(icon("Edit02Icon", 13., t.c("shell-faint"))),
                    )
                })
                .when(is_active, |el| {
                    el.child(controls::status_pill(
                        t,
                        controls::PillTone::Accent,
                        t.setting("hosts.workspaces.activeBadge"),
                    ))
                })
        };

        let info = col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(title_line)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(16.))
                    .text_color(if paired_member_count == 0 {
                        t.c("settings-warn-ink")
                    } else {
                        t.c("shell-muted")
                    })
                    .child(SharedString::from(summary)),
            )
            .when_some(row_error, |el, err| {
                el.child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .line_height(px(16.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(err)),
                )
            });

        let open_id = workspace.id.clone();
        let toggle_id = workspace.id.clone();
        let delete_id = workspace.id.clone();
        let up_id = workspace.id.clone();
        let down_id = workspace.id.clone();
        let delete_label = t
            .setting("hosts.workspaces.deleteButton")
            .replace("{{name}}", &workspace.name);
        let members_label = members_button_label(t, paired_member_count);
        let members_toggle = button(t, ("workspace-members-toggle", index), &members_label)
            .aria_expanded(expanded)
            .h(px(26.))
            .px(px(8.))
            .gap(px(4.))
            .rounded(px(6.))
            .text_size(px(t.ui - 1.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("shell-muted"))
            .hover(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.live_hosts.workspaces.toggle_expanded(&toggle_id);
                cx.notify();
            }))
            .child(SharedString::from(members_label))
            .child(icon(
                if expanded {
                    "ArrowUp01Icon"
                } else {
                    "ArrowDown01Icon"
                },
                13.,
                t.c("shell-muted"),
            ));

        let mut controls_bar = row().flex_shrink_0().gap(px(4.)).flex_wrap();
        if paired_member_count > 0 && !is_active {
            controls_bar = controls_bar.child(controls::secondary_btn_small(
                t,
                ("workspace-open", index),
                t.tr("Open", "打开"),
                None,
                cx,
                move |this, window, cx| {
                    this.open_host_workspace(&open_id, window, cx);
                },
            ));
        }
        if total > 1 {
            controls_bar = controls_bar
                .child(icon_action_btn(
                    t,
                    ("workspace-move-up", index),
                    t.tr("Move workspace up", "上移工作区"),
                    "ArrowUp01Icon",
                    index == 0,
                    cx,
                    move |this, _, cx| this.move_workspace(&up_id, -1, cx),
                ))
                .child(icon_action_btn(
                    t,
                    ("workspace-move-down", index),
                    t.tr("Move workspace down", "下移工作区"),
                    "ArrowDown01Icon",
                    index + 1 >= total,
                    cx,
                    move |this, _, cx| this.move_workspace(&down_id, 1, cx),
                ));
        }
        controls_bar = controls_bar.child(members_toggle).child(icon_action_btn(
            t,
            ("workspace-delete", index),
            &delete_label,
            "Delete02Icon",
            self.live.is_none(),
            cx,
            move |this, window, cx| this.open_delete_workspace_dialog(&delete_id, window, cx),
        ));

        let lead = row()
            .flex_1()
            .min_w_0()
            .gap(px(10.))
            .child(tile)
            .child(info);
        let top = if narrow {
            col()
                .py(px(12.))
                .px(px(14.))
                .gap(px(10.))
                .child(lead.w_full())
                .child(controls_bar)
        } else {
            row()
                .min_h(px(60.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .justify_between()
                .child(lead)
                .child(controls_bar)
        };

        let mut item = col().when(index > 0, |el| {
            el.border_t(px(0.5)).border_color(t.c("border-subtle"))
        });
        item =
            item.child(test_target(row(), &format!("workspace-row-{index}")).child(top.w_full()));

        if expanded {
            item = item.child(self.render_workspace_members(
                index,
                workspace,
                paired_hosts,
                paired_member_count,
                cx,
            ));
        }
        item
    }

    fn render_workspace_members(
        &self,
        workspace_index: usize,
        workspace: &HostWorkspace,
        paired_hosts: &[PairedHost],
        paired_member_count: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let narrow = self.settings.narrow_page;
        let group_label = t
            .setting("hosts.workspaces.membersGroupLabel")
            .replace("{{name}}", &workspace.name);

        let selected_paired = resolved_paired_members(workspace, paired_hosts);
        let selected_positions: std::collections::HashMap<&str, usize> = selected_paired
            .iter()
            .enumerate()
            .map(|(pos, host)| (host.id.as_str(), pos))
            .collect();
        let selected_total = selected_paired.len();

        let mut list = col()
            .id(("workspace-members-group", workspace_index))
            .role(Role::Group)
            .aria_label(SharedString::from(group_label))
            .gap(px(2.))
            .pb(px(12.))
            .pr(px(16.))
            .pl(px(if narrow { 14. } else { 52. }));

        for (host_idx, host) in paired_hosts.iter().enumerate() {
            let checked = workspace.host_ids.iter().any(|id| id == &host.id);
            let lock_last = checked && paired_member_count <= 1;
            let ws_id = workspace.id.clone();
            let host_id = host.id.clone();
            let can_toggle = !lock_last && self.live.is_some();

            let check_row = if can_toggle {
                row()
                    .id(("ws-member-check", workspace_index * 1024 + host_idx))
                    .role(Role::CheckBox)
                    .aria_label(SharedString::from(host.name.clone()))
                    .aria_toggled(checked.into())
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_workspace_member(&ws_id, &host_id, !checked, cx);
                    }))
            } else {
                row()
                    .id(("ws-member-check", workspace_index * 1024 + host_idx))
                    .role(Role::CheckBox)
                    .aria_label(SharedString::from(host.name.clone()))
                    .aria_toggled(checked.into())
            };

            let member_pos = selected_positions.get(host.id.as_str()).copied();
            let mut row_el = check_row
                .flex_1()
                .min_w_0()
                .min_h(px(30.))
                .px(px(8.))
                .py(px(4.))
                .gap(px(8.))
                .rounded(px(6.))
                .child(checkbox_mark(t, checked, lock_last))
                .child(
                    row()
                        .flex_none()
                        .when(host.offline, |el| el.opacity(0.6))
                        .child(icon(host_glyph(host), 14., t.c("shell-muted"))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink"))
                        .when(host.offline, |el| el.opacity(0.6))
                        .child(SharedString::from(host.name.clone())),
                )
                .when(host.is_self, |el| {
                    el.child(controls::status_pill(
                        t,
                        controls::PillTone::Neutral,
                        t.setting("hosts.self.badge"),
                    ))
                })
                .when(host.offline, |el| {
                    el.child(controls::status_pill(
                        t,
                        controls::PillTone::Neutral,
                        t.setting("hosts.state.offline"),
                    ))
                });

            if let Some(pos) = member_pos
                && selected_total > 1
                && self.live.is_some()
            {
                let ws_up = workspace.id.clone();
                let host_up = host.id.clone();
                let ws_down = workspace.id.clone();
                let host_down = host.id.clone();
                row_el = row_el.child(
                    row()
                        .flex_shrink_0()
                        .gap(px(2.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(icon_action_btn(
                            t,
                            ("ws-member-up", workspace_index * 1024 + host_idx),
                            t.tr("Move computer up", "上移电脑"),
                            "ArrowUp01Icon",
                            pos == 0,
                            cx,
                            move |this, _, cx| {
                                cx.stop_propagation();
                                this.move_workspace_member(&ws_up, &host_up, -1, cx);
                            },
                        ))
                        .child(icon_action_btn(
                            t,
                            ("ws-member-down", workspace_index * 1024 + host_idx),
                            t.tr("Move computer down", "下移电脑"),
                            "ArrowDown01Icon",
                            pos + 1 >= selected_total,
                            cx,
                            move |this, _, cx| {
                                cx.stop_propagation();
                                this.move_workspace_member(&ws_down, &host_down, 1, cx);
                            },
                        )),
                );
            }

            list = list.child(row_el);
        }

        if paired_member_count <= 1 {
            list = list.child(
                div()
                    .mt(px(4.))
                    .px(px(8.))
                    .text_size(px(t.ui - 1.5))
                    .line_height(px(16.))
                    .text_color(t.c("shell-muted"))
                    .child(t.setting("hosts.workspaces.keepOneMember")),
            );
        }

        col().child(list)
    }
}
