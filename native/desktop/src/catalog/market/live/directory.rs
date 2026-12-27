use super::*;

impl Workbench {
    pub(super) fn render_directory_footer(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let t = self.theme;
        let directory = &self.live_market.directory;
        let bar = row()
            .w_full()
            .mt(px(14.))
            .gap(px(10.))
            .justify_center()
            .flex_wrap()
            .text_size(px(12.5))
            .text_color(t.c("shell-muted"));
        if directory.loading() {
            return Some(bar.child(t.tr("Loading listings…", "正在载入更多条目…")));
        }
        if let Some(error) = &directory.error {
            return Some(
                bar.child(market_error_label(error, t)).child(
                    market_button(
                        "market-more-retry",
                        t.tr("Retry", "重试"),
                        Some("RefreshIcon"),
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.request_directory_page(cx))),
                ),
            );
        }
        let (loaded, total, more) = self.directory_progress()?;
        if !more {
            return None;
        }
        Some(
            bar.children(total.map(|total| {
                if t.zh {
                    format!("社区条目 {loaded} / {total}")
                } else {
                    format!("{loaded} of {total} community listings")
                }
            }))
            .child(
                market_button(
                    "market-more",
                    t.tr("Load more", "加载更多"),
                    Some("ArrowDown01Icon"),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| this.request_directory_page(cx))),
            ),
        )
    }

    pub(super) fn render_directory_featured_retry(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        row()
            .gap(px(8.))
            .mt(px(14.))
            .text_size(px(12.5))
            .text_color(t.c("shell-muted"))
            .child(t.tr("Featured listings unavailable", "无法获取精选推荐"))
            .child(
                market_button(
                    "market-featured-retry",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.request_live_market_discover(RemoteSource::Community, true, cx)
                })),
            )
    }

    pub(super) fn render_directory_filters(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let state = &self.live_market.directory;
        let mut chips = row().flex_wrap().gap(px(6.));
        for (tier, label) in [
            (Some(1), t.tr("Declarative", "声明式")),
            (Some(2), t.tr("Sandboxed", "沙盒脚本")),
            (Some(3), t.tr("Native", "原生程序")),
        ] {
            chips = chips.child(render_filter_chip(
                SharedString::from(format!("market-tier-{tier:?}")),
                label,
                None,
                None,
                state.tier == tier,
                t,
                move |this, cx| {
                    let current = &mut this.live_market.directory.tier;
                    *current = if *current == tier { None } else { tier };
                    cx.notify();
                },
                cx,
            ));
        }
        let mut filters = col().mt(px(12.)).gap(px(7.)).child(chips);
        if !state.categories.is_empty() {
            let mut categories = row().gap(px(6.)).flex_wrap();
            for category in &state.categories {
                let key = category.clone();
                let selected = state.category.as_ref() == Some(&key);
                categories = categories.child(render_filter_chip(
                    format!("market-category-{key}"),
                    key.clone(),
                    None,
                    None,
                    selected,
                    t,
                    move |this, cx| {
                        this.live_market.directory.category = (!selected).then(|| key.clone());
                        cx.notify();
                    },
                    cx,
                ));
            }
            filters = filters.child(categories);
        }
        filters
    }

    pub(super) fn render_market_publisher(
        &self,
        overview: &MarketOverview,
        handle: &str,
        col_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let kind = self.live_market.current_discover_kind();
        let head = render_market_page_head(
            format!("@{handle}"),
            Some(t.tr("Listings by this publisher", "该发布者的作品").into()),
            Some(
                button_base(
                    "publisher-back",
                    t.tr("Discover", "发现"),
                    Some("ArrowLeft01Icon"),
                    BtnVariant::Ghost,
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.live_market.directory.leave_filters();
                    this.live_market.discover_kind = Some(MarketKindFilter::All);
                    cx.notify();
                }))
                .into_any_element(),
            ),
            t,
        );
        let mut kinds = row().flex_wrap().gap(px(6.));
        for filter in super::super::rail::KIND_FILTERS {
            kinds = kinds.child(render_filter_chip(
                SharedString::from(format!("publisher-kind-{filter:?}")),
                filter.label(t),
                None,
                None,
                kind == filter,
                t,
                move |this, cx| {
                    this.live_market.discover_kind = Some(if kind == filter {
                        MarketKindFilter::All
                    } else {
                        filter
                    });
                    cx.notify();
                },
                cx,
            ));
        }
        let base = col().gap(px(16.)).child(head).child(kinds);
        let entries = self.community_entries(overview, kind);
        if entries.is_empty() {
            return if self.live_market.directory.loading() {
                base.child(render_live_loading_cards(card_columns(col_w, t), t))
            } else if self.live_market.directory.error.is_some() {
                base
            } else {
                base.child(
                    div()
                        .py(px(24.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("No listings in this category.", "这个分类还没有作品。")),
                )
            };
        }
        base.child(self.live_entry_grid(
            entries,
            "publisher-card",
            col_w,
            "",
            kind == MarketKindFilter::All,
            cx,
        ))
    }
}
