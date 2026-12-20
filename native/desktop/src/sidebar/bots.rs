//! Local Bots form a collapsible group before Pinned, independent of the
//! six reorderable page shortcuts. A remote thread never receives this data.
use super::{HoveredItem, Metrics, icon_btn};
use crate::{
    Page, Workbench,
    pages::kit::bot_avatar_box,
    ui::{col, row},
};
use gpui::{Context, Div, FontWeight, Stateful, Window, div, prelude::*, px};

pub(super) fn show_group(live: bool, remote: bool, loaded: bool, failed: bool) -> bool {
    live && !remote && (loaded || failed)
}

impl Workbench {
    pub(super) fn append_bot_group(
        &self,
        mut scroller: Stateful<Div>,
        m: Metrics,
        child_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if self.services_ready() && !self.sessions.is_empty() && self.live_bots.needs_sidebar_load()
        {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    if !this.is_remote_workspace() && this.live_bots.needs_sidebar_load() {
                        this.ensure_live_bots_list(cx);
                    }
                });
            });
        }
        if !show_group(
            self.live.is_some(),
            self.is_remote_workspace(),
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
        let bots = self.live_bots.sorted_bots();
        let count = bots.iter().filter(|b| b.status == "running").count();
        let title = t.tr("Bots", "Bot");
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
            .child(
                row()
                    .id("live-bot-toggle")
                    .aria_label(title)
                    .aria_expanded(open)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap(px(3.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar.bots_collapsed = !this.sidebar.bots_collapsed;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c(if active || hovered {
                                "shell-ink"
                            } else {
                                "shell-faint"
                            }))
                            .child(title),
                    )
                    .when(!open && count > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("control-on"))
                                .child(count.to_string()),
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
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar.compact_bots = !this.sidebar.compact_bots;
                        cx.notify();
                    })),
                )
            })
            .child(
                icon_btn(
                    "live-bot-board",
                    (24., 24.),
                    6.,
                    "MoreHorizontalIcon",
                    14.,
                    t.setting("agents.bots.manage.name"),
                    t.c("shell-muted"),
                    t.c("shell-chip"),
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.sidebar.close_popups();
                    this.navigate(Page::Bots, window, cx);
                })),
            )
            .child(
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
                .on_click(cx.listener(|this, _, window, cx| {
                    this.sidebar.close_popups();
                    this.navigate(Page::Bots, window, cx);
                    this.open_live_bot_create(window, cx);
                })),
            );
        scroller = scroller.child(head);
        *child_ix += 1;
        if let Some(body) =
            crate::ui::disclosure_opt("live-bot-group-body", open, t, window, cx, |_, cx| {
                let mut list = col().w_full();
                for (index, bot) in bots.into_iter().enumerate() {
                    let selected =
                        active && self.live_bots.selected_bot_id.as_ref() == Some(&bot.id);
                    let id = bot.id.clone();
                    let new_id = bot.id.clone();
                    let badge = bot_avatar_box(
                        bot.avatar.palette(),
                        bot.avatar.badge_name(&bot.name),
                        if dense { 20. } else { 28. },
                        t,
                    );
                    let subtitle = if bot.paused {
                        t.tr("Paused", "已暂停").to_owned()
                    } else if bot.needs_you_count > 0 {
                        if t.zh {
                            format!("{} 项需要你处理", bot.needs_you_count)
                        } else {
                            format!("{} need your attention", bot.needs_you_count)
                        }
                    } else if bot.active_count > 0 {
                        if t.zh {
                            format!("{} 项进行中", bot.active_count)
                        } else {
                            format!("{} running", bot.active_count)
                        }
                    } else {
                        format!("@{}", bot.handle)
                    };
                    let item = row()
                        .id(("live-sidebar-bot", index))
                        .h(px(if dense { 30. } else { 46. }))
                        .px(m.row_pad)
                        .w_full()
                        .gap(px(6.))
                        .flex_shrink_0()
                        .rounded(px(7.))
                        .when(selected, |el| el.bg(t.c("shell-select")))
                        .when(!selected, |el| el.hover(|s| s.bg(t.c("shell-hover"))))
                        .child(
                            row()
                                .id(("live-sidebar-bot-detail", index))
                                .aria_label(bot.name.clone())
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .gap(px(8.))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.sidebar.close_popups();
                                    this.navigate(Page::Bots, window, cx);
                                    this.select_live_bot(id.clone(), window, cx);
                                }))
                                .child(badge)
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(t.ui))
                                                .line_height(px(18.))
                                                .child(bot.name.clone()),
                                        )
                                        .when(!dense, |el| {
                                            el.child(
                                                div()
                                                    .truncate()
                                                    .text_color(t.c("shell-muted"))
                                                    .line_height(px(15.))
                                                    .text_size(px(t.ui - 2.))
                                                    .child(subtitle),
                                            )
                                        }),
                                ),
                        )
                        .when(bot.unread, |el| {
                            el.child(div().size(px(6.)).rounded_full().bg(t.c("control-on")))
                        })
                        .when(!bot.paused, |el| {
                            el.child(
                                icon_btn(
                                    ("live-sidebar-bot-chat", index),
                                    (24., 24.),
                                    6.,
                                    "Add01Icon",
                                    14.,
                                    t.tr("New chat", "新建对话"),
                                    t.c("shell-muted"),
                                    t.c("shell-chip"),
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.sidebar.close_popups();
                                        this.navigate(Page::Bots, window, cx);
                                        this.select_live_bot(new_id.clone(), window, cx);
                                        this.start_live_bot_new_chat(new_id.clone(), cx);
                                    },
                                )),
                            )
                        });
                    list = list.child(item);
                }
                list.into_any_element()
            })
        {
            scroller = scroller.child(body);
            *child_ix += 1;
        }
        scroller
    }
}
