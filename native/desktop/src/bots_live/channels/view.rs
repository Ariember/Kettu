use super::*;
use crate::pages::kit::pill_badge;

fn webhooks_count_badge(count: usize, zh: bool) -> Option<String> {
    if count == 0 {
        return None;
    }
    if zh {
        Some(format!("{count} 个"))
    } else if count == 1 {
        Some("1 webhook".to_owned())
    } else {
        Some(format!("{count} webhooks"))
    }
}

impl Workbench {
    pub(crate) fn render_bot_channels(
        &self,
        bot: &LiveBot,
        fallback: Div,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &self.live_bots.channel_settings;
        let snapshot = state.snapshot.as_ref().filter(|view| view.bot_id == bot.id);
        let webhook_count = snapshot.map_or(0, |v| v.webhooks.entries.len());
        let count_badge = webhooks_count_badge(webhook_count, t.zh);

        let mut body = col().gap(px(10.)).child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(note(
                            t,
                            t.tr(
                                "Trigger this Bot from external HTTP POST calls.",
                                "通过外部 HTTP POST 请求触发此 Bot。",
                            ),
                        ))
                        .when_some(count_badge, |el, label| {
                            el.child(pill_badge(label, t.c("bg-subtle"), t.c("text-secondary")))
                        }),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .when(state.pending.is_none(), |el| {
                            el.child(secondary_btn_small(
                                t,
                                "bot-channel-reload",
                                if state.failed {
                                    t.tr("Retry", "重试")
                                } else {
                                    t.tr("Refresh", "刷新")
                                },
                                Some("RefreshIcon"),
                                cx,
                                |this, _, cx| this.send_channel_settings("list", json!({}), cx),
                            ))
                        }),
                ),
        );

        if state.pending.is_some() && snapshot.is_none() {
            return body.child(note(t, t.tr("Loading…", "加载中…")));
        }

        let Some(view) = snapshot else {
            return body.child(fallback);
        };

        if state.pending.is_some() {
            body = body.child(note(t, t.tr("Working…", "处理中…")));
        }

        body.child(webhooks_view::render_webhooks_section(self, bot, view, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::webhooks_count_badge;

    #[test]
    fn webhooks_count_badge_formats_en_and_zh() {
        assert_eq!(webhooks_count_badge(0, false), None);
        assert_eq!(webhooks_count_badge(0, true), None);
        assert_eq!(webhooks_count_badge(1, false).as_deref(), Some("1 webhook"));
        assert_eq!(
            webhooks_count_badge(3, false).as_deref(),
            Some("3 webhooks")
        );
        assert_eq!(webhooks_count_badge(1, true).as_deref(), Some("1 个"));
        assert_eq!(webhooks_count_badge(3, true).as_deref(), Some("3 个"));
    }
}
