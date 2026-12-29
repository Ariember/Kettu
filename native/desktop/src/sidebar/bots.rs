//! Bots belong to the connected host and form a collapsible group before Pinned.
use super::{HoveredItem, Metrics, agent_mark_color, icon_btn, menu_divider, popover_shadows};
use crate::{
    Page, Workbench,
    bots_live::{
        LiveBot, LiveBotMode, LiveDetailTab,
        groups::{BotGroupEditor, LiveBotGroup, bot_group_error_label, valid_group_name},
    },
    host::live as host_live,
    ui::{col, icon, row},
};
use gpui::{
    Context, Div, Entity, FontWeight, KeyDownEvent, MouseButton, Role, SharedString, Stateful,
    Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

const MAX_EXPANDED_CHATS: usize = 6;
const MAX_FOLDED_AVATARS: usize = 4;
const MAX_IDLE_STACK_AVATARS: usize = 3;
pub(super) const BOT_HEAD_MENU_KEY: &str = "__kettu_bot_head_menu__";

pub(super) fn show_group(live: bool, loaded: bool, failed: bool) -> bool {
    live && (loaded || failed)
}

pub(super) fn show_idle_bots_card(live: bool, idle_count: usize, away: bool) -> bool {
    live && idle_count > 0 && !away
}

pub(super) fn bot_menu_action_enabled(away: bool, requires_online: bool) -> bool {
    !away || !requires_online
}

pub(super) fn show_new_bot_group_action(services_ready: bool, supported: bool, away: bool) -> bool {
    services_ready && supported && !away
}

pub(super) fn show_empty_new_bot_slot(empty: bool, open: bool) -> bool {
    empty && open
}

pub(super) fn swap_group_order(ids: &[String], from: usize, to: usize) -> Option<Vec<String>> {
    if from >= ids.len() || to >= ids.len() || from == to {
        return None;
    }
    let mut next = ids.to_vec();
    next.swap(from, to);
    Some(next)
}

impl Workbench {
    pub(super) fn render_new_bot_slot(&self, m: Metrics, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let active = self.page == Page::Bots
            && (self.live.is_none()
                || matches!(
                    self.live_bots.mode,
                    LiveBotMode::Create | LiveBotMode::ConnectExternal(_)
                ));
        let title = t.tr("New Bot", "新建 Bot");
        let hint = t.tr("Runs jobs on a schedule", "常驻的帮手，能定时干活");
        row()
            .id("sidebar-new-bot-slot")
            .role(Role::Button)
            .aria_label(title)
            .w_full()
            .py(m.snap(4.))
            .px(m.row_pad)
            .gap(m.snap(8.))
            .rounded(px(crate::settings::themes::radius(
                "sidebar-item-radius",
                super::ROW_RADIUS,
            )))
            .items_center()
            .flex_shrink_0()
            .cursor_pointer()
            .when(active, |el| el.bg(t.c("shell-select")))
            .when(!active, |el| el.hover(|s| s.bg(t.c("shell-hover"))))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .on_click(cx.listener(|this, _, window, cx| {
                this.sidebar.close_popups();
                this.live_bots.sidebar_menu_bot = None;
                this.live_bots.bot_groups.close_menus();
                this.navigate(Page::Bots, window, cx);
                if this.live.is_some() {
                    this.open_live_bot_create(window, cx);
                }
            }))
            .child(
                div()
                    .size(m.snap(32.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(m.snap(8.))
                    .border_1()
                    .border_dashed()
                    .border_color(t.c("border-strong"))
                    .child(icon("Add01Icon", 16., t.c("shell-muted"))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(m.text(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(m.text(17.))
                            .text_color(t.c("shell-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(m.text(12.))
                            .line_height(m.text(15.))
                            .text_color(t.c("shell-muted"))
                            .child(hint),
                    ),
            )
    }

    pub(super) fn append_bot_group(
        &self,
        mut scroller: Stateful<Div>,
        m: Metrics,
        child_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if self.services_ready() && self.live_bots.needs_sidebar_load() {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.live_bots.needs_sidebar_load() {
                        this.ensure_live_bots_list(cx);
                    }
                });
            });
        }
        if !show_group(
            self.live.is_some(),
            self.live_bots.is_loaded_for(self.active),
            self.live_bots.error.is_some(),
        ) {
            return scroller;
        }
        let t = self.theme;
        let hovered = self.sidebar.hovered == Some(HoveredItem::BotsHead);
        let open = !self.sidebar.bots_collapsed;
        let dense = self.sidebar.compact_bots;
        let active = self.page == Page::Bots;
        let head_menu_open = self.live_bots.sidebar_menu_bot.as_deref() == Some(BOT_HEAD_MENU_KEY);
        let can_import = self.services_ready();
        let away = self.is_live_bot_home_offline();
        let can_new_group = show_new_bot_group_action(
            self.services_ready(),
            self.live_bots.bot_groups.supported,
            away,
        );
        let bots = self.live_bots.sorted_bots();
        let total_count = bots.len();
        let running_count = bots.iter().filter(|b| b.status == "running").count();
        let empty = bots.is_empty()
            && self.live_bots.error.is_none()
            && self.live_bots.bot_groups.groups.is_empty();
        let slot_shown = show_empty_new_bot_slot(empty, open);
        let show_head_tools = hovered || head_menu_open;
        let title = t.tr("Bots", "Bot");

        let mut folded_avatars = row().gap(px(2.0)).items_center();
        if !open && !bots.is_empty() {
            for bot in bots.iter().take(MAX_FOLDED_AVATARS) {
                folded_avatars = folded_avatars.child(self.render_live_bot_avatar_quiet(bot, 16.));
            }
        }

        let head = row()
            .id("live-bot-group")
            .w_full()
            .h(m.sec_h)
            .px(m.row_pad)
            .rounded(px(6.))
            .flex_shrink_0()
            .on_hover(
                cx.listener(|this, &hov, _, cx| this.set_hovered(HoveredItem::BotsHead, hov, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.sidebar.close_popups();
                    this.live_bots.bot_groups.close_menus();
                    this.live_bots.sidebar_menu_bot = Some(BOT_HEAD_MENU_KEY.to_owned());
                    cx.notify();
                }),
            )
            .child(
                row()
                    .id("live-bot-toggle")
                    .role(Role::Button)
                    .aria_label(title)
                    .aria_expanded(open)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap(px(4.))
                    .cursor_pointer()
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_bots.sidebar_menu_bot = None;
                        this.live_bots.bot_groups.close_menus();
                        this.sidebar.bots_collapsed = !this.sidebar.bots_collapsed;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(m.text(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c(if active || hovered {
                                "shell-ink"
                            } else {
                                "shell-faint"
                            }))
                            .child(title),
                    )
                    .when(total_count > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("shell-faint"))
                                .child(total_count.to_string()),
                        )
                    })
                    .when(!open && running_count > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("control-on"))
                                .child(format!("· {running_count}")),
                        )
                    })
                    .when(hovered || !open, |el| {
                        el.child(crate::ui::chevron(
                            "live-bot-chevron",
                            open,
                            12.,
                            t.c("shell-faint"),
                            t,
                        ))
                    })
                    .when(!open && total_count > 0, |el| el.child(folded_avatars))
                    .map(|button| {
                        self.sidebar.row_focus.row(
                            button,
                            super::FocusRow::Bots,
                            active && !open,
                            cx,
                        )
                    }),
            )
            .when(!bots.is_empty() && hovered, |el| {
                el.child(
                    icon_btn(
                        "live-bot-density",
                        (24., 24.),
                        6.,
                        "UnfoldMoreIcon",
                        14.,
                        t.tr("Row size", "行尺寸"),
                        t.c("shell-muted"),
                        t.c("shell-chip"),
                        t,
                    )
                    .tab_stop(false)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar.compact_bots = !this.sidebar.compact_bots;
                        cx.notify();
                    })),
                )
            })
            .when(show_head_tools, |el| {
                el.child(
                    icon_btn(
                        "live-bot-board",
                        (24., 24.),
                        6.,
                        "MoreHorizontalIcon",
                        14.,
                        t.tr("Bot menu", "Bot 菜单"),
                        t.c("shell-muted"),
                        t.c("shell-chip"),
                        t,
                    )
                    .tab_stop(false)
                    .when(head_menu_open, |el| el.bg(t.c("shell-chip")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_bots.bot_groups.close_menus();
                        if this.live_bots.sidebar_menu_bot.as_deref() == Some(BOT_HEAD_MENU_KEY) {
                            this.live_bots.sidebar_menu_bot = None;
                        } else {
                            this.sidebar.close_popups();
                            this.live_bots.sidebar_menu_bot = Some(BOT_HEAD_MENU_KEY.to_owned());
                        }
                        cx.notify();
                    })),
                )
            })
            .when(!slot_shown && show_head_tools, |el| {
                el.child(
                    icon_btn(
                        "live-bot-add",
                        (24., 24.),
                        6.,
                        "Add01Icon",
                        14.,
                        t.tr("New Bot", "新建 Bot"),
                        t.c("shell-muted"),
                        t.c("shell-chip"),
                        t,
                    )
                    .tab_stop(false)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.live_bots.sidebar_menu_bot = None;
                        this.live_bots.bot_groups.close_menus();
                        this.navigate(Page::Bots, window, cx);
                        this.open_live_bot_create(window, cx);
                    })),
                )
            });
        scroller = scroller.child(head);
        *child_ix += 1;
        if head_menu_open {
            let head_menu = col()
                .id("live-bot-head-menu")
                .w_full()
                .px(m.row_pad)
                .py(px(3.))
                .flex_shrink_0()
                .child(
                    col()
                        .w_full()
                        .p(px(4.))
                        .gap(px(2.))
                        .rounded(px(8.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .shadow(popover_shadows(t))
                        .when(can_new_group, |el| {
                            el.child(bot_head_menu_row(
                                "live-bot-head-new-group",
                                "Layers01Icon",
                                t.tr("New Bot group…", "新建 Bot 分组…"),
                                t,
                                cx.listener(|this, _, window, cx| {
                                    this.sidebar.close_popups();
                                    this.live_bots.sidebar_menu_bot = None;
                                    this.sidebar.bots_collapsed = false;
                                    this.open_create_bot_group_editor(None, window, cx);
                                }),
                            ))
                        })
                        .when(can_import, |el| {
                            el.child(bot_head_menu_row(
                                "live-bot-head-import",
                                "InboxDownloadIcon",
                                t.tr("Import Bot…", "导入 Bot…"),
                                t,
                                cx.listener(|this, _, window, cx| {
                                    this.sidebar.close_popups();
                                    this.live_bots.sidebar_menu_bot = None;
                                    this.open_migration_bot_import_entry(window, cx);
                                }),
                            ))
                        })
                        .child(bot_head_menu_row(
                            "live-bot-head-open",
                            "RoboticIcon",
                            t.tr("Open Bot page", "打开 Bot 页"),
                            t,
                            cx.listener(|this, _, window, cx| {
                                this.sidebar.close_popups();
                                this.live_bots.sidebar_menu_bot = None;
                                this.navigate(Page::Bots, window, cx);
                            }),
                        )),
                );
            scroller = scroller.child(head_menu);
            *child_ix += 1;
        }
        let sidebar_row_focus = &self.sidebar.row_focus;
        if let Some(body) =
            sidebar_row_focus.fold("live-bot-group-body", open, t, window, cx, |window, cx| {
                let mut list = col().w_full();
                if bots.is_empty() && self.live_bots.error.is_some() {
                    list = list.child(
                        row()
                            .id("live-sidebar-bots-retry")
                            .h(px(28.))
                            .px(m.row_pad)
                            .gap(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_live_bots(cx);
                            }))
                            .child(icon("Alert02Icon", 13., t.c("danger")))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr("Failed to load · Retry", "载入失败 · 点击重试")),
                            ),
                    );
                }

                if let Some(code) = &self.live_bots.bot_groups.action_error {
                    list = list.child(
                        row()
                            .id("live-bot-groups-error")
                            .w_full()
                            .px(m.row_pad)
                            .py(px(3.))
                            .gap(px(4.))
                            .justify_between()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("danger"))
                                    .child(bot_group_error_label(code, t)),
                            )
                            .child(
                                icon_btn(
                                    "live-bot-groups-error-dismiss",
                                    (20., 20.),
                                    5.,
                                    "Cancel01Icon",
                                    12.,
                                    t.tr("Dismiss", "关闭提示"),
                                    t.c("shell-muted"),
                                    t.c("shell-chip"),
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_bots.bot_groups.action_error = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                }

                if let Some(BotGroupEditor::Create {
                    assign_bot_id,
                    input,
                }) = &self.live_bots.bot_groups.editor
                {
                    let value = input.read(cx).value();
                    let invalid = valid_group_name(&value).is_none();
                    let heading = if let Some(bot_id) = assign_bot_id {
                        let name = self
                            .live_bots
                            .bots
                            .iter()
                            .find(|b| &b.id == bot_id)
                            .map_or(bot_id.as_str(), |b| b.name.as_str());
                        if t.zh {
                            format!("新建分组并移入「{name}」")
                        } else {
                            format!("New group for “{name}”")
                        }
                    } else {
                        t.tr("New Bot group", "新建 Bot 分组").to_owned()
                    };
                    list = list.child(self.render_bot_group_inline_editor(
                        "live-bots-create-group",
                        heading,
                        input,
                        invalid,
                        self.live_bots.bot_groups.is_mutating(),
                        t.tr("Group name", "分组名称"),
                        cx,
                    ));
                }

                if empty && self.live_bots.bot_groups.editor.is_none() {
                    list = list.child(self.render_new_bot_slot(m, cx));
                }

                let (grouped, ungrouped) = self.live_bots.bot_groups.partition_bots(&bots);
                let total_groups = grouped.len();
                let mut bot_row_ix = 0usize;
                for (group_idx, (group, group_bots)) in grouped.into_iter().enumerate() {
                    list = self.append_bot_group_container(
                        list,
                        group,
                        group_idx,
                        total_groups,
                        &group_bots,
                        active,
                        dense,
                        away,
                        m,
                        &mut bot_row_ix,
                        window,
                        cx,
                    );
                }
                for bot in ungrouped {
                    list = self.append_sidebar_bot_row(
                        list, bot, bot_row_ix, false, active, dense, away, m, cx,
                    );
                    bot_row_ix += 1;
                }
                list.into_any_element()
            })
        {
            scroller = scroller.child(body);
            *child_ix += 1;
        }
        scroller
    }

    #[allow(clippy::too_many_arguments)]
    fn render_bot_group_inline_editor(
        &self,
        id: &'static str,
        heading: String,
        input: &Entity<InputState>,
        invalid: bool,
        saving: bool,
        aria: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let esc_input = input.clone();
        col()
            .id(id)
            .w_full()
            .mt(px(4.))
            .mb(px(4.))
            .p(px(6.))
            .gap(px(4.))
            .rounded(px(8.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(if invalid {
                t.c("danger")
            } else {
                t.c("border-default")
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && !esc_input.read(cx).is_composing() {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.live_bots.bot_groups.close_editor();
                    cx.notify();
                }
            }))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(t.c("shell-muted"))
                    .child(heading),
            )
            .child(
                row()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .h(px(26.))
                            .px(px(4.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(if invalid {
                                t.c("danger")
                            } else {
                                t.c("edit-ring")
                            })
                            .child(
                                Input::new(input)
                                    .id(SharedString::from(format!("{id}-input")))
                                    .aria_label(aria)
                                    .appearance(false)
                                    .h(px(21.)),
                            ),
                    )
                    .child(
                        icon_btn(
                            SharedString::from(format!("{id}-save")),
                            (24., 24.),
                            6.,
                            "Tick02Icon",
                            14.,
                            t.tr("Save", "保存"),
                            if invalid || saving {
                                t.c("shell-faint")
                            } else {
                                t.c("shell-ink")
                            },
                            t.c("shell-chip"),
                            t,
                        )
                        .when(!invalid && !saving, |btn| {
                            btn.on_click(cx.listener(|this, _, _, cx| {
                                this.submit_bot_group_editor(cx);
                            }))
                        }),
                    )
                    .child(
                        icon_btn(
                            SharedString::from(format!("{id}-cancel")),
                            (24., 24.),
                            6.,
                            "Cancel01Icon",
                            13.5,
                            t.tr("Cancel", "取消"),
                            t.c("shell-muted"),
                            t.c("shell-chip"),
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_bots.bot_groups.close_editor();
                            cx.notify();
                        })),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn append_bot_group_container(
        &self,
        mut list: Div,
        group: &LiveBotGroup,
        group_idx: usize,
        total_groups: usize,
        group_bots: &[&LiveBot],
        active: bool,
        dense: bool,
        away: bool,
        m: Metrics,
        bot_row_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let group_open = !self.live_bots.bot_groups.is_collapsed(&group.id);
        let group_menu_open =
            self.live_bots.bot_groups.menu_group_id.as_deref() == Some(group.id.as_str());
        let saving = self.live_bots.bot_groups.group_pending(&group.id);
        let can_mutate = self.services_ready()
            && bot_menu_action_enabled(away, true)
            && !self.live_bots.bot_groups.is_mutating();
        let has_waiting = group_bots.iter().any(|b| b.needs_you_count > 0);
        let has_running = group_bots.iter().any(|b| b.status == "running");

        if let Some(BotGroupEditor::Rename {
            group_id: edit_gid,
            input,
            ..
        }) = &self.live_bots.bot_groups.editor
            && edit_gid == &group.id
        {
            let value = input.read(cx).value();
            let invalid = valid_group_name(&value).is_none();
            list = list.child(self.render_bot_group_inline_editor(
                "live-bots-rename-group",
                t.tr("Rename Bot group", "重命名 Bot 分组").to_owned(),
                input,
                invalid,
                self.live_bots.bot_groups.is_mutating(),
                t.tr("Rename Bot group", "重命名 Bot 分组"),
                cx,
            ));
        } else {
            let gid_toggle = group.id.clone();
            let gid_ctx = group.id.clone();
            let gid_more = group.id.clone();
            list = list.child(
                row()
                    .id(SharedString::from(format!("live-bot-grp-row:{}", group.id)))
                    .w_full()
                    .h(px(26.))
                    .mt(px(4.))
                    .px(m.row_pad)
                    .gap(px(4.))
                    .rounded(px(6.))
                    .justify_between()
                    .flex_shrink_0()
                    .when(group_menu_open, |el| el.bg(t.c("shell-hover")))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.sidebar.close_popups();
                            this.live_bots.sidebar_menu_bot = None;
                            this.live_bots.sidebar_menu_chat = None;
                            this.live_bots.bot_groups.menu_group_id = Some(gid_ctx.clone());
                            cx.notify();
                        }),
                    )
                    .child(
                        row()
                            .id(SharedString::from(format!(
                                "live-bot-grp-toggle:{}",
                                group.id
                            )))
                            .role(Role::Button)
                            .aria_label(group.name.clone())
                            .aria_expanded(group_open)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .gap(px(4.))
                            .cursor_pointer()
                            .focus_visible(|s| s.bg(t.c("control-on-tint")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sidebar.close_popups();
                                this.live_bots.sidebar_menu_bot = None;
                                this.live_bots.bot_groups.close_menus();
                                this.live_bots.bot_groups.toggle_collapsed(&gid_toggle);
                                cx.notify();
                            }))
                            .child(crate::ui::chevron(
                                SharedString::from(format!("live-bot-grp-chev:{}", group.id)),
                                group_open,
                                11.5,
                                t.c("shell-faint"),
                                t,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-muted"))
                                    .child(group.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-faint"))
                                    .child(group_bots.len().to_string()),
                            )
                            .when(saving, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.))
                                        .text_color(t.c("shell-faint"))
                                        .child(t.tr("Saving…", "保存中…")),
                                )
                            })
                            .map(|button| {
                                self.sidebar.row_focus.row(
                                    button,
                                    super::FocusRow::BotGroup(group.id.clone()),
                                    false,
                                    cx,
                                )
                            }),
                    )
                    .when(!group_open && (has_waiting || has_running), |el| {
                        el.child(div().size(px(6.)).rounded_full().bg(if has_waiting {
                            t.c("warning")
                        } else {
                            t.c("control-on")
                        }))
                    })
                    .child(
                        icon_btn(
                            SharedString::from(format!("live-bot-grp-more:{}", group.id)),
                            (22., 22.),
                            6.,
                            "MoreHorizontalIcon",
                            13.,
                            t.tr("Group options", "分组操作"),
                            t.c("shell-muted"),
                            t.c("shell-chip"),
                            t,
                        )
                        .tab_stop(false)
                        .when(group_menu_open, |b| b.bg(t.c("shell-chip")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_bots.sidebar_menu_bot = None;
                            this.live_bots.sidebar_menu_chat = None;
                            if this.live_bots.bot_groups.menu_group_id.as_deref()
                                == Some(gid_more.as_str())
                            {
                                this.live_bots.bot_groups.menu_group_id = None;
                            } else {
                                this.sidebar.close_popups();
                                this.live_bots.bot_groups.menu_group_id = Some(gid_more.clone());
                            }
                            cx.notify();
                        })),
                    ),
            );
        }

        if group_menu_open {
            let group_ids: Vec<String> = self
                .live_bots
                .bot_groups
                .groups
                .iter()
                .map(|g| g.id.clone())
                .collect();
            let gid_rename = group.id.clone();
            let gname_rename = group.name.clone();
            let gid_ungroup = group.id.clone();
            let up_ids = group_idx
                .checked_sub(1)
                .and_then(|prev| swap_group_order(&group_ids, prev, group_idx));
            let down_ids = (group_idx + 1 < total_groups)
                .then(|| swap_group_order(&group_ids, group_idx, group_idx + 1))
                .flatten();

            let mut menu_box = col()
                .w_full()
                .p(px(4.))
                .gap(px(2.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .shadow(popover_shadows(t));

            if can_mutate {
                menu_box = menu_box.child(bot_head_menu_row(
                    SharedString::from(format!("live-bot-grp-rename:{}", group.id)),
                    "PencilEdit01Icon",
                    t.tr("Rename…", "重命名…"),
                    t,
                    cx.listener(move |this, _, window, cx| {
                        this.open_rename_bot_group_editor(
                            gid_rename.clone(),
                            gname_rename.clone(),
                            window,
                            cx,
                        );
                    }),
                ));
                if let Some(up_order) = up_ids {
                    menu_box = menu_box.child(bot_head_menu_row(
                        SharedString::from(format!("live-bot-grp-up:{}", group.id)),
                        "ArrowUp01Icon",
                        t.tr("Move up", "上移"),
                        t,
                        cx.listener(move |this, _, _, cx| {
                            this.reorder_bot_groups(up_order.clone(), cx);
                        }),
                    ));
                }
                if let Some(down_order) = down_ids {
                    menu_box = menu_box.child(bot_head_menu_row(
                        SharedString::from(format!("live-bot-grp-down:{}", group.id)),
                        "ArrowDown01Icon",
                        t.tr("Move down", "下移"),
                        t,
                        cx.listener(move |this, _, _, cx| {
                            this.reorder_bot_groups(down_order.clone(), cx);
                        }),
                    ));
                }
                menu_box = menu_box.child(menu_divider(t)).child(bot_head_menu_row(
                    SharedString::from(format!("live-bot-grp-ungroup:{}", group.id)),
                    "Layers01Icon",
                    t.tr("Ungroup", "解散分组"),
                    t,
                    cx.listener(move |this, _, _, cx| {
                        this.delete_bot_group(&gid_ungroup, cx);
                    }),
                ));
            } else {
                menu_box = menu_box.child(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .text_size(px(11.5))
                        .text_color(t.c("shell-faint"))
                        .child(t.tr("Connect to manage groups", "连接后可管理分组")),
                );
            }

            list = list.child(
                col()
                    .id(SharedString::from(format!(
                        "live-bot-grp-menu:{}",
                        group.id
                    )))
                    .w_full()
                    .px(m.row_pad)
                    .py(px(3.))
                    .flex_shrink_0()
                    .child(menu_box),
            );
        }

        let start_ix = *bot_row_ix;
        *bot_row_ix += group_bots.len();
        if let Some(group_body) = self.sidebar.row_focus.fold(
            SharedString::from(format!("live-bot-group-items:{}", group.id)),
            group_open,
            t,
            window,
            cx,
            |_, cx| {
                let mut inner = col().w_full();
                if group_bots.is_empty() {
                    inner = inner.child(
                        row()
                            .w_full()
                            .h(px(24.))
                            .pl(m.indent_pad)
                            .pr(m.row_pad)
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("No Bots in this group.", "此分组暂无 Bot。")),
                    );
                } else {
                    for (offset, bot) in group_bots.iter().enumerate() {
                        inner = self.append_sidebar_bot_row(
                            inner,
                            bot,
                            start_ix + offset,
                            true,
                            active,
                            dense,
                            away,
                            m,
                            cx,
                        );
                    }
                }
                inner.into_any_element()
            },
        ) {
            list = list.child(group_body);
        }
        list
    }

    #[allow(clippy::too_many_arguments)]
    fn append_sidebar_bot_row(
        &self,
        mut list: Div,
        bot: &LiveBot,
        index: usize,
        indented: bool,
        active: bool,
        dense: bool,
        away: bool,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let selected = active && self.live_bots.selected_bot_id.as_ref() == Some(&bot.id);
        let active_chats: Vec<_> = bot.active_chats().collect();
        let has_multiple_chats = active_chats.len() > 1;
        let expanded = has_multiple_chats && self.live_bots.sidebar_expanded_bots.contains(&bot.id);
        let menu_open = self.live_bots.sidebar_menu_bot.as_deref() == Some(bot.id.as_str());
        let id = bot.id.clone();
        let new_id = bot.id.clone();
        let expand_id = bot.id.clone();
        let menu_id = bot.id.clone();
        let ctx_menu_id = bot.id.clone();
        let badge = self.render_live_bot_avatar_quiet(bot, if dense { 20. } else { 38. });
        let mark = host_live::mark(&bot.agent_id);
        let is_external = bot.is_external();
        let ext_away = bot.external_away();
        let needs_total = bot.needs_you_count;
        let (subtitle, subtitle_tone) = if bot.paused {
            (t.tr("Paused", "已暂停").to_owned(), "shell-muted")
        } else if ext_away {
            let needs_sign_in = bot
                .external_state
                .as_ref()
                .is_some_and(|st| st.state == "needs_sign_in");
            (
                if needs_sign_in {
                    t.tr("Sign in again", "需要重新登录").to_owned()
                } else {
                    t.tr("Disconnected", "未连接").to_owned()
                },
                "warning",
            )
        } else if needs_total > 0 {
            (
                if t.zh {
                    format!("{needs_total} 项需要你处理")
                } else {
                    format!("{needs_total} need your attention")
                },
                "warning",
            )
        } else if bot.active_count > 0 {
            (
                if t.zh {
                    format!("{} 项进行中", bot.active_count)
                } else {
                    format!("{} running", bot.active_count)
                },
                "control-on",
            )
        } else if !bot.grant_holds.is_empty() {
            (
                t.tr("Grant awaits confirmation", "有待确认授权").to_owned(),
                "warning",
            )
        } else if !bot.description.trim().is_empty() {
            (bot.description.trim().to_owned(), "shell-muted")
        } else {
            (format!("@{}", bot.handle), "shell-faint")
        };
        let left_pad = if indented {
            m.row_pad + px(10.)
        } else {
            m.row_pad
        };
        let item = row()
            .id(("live-sidebar-bot", index))
            .h(px(if dense { 30. } else { 54. }))
            .pl(left_pad)
            .pr(m.row_pad)
            .w_full()
            .gap(px(4.))
            .flex_shrink_0()
            .rounded(px(9.))
            .when(selected && !expanded, |el| el.bg(t.c("shell-select")))
            .when(!(selected && !expanded), |el| {
                el.hover(|s| s.bg(t.c("shell-hover")))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.sidebar.close_popups();
                    this.live_bots.bot_groups.close_menus();
                    this.live_bots.sidebar_menu_chat = None;
                    this.live_bots.sidebar_menu_bot = Some(ctx_menu_id.clone());
                    cx.notify();
                }),
            )
            .child(
                row()
                    .id(SharedString::from(format!(
                        "live-sidebar-bot-detail:{}",
                        bot.id
                    )))
                    .role(Role::Button)
                    .aria_label(bot.name.clone())
                    .when(has_multiple_chats, |button| button.aria_expanded(expanded))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap(px(if dense { 8. } else { 10. }))
                    .cursor_pointer()
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.sidebar.close_popups();
                        this.live_bots.sidebar_menu_bot = None;
                        this.live_bots.bot_groups.close_menus();
                        this.navigate(Page::Bots, window, cx);
                        this.select_live_bot(id.clone(), window, cx);
                    }))
                    .child(badge)
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(5.))
                                    .items_center()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(if dense { t.ui } else { 13.5 }))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .line_height(px(17.5))
                                            .text_color(t.c("shell-ink"))
                                            .child(bot.name.clone()),
                                    )
                                    .when(is_external, |el| {
                                        el.child(
                                            div()
                                                .flex_none()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(t.c("bg-subtle"))
                                                .text_size(px(10.5))
                                                .line_height(px(13.))
                                                .text_color(t.c("shell-muted"))
                                                .child(t.tr("External", "外部")),
                                        )
                                    })
                                    .when(!is_external, |el| {
                                        el.child(icon(mark, 11.5, agent_mark_color(mark, t))).when(
                                            bot.collab.private,
                                            |el| {
                                                el.child(icon(
                                                    "SquareLock02Icon",
                                                    11.,
                                                    t.c("shell-faint"),
                                                ))
                                            },
                                        )
                                    }),
                            )
                            .when(!dense, |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .text_color(t.c(subtitle_tone))
                                        .line_height(px(15.5))
                                        .text_size(px(12.))
                                        .child(subtitle),
                                )
                            }),
                    )
                    .map(|button| {
                        self.sidebar.row_focus.row(
                            button,
                            super::FocusRow::Bot(bot.id.clone()),
                            selected && !expanded,
                            cx,
                        )
                    }),
            )
            .when(needs_total > 0, |el| {
                el.child(div().size(px(6.)).rounded_full().bg(t.c("warning")))
            })
            .when(needs_total == 0 && bot.unread, |el| {
                el.child(div().size(px(6.)).rounded_full().bg(t.c("control-on")))
            })
            .when(has_multiple_chats, |el| {
                el.child(
                    row()
                        .id(("live-sidebar-bot-expand", index))
                        .h(px(20.))
                        .px(px(5.))
                        .gap(px(2.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(expanded, |el| el.bg(t.c("shell-chip")))
                        .hover(|s| s.bg(t.c("shell-chip")))
                        .text_size(px(10.5))
                        .text_color(t.c("shell-muted"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.live_bots.sidebar_expanded_bots.remove(&expand_id) {
                                this.live_bots
                                    .sidebar_expanded_bots
                                    .insert(expand_id.clone());
                            }
                            cx.notify();
                        }))
                        .child(active_chats.len().to_string()),
                )
            })
            .child(
                icon_btn(
                    ("live-sidebar-bot-more", index),
                    (22., 22.),
                    6.,
                    "MoreHorizontalIcon",
                    13.,
                    t.tr("More actions", "更多操作"),
                    t.c("shell-muted"),
                    t.c("shell-chip"),
                    t,
                )
                .tab_stop(false)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_bots.bot_groups.close_menus();
                    if this.live_bots.sidebar_menu_bot.as_deref() == Some(menu_id.as_str()) {
                        this.live_bots.sidebar_menu_bot = None;
                    } else {
                        this.live_bots.sidebar_menu_bot = Some(menu_id.clone());
                    }
                    cx.notify();
                })),
            )
            .when(
                !bot.paused && bot.external_can_start_chat() && bot_menu_action_enabled(away, true),
                |el| {
                    el.child(
                        icon_btn(
                            ("live-sidebar-bot-chat", index),
                            (22., 22.),
                            6.,
                            "Add01Icon",
                            13.5,
                            t.tr("New chat", "新建对话"),
                            t.c("shell-muted"),
                            t.c("shell-chip"),
                            t,
                        )
                        .tab_stop(false)
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.sidebar.close_popups();
                                this.live_bots.sidebar_menu_bot = None;
                                this.live_bots.bot_groups.close_menus();
                                this.navigate(Page::Bots, window, cx);
                                this.select_live_bot(new_id.clone(), window, cx);
                                this.start_live_bot_new_chat(new_id.clone(), cx);
                            },
                        )),
                    )
                },
            );
        list = list.child(item);

        if menu_open {
            let bid_edit = bot.id.clone();
            let bid_set = bot.id.clone();
            let bid_ws = bot.id.clone();
            let bid_exp = bot.id.clone();
            let bid_pause = bot.id.clone();
            let bid_del = bot.id.clone();
            let next_paused = !bot.paused;
            let revealable = !self.is_remote_workspace();
            let online_ok = bot_menu_action_enabled(away, true);
            let show_group_menu =
                self.live_bots.bot_groups.supported && online_ok && self.services_ready();
            let current_group = self.live_bots.bot_groups.group_id_of(&bot.id);

            list = list.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(4.))
                    .pl(m.indent_pad)
                    .pr(m.row_pad)
                    .py(px(3.))
                    .child(sidebar_mini_action(
                        ("sb-bot-act-edit", index),
                        t.tr("Edit", "编辑"),
                        false,
                        t,
                        cx.listener(move |this, _, window, cx| {
                            this.live_bots.sidebar_menu_bot = None;
                            this.navigate(Page::Bots, window, cx);
                            this.select_live_bot(bid_edit.clone(), window, cx);
                            this.open_live_bot_edit(&bid_edit, window, cx);
                        }),
                    ))
                    .child(sidebar_mini_action(
                        ("sb-bot-act-settings", index),
                        t.tr("Settings", "设置"),
                        false,
                        t,
                        cx.listener(move |this, _, window, cx| {
                            this.live_bots.sidebar_menu_bot = None;
                            this.navigate(Page::Bots, window, cx);
                            this.select_live_bot(bid_set.clone(), window, cx);
                            this.live_bots.detail_tab = LiveDetailTab::Overview;
                            cx.notify();
                        }),
                    ))
                    .when(revealable && online_ok, |el| {
                        el.child(sidebar_mini_action(
                            ("sb-bot-act-workspace", index),
                            t.tr("Workspace", "工作区"),
                            false,
                            t,
                            cx.listener(move |this, _, _, cx| {
                                this.live_bots.sidebar_menu_bot = None;
                                this.reveal_live_bot_workspace(bid_ws.clone(), cx);
                            }),
                        ))
                    })
                    .when(online_ok, |el| {
                        el.child(sidebar_mini_action(
                            ("sb-bot-act-export", index),
                            t.tr("Export…", "导出…"),
                            false,
                            t,
                            cx.listener(move |this, _, _, cx| {
                                this.live_bots.sidebar_menu_bot = None;
                                this.export_live_bot(bid_exp.clone(), cx);
                            }),
                        ))
                        .child(sidebar_mini_action(
                            ("sb-bot-act-pause", index),
                            if bot.paused {
                                t.tr("Resume", "恢复")
                            } else {
                                t.tr("Pause", "暂停")
                            },
                            false,
                            t,
                            cx.listener(move |this, _, _, cx| {
                                this.live_bots.sidebar_menu_bot = None;
                                this.toggle_live_bot_paused(bid_pause.clone(), next_paused, cx);
                            }),
                        ))
                        .child(sidebar_mini_action(
                            ("sb-bot-act-del", index),
                            t.tr("Delete", "删除"),
                            true,
                            t,
                            cx.listener(move |this, _, window, cx| {
                                this.live_bots.sidebar_menu_bot = None;
                                this.navigate(Page::Bots, window, cx);
                                this.select_live_bot(bid_del.clone(), window, cx);
                                this.begin_delete_live_bot(bid_del.clone(), cx);
                            }),
                        ))
                    }),
            );

            if show_group_menu {
                let mut group_card = col()
                    .w_full()
                    .p(px(4.))
                    .gap(px(2.))
                    .rounded(px(8.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .shadow(popover_shadows(t))
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-faint"))
                            .child(t.tr("Move to group", "移入分组")),
                    );

                for (g_ix, grp) in self.live_bots.bot_groups.groups.iter().enumerate() {
                    let is_member = current_group == Some(grp.id.as_str());
                    let bid_move = bot.id.clone();
                    let gid_move = grp.id.clone();
                    let gname = grp.name.clone();
                    group_card = group_card.child(
                        row()
                            .id(SharedString::from(format!("sb-bot-grp-opt:{index}:{g_ix}")))
                            .w_full()
                            .h(px(26.))
                            .px(px(8.))
                            .gap(px(7.))
                            .rounded(px(6.))
                            .items_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("shell-hover")))
                            .active(|s| s.bg(t.c("shell-select")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_bots.sidebar_menu_bot = None;
                                if !is_member {
                                    this.set_bot_group(&bid_move, Some(&gid_move), cx);
                                } else {
                                    cx.notify();
                                }
                            }))
                            .child(icon(
                                if is_member {
                                    "Tick02Icon"
                                } else {
                                    "Layers01Icon"
                                },
                                13.,
                                if is_member {
                                    t.c("shell-ink")
                                } else {
                                    t.c("shell-muted")
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.ui - 0.5))
                                    .text_color(t.c("shell-ink"))
                                    .child(gname),
                            ),
                    );
                }

                if current_group.is_some() {
                    let bid_rem = bot.id.clone();
                    group_card = group_card.child(bot_head_menu_row(
                        SharedString::from(format!("sb-bot-grp-remove:{index}")),
                        "Cancel01Icon",
                        t.tr("Remove from group", "移出分组"),
                        t,
                        cx.listener(move |this, _, _, cx| {
                            this.live_bots.sidebar_menu_bot = None;
                            this.set_bot_group(&bid_rem, None, cx);
                        }),
                    ));
                }

                let bid_new_grp = bot.id.clone();
                group_card = group_card.child(bot_head_menu_row(
                    SharedString::from(format!("sb-bot-grp-new:{index}")),
                    "Add01Icon",
                    t.tr("New group…", "新建分组…"),
                    t,
                    cx.listener(move |this, _, window, cx| {
                        this.open_create_bot_group_editor(Some(bid_new_grp.clone()), window, cx);
                    }),
                ));

                list = list.child(
                    col()
                        .w_full()
                        .pl(m.indent_pad)
                        .pr(m.row_pad)
                        .pb(px(4.))
                        .flex_shrink_0()
                        .child(group_card),
                );
            }
        }

        if expanded {
            let active_chat_id = bot
                .active_chat(self.live_bots.selected_chat_id.as_deref())
                .map(|c| c.id.as_str());
            let open_chat_total = bot
                .chat_page
                .as_ref()
                .map(|p| p.open_total)
                .unwrap_or(active_chats.len())
                .max(active_chats.len());
            for (ci, chat) in active_chats.iter().take(MAX_EXPANDED_CHATS).enumerate() {
                let chat_sel = selected && active_chat_id == Some(chat.id.as_str());
                let chat_menu_open = self
                    .live_bots
                    .sidebar_menu_chat
                    .as_ref()
                    .is_some_and(|(b, c)| b == &bot.id && c == &chat.id);
                let bid_c = bot.id.clone();
                let cid_c = chat.id.clone();
                let bid_cm = bot.id.clone();
                let cid_cm = chat.id.clone();
                let chat_title: SharedString = if !chat.title.is_empty() {
                    chat.title.clone().into()
                } else if chat.is_default || chat.kind == "main" {
                    t.tr("Main chat", "主对话").into()
                } else if t.zh {
                    format!("对话 {}", ci + 1).into()
                } else {
                    format!("Chat {}", ci + 1).into()
                };
                let row_idx = index * 16 + ci;
                list = list.child(
                    row()
                        .id(("live-sidebar-bot-subchat", row_idx))
                        .h(px(26.))
                        .pl(m.indent_pad)
                        .pr(m.row_pad)
                        .w_full()
                        .gap(px(4.))
                        .rounded(px(6.))
                        .when(chat_sel, |el| el.bg(t.c("shell-select")))
                        .when(!chat_sel, |el| el.hover(|s| s.bg(t.c("shell-hover"))))
                        .child(
                            row()
                                .id(SharedString::from(format!(
                                    "live-sidebar-bot-subchat-open:{}:{}",
                                    bot.id, chat.id
                                )))
                                .role(Role::Button)
                                .aria_label(chat_title.clone())
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .gap(px(5.))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.sidebar.close_popups();
                                    this.live_bots.sidebar_menu_bot = None;
                                    this.live_bots.sidebar_menu_chat = None;
                                    this.live_bots.bot_groups.close_menus();
                                    this.navigate(Page::Bots, window, cx);
                                    this.select_live_bot(bid_c.clone(), window, cx);
                                    this.live_bots.detail_tab = LiveDetailTab::Chat;
                                    this.select_live_bot_chat(cid_c.clone(), window, cx);
                                }))
                                .when(chat.is_default, |el| {
                                    el.child(icon("StarIcon", 11., t.c("shell-faint")))
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_size(px(t.ui - 1.))
                                        .text_color(if chat_sel {
                                            t.c("shell-ink")
                                        } else {
                                            t.c("shell-muted")
                                        })
                                        .child(chat_title.clone()),
                                )
                                .map(|button| {
                                    self.sidebar.row_focus.row(
                                        button,
                                        super::FocusRow::BotChat(bot.id.clone(), chat.id.clone()),
                                        chat_sel,
                                        cx,
                                    )
                                }),
                        )
                        .child(
                            icon_btn(
                                ("live-sidebar-bot-subchat-more", row_idx),
                                (20., 20.),
                                5.,
                                "MoreHorizontalIcon",
                                12.,
                                t.tr("Chat actions", "对话操作"),
                                t.c("shell-muted"),
                                t.c("shell-chip"),
                                t,
                            )
                            .tab_stop(false)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let key = (bid_cm.clone(), cid_cm.clone());
                                    if this.live_bots.sidebar_menu_chat.as_ref() == Some(&key) {
                                        this.live_bots.sidebar_menu_chat = None;
                                    } else {
                                        this.live_bots.sidebar_menu_bot = None;
                                        this.live_bots.bot_groups.close_menus();
                                        this.live_bots.sidebar_menu_chat = Some(key);
                                    }
                                    cx.notify();
                                },
                            )),
                        ),
                );
                if chat_menu_open && bot_menu_action_enabled(away, true) {
                    let is_empty = chat.session_id.is_none();
                    let can_set_default = !chat.is_default && chat.kind != "channel";
                    let can_archive = !is_empty || open_chat_total > 1;
                    let mut sub_acts = row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(4.))
                        .pl(m.indent_pad + px(8.))
                        .pr(m.row_pad)
                        .py(px(2.));
                    if is_empty {
                        if open_chat_total > 1 {
                            let bid_cl = bot.id.clone();
                            let cid_cl = chat.id.clone();
                            sub_acts = sub_acts.child(sidebar_mini_action(
                                ("sb-subchat-close", row_idx),
                                t.tr("Close", "关闭"),
                                false,
                                t,
                                cx.listener(move |this, _, _, cx| {
                                    this.live_bots.sidebar_menu_chat = None;
                                    this.archive_live_bot_chat(bid_cl.clone(), cid_cl.clone(), cx);
                                }),
                            ));
                        }
                    } else {
                        let bid_ren = bot.id.clone();
                        let cid_ren = chat.id.clone();
                        let title_ren = chat_title.to_string();
                        sub_acts = sub_acts.child(sidebar_mini_action(
                            ("sb-subchat-ren", row_idx),
                            t.tr("Rename", "改名"),
                            false,
                            t,
                            cx.listener(move |this, _, window, cx| {
                                this.live_bots.sidebar_menu_chat = None;
                                this.navigate(Page::Bots, window, cx);
                                this.select_live_bot(bid_ren.clone(), window, cx);
                                this.live_bots.detail_tab = LiveDetailTab::Chat;
                                this.select_live_bot_chat(cid_ren.clone(), window, cx);
                                this.begin_rename_live_bot_chat(
                                    bid_ren.clone(),
                                    cid_ren.clone(),
                                    title_ren.clone(),
                                    window,
                                    cx,
                                );
                            }),
                        ));
                        if can_set_default {
                            let bid_def = bot.id.clone();
                            let cid_def = chat.id.clone();
                            sub_acts = sub_acts.child(sidebar_mini_action(
                                ("sb-subchat-def", row_idx),
                                t.tr("Default", "设为默认"),
                                false,
                                t,
                                cx.listener(move |this, _, _, cx| {
                                    this.live_bots.sidebar_menu_chat = None;
                                    this.set_default_live_bot_chat(
                                        bid_def.clone(),
                                        cid_def.clone(),
                                        cx,
                                    );
                                }),
                            ));
                        }
                        if can_archive {
                            let bid_ar = bot.id.clone();
                            let cid_ar = chat.id.clone();
                            sub_acts = sub_acts.child(sidebar_mini_action(
                                ("sb-subchat-arch", row_idx),
                                t.tr("Archive", "归档"),
                                false,
                                t,
                                cx.listener(move |this, _, _, cx| {
                                    this.live_bots.sidebar_menu_chat = None;
                                    this.archive_live_bot_chat(bid_ar.clone(), cid_ar.clone(), cx);
                                }),
                            ));
                        }
                        let bid_dc = bot.id.clone();
                        let cid_dc = chat.id.clone();
                        sub_acts = sub_acts.child(sidebar_mini_action(
                            ("sb-subchat-del", row_idx),
                            t.tr("Delete", "删除"),
                            true,
                            t,
                            cx.listener(move |this, _, window, cx| {
                                this.live_bots.sidebar_menu_chat = None;
                                this.navigate(Page::Bots, window, cx);
                                this.select_live_bot(bid_dc.clone(), window, cx);
                                this.live_bots.detail_tab = LiveDetailTab::Chat;
                                this.select_live_bot_chat(cid_dc.clone(), window, cx);
                                this.live_bots.confirm_delete_chat =
                                    Some((bid_dc.clone(), cid_dc.clone()));
                                cx.notify();
                            }),
                        ));
                    }
                    list = list.child(sub_acts);
                }
            }
        }
        list
    }

    /// Standalone sidebar-footer card for Bots idle 30+ days with no active entries,
    /// matching upstream `IdleBotsCard` (`idle-bots-card.tsx`).
    /// Ready for the global sidebar footer in `sidebar.rs` to stack alongside `star_card`.
    #[allow(dead_code)]
    pub(crate) fn render_sidebar_idle_bots_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let away = self.is_live_bot_home_offline();
        let idle_bots = self.idle_eligible_live_bots();
        if !show_idle_bots_card(self.live.is_some(), idle_bots.len(), away) {
            return None;
        }
        let t = self.theme;
        let count = idle_bots.len();
        let idle_ids: Vec<String> = idle_bots.iter().map(|b| b.id.clone()).collect();
        let shown_count = if count > MAX_IDLE_STACK_AVATARS {
            MAX_IDLE_STACK_AVATARS - 1
        } else {
            count
        };
        let hidden = count.saturating_sub(shown_count);
        let mut avatars = row().items_center().flex_shrink_0();
        for (idx, bot) in idle_bots.iter().take(shown_count).enumerate() {
            avatars = avatars.child(
                div()
                    .when(idx > 0, |el| el.ml(px(-6.0)))
                    .p(px(1.5))
                    .rounded_full()
                    .bg(t.c("shell-card"))
                    .child(self.render_live_bot_avatar_quiet(bot, 20.0)),
            );
        }
        if hidden > 0 {
            avatars = avatars.child(
                div()
                    .ml(px(3.0))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("shell-muted"))
                    .child(format!("+{hidden}")),
            );
        }

        let title: SharedString = if t.zh {
            format!("{count} 个闲置 Bot").into()
        } else if count == 1 {
            "1 idle Bot".into()
        } else {
            format!("{count} idle Bots").into()
        };
        let note = t.tr("No work for 30+ days", "超过 30 天未活动");

        Some(
            col()
                .w_full()
                .p(px(10.0))
                .gap(px(8.0))
                .rounded(px(11.0))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(px(8.0))
                        .child(avatars)
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 0.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-ink"))
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(t.ui - 2.0))
                                        .text_color(t.c("shell-muted"))
                                        .child(note),
                                ),
                        )
                        .child(
                            icon_btn(
                                "sidebar-idle-bots-dismiss",
                                (20., 20.),
                                10.,
                                "Cancel01Icon",
                                11.5,
                                t.tr("Dismiss reminder", "忽略此提醒"),
                                t.c("shell-faint"),
                                t.c("shell-chip"),
                                t,
                            )
                            .when(self.live_bots.is_mutating(), |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.dismiss_idle_live_bots(idle_ids.clone(), cx);
                                },
                            )),
                        ),
                )
                .child(
                    row()
                        .id("sidebar-idle-bots-review")
                        .w_full()
                        .h(px(28.0))
                        .px(px(10.0))
                        .gap(px(5.0))
                        .justify_center()
                        .items_center()
                        .rounded(px(7.0))
                        .bg(t.c("primary-from"))
                        .text_size(px(t.ui - 1.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("primary-foreground"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("primary-hover-from")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.sidebar.close_popups();
                            this.live_bots.sidebar_menu_bot = None;
                            this.live_bots.idle_review_open = true;
                            this.live_bots.idle_review_selected.clear();
                            this.navigate(Page::Bots, window, cx);
                            cx.notify();
                        }))
                        .child(t.tr("Review", "整理清理"))
                        .child(icon("ArrowRight01Icon", 12.5, t.c("primary-foreground"))),
                ),
        )
    }
}

fn sidebar_mini_action(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    danger: bool,
    t: crate::ui::Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(22.))
        .px(px(7.))
        .rounded(px(5.))
        .cursor_pointer()
        .bg(t.c("shell-chip"))
        .hover(|s| s.bg(t.c("shell-hover")))
        .text_size(px(11.))
        .text_color(if danger {
            t.c("danger")
        } else {
            t.c("shell-ink")
        })
        .on_click(on_click)
        .child(label)
}

fn bot_head_menu_row(
    id: impl Into<gpui::ElementId>,
    icon_name: &'static str,
    label: &'static str,
    t: crate::ui::Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    row()
        .id(id)
        .w_full()
        .h(px(28.))
        .px(px(8.))
        .gap(px(8.))
        .rounded(px(6.))
        .items_center()
        .cursor_pointer()
        .hover(|s| s.bg(t.c("shell-hover")))
        .active(|s| s.bg(t.c("shell-select")))
        .on_click(on_click)
        .child(icon(icon_name, 13.5, t.c("shell-muted")))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("shell-ink"))
                .child(label),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_group_requires_live_and_loaded_or_failed() {
        assert!(!show_group(false, true, false));
        assert!(!show_group(true, false, false));
        assert!(show_group(true, true, false));
        assert!(show_group(true, false, true));
    }

    #[test]
    fn idle_bots_card_requires_live_non_empty_and_online() {
        assert!(show_idle_bots_card(true, 2, false));
        assert!(!show_idle_bots_card(false, 2, false));
        assert!(!show_idle_bots_card(true, 0, false));
        assert!(!show_idle_bots_card(true, 2, true));
    }

    #[test]
    fn offline_bot_menu_disables_mutating_actions_only() {
        assert!(bot_menu_action_enabled(false, true));
        assert!(bot_menu_action_enabled(false, false));
        assert!(bot_menu_action_enabled(true, false));
        assert!(!bot_menu_action_enabled(true, true));
    }

    #[test]
    fn new_bot_group_action_requires_ready_supported_and_online() {
        assert!(show_new_bot_group_action(true, true, false));
        assert!(!show_new_bot_group_action(false, true, false));
        assert!(!show_new_bot_group_action(true, false, false));
        assert!(!show_new_bot_group_action(true, true, true));
    }

    #[test]
    fn empty_new_bot_slot_shows_only_when_empty_and_open() {
        assert!(show_empty_new_bot_slot(true, true));
        assert!(!show_empty_new_bot_slot(true, false));
        assert!(!show_empty_new_bot_slot(false, true));
        assert!(!show_empty_new_bot_slot(false, false));
    }

    #[test]
    fn swap_group_order_reorders_adjacent_groups() {
        let ids = vec!["g1".to_owned(), "g2".to_owned(), "g3".to_owned()];
        assert_eq!(
            swap_group_order(&ids, 0, 1),
            Some(vec!["g2".to_owned(), "g1".to_owned(), "g3".to_owned()])
        );
        assert_eq!(
            swap_group_order(&ids, 1, 2),
            Some(vec!["g1".to_owned(), "g3".to_owned(), "g2".to_owned()])
        );
        assert_eq!(swap_group_order(&ids, 1, 1), None);
        assert_eq!(swap_group_order(&ids, 0, 3), None);
    }
}
