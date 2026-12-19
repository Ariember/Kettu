mod hub;
mod live;
mod viewer;

use gpui::{AnyElement, Div, FontWeight, Stateful, div, prelude::*, px};
use gpui_component::scroll::ScrollableElement as _;

use super::kit::{kettu_switch, pill_badge};
use crate::{
    Page, Workbench,
    ui::{SCROLLBAR_WIDTH, Theme, col, elevated_card_shadow, icon, row},
};

#[derive(Default)]
pub(crate) struct RemoteDesktopState {
    allow_remote_agent_automation: bool,
    live: live::LiveRdState,
}

// All three actions in remote-desktop-hub.tsx use the small affectUI button.
pub(super) fn hub_button(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    primary: bool,
    t: Theme,
) -> Stateful<Div> {
    let fg = t.c(if primary {
        "primary-foreground"
    } else {
        "text-primary"
    });
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
        .flex_none()
        .h(px(24.))
        .pl(px(6.))
        .pr(px(8.))
        .gap(px(4.))
        .rounded(px(6.))
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .cursor_pointer()
        .when(primary, |d| {
            d.bg(t.c("primary-from"))
                .hover(|s| s.bg(t.c("primary-hover-from")))
        })
        .when(!primary, |d| {
            d.bg(t.c("shell-card"))
                .shadow(elevated_card_shadow(t, t.c("border-subtle")))
                .hover(|s| s.shadow(elevated_card_shadow(t, t.c("border-default"))))
        })
        .child(icon(
            glyph,
            14.,
            if primary { fg } else { t.c("icon-default") },
        ))
        .child(label)
}

impl Workbench {
    pub(crate) fn render_remote_desktop_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if self.live.is_some() {
            if self.pages.remote_desktop.live.viewer.is_some() {
                return self.render_live_rd_viewer(width, height, window, cx);
            }
            return self.render_live_rd_hub(width, height, window, cx);
        }

        let t = self.theme;
        let narrow = window.viewport_size().width <= px(780.0);
        // Exact .k-rd-hub__scroll padding: 28px 36px 44px (narrow <=780: 20px 16px 32px)
        let pad_x = if narrow { 16.0 } else { 36.0 };
        let pad_top = if narrow { 20.0 } else { 28.0 };
        let pad_bot = if narrow { 32.0 } else { 44.0 };
        let auto_on = self.pages.remote_desktop.allow_remote_agent_automation;
        let automation_label = t.tr(
            "Allow paired computers' Agents to automate this computer",
            "允许已配对电脑的 Agent 自动化操作这台电脑",
        );

        // Hero header matching remote-desktop-hub.css (.k-rd-hub__header / .k-rd-hub__title 20px)
        let hero = row()
            .items_start()
            .justify_between()
            .gap(px(16.0))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(20.0))
                            .line_height(px(28.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Remote Desktop", "远程桌面")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(t.ui * 1.4))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Manage remote screens, background keep-alive sessions, and host access across paired computers.",
                                "统一管理已配对电脑的远程画面、后台挂起保活会话与本机被控状态。",
                            )),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(8.0))
                    .child(
                        hub_button(
                            "rd-refresh-btn",
                            "ArrowReloadHorizontalIcon",
                            t.tr("Refresh", "刷新状态"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice(
                                this.theme.tr(
                                    "Local preview: remote desktop host relay is disconnected.",
                                    "本地预览：未接入远程桌面主机与配对中继服务。",
                                ),
                                cx,
                            );
                        })),
                    )
                    .child(
                        hub_button(
                            "rd-add-top-btn",
                            "Add01Icon",
                            t.tr("Add computer", "添加电脑"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice(
                                this.theme.tr(
                                    "Local preview: pairing another computer requires a connected Kettu host.",
                                    "本地预览：配对添加电脑需要接入 Kettu 远程主机服务。",
                                ),
                                cx,
                            );
                        })),
                    ),
            );

        // Section 1: Connectable computers (.k-rd-hub__sec + .k-rd-hub__empty py: 32px)
        let computers_section = col()
            .gap(px(10.0))
            .child(
                row()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(12. * 1.4))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Connectable computers", "全部可连接电脑")),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(12. * 1.4))
                            .text_color(t.c("text-tertiary"))
                            .child("0"),
                    ),
            )
            .child(
                col()
                    .items_center()
                    .justify_center()
                    .w_full()
                    .px(px(24.0))
                    .py(px(32.0))
                    .gap(px(10.0))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .child(
                        row()
                            .justify_center()
                            .w(px(38.0))
                            .h(px(38.0))
                            .rounded(px(12.0))
                            .bg(t.c("bg-subtle"))
                            .child(icon("ComputerIcon", 18.0, t.c("text-secondary"))),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .line_height(px(t.ui * 1.4))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .text_center()
                            .child(t.tr(
                                "No paired desktop computers yet",
                                "还没有已配对的桌面电脑",
                            )),
                    )
                    .child(
                        div()
                            .max_w(px(420.0))
                            .text_size(px(12.0))
                            .line_height(px(12. * 1.4))
                            .text_color(t.c("text-secondary"))
                            .text_center()
                            .child(t.tr(
                                "Add another Mac or Windows computer with the Remote Desktop plugin installed to connect and manage it here.",
                                "添加另一台安装了远程桌面插件的 Mac 或 Windows 电脑后，即可在这里统一连接与管理。",
                            )),
                    )
                    .child(
                        hub_button(
                            "rd-empty-add-computer",
                            "Add01Icon",
                            t.tr("Add computer", "添加电脑"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice(
                                this.theme.tr(
                                    "Local preview: pairing another computer requires a connected Kettu host.",
                                    "本地预览：配对添加电脑需要接入 Kettu 远程主机服务。",
                                ),
                                cx,
                            );
                        })),
                    ),
            );

        // Section 2: This computer (.k-rd-hub__card + .k-rd-hub__row padding: 11px 14px)
        let this_computer_section = col()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(12. * 1.4))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("This computer", "这台电脑")),
            )
            .child(
                col()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .overflow_hidden()
                    .child(
                        row()
                            .justify_between()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .px(px(14.0))
                            .py(px(11.0))
                            .gap(px(12.0))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(12.0))
                                    .child(
                                        row()
                                            .flex_none()
                                            .justify_center()
                                            .w(px(32.0))
                                            .h(px(32.0))
                                            .rounded(px(8.0))
                                            .border_1()
                                            .border_color(t.c("border-subtle"))
                                            .bg(t.c("bg-subtle"))
                                            .child(icon("ComputerIcon", 15.0, t.c("text-primary"))),
                                    )
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.0))
                                            .child(
                                                row()
                                                    .min_w_0()
                                                    .gap(px(7.0))
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_size(px(t.ui))
                                                            .line_height(px(t.ui * 1.4))
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(t.c("text-primary"))
                                                            .child(t.tr(
                                                                "Remote Desktop plugin and host status",
                                                                "远程桌面插件与被控状态",
                                                            )),
                                                    )
                                                    .child(
                                                        pill_badge(
                                                            t.tr("Not installed", "未安装"),
                                                            t.c("bg-subtle"),
                                                            t.c("text-secondary"),
                                                        )
                                                        .text_size(px(11.5)),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.0))
                                                    .line_height(px(11. * 1.4))
                                                    .text_color(t.c("text-secondary"))
                                                    .child(t.tr(
                                                        "Plugin installation, system permissions, quality, and auto-lock on disconnect are managed in Marketplace.",
                                                        "插件安装、系统权限、默认画质与断开自动锁屏在市场插件页管理。",
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("rd-install-plugin")
                                    .flex_none()
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .line_height(px(11. * 1.4))
                                    .text_color(t.c("text-secondary"))
                                    .hover(|s| s.text_color(t.c("text-primary")))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.navigate(Page::Marketplace, window, cx);
                                    }))
                                    .child(t.tr("Install plugin ›", "安装插件 ›")),
                            ),
                    )
                    .child(
                        row()
                            .justify_between()
                            .px(px(14.0))
                            .py(px(11.0))
                            .gap(px(12.0))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(12.0))
                                    .child(
                                        row()
                                            .flex_none()
                                            .justify_center()
                                            .w(px(32.0))
                                            .h(px(32.0))
                                            .rounded(px(8.0))
                                            .border_1()
                                            .border_color(t.c("border-subtle"))
                                            .bg(t.c("bg-subtle"))
                                            .child(icon("Cursor02Icon", 15.0, t.c("text-primary"))),
                                    )
                                    .child(
                                        col()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(t.ui))
                                                    .line_height(px(t.ui * 1.4))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("text-primary"))
                                                    .child(automation_label),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.0))
                                                    .line_height(px(11. * 1.4))
                                                    .text_color(t.c("text-secondary"))
                                                    .child(t.tr(
                                                        "When enabled, local agents on paired computers can invoke Computer use here; the top screen banner stays visible throughout. Only editable locally.",
                                                        "开启后，已配对电脑上的本地 Agent 可跨机调用这台电脑的 Computer use；操控期间屏幕顶部提醒条始终常驻。该开关仅可在这台电脑本地修改。",
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                kettu_switch(
                                    "rd-allow-remote-cua",
                                    auto_on,
                                    window.scale_factor(),
                                    t,
                                )
                                .aria_label(automation_label)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pages.remote_desktop.allow_remote_agent_automation = !this
                                        .pages
                                        .remote_desktop
                                        .allow_remote_agent_automation;
                                    this.notice(
                                        this.theme.tr(
                                            "Local preview toggle only: Computer use daemon is inactive.",
                                            "本地预览状态：仅切换界面开关，未启动本机被控守护进程。",
                                        ),
                                        cx,
                                    );
                                })),
                            ),
                    ),
            );

        div()
            .id("rd-hub-scroll")
            .w(px(width.max(0.0)))
            .h(px(height.max(0.0)))
            .bg(t.c("bg-app"))
            .overflow_y_scrollbar()
            .pl(px(pad_x))
            .pr(px(pad_x + SCROLLBAR_WIDTH))
            .pt(px(pad_top))
            .pb(px(pad_bot))
            .child(
                col()
                    .w_full()
                    .max_w(px(960.0))
                    .mx_auto()
                    .gap(px(24.0))
                    .child(hero)
                    .child(computers_section)
                    .child(this_computer_section),
            )
            .into_any_element()
    }
}
