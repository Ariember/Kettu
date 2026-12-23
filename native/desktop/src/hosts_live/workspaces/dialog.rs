//! Modal dialogs for creating and deleting saved multi-host workspaces.
use gpui::{
    Context, Div, FontWeight, MouseButton, Role, SharedString, Window, div, prelude::*, px,
};

use super::{
    CreateDialog, DeleteDialog, PairedHost, normalize_workspace_name, view::checkbox_mark,
};
use crate::{
    Workbench,
    hosts_live::{
        platform_icon,
        view::{button, styled_input},
    },
    settings::{controls, host_os_mark},
    ui::{Theme, col, dialog_shadow, icon, row, test_target},
};

fn host_glyph(host: &PairedHost) -> &'static str {
    if host.is_self {
        host_os_mark()
    } else {
        platform_icon(&host.platform)
    }
}

fn selected_count_hint(t: Theme, count: usize) -> String {
    if count == 0 {
        return t.setting("hosts.workspaces.selectAtLeastOne").to_owned();
    }
    let key = if !t.zh && count == 1 {
        "hosts.workspaces.selectedCount_one"
    } else {
        "hosts.workspaces.selectedCount_other"
    };
    t.setting(key).replace("{{count}}", &count.to_string())
}

fn dialog_note(t: Theme, text: impl Into<String>) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px(18.))
        .text_color(t.c("text-secondary"))
        .child(SharedString::from(text.into()))
}

fn order_btn(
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
    btn.size(px(22.))
        .justify_center()
        .rounded(px(5.))
        .child(icon(glyph, 12., t.c("shell-muted")))
}

impl Workbench {
    /// Renders the active workspace modal dialog (Create or Delete confirmation), if open.
    pub(crate) fn workspace_dialog(&self, cx: &mut Context<Self>) -> Option<Div> {
        if let Some(dialog) = self.live_hosts.workspaces.create_dialog.as_ref() {
            return Some(self.render_create_workspace_dialog(dialog, cx));
        }
        if let Some(dialog) = self.live_hosts.workspaces.delete_dialog.as_ref() {
            return Some(self.render_delete_workspace_dialog(dialog, cx));
        }
        None
    }

    fn render_create_workspace_dialog(&self, dialog: &CreateDialog, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let paired_hosts = self.paired_workspace_hosts();
        let raw_name = dialog.name_input.read(cx).value().to_string();
        let normalized = normalize_workspace_name(&raw_name);
        let selected_count = dialog.selected_ids.len();
        let can_create = !dialog.saving
            && !self.live_hosts.workspaces.is_busy()
            && !normalized.is_empty()
            && selected_count > 0;

        let mut checklist = col()
            .id("create-workspace-checklist")
            .role(Role::Group)
            .aria_label(t.setting("hosts.workspaces.membersLabel"))
            .max_h(px(220.))
            .overflow_y_scroll()
            .p(px(6.))
            .gap(px(2.))
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"));

        for (idx, host) in paired_hosts.iter().enumerate() {
            let selected_pos = dialog.selected_ids.iter().position(|id| id == &host.id);
            let checked = selected_pos.is_some();
            let toggle_id = host.id.clone();

            let mut row_el = row()
                .id(("create-ws-host", idx))
                .role(Role::CheckBox)
                .aria_label(SharedString::from(host.name.clone()))
                .aria_toggled(checked.into())
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .min_h(px(30.))
                .px(px(8.))
                .py(px(4.))
                .gap(px(8.))
                .rounded(px(6.))
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_create_workspace_host(&toggle_id, cx);
                }))
                .child(checkbox_mark(t, checked, dialog.saving))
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

            if let Some(pos) = selected_pos
                && selected_count > 1
            {
                let up_id = host.id.clone();
                let down_id = host.id.clone();
                row_el = row_el.child(
                    row()
                        .flex_shrink_0()
                        .gap(px(2.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(order_btn(
                            t,
                            ("create-ws-up", idx),
                            t.tr("Move computer up", "上移电脑"),
                            "ArrowUp01Icon",
                            pos == 0 || dialog.saving,
                            cx,
                            move |this, _, cx| {
                                cx.stop_propagation();
                                this.reorder_create_workspace_host(&up_id, -1, cx);
                            },
                        ))
                        .child(order_btn(
                            t,
                            ("create-ws-down", idx),
                            t.tr("Move computer down", "下移电脑"),
                            "ArrowDown01Icon",
                            pos + 1 >= selected_count || dialog.saving,
                            cx,
                            move |this, _, cx| {
                                cx.stop_propagation();
                                this.reorder_create_workspace_host(&down_id, 1, cx);
                            },
                        )),
                );
            }

            checklist = checklist.child(row_el);
        }

        let close = button(t, "create-workspace-close", t.tr("Close", "关闭"))
            .size(px(26.))
            .justify_center()
            .rounded(px(7.))
            .hover(|s| s.bg(t.c("shell-hover")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_workspace_dialogs(window, cx);
            }))
            .child(icon("Cancel01Icon", 16., t.c("shell-muted")));

        let title = t.setting("hosts.workspaces.createTitle");
        let create_btn = controls::primary_btn(
            t,
            "create-workspace-submit",
            t.setting("hosts.workspaces.createAction"),
            None,
            cx,
            move |this, _, cx| {
                if can_create {
                    this.submit_create_workspace(cx);
                }
            },
        )
        .when(!can_create, |el| el.opacity(0.5).cursor_default());

        let panel = col()
            .id("settings-workspace-create-dialog")
            .role(Role::Dialog)
            .aria_label(title)
            .track_focus(&dialog.focus)
            .w_full()
            .max_w(px(460.))
            .max_h_full()
            .bg(t.c("popover"))
            .rounded(px(16.))
            .shadow(dialog_shadow(t))
            .p(px(20.))
            .gap(px(16.))
            .child(
                col()
                    .gap(px(4.))
                    .flex_shrink_0()
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(t.ui + 3.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(title),
                            )
                            .child(close),
                    )
                    .child(dialog_note(
                        t,
                        t.setting("hosts.workspaces.createDescription"),
                    )),
            )
            .child(
                col()
                    .gap(px(12.))
                    .min_h_0()
                    .child(
                        col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(t.setting("hosts.workspaces.nameLabel")),
                            )
                            .child(styled_input(
                                t,
                                &dialog.name_input,
                                false,
                                dialog.error.is_some() && normalized.is_empty(),
                            )),
                    )
                    .child(
                        col()
                            .gap(px(6.))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-strong"))
                                            .child(t.setting("hosts.workspaces.membersLabel")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(selected_count_hint(t, selected_count)),
                                    ),
                            )
                            .child(checklist),
                    )
                    .when_some(dialog.error.as_deref(), |el, err| {
                        el.child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .line_height(px(17.))
                                .text_color(t.c("danger"))
                                .child(SharedString::from(err.to_owned())),
                        )
                    }),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .justify_end()
                    .gap(px(8.))
                    .child(controls::ghost_btn(
                        t,
                        "create-workspace-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, window, cx| {
                            this.close_workspace_dialogs(window, cx);
                        },
                    ))
                    .child(test_target(row(), "create-workspace-submit").child(create_btn)),
            );

        div()
            .absolute()
            .inset_0()
            .p(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(if t.dark { 0.44 } else { 0.22 }))
            .child(
                div()
                    .id("settings-workspace-create-scrim")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                        this.close_workspace_dialogs(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    })),
            )
            .child(panel.occlude())
    }

    fn render_delete_workspace_dialog(&self, dialog: &DeleteDialog, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let title = t
            .setting("hosts.workspaces.deleteTitle")
            .replace("{{name}}", &dialog.workspace_name);
        let body = t
            .setting("hosts.workspaces.deleteBody")
            .replace("{{name}}", &dialog.workspace_name);
        let ledger = row()
            .px(px(12.))
            .py(px(10.))
            .gap(px(12.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(t.ui - 1.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Stays", "保留")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(t.ui - 1.))
                    .line_height(px(17.))
                    .text_color(t.c("shell-ink"))
                    .child(t.setting("hosts.workspaces.deleteKeepsHosts")),
            );

        let busy = dialog.saving || self.live_hosts.workspaces.is_busy();
        let confirm = controls::danger_btn(
            t,
            "delete-workspace-confirm",
            t.setting("hosts.workspaces.deleteConfirm"),
            true,
            cx,
            move |this, _, cx| {
                if !busy {
                    this.confirm_delete_workspace(cx);
                }
            },
        )
        .when(busy, |el| el.opacity(0.5).cursor_default());

        let panel = col()
            .id("settings-workspace-delete-dialog")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .track_focus(&dialog.focus)
            .w_full()
            .max_w(px(420.))
            .bg(t.c("popover"))
            .rounded(px(16.))
            .shadow(dialog_shadow(t))
            .p(px(20.))
            .gap(px(14.))
            .child(
                col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(t.ui + 3.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(SharedString::from(title)),
                    )
                    .child(dialog_note(t, body)),
            )
            .child(ledger)
            .when_some(dialog.error.as_deref(), |el, err| {
                el.child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(17.))
                        .text_color(t.c("danger"))
                        .child(SharedString::from(err.to_owned())),
                )
            })
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .child(controls::ghost_btn(
                        t,
                        "delete-workspace-cancel",
                        t.tr("Cancel", "取消"),
                        cx,
                        |this, window, cx| {
                            this.close_workspace_dialogs(window, cx);
                        },
                    ))
                    .child(test_target(row(), "delete-workspace-confirm").child(confirm)),
            );

        div()
            .absolute()
            .inset_0()
            .p(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(if t.dark { 0.44 } else { 0.22 }))
            .child(
                div()
                    .id("settings-workspace-delete-scrim")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                        this.close_workspace_dialogs(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    })),
            )
            .child(panel.occlude())
    }
}
