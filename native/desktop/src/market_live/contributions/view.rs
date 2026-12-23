//! GPUI views for installed plugin contributions:
//! - Composer `@` mention groups (`PluginGroupHeading`, `PluginGroupNote`, `PluginItem`)
//! - Composer attached plugin mention chips
//! - Reply message link cards (all 5 upstream templates: `summary`, `grid`, `media-row`,
//!   `media-banner`, `reference`, plus loading & retryable error cards)
//! - Plugin slash command suggestions and enabled plugin resources panel (`commands`,
//!   `roles`, `themes`, `templates`).
use std::sync::Arc;

use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, Hsla, Image, ObjectFit, SharedString,
    Window, div, img, prelude::*, px,
};

use super::model::{
    ContributionLinkCard, ContributionLinkField, ContributionLinkFooter, LinkCardEntry,
    MatchedPluginLink, ResourceKind, active_draft_mentions, card_cache_key, clip_link_title,
    contribution_error_label, contribution_icon_name, extract_https_urls,
};
use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, status_pill, text_medium,
    },
    ui::{Theme, col, icon, row},
};

fn tone_to_pill(tone: &str) -> PillTone {
    match tone {
        "success" => PillTone::Ok,
        "danger" => PillTone::Bad,
        "warning" => PillTone::Warn,
        "info" => PillTone::Info,
        _ => PillTone::Neutral,
    }
}

fn tone_to_color(tone: Option<&str>, t: Theme) -> Hsla {
    match tone {
        Some("success") => t.c("success"),
        Some("danger") => t.c("tone-red"),
        Some("warning") => t.c("tone-amber"),
        Some("info") => t.c("info"),
        _ => t.c("shell-ink"),
    }
}

fn footer_initial(text: &str) -> String {
    text.trim()
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect())
}

fn render_link_field_stat(field: &ContributionLinkField, t: Theme) -> Div {
    row()
        .gap(px(4.))
        .text_size(px(11.5))
        .child(
            div()
                .text_color(t.c("shell-faint"))
                .child(field.label.clone()),
        )
        .child(
            div()
                .when(field.mono, |el| el.font_family("JetBrains Mono"))
                .when(field.tone.is_some(), |el| {
                    el.font_weight(FontWeight::MEDIUM)
                })
                .text_color(tone_to_color(field.tone.as_deref(), t))
                .child(field.value.clone()),
        )
}

fn render_link_footer_row(
    footer: &ContributionLinkFooter,
    avatar_img: Option<Arc<Image>>,
    inline_fields: Option<&[ContributionLinkField]>,
    bordered: bool,
    t: Theme,
) -> Div {
    let avatar_box = if let Some(decoded) = avatar_img {
        div()
            .size(px(18.))
            .rounded_full()
            .overflow_hidden()
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(img(decoded).size_full().object_fit(ObjectFit::Cover))
    } else {
        div()
            .size(px(18.))
            .rounded_full()
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("shell-muted"))
            .child(footer_initial(&footer.text))
    };
    row()
        .w_full()
        .justify_between()
        .flex_wrap()
        .gap(px(8.))
        .when(bordered, |el| {
            el.pt(px(8.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
        })
        .child(
            row()
                .flex_1()
                .min_w(px(120.))
                .gap(px(6.))
                .child(avatar_box)
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(text_medium(&footer.text))
                        .text_color(t.c("shell-ink"))
                        .child(footer.text.clone()),
                )
                .when_some(footer.secondary.as_ref(), |el, sec| {
                    el.child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-faint"))
                            .child(sec.clone()),
                    )
                })
                .when_some(footer.tag.as_ref(), |el, tag| {
                    el.child(status_pill(t, tag.clone(), PillTone::Neutral))
                }),
        )
        .when_some(inline_fields, |el, fields| {
            el.child(
                row()
                    .flex_wrap()
                    .gap(px(10.))
                    .children(fields.iter().map(|f| render_link_field_stat(f, t))),
            )
        })
}

impl Workbench {
    pub(super) fn render_contributions_draft_chips_view(
        &self,
        draft_key: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let stored = self
            .live_market
            .contributions
            .draft_mentions
            .get(draft_key)?;
        let text = self.composer.value(cx);
        let active = active_draft_mentions(stored, &text);
        if active.is_empty() {
            return None;
        }
        let dk = draft_key.to_owned();
        let chips =
            row()
                .w_full()
                .flex_wrap()
                .gap(px(6.))
                .children(active.into_iter().enumerate().map(|(i, m)| {
                    let word_rm = m.word.clone();
                    let dk_rm = dk.clone();
                    row()
                        .h(px(24.))
                        .px(px(8.))
                        .gap(px(5.))
                        .rounded(px(999.))
                        .bg(t.c("control-on-tint"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(icon("Tag01Icon", 12., t.c("control-on")))
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.5))
                                .text_color(t.c("shell-ink"))
                                .child(format!("@{}", m.word)),
                        )
                        .child(
                            div()
                                .max_w(px(140.))
                                .truncate()
                                .text_size(px(11.))
                                .text_color(t.c("shell-muted"))
                                .child(m.name),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("contrib-draft-rm-{i}")))
                                .role(gpui::Role::Button)
                                .cursor_pointer()
                                .px(px(2.))
                                .text_size(px(11.))
                                .text_color(t.c("shell-muted"))
                                .hover(|s| s.text_color(t.c("tone-red")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.remove_market_contributions_draft_mention(
                                        &dk_rm, &word_rm, window, cx,
                                    );
                                }))
                                .child("×"),
                        )
                }));
        Some(chips.into_any_element())
    }

    pub(super) fn render_contributions_reply_links_view(
        &mut self,
        scope: usize,
        reply_text: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.ensure_market_contributions_loaded(cx);
        if self.live_market.contributions.refs.is_empty() {
            return None;
        }
        let urls = extract_https_urls(reply_text);
        let mut matched: Vec<(String, MatchedPluginLink)> = Vec::new();
        for url in urls {
            if let Some(found) = self.market_contributions_match_link(&url) {
                matched.push((url, found));
            }
        }
        if matched.is_empty() {
            return None;
        }
        for (url, found) in &matched {
            if let Some(p_icon) = found.plugin_icon.as_deref() {
                self.ensure_contribution_image_decoded(p_icon, 36, 36, true, cx);
            }
            self.request_market_contributions_link_card(found.clone(), url.clone(), false, cx);
        }
        let mut list = col().w_full().pt(px(6.)).gap(px(8.));
        for (idx, (url, found)) in matched.into_iter().enumerate() {
            if let Some(card_el) =
                self.render_contributions_link_card_box(scope, idx, &found, &url, cx)
            {
                list = list.child(card_el);
            }
        }
        Some(list.into_any_element())
    }

    fn render_contributions_link_card_box(
        &self,
        scope: usize,
        idx: usize,
        found: &MatchedPluginLink,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let key = card_cache_key(&found.plugin_id, &found.link_id, url);
        let state = self.live_market.contributions.link_cards.get(&key)?;

        match state {
            LinkCardEntry::Loading => Some(
                row()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .gap(px(8.))
                    .rounded(px(9.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon(
                        contribution_icon_name(found.default_icon.as_deref(), "Link01Icon"),
                        13.,
                        t.c("shell-muted"),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(if t.zh {
                                format!("正在加载 {} 链接卡片…", found.plugin_title)
                            } else {
                                format!("Loading {} preview…", found.plugin_title)
                            }),
                    ),
            ),
            LinkCardEntry::Failed(err) => {
                let found_retry = found.clone();
                let url_retry = url.to_owned();
                let url_open = url.to_owned();
                let detail_msg = if matches!(err.code.as_str(), "failed" | "invalid") {
                    err.detail.as_deref()
                } else {
                    None
                };
                Some(
                    row()
                        .w_full()
                        .px(px(12.))
                        .py(px(8.))
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .rounded(px(9.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .flex_1()
                                .min_w(px(160.))
                                .gap(px(8.))
                                .child(icon("Alert02Icon", 14., t.c("tone-amber")))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.))
                                                .text_color(t.c("shell-ink"))
                                                .child(
                                                    detail_msg
                                                        .unwrap_or_else(|| {
                                                            contribution_error_label(&err.code, t)
                                                        })
                                                        .to_owned(),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.))
                                                .text_color(t.c("shell-faint"))
                                                .child(clip_link_title(url)),
                                        ),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    button_base(
                                        SharedString::from(format!(
                                            "contrib-link-retry-{scope}-{idx}"
                                        )),
                                        t.tr("Retry", "重试"),
                                        Some("RefreshIcon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.request_market_contributions_link_card(
                                                found_retry.clone(),
                                                url_retry.clone(),
                                                true,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        SharedString::from(format!(
                                            "contrib-link-open-err-{scope}-{idx}"
                                        )),
                                        t.tr("Open", "打开"),
                                        Some("Link01Icon"),
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.request_link(&url_open, window, cx);
                                        },
                                    )),
                                ),
                        ),
                )
            }
            LinkCardEntry::Ready(card) => {
                Some(self.render_contributions_ready_link_card(scope, idx, found, url, card, cx))
            }
        }
    }

    fn render_contributions_ready_link_card(
        &self,
        scope: usize,
        idx: usize,
        found: &MatchedPluginLink,
        url: &str,
        card: &ContributionLinkCard,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_reference = card.template == "reference";
        let is_grid = card.template == "grid";
        let is_media_row = card.template == "media-row";
        let icon_name = contribution_icon_name(
            card.icon.as_deref().or(found.default_icon.as_deref()),
            "Link01Icon",
        );
        let first_badge = card.badges.first();
        let other_badges = if card.badges.len() > 1 {
            &card.badges[1..]
        } else {
            &[]
        };
        let head_label = card.label.as_deref().unwrap_or(found.plugin_title.as_str());
        let compact_footer_fields = card.footer.is_some()
            && !card.fields.is_empty()
            && (is_reference || (card.fields.len() <= 2 && !is_grid));
        let url_open = url.to_owned();

        let plugin_icon_img = found
            .plugin_icon
            .as_deref()
            .and_then(|src| self.cached_contribution_image(src, 36, 36, true));
        let media_img = card.media.as_ref().and_then(|m| {
            let (mw, mh) = if is_media_row { (136, 136) } else { (480, 270) };
            self.cached_contribution_image(&m.src, mw, mh, is_media_row)
        });
        let footer_img = card
            .footer
            .as_ref()
            .and_then(|f| f.image.as_deref())
            .and_then(|src| self.cached_contribution_image(src, 48, 48, true));

        let header = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.))
                    .when_some(first_badge, |el, badge| {
                        el.child(status_pill(
                            t,
                            badge.text.clone(),
                            tone_to_pill(&badge.tone),
                        ))
                    })
                    .child(if let Some(p_img) = plugin_icon_img {
                        div()
                            .size(px(14.))
                            .rounded(px(3.))
                            .overflow_hidden()
                            .child(img(p_img).size_full().object_fit(ObjectFit::Cover))
                    } else {
                        div().child(icon(icon_name, 13., t.c("shell-muted")))
                    })
                    .child(
                        div()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(head_label.to_owned()),
                    ),
            )
            .when_some(card.end.as_ref(), |el, end_txt| {
                el.child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(t.c("shell-faint"))
                        .child(end_txt.clone()),
                )
            });

        let title_link = row()
            .id(SharedString::from(format!(
                "contrib-link-title-{scope}-{idx}"
            )))
            .role(gpui::Role::Button)
            .cursor_pointer()
            .gap(px(6.))
            .hover(|s| s.text_color(t.c("link")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.request_link(&url_open, window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.5))
                    .font_weight(text_medium(&card.title))
                    .text_color(t.c("shell-strong"))
                    .child(card.title.clone()),
            )
            .child(icon("Link01Icon", 12., t.c("shell-faint")));

        let mut text_block = col().flex_1().min_w_0().gap(px(4.)).child(title_link);
        if let Some(sub) = &card.subtitle {
            text_block = text_block.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(sub.clone()),
            );
        }
        if let Some(body) = &card.body {
            text_block = text_block.child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(t.c("shell-text"))
                    .child(body.clone()),
            );
        }

        let mut root = card_surface(t)
            .w_full()
            .p(px(12.))
            .gap(px(8.))
            .child(header);

        if is_media_row {
            let mut body_row = row().w_full().items_start().gap(px(10.)).child(text_block);
            if let Some(media) = &card.media
                && !media.src.is_empty()
            {
                let thumb = if let Some(decoded) = media_img {
                    div()
                        .size(px(68.))
                        .flex_none()
                        .rounded(px(8.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-subtle"))
                        .child(img(decoded).size_full().object_fit(ObjectFit::Cover))
                } else {
                    div()
                        .size(px(68.))
                        .flex_none()
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("Image01Icon", 18., t.c("shell-muted")))
                };
                body_row = body_row.child(thumb);
            }
            root = root.child(body_row);
        } else {
            if let Some(media) = &card.media
                && !media.src.is_empty()
            {
                if let Some(decoded) = media_img {
                    root = root.child(
                        div()
                            .w_full()
                            .h(px(156.))
                            .rounded(px(8.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-subtle"))
                            .child(img(decoded).size_full().object_fit(ObjectFit::Cover)),
                    );
                } else {
                    root = root.child(
                        row()
                            .w_full()
                            .px(px(10.))
                            .py(px(8.))
                            .gap(px(6.))
                            .rounded(px(7.))
                            .bg(t.c("bg-subtle"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .child(icon("Image01Icon", 14., t.c("shell-muted")))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(if media.alt.is_empty() {
                                        t.tr("Loading preview image…", "正在加载预览图…").to_owned()
                                    } else {
                                        media.alt.clone()
                                    }),
                            ),
                    );
                }
            }
            root = root.child(text_block);
        }

        if !other_badges.is_empty() {
            root = root.child(
                row().flex_wrap().gap(px(5.)).children(
                    other_badges
                        .iter()
                        .map(|b| status_pill(t, b.text.clone(), tone_to_pill(&b.tone))),
                ),
            );
        }

        if is_grid && !card.fields.is_empty() {
            root = root.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(12.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .children(card.fields.iter().map(|f| {
                        col()
                            .min_w(px(110.))
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(t.c("shell-faint"))
                                    .child(f.label.clone()),
                            )
                            .child(
                                div()
                                    .when(f.mono, |el| el.font_family("JetBrains Mono"))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tone_to_color(f.tone.as_deref(), t))
                                    .child(f.value.clone()),
                            )
                    })),
            );
        } else if !compact_footer_fields && !card.fields.is_empty() {
            root = root.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(12.))
                    .children(card.fields.iter().map(|f| render_link_field_stat(f, t))),
            );
        }

        if let Some(footer) = &card.footer {
            root = root.child(render_link_footer_row(
                footer,
                footer_img,
                if compact_footer_fields {
                    Some(card.fields.as_slice())
                } else {
                    None
                },
                !is_reference,
                t,
            ));
        }

        root
    }

    pub(super) fn render_contributions_resources_panel_view(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_market_contributions_loaded(cx);
        let t = self.theme;
        let active_kind = self.live_market.contributions.active_resource_kind;
        let loading = self.live_market.contributions.is_resources_loading();
        let items = self.market_contributions_resources_of(active_kind).to_vec();

        let header = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(row().flex_wrap().gap(px(6.)).children(
                ResourceKind::ALL.into_iter().enumerate().map(|(i, kind)| {
                    let count = self.market_contributions_resources_of(kind).len();
                    let label = if count > 0 {
                        format!("{} ({count})", kind.label(t))
                    } else {
                        kind.label(t).to_owned()
                    };
                    button_base(
                        SharedString::from(format!("contrib-res-tab-{i}")),
                        label,
                        None,
                        if active_kind == kind {
                            BtnVariant::Primary
                        } else {
                            BtnVariant::Secondary
                        },
                        BtnSize::Xs,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_market.contributions.active_resource_kind = kind;
                        cx.notify();
                    }))
                }),
            ))
            .child(
                button_base(
                    "contrib-res-refresh",
                    t.tr("Refresh", "刷新"),
                    Some("RefreshIcon"),
                    BtnVariant::Ghost,
                    BtnSize::Xs,
                    t,
                )
                .when(loading, |b| b.opacity(0.5))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.request_market_contributions_resources(None, cx);
                })),
            );

        let body = if loading && !self.live_market.contributions.resources_loaded {
            card_surface(t).p(px(12.)).child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Loading plugin resources…", "正在加载插件资源…")),
            )
        } else if items.is_empty() {
            card_surface(t).p(px(12.)).child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "No enabled plugins contribute this resource kind.",
                        "当前已启用的插件未提供此类资源。",
                    )),
            )
        } else {
            card_surface(t)
                .overflow_hidden()
                .children(items.into_iter().enumerate().map(|(idx, res)| {
                    let glyph = match active_kind {
                        ResourceKind::Commands => "CommandLineIcon",
                        ResourceKind::Roles => "UserMultiple02Icon",
                        ResourceKind::Themes => "SparklesIcon",
                        ResourceKind::Templates => "File01Icon",
                    };
                    let cmd_insert = res.qualified_command.clone();
                    let file_copy = res.file_label.clone();
                    let display_title = if active_kind == ResourceKind::Commands {
                        format!("/{}", res.name)
                    } else {
                        res.title.clone()
                    };

                    row()
                        .w_full()
                        .px(px(14.))
                        .py(px(10.))
                        .justify_between()
                        .flex_wrap()
                        .gap(px(10.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            row()
                                .flex_1()
                                .min_w(px(180.))
                                .gap(px(8.))
                                .child(icon(glyph, 14., t.c("shell-muted")))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            row()
                                                .flex_wrap()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .when(
                                                            active_kind == ResourceKind::Commands,
                                                            |el| el.font_family("JetBrains Mono"),
                                                        )
                                                        .text_size(px(13.))
                                                        .font_weight(text_medium(&display_title))
                                                        .text_color(t.c("shell-ink"))
                                                        .child(display_title),
                                                )
                                                .child(status_pill(
                                                    t,
                                                    res.plugin_title.clone(),
                                                    PillTone::Neutral,
                                                )),
                                        )
                                        .when(!res.description.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(res.description.clone()),
                                            )
                                        })
                                        .when(!res.file_label.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .truncate()
                                                    .font_family("JetBrains Mono")
                                                    .text_size(px(11.))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(res.file_label.clone()),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.))
                                .when_some(cmd_insert, |el, cmd_text| {
                                    el.child(
                                        button_base(
                                            SharedString::from(format!("contrib-res-use-{idx}")),
                                            t.tr("Use in chat", "插入聊天"),
                                            None,
                                            BtnVariant::Secondary,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.insert_market_contributions_command(
                                                    &cmd_text, window, cx,
                                                );
                                            }),
                                        ),
                                    )
                                })
                                .when(!file_copy.is_empty(), |el| {
                                    el.child(
                                        button_base(
                                            SharedString::from(format!("contrib-res-copy-{idx}")),
                                            t.tr("Copy path", "复制路径"),
                                            Some("Copy01Icon"),
                                            BtnVariant::Ghost,
                                            BtnSize::Xs,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    file_copy.clone(),
                                                ));
                                                this.notice(
                                                    this.theme.tr("Copied path", "已复制路径"),
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )
                                }),
                        )
                }))
        };

        col()
            .w_full()
            .gap(px(10.))
            .child(header)
            .child(body)
            .into_any_element()
    }
}
