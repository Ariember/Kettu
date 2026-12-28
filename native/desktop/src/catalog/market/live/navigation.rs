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
                ExtensionPanel::Skills => self.render_market_skills(window, cx),
                ExtensionPanel::Native => self.render_market_nativeext(window, cx),
                ExtensionPanel::Slots => self.render_plugin_entries(cx),
                ExtensionPanel::Computers => self.render_market_computers(window, cx),
            }
        } else if !searching
            && self.live_market.active_detail.is_none()
            && self.live_market.current_space() == MarketSpace::You
        {
            return Some(self.render_market_publish(layout, None, window, cx));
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
}
