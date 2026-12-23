//! Full embedded view & block renderer for plugin cards (`overview.card`, `usage.card`,
//! and inline slot views). Supports all declarative `PluginViewContent` kinds (`list`,
//! `detail`, `actions`, `form`, `page`, `custom`), all 18 `PluginPageBlock` variants,
//! async decoded images, interactive tables (client/server sort, server paging, row
//! actions), interactive forms, charts, and inline destructive action confirmations.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, MouseButton, SharedString, div, img,
    prelude::*, px, relative,
};
use gpui_component::tooltip::Tooltip;
use kettu_markdown::{MarkdownDocument, MarkdownTheme, MarkdownView};

use super::{
    CardSlotKind, ConfirmingCardAction, DecodedCardImage,
    model::{
        PluginChartSeries, PluginEmptyText, PluginFieldItem, PluginListGroup, PluginPageBlock,
        PluginProgress, PluginTableColumn, PluginTablePaging, PluginTableRow, PluginTableSort,
        PluginValueStyle, PluginViewAction, PluginViewBadge, PluginViewContent, PluginViewField,
        PluginViewRow, SERIES_COLOR_KEYS, card_action_busy_key, card_icon_name, chart_scale,
        column_aligns_end, donut_slices, format_duration_ms, format_elapsed_text,
        format_number_value, format_percent, format_plain_number, format_plugin_value,
        progress_ratio, sorted_table_rows, tone_bar_color, tone_colors, tone_pill, view_icon_name,
    },
};
use crate::{
    Workbench,
    catalog::widgets::{BtnSize, BtnVariant, button_base, card_surface, float_shadow, status_pill},
    market_live::{now_unix_ms, slots::Entry},
    pages::kit::{action_btn, pill_badge},
    settings::themes::syntax_style,
    ui::{Theme, col, icon, row},
};

const MAX_BLOCK_DEPTH: usize = 5;
const MAX_CARD_LIST_ROWS: usize = 200;
const MAX_CARD_TABLE_ROWS: usize = 100;
const MAX_CARD_TABLE_COLS: usize = 16;
const MD_CACHE_CAPACITY: usize = 24;
const MONO_FONT: &str = "JetBrains Mono";

struct CachedCardMd {
    hash: u64,
    source: String,
    doc: Arc<MarkdownDocument>,
}

thread_local! {
    static CARD_MD_CACHE: RefCell<VecDeque<CachedCardMd>> = const { RefCell::new(VecDeque::new()) };
}

fn parse_card_md_cached(markdown: &str) -> Arc<MarkdownDocument> {
    let mut hasher = DefaultHasher::new();
    markdown.hash(&mut hasher);
    let hash = hasher.finish();
    CARD_MD_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries
            .iter()
            .position(|e| e.hash == hash && e.source == markdown)
            && let Some(entry) = entries.remove(pos)
        {
            let doc = entry.doc.clone();
            entries.push_back(entry);
            return doc;
        }
        let doc = Arc::new(MarkdownDocument::parse(markdown));
        if entries.len() >= MD_CACHE_CAPACITY {
            entries.pop_front();
        }
        entries.push_back(CachedCardMd {
            hash,
            source: markdown.to_owned(),
            doc: doc.clone(),
        });
        doc
    })
}

fn build_card_md_theme(t: Theme) -> MarkdownTheme {
    kettu_markdown::i18n::set_language(t.zh);
    let mut theme = MarkdownTheme::for_dark(t.dark)
        .with_bg(t.c("bg-surface"))
        .with_base_font_size(12.5)
        .with_body_font_family("Inter".to_owned())
        .with_mono_font_family(MONO_FONT.to_owned());
    theme.text_primary = t.c("text-primary");
    theme.text_heading = t.c("text-primary");
    theme.text_secondary = t.c("text-secondary");
    theme.text_muted = t.c("text-tertiary");
    theme.border = t.c("border-subtle");
    theme.border_subtle = t.c("border-subtle");
    theme.code_bg = t.c("bg-code-block");
    theme.code_border = t.c("border-subtle");
    theme.inline_code_bg = t.c("bg-subtle");
    theme.inline_code_border = t.c("border-subtle");
    theme.inline_code_text = t.c("text-primary");
    theme.blockquote_bg = t.c("bg-subtle");
    theme.blockquote_bar = t.c("border-default");
    theme.blockquote_text = t.c("text-secondary");
    theme.table_header_bg = t.c("bg-subtle");
    theme.table_border = t.c("border-subtle");
    if let Some(color) = syntax_style(t, "editor").and_then(|s| s.color) {
        theme.syntax.plain = color;
    }
    if let Some(color) = syntax_style(t, "keyword").and_then(|s| s.color) {
        theme.syntax.keyword = color;
    }
    if let Some(color) = syntax_style(t, "type").and_then(|s| s.color) {
        theme.syntax.ty = color;
    }
    if let Some(color) = syntax_style(t, "function").and_then(|s| s.color) {
        theme.syntax.function = color;
    }
    if let Some(color) = syntax_style(t, "string").and_then(|s| s.color) {
        theme.syntax.string = color;
    }
    if let Some(color) = syntax_style(t, "number").and_then(|s| s.color) {
        theme.syntax.number = color;
    }
    if let Some(color) = syntax_style(t, "comment").and_then(|s| s.color) {
        theme.syntax.comment = color;
    }
    theme
}

impl Workbench {
    fn render_card_markdown(&self, id: String, markdown: &str, cx: &mut Context<Self>) -> Div {
        let doc = parse_card_md_cached(markdown);
        let theme = build_card_md_theme(self.theme);
        let mut hasher = DefaultHasher::new();
        id.hash(&mut hasher);
        markdown.hash(&mut hasher);
        let scope = hasher.finish();
        let wb_link = cx.entity().downgrade();
        let wb_copy = cx.entity().downgrade();
        div().w_full().min_w_0().child(
            MarkdownView::new(SharedString::from(id), &doc, &theme)
                .compact_padding(true)
                .scrollable(false)
                .mermaid_scope(scope)
                .on_link(move |url, is_external, window, cx| {
                    if is_external && let Some(entity) = wb_link.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.request_link(&url, window, cx);
                        });
                    }
                })
                .on_copy_code(move |_, _, cx| {
                    if let Some(entity) = wb_copy.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.notice(this.theme.tr("Code copied", "已复制代码"), cx);
                        });
                    }
                }),
        )
    }

    pub(super) fn render_card_confirm_bar(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        confirming: &ConfirmingCardAction,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let prefix = kind.id_prefix();
        let title = if t.zh {
            format!("确认执行「{}」？", confirming.action.label)
        } else {
            format!("Confirm \"{}\"?", confirming.action.label)
        };
        let confirm_label = confirming.action.label.clone();

        col()
            .w_full()
            .p(px(10.0))
            .gap(px(8.0))
            .rounded(px(8.0))
            .bg(t.c("tone-red-fill"))
            .border_1()
            .border_color(t.c("tone-red-edge"))
            .child(
                row()
                    .w_full()
                    .gap(px(6.0))
                    .child(icon("Alert02Icon", 14.0, t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    ),
            )
            .when_some(
                confirming
                    .action
                    .confirm
                    .as_deref()
                    .filter(|s| !s.trim().is_empty()),
                |el, copy| {
                    el.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .line_height(px(17.0))
                            .text_color(t.c("text-secondary"))
                            .child(copy.to_owned()),
                    )
                },
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        button_base(
                            SharedString::from(format!("{prefix}-cfm-cancel-{card_ix}")),
                            t.tr("Cancel", "取消"),
                            None,
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.plugin_cards_state_mut(kind).confirming_action = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button_base(
                            SharedString::from(format!("{prefix}-cfm-ok-{card_ix}")),
                            confirm_label,
                            view_icon_name(confirming.action.icon.as_deref()),
                            BtnVariant::Danger,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_plugin_card_action(kind, cx);
                        })),
                    ),
            )
    }

    pub(super) fn render_card_content_body(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        content: &PluginViewContent,
        busy_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let prefix = kind.id_prefix();
        let now_ms = now_unix_ms();
        let cache = self.plugin_cards_state(kind).cards.get(&entry.key);
        let fallback_view_id = cache.and_then(|c| c.fallback_view_id.as_deref());
        let stale = cache.is_some_and(|c| c.stale);
        let mut wrap = col().w_full().min_w_0().p(px(12.0)).gap(px(10.0));

        if stale {
            let retry_entry = entry.clone();
            wrap = wrap.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(t.c("tone-amber-fill"))
                    .border_1()
                    .border_color(t.c("tone-amber-edge"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(5.0))
                            .child(icon("Alert02Icon", 13.0, t.c("tone-amber")))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Couldn't refresh. Showing previous data.",
                                        "刷新失败，当前显示之前的数据。",
                                    )),
                            ),
                    )
                    .child(
                        button_base(
                            SharedString::from(format!("{prefix}-stale-retry-{card_ix}")),
                            t.tr("Retry", "重试"),
                            None,
                            BtnVariant::Ghost,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.trigger_plugin_card_refresh(kind, &retry_entry, false, cx);
                        })),
                    ),
            );
        }

        if let Some(confirming) = self
            .plugin_cards_state(kind)
            .confirming_action
            .as_ref()
            .filter(|c| c.card_key == entry.key)
        {
            wrap = wrap.child(self.render_card_confirm_bar(kind, card_ix, confirming, cx));
        }

        let scope = content.scope();
        if !scope.is_empty() {
            let mut chips = row().flex_wrap().gap(px(4.0));
            for part in scope {
                chips = chips.child(pill_badge(
                    part.clone(),
                    t.c("bg-subtle"),
                    t.c("text-tertiary"),
                ));
            }
            wrap = wrap.child(chips);
        }

        if content.stands_in() {
            wrap = wrap.child(
                row()
                    .w_full()
                    .gap(px(6.0))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(t.c("info-tint"))
                    .child(icon("InformationCircleIcon", 12.5, t.c("info")))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Showing the plugin's plain view.",
                                "当前显示插件的原生简版视图。",
                            )),
                    ),
            );
        }

        match content {
            PluginViewContent::List {
                groups,
                rows,
                truncated,
                empty,
                actions,
                ..
            } => {
                wrap = wrap.child(self.render_card_list_rows(
                    kind,
                    card_ix,
                    entry,
                    "main",
                    None,
                    groups,
                    rows,
                    *truncated,
                    empty.as_ref(),
                    busy_key,
                    now_ms,
                    cx,
                ));
                if !actions.is_empty() {
                    wrap = wrap.child(self.render_card_actions(
                        kind, card_ix, entry, "list", None, actions, busy_key, cx,
                    ));
                }
            }
            PluginViewContent::Detail {
                title,
                subtitle,
                icon: icon_token,
                badges,
                fields,
                body,
                actions,
                ..
            } => {
                if title.is_some()
                    || subtitle.is_some()
                    || icon_token.is_some()
                    || !badges.is_empty()
                {
                    wrap = wrap.child(
                        col()
                            .gap(px(4.0))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .when_some(view_icon_name(icon_token.as_deref()), |el, ic| {
                                        el.child(icon(ic, 14.5, t.c("text-secondary")))
                                    })
                                    .when_some(
                                        title.as_deref().filter(|s| !s.is_empty()),
                                        |el, text| {
                                            el.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .whitespace_normal()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("text-primary"))
                                                    .child(text.to_owned()),
                                            )
                                        },
                                    ),
                            )
                            .when_some(subtitle.as_deref().filter(|s| !s.is_empty()), |el, text| {
                                el.child(
                                    div()
                                        .whitespace_normal()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(text.to_owned()),
                                )
                            })
                            .when(!badges.is_empty(), |el| {
                                el.child(render_card_badges(badges, t))
                            }),
                    );
                }
                if !fields.is_empty() {
                    wrap = wrap.child(self.render_card_detail_fields(fields));
                }
                if let Some(text) = body.as_deref().filter(|s| !s.trim().is_empty()) {
                    wrap = wrap.child(self.render_card_markdown(
                        format!("{prefix}-detail-md-{card_ix}"),
                        text,
                        cx,
                    ));
                }
                if !actions.is_empty() {
                    wrap = wrap.child(self.render_card_actions(
                        kind, card_ix, entry, "detail", None, actions, busy_key, cx,
                    ));
                }
            }
            PluginViewContent::Actions { text, actions, .. } => {
                if let Some(copy) = text.as_deref().filter(|s| !s.trim().is_empty()) {
                    wrap = wrap.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .text_color(t.c("text-secondary"))
                            .child(copy.to_owned()),
                    );
                }
                wrap = wrap.child(self.render_card_actions(
                    kind, card_ix, entry, "actions", None, actions, busy_key, cx,
                ));
            }
            PluginViewContent::Form {
                fields,
                submit,
                actions,
                ..
            } => {
                wrap = wrap.child(self.render_card_form(
                    kind,
                    card_ix,
                    entry,
                    "root-form",
                    None,
                    None,
                    fields,
                    submit,
                    actions,
                    busy_key,
                    cx,
                ));
            }
            PluginViewContent::Page {
                blocks, actions, ..
            } => {
                wrap = wrap.child(self.render_card_blocks(
                    kind, card_ix, entry, blocks, "root", 0, busy_key, now_ms, cx,
                ));
                if !actions.is_empty() {
                    wrap = wrap.child(self.render_card_actions(
                        kind, card_ix, entry, "page", None, actions, busy_key, cx,
                    ));
                }
            }
            PluginViewContent::Custom { .. } => {
                let open_entry = entry.clone();
                let fb_view = fallback_view_id
                    .map(str::to_owned)
                    .or_else(|| {
                        let vid = entry.view.as_deref()?;
                        self.live_market
                            .views
                            .surface_for(&entry.plugin_id)
                            .and_then(|s| s.views.iter().find(|v| v.id == vid))
                            .and_then(|v| v.fallback.clone())
                    })
                    .filter(|fb| Some(fb.as_str()) != entry.view.as_deref());
                let plugin_id_fb = entry.plugin_id.clone();

                let mut btn_row = row().flex_wrap().gap(px(6.0)).child(
                    action_btn(
                        SharedString::from(format!("{prefix}-custom-{card_ix}")),
                        Some("ArrowUpRight01Icon"),
                        t.tr("Open interactive view", "打开交互视图"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let about = this.plugin_card_about(kind, &open_entry);
                        this.invoke_plugin_slot(open_entry.clone(), about, window, cx);
                    })),
                );
                if let Some(fb) = fb_view {
                    btn_row = btn_row.child(
                        action_btn(
                            SharedString::from(format!("{prefix}-custom-fb-{card_ix}")),
                            Some("ViewIcon"),
                            t.tr("Open plain view", "打开简版视图"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_market_view(
                                    plugin_id_fb.clone(),
                                    fb.clone(),
                                    BTreeMap::new(),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    );
                }

                wrap = wrap
                    .child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .line_height(px(17.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "This plugin view runs as an isolated custom HTML page.",
                                "此插件视图以隔离自定义 HTML 页面运行。",
                            )),
                    )
                    .child(btn_row);
            }
            PluginViewContent::Unknown => {
                let open_entry = entry.clone();
                wrap = wrap.child(
                    row().child(
                        action_btn(
                            SharedString::from(format!("{prefix}-unk-{card_ix}")),
                            Some("ArrowUpRight01Icon"),
                            t.tr("Open plugin view", "打开插件视图"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let about = this.plugin_card_about(kind, &open_entry);
                                this.invoke_plugin_slot(open_entry.clone(), about, window, cx);
                            },
                        )),
                    ),
                );
            }
        }

        wrap
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card_blocks(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        blocks: &[PluginPageBlock],
        path_prefix: &str,
        depth: usize,
        busy_key: Option<&str>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut stack = col().w_full().min_w_0().gap(px(10.0));
        if depth > MAX_BLOCK_DEPTH {
            return stack;
        }
        for (idx, block) in blocks.iter().enumerate() {
            let block_path = format!("{path_prefix}-b{idx}");
            if let Some(el) = self.render_card_block(
                kind,
                card_ix,
                entry,
                block,
                &block_path,
                depth,
                busy_key,
                now_ms,
                cx,
            ) {
                stack = stack.child(el);
            }
        }
        stack
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card_block(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        block: &PluginPageBlock,
        block_path: &str,
        depth: usize,
        busy_key: Option<&str>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let prefix = kind.id_prefix();

        match block {
            PluginPageBlock::Heading {
                text,
                level,
                description,
                icon: icon_opt,
                badges,
                ..
            } => {
                let sz = match level {
                    1 => 14.0,
                    3 => 12.0,
                    _ => 13.0,
                };
                Some(
                    col()
                        .gap(px(3.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .when_some(icon_opt.as_deref(), |el, ic| {
                                    el.child(icon(
                                        card_icon_name(Some(ic)),
                                        13.5,
                                        t.c("text-secondary"),
                                    ))
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(px(sz))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(text.clone()),
                                ),
                        )
                        .when(!badges.is_empty(), |el| {
                            el.child(render_card_badges(badges, t))
                        })
                        .when_some(
                            description.as_deref().filter(|s| !s.trim().is_empty()),
                            |el, desc| {
                                el.child(
                                    div()
                                        .whitespace_normal()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(desc.to_owned()),
                                )
                            },
                        )
                        .into_any_element(),
                )
            }
            PluginPageBlock::Text { text, muted, .. } => {
                if *muted {
                    Some(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .line_height(px(17.5))
                            .text_color(t.c("text-tertiary"))
                            .child(text.clone())
                            .into_any_element(),
                    )
                } else {
                    Some(
                        self.render_card_markdown(
                            format!("{prefix}-txt-{card_ix}-{block_path}"),
                            text,
                            cx,
                        )
                        .into_any_element(),
                    )
                }
            }
            PluginPageBlock::Stats { items, .. } => {
                if items.is_empty() {
                    return None;
                }
                let cols = items.len().min(3) as u16;
                let mut grid = div().grid().grid_cols(cols).w_full().gap(px(8.0));
                for item in items {
                    let formatted = format_plugin_value(&item.value, &item.style(), now_ms, t.zh);
                    let mut tile = col()
                        .min_w_0()
                        .p(px(9.0))
                        .gap(px(4.0))
                        .rounded(px(8.0))
                        .bg(t.c("bg-subtle"))
                        .child(
                            row()
                                .gap(px(4.0))
                                .when_some(item.icon.as_deref(), |el, ic| {
                                    el.child(icon(
                                        card_icon_name(Some(ic)),
                                        12.0,
                                        t.c("text-tertiary"),
                                    ))
                                })
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(item.label.clone()),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(5.0))
                                .items_baseline()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(15.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(formatted),
                                )
                                .when_some(item.change.as_ref(), |el, ch| {
                                    let (bg, fg) = tone_colors(ch.tone.as_deref(), t);
                                    el.child(pill_badge(ch.text.clone(), bg, fg))
                                }),
                        );
                    if let Some(p) = item.progress.as_ref() {
                        tile = tile.child(render_card_progress(p, t));
                    }
                    if let Some(note) = item.note.as_deref().filter(|s| !s.trim().is_empty()) {
                        tile = tile.child(
                            div()
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(t.c("text-tertiary"))
                                .child(note.to_owned()),
                        );
                    }
                    grid = grid.child(tile);
                }
                Some(grid.into_any_element())
            }
            PluginPageBlock::Progress {
                label,
                note,
                tone,
                done,
                total,
                since,
                until,
                ..
            } => {
                let d = done.unwrap_or(0.0);
                let tot = total.unwrap_or(100.0);
                let elapsed = format_elapsed_text(*since, *until, now_ms, t.zh);
                let pct_text = if let Some(time_str) = elapsed {
                    time_str
                } else if done.is_some() {
                    format!("{}%", (progress_ratio(d, tot) * 100.0).round() as u32)
                } else {
                    String::new()
                };
                let mut box_el = col().w_full().gap(px(5.0));
                if label.is_some() || !pct_text.is_empty() {
                    box_el = box_el.child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(label.clone().unwrap_or_default()),
                            )
                            .when(!pct_text.is_empty(), |r| {
                                r.child(
                                    div()
                                        .font_family(self.settings.code_family())
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-primary"))
                                        .child(pct_text),
                                )
                            }),
                    );
                }
                if done.is_some() {
                    box_el = box_el.child(render_card_progress(
                        &PluginProgress {
                            done: d,
                            total: tot,
                            tone: tone.clone(),
                        },
                        t,
                    ));
                }
                if let Some(n) = note.as_deref().filter(|s| !s.trim().is_empty()) {
                    box_el = box_el.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(n.to_owned()),
                    );
                }
                Some(box_el.into_any_element())
            }
            PluginPageBlock::Chart {
                chart,
                title,
                description,
                size,
                format,
                unit,
                labels,
                times,
                series,
                ..
            } => Some(
                render_card_chart(
                    prefix,
                    card_ix,
                    block_path,
                    chart,
                    title.as_deref(),
                    description.as_deref(),
                    size,
                    &PluginValueStyle {
                        format: format.clone(),
                        unit: unit.clone(),
                    },
                    labels.as_deref(),
                    times.as_deref(),
                    series,
                    now_ms,
                    t,
                )
                .into_any_element(),
            ),
            PluginPageBlock::Table {
                id,
                title,
                columns,
                rows,
                sort,
                paging,
                truncated,
                empty,
            } => Some(
                self.render_card_table(
                    kind,
                    card_ix,
                    entry,
                    block_path,
                    id.as_deref(),
                    title.as_deref(),
                    columns,
                    rows,
                    sort.as_ref(),
                    paging.as_ref(),
                    *truncated,
                    empty.as_ref(),
                    busy_key,
                    now_ms,
                    cx,
                )
                .into_any_element(),
            ),
            PluginPageBlock::List {
                id,
                title,
                groups,
                rows,
                truncated,
                empty,
            } => Some(
                col()
                    .gap(px(6.0))
                    .when_some(title.as_deref().filter(|s| !s.is_empty()), |el, heading| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-secondary"))
                                .child(heading.to_owned()),
                        )
                    })
                    .child(self.render_card_list_rows(
                        kind,
                        card_ix,
                        entry,
                        block_path,
                        id.as_deref(),
                        groups,
                        rows,
                        *truncated,
                        empty.as_ref(),
                        busy_key,
                        now_ms,
                        cx,
                    ))
                    .into_any_element(),
            ),
            PluginPageBlock::Fields { title, items, .. } => {
                if items.is_empty() {
                    return None;
                }
                Some(
                    col()
                        .gap(px(6.0))
                        .when_some(title.as_deref().filter(|s| !s.is_empty()), |el, heading| {
                            el.child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-secondary"))
                                    .child(heading.to_owned()),
                            )
                        })
                        .child(self.render_card_page_fields(items, now_ms))
                        .into_any_element(),
                )
            }
            PluginPageBlock::Image {
                alt,
                caption,
                picture,
                ..
            } => {
                let decoded_state = picture
                    .as_ref()
                    .and_then(|pic| self.plugin_cards_state(kind).decoded_images.get(&pic.hash));
                let box_el = match decoded_state {
                    Some(DecodedCardImage::Ready(image)) => {
                        let h = picture
                            .as_ref()
                            .map(|p| (p.height as f32).clamp(64.0, 240.0))
                            .unwrap_or(160.0);
                        card_surface(t).w_full().p(px(8.0)).items_center().child(
                            img(image.clone())
                                .max_h(px(h))
                                .w_full()
                                .object_fit(gpui::ObjectFit::Contain)
                                .rounded(px(6.0)),
                        )
                    }
                    Some(DecodedCardImage::Pending) => row()
                        .w_full()
                        .p(px(12.0))
                        .gap(px(6.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-subtle"))
                        .child(icon("Image01Icon", 14.0, t.c("text-tertiary")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(if alt.trim().is_empty() {
                                    t.tr("Loading picture…", "正在加载图片…").to_owned()
                                } else {
                                    alt.clone()
                                }),
                        ),
                    Some(DecodedCardImage::Failed) | None => col()
                        .w_full()
                        .p(px(12.0))
                        .gap(px(4.0))
                        .items_center()
                        .rounded(px(6.0))
                        .bg(t.c("bg-subtle"))
                        .child(icon("Image01Icon", 16.0, t.c("text-tertiary")))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Picture not available", "图片无法显示")),
                        )
                        .when(!alt.trim().is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(alt.clone()),
                            )
                        }),
                };
                Some(
                    col()
                        .w_full()
                        .gap(px(4.0))
                        .child(box_el)
                        .when_some(
                            caption.as_deref().filter(|s| !s.trim().is_empty()),
                            |el, cap| {
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(cap.to_owned()),
                                )
                            },
                        )
                        .into_any_element(),
                )
            }
            PluginPageBlock::Code {
                code,
                language,
                title,
                ..
            } => {
                let copy_source = code.clone();
                let lang_badge = language
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let head_visible =
                    title.as_deref().is_some_and(|s| !s.is_empty()) || lang_badge.is_some();
                Some(
                    col()
                        .w_full()
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-code-block"))
                        .overflow_hidden()
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .gap(px(8.0))
                                .px(px(8.0))
                                .py(px(5.0))
                                .when(head_visible, |r| {
                                    r.border_b_1().border_color(t.c("border-subtle"))
                                })
                                .child(
                                    row()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(6.0))
                                        .when_some(
                                            title.as_deref().filter(|s| !s.is_empty()),
                                            |el, heading| {
                                                el.child(
                                                    div()
                                                        .truncate()
                                                        .font_family(self.settings.code_family())
                                                        .text_size(px(11.0))
                                                        .text_color(t.c("text-secondary"))
                                                        .child(heading.to_owned()),
                                                )
                                            },
                                        )
                                        .when_some(lang_badge, |el, lang| {
                                            el.child(pill_badge(
                                                lang,
                                                t.c("bg-subtle"),
                                                t.c("text-tertiary"),
                                            ))
                                        }),
                                )
                                .child(
                                    row()
                                        .id(SharedString::from(format!(
                                            "{prefix}-code-cp-{card_ix}-{block_path}"
                                        )))
                                        .role(gpui::Role::Button)
                                        .aria_label(t.tr("Copy code", "复制代码"))
                                        .h(px(22.0))
                                        .px(px(6.0))
                                        .gap(px(4.0))
                                        .rounded(px(5.0))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_source.clone(),
                                            ));
                                            this.notice(this.theme.tr("Copied", "已复制"), cx);
                                        }))
                                        .child(icon("Copy01Icon", 12.0, t.c("text-tertiary")))
                                        .child(t.tr("Copy", "复制")),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .p(px(8.0))
                                .font_family(self.settings.code_family())
                                .text_size(px(11.5))
                                .line_height(px(16.5))
                                .text_color(t.c("text-primary"))
                                .whitespace_normal()
                                .child(code.clone()),
                        )
                        .into_any_element(),
                )
            }
            PluginPageBlock::Notice {
                id,
                tone,
                title,
                text,
                actions,
            } => {
                let (bg, fg) = tone_colors(Some(tone.as_str()), t);
                Some(
                    col()
                        .p(px(10.0))
                        .gap(px(6.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .when_some(title.as_deref().filter(|s| !s.is_empty()), |el, heading| {
                            el.child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .child(heading.to_owned()),
                            )
                        })
                        .when_some(text.as_deref().filter(|s| !s.is_empty()), |el, body| {
                            el.child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(12.0))
                                    .line_height(px(17.0))
                                    .text_color(t.c("text-secondary"))
                                    .child(body.to_owned()),
                            )
                        })
                        .when(!actions.is_empty(), |el| {
                            el.child(self.render_card_actions(
                                kind,
                                card_ix,
                                entry,
                                block_path,
                                id.as_deref(),
                                actions,
                                busy_key,
                                cx,
                            ))
                        })
                        .into_any_element(),
                )
            }
            PluginPageBlock::Tabs { id, tabs } => {
                if tabs.is_empty() {
                    return None;
                }
                let tab_state_key =
                    format!("{}:{}", entry.key, id.as_deref().unwrap_or(block_path));
                let active_id = self
                    .plugin_cards_state(kind)
                    .active_tabs
                    .get(&tab_state_key)
                    .filter(|cur| tabs.iter().any(|tab| &tab.id == *cur))
                    .cloned()
                    .unwrap_or_else(|| tabs[0].id.clone());

                let mut bar = row().flex_wrap().gap(px(4.0));
                for (t_ix, tab) in tabs.iter().enumerate() {
                    let selected = tab.id == active_id;
                    let key_for_click = tab_state_key.clone();
                    let next_tab = tab.id.clone();
                    bar = bar.child(
                        row()
                            .id(SharedString::from(format!(
                                "{prefix}-tab-{card_ix}-{block_path}-{t_ix}"
                            )))
                            .px(px(8.0))
                            .py(px(3.5))
                            .gap(px(4.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .bg(if selected {
                                t.c("bg-selected")
                            } else {
                                gpui::transparent_black()
                            })
                            .text_color(if selected {
                                t.c("text-primary")
                            } else {
                                t.c("text-tertiary")
                            })
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.plugin_cards_state_mut(kind)
                                    .active_tabs
                                    .insert(key_for_click.clone(), next_tab.clone());
                                cx.notify();
                            }))
                            .when_some(view_icon_name(tab.icon.as_deref()), |el, ic| {
                                el.child(icon(ic, 12.0, t.c("text-tertiary")))
                            })
                            .child(tab.label.clone()),
                    );
                }
                let active_blocks = tabs
                    .iter()
                    .find(|tab| tab.id == active_id)
                    .map(|tab| tab.blocks.as_slice())
                    .unwrap_or(&[]);
                Some(
                    col()
                        .gap(px(8.0))
                        .child(bar)
                        .child(self.render_card_blocks(
                            kind,
                            card_ix,
                            entry,
                            active_blocks,
                            &format!("{block_path}-tab-{active_id}"),
                            depth + 1,
                            busy_key,
                            now_ms,
                            cx,
                        ))
                        .into_any_element(),
                )
            }
            PluginPageBlock::Columns { columns, .. } => {
                if columns.is_empty() {
                    return None;
                }
                let mut r = row().items_start().gap(px(10.0)).w_full();
                for (c_ix, col_item) in columns.iter().enumerate() {
                    let weight = if col_item.width.is_finite() && col_item.width > 0.0 {
                        col_item.width.clamp(0.25, 4.0)
                    } else {
                        1.0
                    };
                    r = r.child(div().flex_grow(weight).flex_basis(px(0.0)).min_w_0().child(
                        self.render_card_blocks(
                            kind,
                            card_ix,
                            entry,
                            &col_item.blocks,
                            &format!("{block_path}-c{c_ix}"),
                            depth + 1,
                            busy_key,
                            now_ms,
                            cx,
                        ),
                    ));
                }
                Some(r.into_any_element())
            }
            PluginPageBlock::Form {
                id,
                title,
                fields,
                submit,
                actions,
            } => {
                let form_id = id.clone().unwrap_or_else(|| block_path.to_owned());
                Some(
                    self.render_card_form(
                        kind,
                        card_ix,
                        entry,
                        &form_id,
                        id.as_deref(),
                        title.as_deref(),
                        fields,
                        submit,
                        actions,
                        busy_key,
                        cx,
                    )
                    .into_any_element(),
                )
            }
            PluginPageBlock::Buttons { id, actions } => {
                if actions.is_empty() {
                    return None;
                }
                Some(
                    self.render_card_actions(
                        kind,
                        card_ix,
                        entry,
                        block_path,
                        id.as_deref(),
                        actions,
                        busy_key,
                        cx,
                    )
                    .into_any_element(),
                )
            }
            PluginPageBlock::Disclosure {
                id,
                title,
                note,
                icon: icon_opt,
                open,
                blocks,
            } => {
                let disc_key = format!("{}:{}", entry.key, id.as_deref().unwrap_or(block_path));
                let is_open = self
                    .plugin_cards_state(kind)
                    .open_disclosures
                    .get(&disc_key)
                    .copied()
                    .unwrap_or(*open);
                let toggle_key = disc_key.clone();
                Some(
                    col()
                        .gap(px(6.0))
                        .child(
                            row()
                                .id(SharedString::from(format!(
                                    "{prefix}-disc-{card_ix}-{block_path}"
                                )))
                                .w_full()
                                .px(px(8.0))
                                .py(px(6.0))
                                .gap(px(6.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-subtle"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.plugin_cards_state_mut(kind)
                                        .open_disclosures
                                        .insert(toggle_key.clone(), !is_open);
                                    cx.notify();
                                }))
                                .child(icon(
                                    if is_open {
                                        "ArrowDown01Icon"
                                    } else {
                                        "ArrowRight01Icon"
                                    },
                                    13.0,
                                    t.c("text-tertiary"),
                                ))
                                .when_some(view_icon_name(icon_opt.as_deref()), |el, ic| {
                                    el.child(icon(ic, 13.0, t.c("text-secondary")))
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(title.clone()),
                                )
                                .when_some(note.as_deref().filter(|s| !s.is_empty()), |el, n| {
                                    el.child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(n.to_owned()),
                                    )
                                }),
                        )
                        .when(is_open, |el| {
                            el.child(div().pl(px(10.0)).child(self.render_card_blocks(
                                kind,
                                card_ix,
                                entry,
                                blocks,
                                &format!("{block_path}-disc"),
                                depth + 1,
                                busy_key,
                                now_ms,
                                cx,
                            )))
                        })
                        .into_any_element(),
                )
            }
            PluginPageBlock::Divider { .. } => Some(
                div()
                    .w_full()
                    .h(px(1.0))
                    .bg(t.c("border-subtle"))
                    .into_any_element(),
            ),
            PluginPageBlock::Empty {
                id,
                title,
                description,
                icon: icon_opt,
                actions,
            } => Some(
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon(
                                card_icon_name(icon_opt.as_deref()),
                                14.0,
                                t.c("text-tertiary"),
                            ))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(title.clone()),
                            ),
                    )
                    .when_some(
                        description.as_deref().filter(|s| !s.trim().is_empty()),
                        |el, desc| {
                            el.child(
                                div()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(desc.to_owned()),
                            )
                        },
                    )
                    .when(!actions.is_empty(), |el| {
                        el.child(self.render_card_actions(
                            kind,
                            card_ix,
                            entry,
                            block_path,
                            id.as_deref(),
                            actions,
                            busy_key,
                            cx,
                        ))
                    })
                    .into_any_element(),
            ),
            PluginPageBlock::Unknown => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card_row_overflow_menu(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        menu_key: &str,
        actions: &[PluginViewAction],
        row_id: &str,
        block_id: Option<&str>,
        busy_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let prefix = kind.id_prefix();
        let is_open = self.plugin_cards_state(kind).open_row_menu.as_deref() == Some(menu_key);
        let mk_toggle = menu_key.to_owned();

        let mut container = col().relative().items_end().child(
            row()
                .id(SharedString::from(format!(
                    "{prefix}-rmore-{card_ix}-{menu_key}"
                )))
                .role(gpui::Role::Button)
                .aria_label(t.tr("More actions", "更多操作"))
                .w(px(24.0))
                .h(px(24.0))
                .justify_center()
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let slot = &mut this.plugin_cards_state_mut(kind).open_row_menu;
                    if slot.as_deref() == Some(mk_toggle.as_str()) {
                        *slot = None;
                    } else {
                        *slot = Some(mk_toggle.clone());
                    }
                    cx.notify();
                }))
                .child(icon("MoreHorizontalIcon", 14.0, t.c("text-tertiary"))),
        );

        if is_open {
            let mut popup = col()
                .min_w(px(148.0))
                .p(px(4.0))
                .mt(px(3.0))
                .gap(px(2.0))
                .rounded(px(8.0))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .shadow(float_shadow(t));
            for (a_ix, act) in actions.iter().enumerate() {
                let disabled = act.disabled || busy_key.is_some();
                let act_clone = act.clone();
                let entry_click = entry.clone();
                let block_owned = block_id.map(str::to_owned);
                let row_owned = row_id.to_owned();
                let fg = if act.destructive {
                    t.c("tone-red")
                } else {
                    t.c("text-primary")
                };
                popup = popup.child(
                    row()
                        .id(SharedString::from(format!(
                            "{prefix}-ritem-{card_ix}-{menu_key}-{a_ix}-{}",
                            act.id
                        )))
                        .w_full()
                        .h(px(26.0))
                        .px(px(8.0))
                        .gap(px(6.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .when(disabled, |s| s.opacity(0.45))
                        .when(!disabled, |s| {
                            s.hover(|h| h.bg(t.c("bg-hover"))).on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.plugin_cards_state_mut(kind).open_row_menu = None;
                                    this.trigger_plugin_card_action(
                                        kind,
                                        entry_click.clone(),
                                        act_clone.clone(),
                                        block_owned.clone(),
                                        Some(row_owned.clone()),
                                        None,
                                        None,
                                        window,
                                        cx,
                                    );
                                },
                            ))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .when_some(view_icon_name(act.icon.as_deref()), |el, ic| {
                            el.child(icon(ic, 13.0, fg))
                        })
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(fg)
                                .whitespace_nowrap()
                                .child(act.label.clone()),
                        ),
                );
            }
            container = container.child(popup);
        }

        container
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card_list_rows(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        scope_id: &str,
        block_id: Option<&str>,
        groups: &[PluginListGroup],
        rows: &[PluginViewRow],
        truncated: bool,
        empty: Option<&PluginEmptyText>,
        busy_key: Option<&str>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        if rows.is_empty() {
            let title = empty
                .map(|e| e.title.clone())
                .unwrap_or_else(|| t.tr("Nothing here yet", "暂无内容").to_owned());
            return col()
                .w_full()
                .p(px(10.0))
                .gap(px(3.0))
                .rounded(px(8.0))
                .bg(t.c("bg-subtle"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(title),
                )
                .when_some(empty.and_then(|e| e.description.as_deref()), |el, desc| {
                    el.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(desc.to_owned()),
                    )
                });
        }

        let group_map: HashMap<&str, &PluginListGroup> =
            groups.iter().map(|g| (g.id.as_str(), g)).collect();
        let mut list = col().w_full().min_w_0().gap(px(4.0));
        let mut last_group: Option<&str> = None;

        for (r_ix, item) in rows.iter().take(MAX_CARD_LIST_ROWS).enumerate() {
            if let Some(gid) = item.group.as_deref()
                && last_group != Some(gid)
            {
                last_group = Some(gid);
                if let Some(group) = group_map.get(gid) {
                    list = list.child(
                        row()
                            .justify_between()
                            .pt(if r_ix > 0 { px(4.0) } else { px(0.0) })
                            .pb(px(2.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-tertiary"))
                                    .child(group.title.clone()),
                            )
                            .when_some(group.end.as_deref(), |r, end| {
                                r.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(end.to_owned()),
                                )
                            }),
                    );
                }
            }

            let primary_action = item.actions.first().cloned();
            let row_busy = primary_action.as_ref().is_some_and(|act| {
                busy_key == Some(card_action_busy_key(&act.id, block_id, Some(&item.id)).as_str())
            });
            let clickable = primary_action
                .as_ref()
                .is_some_and(|act| !act.disabled && busy_key.is_none());
            let entry_for_click = entry.clone();
            let block_owned = block_id.map(str::to_owned);
            let row_id_owned = item.id.clone();
            let end_label = item.end.clone().or_else(|| {
                item.since
                    .map(|s| format_duration_ms(now_ms.saturating_sub(s), t.zh))
            });

            let mut main_row = row()
                .id(SharedString::from(format!(
                    "{}-row-{card_ix}-{scope_id}-{r_ix}",
                    kind.id_prefix(),
                )))
                .flex_1()
                .min_w_0()
                .px(px(8.0))
                .py(px(6.0))
                .gap(px(8.0))
                .rounded(px(7.0))
                .when(row_busy, |el| el.opacity(0.6))
                .when(clickable || primary_action.is_none(), |el| {
                    el.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(act) = primary_action.clone() {
                        if !act.disabled {
                            this.trigger_plugin_card_action(
                                kind,
                                entry_for_click.clone(),
                                act,
                                block_owned.clone(),
                                Some(row_id_owned.clone()),
                                None,
                                None,
                                window,
                                cx,
                            );
                        }
                    } else {
                        let about = this.plugin_card_about(kind, &entry_for_click);
                        this.invoke_plugin_slot(entry_for_click.clone(), about, window, cx);
                    }
                }));

            if let Some(ic) = item.icon.as_deref() {
                main_row =
                    main_row.child(icon(card_icon_name(Some(ic)), 13.5, t.c("text-secondary")));
            }
            main_row = main_row
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(item.title.clone()),
                                )
                                .when(!item.badges.is_empty(), |r| {
                                    r.child(render_card_badges(&item.badges, t))
                                }),
                        )
                        .when_some(
                            item.subtitle.as_deref().filter(|s| !s.trim().is_empty()),
                            |el, sub| {
                                el.child(
                                    div()
                                        .truncate()
                                        .when(item.mono, |d| {
                                            d.font_family(self.settings.code_family())
                                        })
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(sub.to_owned()),
                                )
                            },
                        )
                        .when_some(item.progress.as_ref(), |el, p| {
                            el.child(render_card_progress(p, t))
                        }),
                )
                .when_some(end_label, |r, end| {
                    r.child(
                        div()
                            .flex_none()
                            .font_family(self.settings.code_family())
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(end),
                    )
                });

            let mut wrapper = row()
                .w_full()
                .min_w_0()
                .items_center()
                .gap(px(2.0))
                .child(main_row);
            if item.actions.len() > 1 {
                let menu_key = format!("{}:list:{scope_id}:{}", entry.key, item.id);
                wrapper = wrapper.child(self.render_card_row_overflow_menu(
                    kind,
                    card_ix,
                    entry,
                    &menu_key,
                    &item.actions,
                    &item.id,
                    block_id,
                    busy_key,
                    cx,
                ));
            }
            list = list.child(wrapper);
        }

        if truncated || rows.len() > MAX_CARD_LIST_ROWS {
            list = list.child(
                div()
                    .px(px(8.0))
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("More rows in full view", "完整视图中可查看更多条目")),
            );
        }

        list
    }

    fn render_card_detail_fields(&self, fields: &[PluginViewField]) -> Div {
        let t = self.theme;
        let mut list = col()
            .w_full()
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden();
        for (idx, f) in fields.iter().enumerate() {
            list = list.child(
                row()
                    .justify_between()
                    .px(px(10.0))
                    .py(px(6.0))
                    .gap(px(10.0))
                    .when(idx > 0, |r| {
                        r.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(f.label.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(f.mono, |d| d.font_family(self.settings.code_family()))
                            .text_size(px(12.0))
                            .text_color(t.c("text-primary"))
                            .child(f.value.clone()),
                    ),
            );
        }
        list
    }

    fn render_card_page_fields(&self, items: &[PluginFieldItem], now_ms: u64) -> Div {
        let t = self.theme;
        let mut list = col()
            .w_full()
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden();
        for (idx, item) in items.iter().enumerate() {
            let formatted = format_plugin_value(&item.value, &item.style(), now_ms, t.zh);
            let value_el = if item.tone.is_some() {
                let (bg, fg) = tone_colors(item.tone.as_deref(), t);
                pill_badge(formatted, bg, fg).into_any_element()
            } else {
                div()
                    .min_w_0()
                    .truncate()
                    .when(item.mono, |d| d.font_family(self.settings.code_family()))
                    .text_size(px(12.0))
                    .text_color(t.c("text-primary"))
                    .child(formatted)
                    .into_any_element()
            };
            list = list.child(
                row()
                    .justify_between()
                    .px(px(10.0))
                    .py(px(6.0))
                    .gap(px(10.0))
                    .when(idx > 0, |r| {
                        r.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(item.label.clone()),
                    )
                    .child(value_el),
            );
        }
        list
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card_table(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        block_path: &str,
        block_id: Option<&str>,
        title: Option<&str>,
        columns: &[PluginTableColumn],
        rows: &[PluginTableRow],
        default_sort: Option<&PluginTableSort>,
        paging: Option<&PluginTablePaging>,
        truncated: bool,
        empty: Option<&PluginEmptyText>,
        busy_key: Option<&str>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let prefix = kind.id_prefix();
        let visible_cols: Vec<&PluginTableColumn> =
            columns.iter().take(MAX_CARD_TABLE_COLS).collect();
        let cache = self.plugin_cards_state(kind).cards.get(&entry.key);
        let waiting =
            cache.is_some_and(|c| block_id.is_some_and(|id| c.asking_table.as_deref() == Some(id)));
        let local_sort = cache.and_then(|c| c.table_local_sorts.get(block_path));
        let asked_sort = cache
            .and_then(|c| block_id.and_then(|id| c.table_asks.get(id)))
            .and_then(|a| a.sort.as_ref());

        let active_sort: Option<&PluginTableSort> = if paging.is_some() {
            asked_sort.or(default_sort)
        } else {
            match local_sort {
                Some(Some(s)) => Some(s),
                Some(None) => None,
                None => default_sort,
            }
        };

        let ordered_rows: Vec<&PluginTableRow> = if paging.is_none()
            && let Some(sort) = active_sort
        {
            sorted_table_rows(rows, sort)
        } else {
            rows.iter().collect()
        };

        let has_menu = ordered_rows.iter().any(|r| r.actions.len() > 1);
        let align_ends: Vec<bool> = visible_cols
            .iter()
            .map(|c| column_aligns_end(c, rows))
            .collect();

        let mut wrap = col().w_full().min_w_0().gap(px(6.0));
        if title.is_some_and(|s| !s.is_empty()) || waiting {
            wrap = wrap.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-secondary"))
                            .child(title.unwrap_or("").to_owned()),
                    )
                    .when(waiting, |r| {
                        r.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Loading…", "加载中…")),
                        )
                    }),
            );
        }

        if visible_cols.is_empty() || rows.is_empty() {
            let empty_title = empty
                .map(|e| e.title.clone())
                .unwrap_or_else(|| t.tr("No rows", "暂无数据").to_owned());
            return wrap.child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(empty_title),
            );
        }

        let mut table = col()
            .w_full()
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden();

        let mut head = row()
            .w_full()
            .px(px(8.0))
            .py(px(5.0))
            .gap(px(8.0))
            .bg(t.c("bg-subtle"));
        for (col_idx, col_def) in visible_cols.iter().enumerate() {
            let end = align_ends[col_idx];
            let own_sort = active_sort.filter(|s| s.column == col_def.key);
            let sort_icon = own_sort.map(|s| {
                if s.descending {
                    "ArrowDown01Icon"
                } else {
                    "ArrowUp01Icon"
                }
            });
            let next_sort = match own_sort {
                None => Some(PluginTableSort {
                    column: col_def.key.clone(),
                    descending: end,
                }),
                Some(cur) if cur.descending == end => Some(PluginTableSort {
                    column: col_def.key.clone(),
                    descending: !end,
                }),
                Some(_) => None,
            };
            let is_paged = paging.is_some();
            let bid = block_id.map(str::to_owned);
            let bp = block_path.to_owned();
            let entry_sort = entry.clone();

            let mut cell_head = row()
                .id(SharedString::from(format!(
                    "{prefix}-th-{card_ix}-{block_path}-{}",
                    col_def.key
                )))
                .flex_1()
                .min_w_0()
                .gap(px(3.0))
                .when(end, |s| s.justify_end())
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if own_sort.is_some() {
                    t.c("text-primary")
                } else {
                    t.c("text-tertiary")
                })
                .child(div().truncate().child(col_def.label.clone()));

            if col_def.sortable {
                cell_head = cell_head
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.c("text-primary")))
                    .when_some(sort_icon, |el, ic| {
                        el.child(icon(ic, 11.5, t.c("text-primary")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_paged && let Some(table_id) = bid.clone() {
                            this.ask_plugin_card_table(
                                kind,
                                &entry_sort,
                                table_id,
                                None,
                                next_sort.clone(),
                                cx,
                            );
                        } else if let Some(card) = this
                            .plugin_cards_state_mut(kind)
                            .cards
                            .get_mut(&entry_sort.key)
                        {
                            card.table_local_sorts.insert(bp.clone(), next_sort.clone());
                            cx.notify();
                        }
                    }));
            }
            head = head.child(cell_head);
        }
        if has_menu {
            head = head.child(div().w(px(26.0)).flex_none());
        }
        table = table.child(head);

        for (r_ix, row_data) in ordered_rows
            .into_iter()
            .take(MAX_CARD_TABLE_ROWS)
            .enumerate()
        {
            let first_action = row_data.actions.first().cloned();
            let clickable = first_action
                .as_ref()
                .is_some_and(|a| !a.disabled && busy_key.is_none());
            let entry_click = entry.clone();
            let block_owned = block_id.map(str::to_owned);
            let row_id_owned = row_data.id.clone();

            let mut cells_row = row()
                .id(SharedString::from(format!(
                    "{prefix}-tr-{card_ix}-{block_path}-{r_ix}-{}",
                    row_data.id
                )))
                .flex_1()
                .min_w_0()
                .px(px(8.0))
                .py(px(5.5))
                .gap(px(8.0))
                .when(clickable, |el| {
                    let act = first_action.clone().unwrap();
                    el.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.trigger_plugin_card_action(
                                kind,
                                entry_click.clone(),
                                act.clone(),
                                block_owned.clone(),
                                Some(row_id_owned.clone()),
                                None,
                                None,
                                window,
                                cx,
                            );
                        }))
                });

            for (col_idx, col_def) in visible_cols.iter().enumerate() {
                let end = align_ends[col_idx];
                let cell = row_data.cells.get(&col_def.key);
                let mut cell_box = col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.0))
                    .when(end, |s| s.items_end());

                if let Some(c) = cell {
                    let formatted = format_plugin_value(c.value(), &col_def.style(), now_ms, t.zh);
                    let val_el: AnyElement = if let Some(tone) = c.tone() {
                        status_pill(t, formatted, tone_pill(Some(tone))).into_any_element()
                    } else {
                        div()
                            .truncate()
                            .when(end, |d| d.text_right())
                            .when(col_def.mono, |d| d.font_family(self.settings.code_family()))
                            .text_size(px(11.5))
                            .text_color(t.c("text-primary"))
                            .child(formatted)
                            .into_any_element()
                    };
                    cell_box = cell_box.child(
                        row()
                            .gap(px(4.0))
                            .when(end, |s| s.justify_end())
                            .when_some(view_icon_name(c.icon()), |el, ic| {
                                el.child(icon(ic, 12.0, t.c("text-secondary")))
                            })
                            .child(val_el),
                    );
                    if let Some(note) = c.note() {
                        cell_box = cell_box.child(
                            div()
                                .truncate()
                                .when(end, |d| d.text_right())
                                .text_size(px(10.5))
                                .text_color(t.c("text-tertiary"))
                                .child(note.to_owned()),
                        );
                    }
                } else {
                    cell_box = cell_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child("—"),
                    );
                }
                cells_row = cells_row.child(cell_box);
            }

            let mut full_tr = row()
                .w_full()
                .items_center()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(cells_row);

            if has_menu {
                let menu_slot = if row_data.actions.len() > 1 {
                    let mk = format!("{}:tbl:{block_path}:{}", entry.key, row_data.id);
                    self.render_card_row_overflow_menu(
                        kind,
                        card_ix,
                        entry,
                        &mk,
                        &row_data.actions,
                        &row_data.id,
                        block_id,
                        busy_key,
                        cx,
                    )
                } else {
                    div().w(px(24.0))
                };
                full_tr = full_tr.child(div().pr(px(4.0)).child(menu_slot));
            }
            table = table.child(full_tr);
        }

        if let Some(pg) = paging {
            let last = match pg.pages {
                Some(total_pages) => pg.page >= total_pages,
                None => !pg.more,
            };
            if pg.page > 1 || !last || pg.total.is_some() {
                let page_text = match pg.pages {
                    Some(pages) => {
                        let p = pages.max(1);
                        if t.zh {
                            format!("第 {} / {p} 页", pg.page)
                        } else {
                            format!("Page {} of {p}", pg.page)
                        }
                    }
                    None => {
                        if t.zh {
                            format!("第 {} 页", pg.page)
                        } else {
                            format!("Page {}", pg.page)
                        }
                    }
                };
                let rows_text = pg.total.map(|total| {
                    let s = format_plain_number(total as f64);
                    if t.zh {
                        format!("共 {s} 行")
                    } else if total == 1 {
                        format!("{s} row")
                    } else {
                        format!("{s} rows")
                    }
                });
                let prev_disabled = waiting || pg.page <= 1 || block_id.is_none();
                let next_disabled = waiting || last || block_id.is_none();
                let bid_prev = block_id.map(str::to_owned);
                let bid_next = block_id.map(str::to_owned);
                let prev_page = pg.page.saturating_sub(1);
                let next_page = pg.page.saturating_add(1);
                let cur_sort = asked_sort.cloned();
                let entry_prev = entry.clone();
                let entry_next = entry.clone();

                table = table.child(
                    row()
                        .w_full()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(6.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(rows_text.unwrap_or_default()),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(page_text),
                                )
                                .child(
                                    button_base(
                                        SharedString::from(format!(
                                            "{prefix}-pg-prev-{card_ix}-{block_path}"
                                        )),
                                        "",
                                        Some("ArrowLeft01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(prev_disabled, |el| el.opacity(0.45))
                                    .when(
                                        !prev_disabled,
                                        |el| {
                                            let cs = cur_sort.clone();
                                            el.on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(id) = bid_prev.clone() {
                                                    this.ask_plugin_card_table(
                                                        kind,
                                                        &entry_prev,
                                                        id,
                                                        Some(prev_page),
                                                        cs.clone(),
                                                        cx,
                                                    );
                                                }
                                            }))
                                        },
                                    ),
                                )
                                .child(
                                    button_base(
                                        SharedString::from(format!(
                                            "{prefix}-pg-next-{card_ix}-{block_path}"
                                        )),
                                        "",
                                        Some("ArrowRight01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(next_disabled, |el| el.opacity(0.45))
                                    .when(
                                        !next_disabled,
                                        |el| {
                                            el.on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(id) = bid_next.clone() {
                                                    this.ask_plugin_card_table(
                                                        kind,
                                                        &entry_next,
                                                        id,
                                                        Some(next_page),
                                                        cur_sort.clone(),
                                                        cx,
                                                    );
                                                }
                                            }))
                                        },
                                    ),
                                ),
                        ),
                );
            }
        }

        wrap = wrap.child(table);
        if truncated || rows.len() > MAX_CARD_TABLE_ROWS {
            wrap = wrap.child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("More rows in full view", "完整视图中可查看更多数据")),
            );
        }
        wrap
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card_actions(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        scope_id: &str,
        block_id: Option<&str>,
        actions: &[PluginViewAction],
        busy_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut bar = row().flex_wrap().gap(px(6.0));
        for (a_ix, act) in actions.iter().enumerate() {
            let is_busy = busy_key == Some(card_action_busy_key(&act.id, block_id, None).as_str());
            let disabled = act.disabled || busy_key.is_some();
            let entry_for_click = entry.clone();
            let act_for_click = act.clone();
            let block_owned = block_id.map(str::to_owned);
            let icon_opt = act.icon.as_deref().map(|n| card_icon_name(Some(n)));
            let tip = act.description.clone();
            let label = if is_busy {
                t.tr("Running…", "执行中…").to_owned()
            } else {
                act.label.clone()
            };
            let btn = action_btn(
                SharedString::from(format!(
                    "{}-act-{card_ix}-{scope_id}-{a_ix}",
                    kind.id_prefix(),
                )),
                icon_opt,
                label,
                act.primary && !act.destructive,
                t,
            )
            .when(act.destructive, |el| {
                el.border_color(t.c("danger")).text_color(t.c("danger"))
            })
            .when(disabled, |el| el.opacity(0.5))
            .when_some(tip, |el, desc| {
                el.tooltip(move |w, cx| Tooltip::new(desc.clone()).build(w, cx))
            })
            .when(!disabled, |el| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    this.trigger_plugin_card_action(
                        kind,
                        entry_for_click.clone(),
                        act_for_click.clone(),
                        block_owned.clone(),
                        None,
                        None,
                        None,
                        window,
                        cx,
                    );
                }))
            });
            bar = bar.child(btn);
        }
        bar
    }
}

fn render_card_badges(badges: &[PluginViewBadge], t: Theme) -> Div {
    let mut wrap = row().flex_wrap().gap(px(4.0));
    for badge in badges {
        let (bg, fg) = tone_colors(badge.tone.as_deref(), t);
        wrap = wrap.child(pill_badge(badge.text.clone(), bg, fg));
    }
    wrap
}

fn render_card_progress(progress: &PluginProgress, t: Theme) -> Div {
    let ratio = progress_ratio(progress.done, progress.total);
    let fill = tone_bar_color(progress.tone.as_deref(), t);
    div()
        .w_full()
        .h(px(4.0))
        .rounded_full()
        .bg(t.c("bg-subtle"))
        .overflow_hidden()
        .child(div().h_full().rounded_full().bg(fill).w(relative(ratio)))
}

#[allow(clippy::too_many_arguments)]
fn render_card_chart(
    prefix: &str,
    card_ix: usize,
    block_path: &str,
    chart: &str,
    title: Option<&str>,
    description: Option<&str>,
    size: &str,
    style: &PluginValueStyle,
    labels: Option<&[String]>,
    times: Option<&[u64]>,
    series: &[PluginChartSeries],
    now_ms: u64,
    t: Theme,
) -> Div {
    let mut wrap = col().w_full().min_w_0().gap(px(6.0));
    if let Some(heading) = title.filter(|s| !s.is_empty()) {
        wrap = wrap.child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-secondary"))
                .child(heading.to_owned()),
        );
    }
    if let Some(desc) = description.filter(|s| !s.is_empty()) {
        wrap = wrap.child(
            div()
                .whitespace_normal()
                .text_size(px(11.0))
                .text_color(t.c("text-tertiary"))
                .child(desc.to_owned()),
        );
    }

    let point_labels: Vec<String> = if let Some(ls) = labels {
        ls.to_vec()
    } else if let Some(ts) = times {
        ts.iter()
            .map(|ms| {
                format_number_value(
                    *ms as f64,
                    &PluginValueStyle {
                        format: Some("date".to_owned()),
                        unit: None,
                    },
                    now_ms,
                    t.zh,
                )
            })
            .collect()
    } else {
        Vec::new()
    };

    if series.is_empty() || point_labels.is_empty() {
        return wrap.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("No chart data", "暂无图表数据")),
        );
    }

    if chart == "donut" {
        let slices = donut_slices(&point_labels, &series[0].values, t.tr("Other", "其他"));
        if slices.is_empty() {
            return wrap.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No chart data", "暂无图表数据")),
            );
        }
        let total: f64 = slices.iter().map(|s| s.value).sum();
        let mut bar = row()
            .w_full()
            .h(px(12.0))
            .rounded_full()
            .overflow_hidden()
            .bg(t.c("bg-subtle"))
            .gap(px(1.0));
        for slice in &slices {
            bar = bar.child(
                div()
                    .h_full()
                    .w(relative(slice.share as f32))
                    .bg(t.c(slice.color_key)),
            );
        }
        let mut legend = col().w_full().gap(px(4.0));
        for slice in &slices {
            legend = legend.child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .size(px(7.0))
                                    .rounded(px(2.0))
                                    .bg(t.c(slice.color_key)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-primary"))
                                    .child(slice.name.clone()),
                            ),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(format_number_value(slice.value, style, now_ms, t.zh)),
                            )
                            .child(
                                div()
                                    .min_w(px(36.0))
                                    .text_right()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(format_percent(slice.share)),
                            ),
                    ),
            );
        }
        return wrap
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Total", "合计")),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(format_number_value(total, style, now_ms, t.zh)),
                    ),
            )
            .child(bar)
            .child(legend);
    }

    let plot_h = match size {
        "small" => 56.0,
        "large" => 112.0,
        _ => 76.0,
    };
    let count = point_labels.len();
    let scale = chart_scale(chart, series, count, 3);
    let range = (scale.max - scale.min).max(f64::EPSILON);
    let max_bars = count.min(28);
    let step = (count / max_bars).max(1);
    let sampled: Vec<usize> = (0..count).step_by(step).collect();
    let is_stacked = chart == "stacked-bar";
    let is_line_like = chart == "line" || chart == "area";

    let mut bars = row()
        .items_end()
        .w_full()
        .h(px(plot_h))
        .gap(px(3.0))
        .px(px(4.0))
        .border_b_1()
        .border_l_1()
        .border_color(t.c("border-subtle"));

    for &pt_idx in &sampled {
        let label = point_labels
            .get(pt_idx)
            .cloned()
            .unwrap_or_else(|| format!("#{}", pt_idx + 1));
        if is_stacked {
            let mut stack = col()
                .id(SharedString::from(format!(
                    "{prefix}-sbar-{card_ix}-{block_path}-{pt_idx}"
                )))
                .flex_1()
                .min_w(px(3.0))
                .h_full()
                .justify_end();
            let mut tip_parts = Vec::new();
            for (s_idx, s) in series.iter().enumerate().rev() {
                if let Some(val) = s.values.get(pt_idx).and_then(|v| *v)
                    && val > 0.0
                {
                    let h = ((val / range) as f32 * (plot_h - 4.0)).max(2.0);
                    stack = stack.child(
                        div()
                            .w_full()
                            .h(px(h))
                            .bg(t.c(SERIES_COLOR_KEYS[s_idx % SERIES_COLOR_KEYS.len()])),
                    );
                    tip_parts.push(format!(
                        "{}: {}",
                        s.name,
                        format_number_value(val, style, now_ms, t.zh)
                    ));
                }
            }
            let tip = if tip_parts.is_empty() {
                label
            } else {
                format!("{label} · {}", tip_parts.join(", "))
            };
            bars = bars.child(stack.tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx)));
        } else {
            let mut slot = row()
                .flex_1()
                .min_w(px(3.0))
                .h_full()
                .items_end()
                .justify_center()
                .gap(px(1.5));
            for (s_idx, s) in series.iter().enumerate() {
                if let Some(val) = s.values.get(pt_idx).and_then(|v| *v) {
                    let frac = ((val - scale.min) / range).clamp(0.0, 1.0) as f32;
                    let h = (frac * (plot_h - 6.0)).max(3.0);
                    let color = t.c(SERIES_COLOR_KEYS[s_idx % SERIES_COLOR_KEYS.len()]);
                    let tip = format!(
                        "{label} · {}: {}",
                        s.name,
                        format_number_value(val, style, now_ms, t.zh)
                    );
                    let bar = if is_line_like {
                        col()
                            .id(SharedString::from(format!(
                                "{prefix}-pt-{card_ix}-{block_path}-{pt_idx}-{s_idx}"
                            )))
                            .flex_1()
                            .max_w(px(10.0))
                            .h(px(h))
                            .items_center()
                            .child(div().size(px(5.0)).rounded_full().bg(color))
                            .child(
                                div()
                                    .w(px(if chart == "area" { 6.0 } else { 1.5 }))
                                    .flex_1()
                                    .bg(color.opacity(if chart == "area" { 0.24 } else { 0.4 })),
                            )
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    } else {
                        col()
                            .id(SharedString::from(format!(
                                "{prefix}-bar-{card_ix}-{block_path}-{pt_idx}-{s_idx}"
                            )))
                            .flex_1()
                            .max_w(px(14.0))
                            .h(px(h))
                            .rounded_t(px(2.0))
                            .bg(color)
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    };
                    slot = slot.child(bar);
                }
            }
            bars = bars.child(slot);
        }
    }

    wrap = wrap.child(bars);

    if series.len() > 1 || series.first().is_some_and(|s| !s.name.is_empty()) {
        let mut legend = row().flex_wrap().gap(px(8.0));
        for (s_ix, s) in series.iter().take(6).enumerate() {
            let color = t.c(SERIES_COLOR_KEYS[s_ix % SERIES_COLOR_KEYS.len()]);
            legend = legend.child(
                row()
                    .gap(px(4.0))
                    .child(div().size(px(6.0)).rounded_full().bg(color))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(s.name.clone()),
                    ),
            );
        }
        wrap = wrap.child(legend);
    }
    wrap
}
