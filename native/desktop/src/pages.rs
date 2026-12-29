pub(crate) mod artifacts;
mod bots;
pub(crate) mod kit;
mod overview;
mod remote_desktop;
mod usage;

pub(crate) use artifacts::deck_card_glow;
use gpui::prelude::*;

use crate::{Page, Workbench};

#[derive(Default)]
pub(crate) struct Pages {
    overview: overview::OverviewState,
    artifacts: artifacts::ArtifactsState,
    pub(crate) usage: usage::UsageState,
    bots: bots::BotsState,
    remote_desktop: remote_desktop::RemoteDesktopState,
    subscriptions: Vec<gpui::Subscription>,
    last_zh: Option<bool>,
}

impl Workbench {
    pub(crate) fn render_page(
        &mut self,
        page: Page,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> gpui::AnyElement {
        let zh = self.theme.zh;
        if self.pages.last_zh != Some(zh) {
            self.pages.last_zh = Some(zh);
            self.refresh_page_input_placeholders(window, cx);
        }

        match page {
            Page::Overview if self.live.is_some() && self.live_tasks.visible => {
                self.render_live_tasks(width, height, window, cx)
            }
            Page::Overview => self.render_overview_page(width, height, window, cx),
            Page::Artifacts => self.render_artifacts_page(width, height, window, cx),
            Page::Usage => self.render_usage_page(width, height, window, cx),
            Page::Bots => self.render_bots_page(width, height, window, cx),
            Page::RemoteDesktop => self.render_remote_desktop_page(width, height, window, cx),
            _ => gpui::div()
                .w(gpui::px(width.max(0.0)))
                .h(gpui::px(height.max(0.0)))
                .bg(self.theme.c("bg-app"))
                .into_any_element(),
        }
    }

    fn refresh_page_input_placeholders(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let t = self.theme;
        for input in self.pages.overview.note_inputs() {
            let ph = t.tr("Optional note before continuing…", "继续前的可选备注…");
            input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
        self.refresh_overview_message_placeholders(window, cx);
        for input in [
            self.pages.artifacts.search_input.clone(),
            self.live_artifacts.search_input.clone(),
        ]
        .into_iter()
        .flatten()
        {
            let ph = t.tr("Search artifacts", "搜索产物");
            input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
        if let Some(input) = self.pages.bots.name_input.clone() {
            let ph = t.tr("Name it", "给它起个名字");
            input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
        if let Some(input) = self.pages.bots.handle_input.clone() {
            let ph = t.tr("bot-handle", "bot-代号");
            input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
        if let Some(area) = self.pages.bots.role_input.clone() {
            let ph = t.tr(
                "For the agents: what it handles, what it leaves alone, and how it hands work back.",
                "写给智能体看：它管什么、不管什么、做完怎么交付。",
            );
            area.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
        if let Some(input) = self.pages.bots.chat_input.clone() {
            let ph = t.tr(
                "Give this Bot a job, or ask about its work…",
                "给它交代一件事，或问它手上的活…",
            );
            input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
    }
}
