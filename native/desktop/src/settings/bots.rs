use gpui::{
    App, Context, Div, Entity, Focusable, FontWeight, Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use serde::{Deserialize, Serialize};

use super::{
    Settings,
    controls::{
        card, ghost_btn, group_head, page_header, primary_btn, secondary_btn, setting_block_row,
        setting_content, setting_row, switch_btn,
    },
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

impl BotPolicy {
    fn limit(self) -> String {
        self.max_concurrent
            .map(|n| n.to_string())
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub(super) struct LimitInput {
    pub(super) input: Option<Entity<InputState>>,
    events: Option<Subscription>,
    invalid: bool,
    last: Option<(Option<u8>, bool)>,
}

fn parse_limit(raw: &str) -> Result<Option<u8>, ()> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() > 2 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    match text.parse::<u8>() {
        Ok(n @ 1..=50) => Ok(Some(n)),
        _ => Err(()),
    }
}

impl Settings {
    pub(super) fn cancel_bot_limit(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let Some(input) = &self.bot_limit.input else {
            return false;
        };
        if !input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        self.bot_limit.invalid = false;
        input.update(cx, |field, cx| {
            field.set_value(self.bot_policy.limit(), window, cx)
        });
        if let Some(nav) = &self.active_nav_focus {
            nav.focus(window, cx);
        }
        true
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

    fn bot_limit_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let t = self.theme;
        let policy = self.settings.bot_policy;
        let last = (policy.max_concurrent, t.zh);
        let slot = &mut self.settings.bot_limit;
        if let Some(input) = &slot.input {
            if slot.last != Some(last) {
                input.update(cx, |state, cx| {
                    state.set_placeholder(t.setting("agents.bots.unlimited"), window, cx);
                    if !state.is_composing() && !state.focus_handle(cx).is_focused(window) {
                        state.set_value(policy.limit(), window, cx);
                        slot.invalid = false;
                        slot.last = Some(last);
                    }
                });
            }
            return input.clone();
        }
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.setting("agents.bots.unlimited"))
                .default_value(policy.limit())
                .validate(|value, _| value.chars().count() <= 2)
        });
        slot.events = Some(cx.subscribe_in(
            &field,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if input.read(cx).is_composing() {
                    return;
                }
                let parsed = parse_limit(&input.read(cx).value());
                let invalid = parsed.is_err();
                if this.settings.bot_limit.invalid != invalid {
                    this.settings.bot_limit.invalid = invalid;
                    cx.notify();
                }
                if !matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    return;
                }
                if let Ok(value) = parsed {
                    let changed = this.settings.bot_policy.max_concurrent != value;
                    this.settings.bot_policy.max_concurrent = value;
                    let canonical = this.settings.bot_policy.limit();
                    if input.read(cx).value().as_ref() != canonical.as_str() {
                        input.update(cx, |state, cx| state.set_value(canonical, window, cx));
                    }
                    if changed {
                        this.sync_live_settings(cx);
                        cx.notify();
                    }
                }
                if matches!(event, InputEvent::PressEnter { .. })
                    && let Some(focus) = &this.settings.active_nav_focus
                {
                    focus.focus(window, cx);
                }
            },
        ));
        slot.input = Some(field.clone());
        slot.last = Some(last);
        field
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

pub(super) fn render_bots_group(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    if this.live.is_some() {
        this.ensure_live_bots_list(cx);
    }
    let input = this.bot_limit_input(window, cx);
    let state = this.settings.row_state();
    let invalid = this.settings.bot_limit.invalid;
    let manage = row()
        .gap(px(8.))
        .flex_wrap()
        .child(secondary_btn(
            t,
            "settings-bot-plugins",
            t.tr("Plugins", "渠道插件"),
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
    let total_bots = sorted.len();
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
            .gap(px(5.))
            .child(avatar)
            .child(bot.name.clone()),
        );
    }
    if total_bots > 3 {
        let all_label = if t.zh {
            format!("查看全部 ({total_bots})")
        } else {
            format!("All Bots ({total_bots})")
        };
        quick = quick.child(secondary_btn(
            t,
            "settings-bot-all",
            &all_label,
            None,
            cx,
            |this, window, cx| {
                this.close_settings(window, cx);
                this.navigate(Page::Bots, window, cx);
            },
        ));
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
        .when(state.narrow, |el| el.px(px(16.)).py(px(10.)))
    } else {
        setting_block_row(
            t,
            ("bots-open-board", state, true),
            (name, Some(description)),
            Some(manage.into_any_element()),
            quick,
        )
    };
    let limit = col()
        .gap(px(4.))
        .items_end()
        .child(
            row()
                .w(px(88.))
                .h(px(28.))
                .px(px(10.))
                .rounded(px(8.))
                .bg(t.c("shell-card"))
                .border(px(0.5))
                .border_color(t.c(if invalid {
                    "danger"
                } else {
                    "shell-line-strong"
                }))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Input::new(&input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .px_0()
                        .py_0()
                        .w_full()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink")),
                ),
        )
        .when(invalid, |el| {
            el.child(
                div()
                    .max_w(px(200.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(
                        t.setting("agents.bots.invalid")
                            .replace("{{min}}", "1")
                            .replace("{{max}}", "50"),
                    ),
            )
        });

    col()
        .child(group_head(
            t,
            t.setting("agents.bots.group"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(manage_row)
                .child(setting_row(
                    t,
                    "bots-autonomy",
                    state,
                    false,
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

#[allow(dead_code)]
pub(super) fn render(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    col()
        .child(page_header(
            t,
            t.setting("sections.bots"),
            t.setting("pages.bots"),
        ))
        .child(render_bots_group(this, window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unlimited_is_distinct_from_invalid_or_finite_caps() {
        assert_eq!(parse_limit("  "), Ok(None));
        assert_eq!(parse_limit("01"), Ok(Some(1)));
        assert_eq!(parse_limit("50"), Ok(Some(50)));
        for bad in ["-1", "+1", "0", "51", "1.5", "12x", "001"] {
            assert!(parse_limit(bad).is_err(), "{bad}");
        }
    }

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
