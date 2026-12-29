use gpui::{Context, Div, FontWeight, Window, div, prelude::*, px};
use serde::{Deserialize, Serialize};

use super::controls::{
    NumberField, card, ghost_btn, group_head, page_header, primary_btn, secondary_btn,
    setting_block_row, setting_content, setting_row, switch_btn,
};
use crate::{
    Page, Workbench,
    catalog::{MarketKindFilter, MarketSpace, MarketSubView},
    ui::{col, row},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotPolicy {
    max_concurrent: Option<u8>,
    allow_agent_handoff: bool,
}

impl Default for BotPolicy {
    fn default() -> Self {
        Self {
            max_concurrent: None,
            allow_agent_handoff: true,
        }
    }
}

impl Workbench {
    pub(crate) fn open_channel_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.page_available(Page::Marketplace) {
            return;
        }
        if self.overlay == Some(crate::actions::Overlay::Settings) {
            self.close_settings(window, cx);
        }
        self.navigate(Page::Marketplace, window, cx);
        self.catalog.market_space = MarketSpace::Discover;
        self.catalog.discover_kind = MarketKindFilter::Plugins;
        self.catalog.market_view = MarketSubView::Directory;
        if let Some(search) = self.catalog.inputs.market_search.clone() {
            search.update(cx, |field, cx| field.set_value(String::new(), window, cx));
        }
        if self.live.is_some() {
            self.close_live_market_detail(cx);
            self.live_market.space = Some(MarketSpace::Discover);
            self.live_market.discover_kind = Some(MarketKindFilter::Plugins);
            self.live_market.expanded_section = None;
            self.request_live_market_search(String::new(), MarketKindFilter::Plugins, cx);
        }
        cx.notify();
    }

    pub(crate) fn render_bot_mcp_tools_group(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        if self.live.is_some() {
            self.ensure_live_bots_list(cx);
        }
        let state = self.settings.row_state();
        let mcp_rows: Vec<(String, String, String, String)> = self
            .live_bots
            .sorted_bots()
            .into_iter()
            .flat_map(|bot| {
                bot.mcp_tool_grants.iter().map(move |g| {
                    (
                        bot.id.clone(),
                        bot.name.clone(),
                        g.server.clone(),
                        g.tool.clone(),
                    )
                })
            })
            .collect();
        let mut mcp_card = card(t, false);
        if mcp_rows.is_empty() {
            let empty = col()
                .id("settings-bot-mcp-empty")
                .gap(px(2.))
                .px(px(16.))
                .py(px(14.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(t.setting("botMcpTools.empty")),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(18.))
                        .text_color(t.c("shell-muted"))
                        .child(t.setting("botMcpTools.emptyHint")),
                );
            mcp_card = mcp_card.child(state.apply(
                empty,
                "bots-mcp-tools",
                t,
                true,
                t.setting("botMcpTools.name"),
            ));
        } else {
            for (mi, (bot_id, bot_name, server, tool)) in mcp_rows.iter().enumerate() {
                let title = format!("{server} · {tool}");
                let sub = t.setting("botMcpTools.line").replace("{{name}}", bot_name);
                let bid = bot_id.clone();
                let srv = server.clone();
                let tl = tool.clone();
                let row = setting_content(
                    t,
                    state,
                    &title,
                    Some(sub.as_str()),
                    ghost_btn(
                        t,
                        ("settings-bot-mcp-revoke", mi),
                        t.setting("botMcpTools.revoke"),
                        cx,
                        move |this, _, cx| {
                            let mut patch = serde_json::Map::new();
                            patch.insert(
                                "grantChanges".into(),
                                serde_json::json!({
                                    "removeMcpTools": [{ "server": srv, "tool": tl }]
                                }),
                            );
                            this.patch_live_bot(bid.clone(), patch, cx);
                        },
                    ),
                )
                .id(("settings-bot-mcp", mi));
                mcp_card = mcp_card.child(state.apply(row, "bots-mcp-tools", t, mi == 0, &title));
            }
        }
        col()
            .child(group_head(
                t,
                t.setting("botMcpTools.group"),
                None,
                None,
                None,
            ))
            .child(mcp_card)
    }
}

pub(super) fn render(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    if this.live.is_some() {
        this.ensure_live_bots_list(cx);
    }
    let state = this.settings.row_state();
    let manage = row()
        .gap(px(8.))
        .flex_wrap()
        .child(secondary_btn(
            t,
            "settings-bot-plugins",
            t.tr("Channel plugins", "渠道插件"),
            Some("PlugSocketIcon"),
            cx,
            |this, window, cx| this.open_channel_plugins(window, cx),
        ))
        .child(
            primary_btn(
                t,
                "settings-bot-new",
                t.tr("New Bot", "新建 Bot"),
                Some("Add01Icon"),
                cx,
                |this, window, cx| {
                    this.close_settings(window, cx);
                    this.navigate(Page::Bots, window, cx);
                    if this.live.is_some() {
                        this.open_live_bot_create(window, cx);
                    }
                },
            )
            .px(px(10.))
            .border_1()
            .border_color(t.c("control-on").opacity(0.17)),
        );
    let sorted = this.live_bots.sorted_bots();
    let mut quick = row().flex_wrap().gap(px(6.));
    for (i, bot) in sorted.into_iter().take(3).enumerate() {
        let id = bot.id.clone();
        let avatar = this.render_live_bot_avatar_quiet(bot, 16.);
        quick = quick.child(
            secondary_btn(
                t,
                ("settings-bot", i),
                "",
                None,
                cx,
                move |this, window, cx| {
                    this.close_settings(window, cx);
                    this.navigate(Page::Bots, window, cx);
                    this.select_live_bot(id.clone(), window, cx);
                },
            )
            .aria_label(bot.name.clone())
            .max_w(px(220. * t.ui_scale()))
            .gap(px(6.))
            .child(avatar)
            .child(div().min_w_0().truncate().child(bot.name.clone())),
        );
    }
    let name = t.setting("agents.bots.manage.name");
    let description = t.setting("agents.bots.manage.description");
    let manage_row = if this.live_bots.bots.is_empty() {
        setting_row(
            t,
            "bots-open-board",
            state,
            true,
            name,
            Some(description),
            manage,
        )
    } else {
        setting_block_row(
            t,
            ("bots-open-board", state, true),
            (name, Some(description)),
            Some(manage.into_any_element()),
            quick,
        )
    };
    let limit = NumberField::BotConcurrent.render(
        this,
        t.setting("agents.bots.maxConcurrent.name"),
        this.settings.bot_policy.max_concurrent.map(u16::from),
        window,
        cx,
        |this, value, _, cx| {
            this.settings.bot_policy.max_concurrent = value.map(|n| n as u8);
            this.sync_live_settings(cx);
        },
    );

    col()
        .child(page_header(
            t,
            t.setting("sections.bots"),
            t.setting("pages.bots"),
        ))
        .child(card(t, true).child(manage_row))
        .child(group_head(
            t,
            t.setting("bots.groups.work"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "bots-autonomy",
                    state,
                    true,
                    t.setting("agents.bots.maxConcurrent.name"),
                    Some(t.setting("agents.bots.maxConcurrent.description")),
                    limit,
                ))
                .child(setting_row(
                    t,
                    "bots-handoff",
                    state,
                    false,
                    t.setting("agents.bots.allowHandoff.name"),
                    Some(t.setting("agents.bots.allowHandoff.description")),
                    switch_btn(
                        t,
                        "sw-bot-handoff",
                        this.settings.bot_policy.allow_agent_handoff,
                        false,
                        cx,
                        |this, _, cx| {
                            let policy = &mut this.settings.bot_policy;
                            policy.allow_agent_handoff = !policy.allow_agent_handoff;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "bots-auto-archive",
                    state,
                    false,
                    t.setting("conversation.autoArchiveFinishedBotWork.name"),
                    Some(t.setting("conversation.autoArchiveFinishedBotWork.description")),
                    switch_btn(
                        t,
                        "sw-bot-archive",
                        this.settings.bot_auto_archive,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.bot_auto_archive = !this.settings.bot_auto_archive;
                            this.sync_live_settings(cx);
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(
            div()
                .mt(px(12.))
                .px(px(2.))
                .text_size(px(t.ui - 1.))
                .line_height(px(18.))
                .text_color(t.c("shell-muted"))
                .child(t.setting("agents.bots.note")),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use serde_json::json;

    #[test]
    fn handoff_is_a_positive_permission_and_cap_can_be_cleared() {
        let mut settings = Settings::default();
        let default = crate::settings_live::capture(&settings);
        assert_eq!(
            default["bots"],
            json!({"allowAgentHandoff": true, "maxConcurrent": null})
        );
        settings.bot_policy = BotPolicy {
            max_concurrent: Some(18),
            allow_agent_handoff: false,
        };
        settings.bot_auto_archive = true;
        let edited = crate::settings_live::capture(&settings);
        let patch = crate::settings_live::delta(&edited, &default).unwrap();
        assert_eq!(
            patch,
            json!({"bots": {"allowAgentHandoff": true, "maxConcurrent": null},
            "general": {"autoArchiveFinishedBotWork": false}})
        );
    }
}
