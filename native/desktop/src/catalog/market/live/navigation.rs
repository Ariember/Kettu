use super::*;
use crate::market_live::ExtensionPanel;

impl Workbench {
    pub(crate) fn dismiss_market_extension(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        if self.live.is_none() || self.live_workflows.visible {
            return false;
        }
        if self.live_market.install.modal_mode.is_some() || self.market_add_wizard_open() {
            self.close_market_add_wizard(cx);
        } else if self.market_publish_has_overlay() {
            if !self.live_market.publish.is_busy() {
                self.live_market.publish.dialog = None;
            }
        } else if self.is_market_views_open() {
            self.clear_active_plugin_sidebar_page();
            self.close_market_views(cx);
        } else if self.is_market_servers_open() {
            self.close_market_servers(cx);
        } else if let Some(panel) = self.live_market.extension_panel.take() {
            if panel == ExtensionPanel::Computers {
                self.close_market_computers(cx);
            }
            if panel == ExtensionPanel::Skills {
                self.close_market_skills(cx);
            }
        } else if self.live_market.active_detail.is_some() {
            self.close_market_controls(window, cx);
            self.close_live_market_detail(cx);
        } else if self.live_market.manual_mcp.open {
            self.close_live_manual_mcp(cx);
        } else if self.live_market.current_space() == MarketSpace::You {
            self.close_market_publish(cx);
            self.live_market.space = Some(MarketSpace::Discover);
        } else {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn leave_market_extension(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.is_market_views_open() {
            self.clear_active_plugin_sidebar_page();
            self.close_market_views(cx);
        }
        if self.is_market_servers_open() {
            self.close_market_servers(cx);
        }
        if self.live_market.extension_panel == Some(ExtensionPanel::Computers) {
            self.close_market_computers(cx);
        }
        if self.live_market.extension_panel.take() == Some(ExtensionPanel::Skills) {
            self.close_market_skills(cx);
        }
        if self.live_market.install.modal_mode.is_some() || self.market_add_wizard_open() {
            self.close_market_add_wizard(cx);
        }
        if self.live_market.active_detail.is_some() {
            self.close_market_controls(window, cx);
            self.close_live_market_detail(cx);
        }
        if self.market_publish_has_overlay() || self.live_market.current_space() == MarketSpace::You
        {
            self.close_market_publish(cx);
        }
    }

    pub(crate) fn show_market_skills(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.live_market.extension_panel = Some(ExtensionPanel::Skills);
        self.open_market_skills_page(window, cx);
        cx.notify();
    }

    pub(super) fn render_extension_page(
        &mut self,
        searching: bool,
        narrow: bool,
        layout: crate::catalog::MarketLayout,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let inner = if self.is_market_views_open() {
            return Some(self.render_market_views(window, cx));
        } else if self.is_market_servers_open() {
            return Some(self.render_market_servers(window, cx));
        } else if let Some(panel) = self.live_market.extension_panel {
            match panel {
                ExtensionPanel::Resources => div()
                    .id("plugin-resources-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .px(px(24.))
                    .py(px(16.))
                    .child(self.render_market_contributions_resources_panel(window, cx))
                    .into_any_element(),
                ExtensionPanel::Avatars => self.render_market_avatars(window, cx),
                ExtensionPanel::Skills => self.render_market_skills(window, cx),
                ExtensionPanel::Native => self.render_market_nativeext(window, cx),
                ExtensionPanel::Slots => self.render_plugin_entries(cx),
                ExtensionPanel::Computers => self.render_market_computers(window, cx),
            }
        } else if !searching
            && self.live_market.active_detail.is_none()
            && self.live_market.current_space() == MarketSpace::You
        {
            self.render_market_publish(layout, window, cx)
        } else {
            return None;
        };

        let back = row()
            .id("live-extension-back")
            .role(gpui::Role::Button)
            .aria_label(t.tr("Back to Marketplace", "返回市场"))
            .h(px(28.))
            .px(px(8.))
            .gap(px(4.))
            .rounded(px(7.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .text_size(px(13.))
            .text_color(t.c("shell-muted"))
            .on_click(cx.listener(|this, _, window, cx| {
                this.dismiss_market_extension(window, cx);
            }))
            .child(icon("ArrowLeft01Icon", 15., t.c("shell-muted")))
            .child(t.tr("Marketplace", "市场"));
        Some(
            col()
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(
                    row()
                        .w_full()
                        .flex_none()
                        .px(px(16.))
                        .pt(px(32.))
                        .gap(px(8.))
                        .children(self.rail_toggle_for_head(narrow, "extensions-rail", cx))
                        .child(back),
                )
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .min_h_0()
                        .overflow_hidden()
                        .child(inner),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_extension_shortcuts(
        &self,
        filter: InstalledFilter,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let all = filter == InstalledFilter::All;
        row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .when(!self.is_remote_workspace(), |buttons| {
                buttons.child(
                    button_base(
                        "market-computers",
                        t.tr("Compare computers", "对比电脑"),
                        None,
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.live_market.extension_panel = Some(ExtensionPanel::Computers);
                        this.open_market_computers(window, cx);
                    })),
                )
            })
            .when(all || filter == InstalledFilter::Plugins, |buttons| {
                buttons
                    .child(
                        button_base(
                            "market-installed-avatars",
                            t.tr("Bot avatars", "Bot 头像包"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_market.extension_panel = Some(ExtensionPanel::Avatars);
                            this.open_market_avatars_page(window, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "market-installed-resources",
                            t.tr("Plugin resources", "插件资源"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.extension_panel = Some(ExtensionPanel::Resources);
                            this.ensure_market_contributions_loaded(cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "market-installed-entries",
                            t.tr("Plugin entries", "插件入口"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_market.extension_panel = Some(ExtensionPanel::Slots);
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            "market-installed-views",
                            t.tr("Plugin pages", "插件页面"),
                            Some("GridViewIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_market_views_list(window, cx)
                        })),
                    )
                    .child({
                        let pending_native = self.market_nativeext_pending_update_count();
                        let native_lbl = if pending_native > 0 {
                            if t.zh {
                                format!("原生扩展 ({pending_native})")
                            } else {
                                format!("Native extensions ({pending_native})")
                            }
                        } else {
                            t.tr("Native extensions", "原生扩展").to_owned()
                        };
                        button_base(
                            "market-installed-native",
                            native_lbl,
                            Some("PuzzleIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_market.extension_panel = Some(ExtensionPanel::Native);
                            this.open_market_nativeext(window, cx);
                        }))
                    })
            })
            .when(all || filter == InstalledFilter::Skills, |buttons| {
                buttons
                    .child(
                        button_base(
                            "market-installed-skills",
                            t.tr("Manage skills", "管理技能"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.show_market_skills(window, cx)),
                        ),
                    )
                    .child(
                        button_base(
                            "market-installed-skill-github",
                            t.tr("Skill from GitHub", "从 GitHub 添加技能"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_market_skills(window, cx);
                            this.start_market_skill_github(None, window, cx);
                        })),
                    )
                    .child(
                        button_base(
                            "market-installed-skill-local",
                            t.tr("Local skill", "本地技能"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_market_skills(window, cx);
                            this.start_market_skill_local(None, window, cx);
                        })),
                    )
            })
            .when(all || filter == InstalledFilter::Mcp, |buttons| {
                buttons.child(
                    button_base(
                        "market-installed-terminal",
                        t.tr("Terminal & external apps", "终端与外部应用"),
                        Some("CommandLineIcon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_market_servers_terminal(window, cx)
                    })),
                )
            })
    }
}
