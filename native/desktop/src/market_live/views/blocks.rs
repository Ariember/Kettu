//! GPUI rendering for plugin views (`list`, `detail`, `actions`, `page` blocks, and `custom`).

#[path = "image_cache.rs"]
pub(super) mod image_cache;

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    sync::Arc,
};

use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, SharedString, Window, div, img, prelude::*,
    px,
};
use kettu_markdown::{CodeBlockView, MarkdownDocument, MarkdownTheme, MarkdownView};

use self::image_cache::{
    DecodedViewImage, ViewImageCacheKey, compute_image_display_height, decode_data_image,
};
use super::{
    ActionExtra, CustomFrameStatus, busy_key, frame_window,
    model::{
        PluginChartSeries, PluginEmptyText, PluginFieldItem, PluginListGroup, PluginPageBlock,
        PluginPicture, PluginProgress, PluginTableColumn, PluginTablePaging, PluginTableRow,
        PluginTableSort, PluginValueStyle, PluginViewAction, PluginViewBadge, PluginViewField,
        PluginViewRow, SERIES_COLOR_KEYS, chart_scale, column_aligns_end, donut_slices,
        format_duration_ms, format_number_value, format_percent, format_plain_number,
        format_plugin_value, frame_stopped_copy, sorted_table_rows, tone_bar_color_key, tone_pill,
        view_error_title, view_icon_name,
    },
};
use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, button_base, card_surface, float_shadow, status_pill, text_medium,
    },
    market_live::now_unix_ms,
    settings::themes::syntax_style,
    ui::{Theme, col, icon, row},
};

const MD_CACHE_CAPACITY: usize = 24;
const MONO_FONT: &str = "JetBrains Mono";

struct CachedMd {
    hash: u64,
    source: String,
    doc: Arc<MarkdownDocument>,
}

thread_local! {
    static VIEW_MD_CACHE: RefCell<VecDeque<CachedMd>> = const { RefCell::new(VecDeque::new()) };
}

fn hash_text(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

fn parse_md_cached(markdown: &str) -> Arc<MarkdownDocument> {
    let hash = hash_text(markdown);
    VIEW_MD_CACHE.with(|cache| {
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
        entries.push_back(CachedMd {
            hash,
            source: markdown.to_owned(),
            doc: doc.clone(),
        });
        doc
    })
}

fn build_md_theme(t: Theme) -> MarkdownTheme {
    kettu_markdown::i18n::set_language(t.zh);
    let mut theme = MarkdownTheme::for_dark(t.dark)
        .with_bg(t.c("bg-surface"))
        .with_base_font_size(t.prose)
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
    theme.blockquote_bar = t.c("border-strong");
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

pub(super) fn normalize_code_language(language: Option<&str>) -> Option<String> {
    let raw = language?.trim();
    if raw.is_empty() {
        return None;
    }
    let token: String = raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    (!token.is_empty()).then_some(token)
}

pub(super) fn render_badges(badges: &[PluginViewBadge], t: Theme) -> Option<Div> {
    if badges.is_empty() {
        return None;
    }
    let mut wrap = row().flex_wrap().gap(px(5.));
    for badge in badges {
        wrap = wrap.child(status_pill(
            t,
            badge.text.clone(),
            tone_pill(badge.tone.as_deref()),
        ));
    }
    Some(wrap)
}

pub(super) fn render_progress_bar(progress: &PluginProgress, t: Theme) -> Div {
    let total = if progress.total > 0. {
        progress.total
    } else {
        100.
    };
    let pct = ((progress.done / total) * 100.).clamp(0., 100.) as f32;
    let fill = t.c(tone_bar_color_key(progress.tone.as_deref()));
    div()
        .w_full()
        .h(px(6.))
        .rounded(px(999.))
        .bg(t.c("bg-subtle"))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(gpui::relative(pct / 100.))
                .rounded(px(999.))
                .bg(fill),
        )
}

fn render_empty_box(empty: Option<&PluginEmptyText>, t: Theme) -> Div {
    let title = empty
        .map(|e| e.title.as_str())
        .unwrap_or_else(|| t.tr("Nothing here yet", "这里还没有内容"));
    col()
        .w_full()
        .items_center()
        .justify_center()
        .py(px(32.))
        .px(px(20.))
        .gap(px(6.))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(text_medium(title))
                .text_color(t.c("shell-ink"))
                .child(title.to_owned()),
        )
        .when_some(empty.and_then(|e| e.description.as_ref()), |el, desc| {
            el.child(
                div()
                    .max_w(px(420.))
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(t.c("shell-muted"))
                    .child(desc.clone()),
            )
        })
}

impl Workbench {
    fn ensure_view_image_decoded(
        &mut self,
        pic: &PluginPicture,
        cx: &mut Context<Self>,
    ) -> DecodedViewImage {
        if let Some(existing) = self.live_market.views.decoded_images.lookup(pic) {
            return existing.clone();
        }
        let Some(src) = pic.src.as_deref() else {
            return DecodedViewImage::Failed;
        };
        if src.is_empty() {
            return DecodedViewImage::Failed;
        }
        let key = ViewImageCacheKey::for_picture(pic);
        let generation = self
            .live_market
            .views
            .decoded_images
            .mark_pending(key.clone());
        let raw_src = src.to_owned();
        let hint_w = pic.width;
        let hint_h = pic.height;
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let decoded = background
                .spawn(async move { decode_data_image(&raw_src, hint_w, hint_h) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .live_market
                    .views
                    .decoded_images
                    .finish(generation, key, decoded)
                {
                    cx.notify();
                }
            });
        })
        .detach();
        DecodedViewImage::Pending
    }

    fn render_plugin_code_block(
        &self,
        block_key: &str,
        code: &str,
        language: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = build_md_theme(self.theme);
        let wb_copy = cx.entity().downgrade();
        CodeBlockView::new(
            SharedString::from(format!("pv-code-{block_key}")),
            normalize_code_language(language),
            code.to_owned(),
            &theme,
        )
        .on_copy(Rc::new(move |_, _, cx| {
            if let Some(entity) = wb_copy.upgrade() {
                entity.update(cx, |this, cx| {
                    this.notice(this.theme.tr("Code copied", "已复制代码"), cx);
                });
            }
        }))
        .into_any_element()
    }

    pub(super) fn render_plugin_markdown(
        &self,
        id_prefix: &'static str,
        markdown: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let doc = parse_md_cached(markdown);
        let theme = build_md_theme(t);
        let scope = hash_text(markdown);
        let wb_link = cx.entity().downgrade();
        let wb_copy = cx.entity().downgrade();
        MarkdownView::new((id_prefix, scope), &doc, &theme)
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
            })
            .into_any_element()
    }

    pub(super) fn render_plugin_action_button(
        &self,
        scope_id: &str,
        action: &PluginViewAction,
        extra: ActionExtra,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let busy = self.live_market.views.active_busy_key();
        let running = busy.as_deref() == Some(busy_key(action, &extra).as_str());
        let disabled = action.disabled || busy.is_some();
        let variant = if action.destructive {
            BtnVariant::Danger
        } else if action.primary {
            BtnVariant::Primary
        } else {
            BtnVariant::Secondary
        };
        let act_clone = action.clone();
        button_base(
            SharedString::from(format!("pv-act-{scope_id}-{}", action.id)),
            if running {
                t.tr("Running…", "执行中…").to_owned()
            } else {
                action.label.clone()
            },
            view_icon_name(action.icon.as_deref()),
            variant,
            BtnSize::Sm,
            t,
        )
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, |el| {
            el.on_click(cx.listener(move |this, _, window, cx| {
                this.trigger_plugin_view_action(act_clone.clone(), extra.clone(), window, cx);
            }))
        })
        .into_any_element()
    }

    pub(super) fn render_foot_actions(
        &self,
        scope_id: &str,
        actions: &[PluginViewAction],
        extra: ActionExtra,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if actions.is_empty() {
            return None;
        }
        let mut bar = row().w_full().flex_wrap().gap(px(8.)).pt(px(4.));
        for act in actions {
            bar = bar.child(self.render_plugin_action_button(scope_id, act, extra.clone(), cx));
        }
        Some(bar)
    }

    fn render_row_overflow_menu(
        &self,
        menu_key: &str,
        actions: &[PluginViewAction],
        row_id: &str,
        block_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.views.active_busy_key();
        let is_open = self.live_market.views.open_row_menu.as_deref() == Some(menu_key);
        let mk_toggle = menu_key.to_owned();

        let mut container = col().relative().items_end().child(
            row()
                .id(SharedString::from(format!("pv-rmore-{menu_key}")))
                .role(gpui::Role::Button)
                .aria_label(t.tr("More actions", "更多操作"))
                .w(px(28.))
                .h(px(28.))
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.live_market.views.open_row_menu.as_deref() == Some(mk_toggle.as_str()) {
                        this.live_market.views.open_row_menu = None;
                    } else {
                        this.live_market.views.open_row_menu = Some(mk_toggle.clone());
                    }
                    cx.notify();
                }))
                .child(icon("MoreHorizontalIcon", 15., t.c("shell-muted"))),
        );

        if is_open {
            let mut popup = col()
                .min_w(px(160.))
                .p(px(4.))
                .mt(px(4.))
                .gap(px(2.))
                .rounded(px(9.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .shadow(float_shadow(t));
            for act in actions {
                let disabled = act.disabled || busy.is_some();
                let act_clone = act.clone();
                let extra = ActionExtra {
                    block: block_id.map(str::to_owned),
                    row: Some(row_id.to_owned()),
                    values: None,
                    reset_form_id: None,
                };
                let fg = if act.destructive {
                    t.c("tone-red")
                } else {
                    t.c("shell-ink")
                };
                popup = popup.child(
                    row()
                        .id(SharedString::from(format!(
                            "pv-ritem-{menu_key}-{}",
                            act.id
                        )))
                        .w_full()
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(7.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(disabled, |s| s.opacity(0.45))
                        .when(!disabled, |s| {
                            s.hover(|h| h.bg(t.c("bg-hover"))).on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.live_market.views.open_row_menu = None;
                                    this.trigger_plugin_view_action(
                                        act_clone.clone(),
                                        extra.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            ))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .when_some(view_icon_name(act.icon.as_deref()), |el, ic| {
                            el.child(icon(ic, 13.5, fg))
                        })
                        .child(
                            div()
                                .text_size(px(12.5))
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
    pub(super) fn render_list_rows(
        &self,
        scope_id: &str,
        rows: &[PluginViewRow],
        groups: &[PluginListGroup],
        truncated: bool,
        empty: Option<&PluginEmptyText>,
        block_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        if rows.is_empty() {
            return render_empty_box(empty, t);
        }

        let now_ms = now_unix_ms();
        let busy = self.live_market.views.active_busy_key();

        let mut ungrouped: Vec<&PluginViewRow> = Vec::new();
        let mut by_group: HashMap<&str, Vec<&PluginViewRow>> = HashMap::new();
        for item in rows {
            if let Some(g) = item.group.as_deref() {
                by_group.entry(g).or_default().push(item);
            } else {
                ungrouped.push(item);
            }
        }

        let mut sections: Vec<(Option<&PluginListGroup>, Vec<&PluginViewRow>)> = Vec::new();
        if !ungrouped.is_empty() {
            sections.push((None, ungrouped));
        }
        for group in groups {
            if let Some(items) = by_group.remove(group.id.as_str())
                && !items.is_empty()
            {
                sections.push((Some(group), items));
            }
        }

        let mut out = col().w_full().gap(px(10.));
        for (sec_idx, (group, items)) in sections.into_iter().enumerate() {
            let mut section_el = col().w_full().gap(px(6.));
            if let Some(g) = group {
                section_el = section_el.child(
                    row()
                        .w_full()
                        .justify_between()
                        .px(px(4.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(text_medium(&g.title))
                                .text_color(t.c("shell-muted"))
                                .child(g.title.clone()),
                        )
                        .when_some(g.end.as_ref(), |el, end| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-faint"))
                                    .child(end.clone()),
                            )
                        }),
                );
            }

            let mut card = card_surface(t).w_full();
            for (row_idx, item) in items.into_iter().enumerate() {
                let first_action = item.actions.first().cloned();
                let extra = ActionExtra {
                    block: block_id.map(str::to_owned),
                    row: Some(item.id.clone()),
                    values: None,
                    reset_form_id: None,
                };
                let clickable = first_action
                    .as_ref()
                    .is_some_and(|a| !a.disabled && busy.is_none());
                let row_busy = first_action
                    .as_ref()
                    .is_some_and(|a| busy.as_deref() == Some(busy_key(a, &extra).as_str()));

                let text_col = col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(text_medium(&item.title))
                                    .text_color(t.c("shell-ink"))
                                    .child(item.title.clone()),
                            )
                            .when_some(render_badges(&item.badges, t), |el, b| el.child(b)),
                    )
                    .when_some(item.subtitle.as_ref(), |el, sub| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(t.c("shell-muted"))
                                .when(item.mono, |s| s.font_family(MONO_FONT))
                                .child(sub.clone()),
                        )
                    })
                    .when_some(item.progress.as_ref(), |el, prog| {
                        el.child(div().pt(px(3.)).child(render_progress_bar(prog, t)))
                    });

                let end_col = if item.end.is_some() || item.since.is_some() || row_busy {
                    let mut c = row().flex_none().gap(px(6.));
                    if row_busy {
                        c = c.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Running…", "执行中…")),
                        );
                    }
                    if let Some(end) = &item.end {
                        c = c.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .whitespace_nowrap()
                                .child(end.clone()),
                        );
                    }
                    if let Some(since) = item.since {
                        let elapsed = now_ms.saturating_sub(since);
                        c = c.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .whitespace_nowrap()
                                .child(format_duration_ms(elapsed, t.zh)),
                        );
                    }
                    Some(c)
                } else {
                    None
                };

                let row_key = format!("{scope_id}-g{sec_idx}-r{row_idx}-{}", item.id);
                let main_row = row()
                    .id(SharedString::from(format!("pv-row-{row_key}")))
                    .flex_1()
                    .min_w_0()
                    .items_start()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .when(clickable, |el| {
                        let act = first_action.clone().unwrap();
                        let ex = extra.clone();
                        el.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.trigger_plugin_view_action(
                                    act.clone(),
                                    ex.clone(),
                                    window,
                                    cx,
                                );
                            }))
                    })
                    .when_some(view_icon_name(item.icon.as_deref()), |el, ic| {
                        el.child(div().pt(px(2.)).child(icon(ic, 15., t.c("shell-muted"))))
                    })
                    .child(text_col)
                    .when_some(end_col, |el, end| el.child(end));

                let mut full_row = row()
                    .w_full()
                    .items_start()
                    .when(row_idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(main_row);

                if item.actions.len() > 1 {
                    full_row = full_row.child(div().pr(px(8.)).pt(px(6.)).child(
                        self.render_row_overflow_menu(
                            &row_key,
                            &item.actions,
                            &item.id,
                            block_id,
                            cx,
                        ),
                    ));
                }

                card = card.child(full_row);
            }
            section_el = section_el.child(card);
            out = out.child(section_el);
        }

        if truncated {
            let note = if t.zh {
                format!("只显示前 {} 项", rows.len())
            } else {
                format!("Showing the first {}", rows.len())
            };
            out = out.child(
                div()
                    .px(px(4.))
                    .text_size(px(12.))
                    .text_color(t.c("shell-faint"))
                    .child(note),
            );
        }

        out
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_detail_body(
        &self,
        title: Option<&str>,
        subtitle: Option<&str>,
        icon_token: Option<&str>,
        badges: &[PluginViewBadge],
        fields: &[PluginViewField],
        body: Option<&str>,
        actions: &[PluginViewAction],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let has_head =
            title.is_some() || subtitle.is_some() || icon_token.is_some() || !badges.is_empty();

        let mut out = col().w_full().gap(px(14.));
        if has_head {
            out = out.child(
                row()
                    .w_full()
                    .items_start()
                    .gap(px(10.))
                    .when_some(view_icon_name(icon_token), |el, ic| {
                        el.child(div().pt(px(3.)).child(icon(ic, 18., t.c("shell-ink"))))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .when_some(title, |el, heading| {
                                        el.child(
                                            div()
                                                .text_size(px(17.))
                                                .font_weight(text_medium(heading))
                                                .text_color(t.c("shell-strong"))
                                                .child(heading.to_owned()),
                                        )
                                    })
                                    .when_some(render_badges(badges, t), |el, b| el.child(b)),
                            )
                            .when_some(subtitle, |el, sub| {
                                el.child(
                                    div()
                                        .text_size(px(13.))
                                        .line_height(px(18.5))
                                        .text_color(t.c("shell-muted"))
                                        .child(sub.to_owned()),
                                )
                            }),
                    ),
            );
        }

        if !fields.is_empty() {
            let mut card = card_surface(t).w_full();
            for (idx, field) in fields.iter().enumerate() {
                card = card.child(
                    row()
                        .w_full()
                        .items_start()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(12.))
                        .px(px(14.))
                        .py(px(10.))
                        .when(idx > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(
                            div()
                                .min_w(px(110.))
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(field.label.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(160.))
                                .text_size(px(13.))
                                .text_color(t.c("shell-ink"))
                                .when(field.mono, |s| s.font_family(MONO_FONT))
                                .child(field.value.clone()),
                        ),
                );
            }
            out = out.child(card);
        }

        if let Some(md) = body
            && !md.trim().is_empty()
        {
            out = out.child(
                card_surface(t)
                    .w_full()
                    .p(px(16.))
                    .child(self.render_plugin_markdown("pv-detail-md", md, cx)),
            );
        }

        if let Some(foot) = self.render_foot_actions("detail", actions, ActionExtra::default(), cx)
        {
            out = out.child(foot);
        }
        out
    }

    pub(super) fn render_actions_body(
        &self,
        text: Option<&str>,
        actions: &[PluginViewAction],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.views.active_busy_key();
        let mut out = col().w_full().gap(px(12.));
        if let Some(intro) = text {
            out = out.child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(t.c("shell-muted"))
                    .child(intro.to_owned()),
            );
        }

        let mut list = card_surface(t).w_full();
        for (idx, act) in actions.iter().enumerate() {
            let extra = ActionExtra::default();
            let running = busy.as_deref() == Some(busy_key(act, &extra).as_str());
            let disabled = act.disabled || busy.is_some();
            let fg = if act.destructive {
                t.c("tone-red")
            } else if act.primary {
                t.c("control-on")
            } else {
                t.c("shell-ink")
            };
            let act_clone = act.clone();
            list = list.child(
                row()
                    .id(SharedString::from(format!("pv-arow-{}", act.id)))
                    .role(gpui::Role::Button)
                    .w_full()
                    .items_start()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(12.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .when(disabled, |el| el.opacity(0.5))
                    .when(!disabled, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.trigger_plugin_view_action(
                                    act_clone.clone(),
                                    ActionExtra::default(),
                                    window,
                                    cx,
                                );
                            }))
                    })
                    .when_some(view_icon_name(act.icon.as_deref()), |el, ic| {
                        el.child(div().pt(px(2.)).child(icon(ic, 16., fg)))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(text_medium(&act.label))
                                    .text_color(fg)
                                    .child(if running {
                                        format!("{}…", act.label)
                                    } else {
                                        act.label.clone()
                                    }),
                            )
                            .when_some(act.description.as_ref(), |el, desc| {
                                el.child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(17.))
                                        .text_color(t.c("shell-muted"))
                                        .child(desc.clone()),
                                )
                            }),
                    )
                    .child(div().pt(px(2.)).child(icon(
                        "ArrowRight01Icon",
                        14.,
                        t.c("shell-faint"),
                    ))),
            );
        }
        out.child(list)
    }

    pub(super) fn render_page_body(
        &mut self,
        blocks: &[PluginPageBlock],
        actions: &[PluginViewAction],
        revision: u64,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut out = col().w_full().gap(px(14.));
        out = out.child(self.render_page_blocks("root", blocks, revision, narrow, 0, window, cx));
        if let Some(foot) = self.render_foot_actions("page", actions, ActionExtra::default(), cx) {
            out = out.child(foot);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn render_page_blocks(
        &mut self,
        path: &str,
        blocks: &[PluginPageBlock],
        revision: u64,
        narrow: bool,
        depth: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if depth > 6 {
            return col();
        }
        let mut container = col().w_full().gap(px(12.));
        for (idx, block) in blocks.iter().enumerate() {
            let block_key = format!("{path}-{idx}");
            if let Some(el) =
                self.render_page_block(&block_key, block, revision, narrow, depth, window, cx)
            {
                container = container.child(el);
            }
        }
        container
    }

    #[allow(clippy::too_many_arguments)]
    fn render_page_block(
        &mut self,
        block_key: &str,
        block: &PluginPageBlock,
        revision: u64,
        narrow: bool,
        depth: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = self.theme;
        let now_ms = now_unix_ms();

        match block {
            PluginPageBlock::Heading {
                text,
                level,
                description,
                icon: icon_token,
                badges,
                ..
            } => {
                let (font_sz, ic_sz) = match level {
                    1 => (18., 18.),
                    3 => (13.5, 14.),
                    _ => (15.5, 16.),
                };
                Some(
                    col()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .when_some(view_icon_name(icon_token.as_deref()), |el, ic| {
                                    el.child(icon(ic, ic_sz, t.c("shell-ink")))
                                })
                                .child(
                                    div()
                                        .text_size(px(font_sz))
                                        .font_weight(text_medium(text))
                                        .text_color(t.c("shell-strong"))
                                        .child(text.clone()),
                                )
                                .when_some(render_badges(badges, t), |el, b| el.child(b)),
                        )
                        .when_some(description.as_ref(), |el, desc| {
                            el.child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(18.))
                                    .text_color(t.c("shell-muted"))
                                    .child(desc.clone()),
                            )
                        })
                        .into_any_element(),
                )
            }
            PluginPageBlock::Text { text, muted, .. } => Some(
                div()
                    .w_full()
                    .when(*muted, |el| el.opacity(0.75))
                    .child(self.render_plugin_markdown("pv-text-md", text, cx))
                    .into_any_element(),
            ),
            PluginPageBlock::Stats { items, .. } => {
                let mut grid = row().w_full().flex_wrap().gap(px(10.));
                for stat in items {
                    let formatted = format_plugin_value(&stat.value, &stat.style(), now_ms, t.zh);
                    grid = grid.child(
                        card_surface(t)
                            .flex_1()
                            .min_w(px(if narrow { 136. } else { 156. }))
                            .p(px(12.))
                            .gap(px(6.))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .when_some(view_icon_name(stat.icon.as_deref()), |el, ic| {
                                        el.child(icon(ic, 14., t.c("shell-muted")))
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(t.c("shell-muted"))
                                            .child(stat.label.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(19.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-strong"))
                                    .child(formatted),
                            )
                            .when_some(stat.progress.as_ref(), |el, prog| {
                                el.child(render_progress_bar(prog, t))
                            })
                            .when(stat.change.is_some() || stat.note.is_some(), |el| {
                                el.child(
                                    row()
                                        .flex_wrap()
                                        .gap(px(6.))
                                        .when_some(stat.change.as_ref(), |r, ch| {
                                            r.child(status_pill(
                                                t,
                                                ch.text.clone(),
                                                tone_pill(ch.tone.as_deref()),
                                            ))
                                        })
                                        .when_some(stat.note.as_ref(), |r, note| {
                                            r.child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(note.clone()),
                                            )
                                        }),
                                )
                            }),
                    );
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
                let (figure, prog) = if let Some(start) = since {
                    let spent = now_ms.saturating_sub(*start);
                    if let Some(end) = until {
                        let span = end.saturating_sub(*start).max(1);
                        let left = end.saturating_sub(now_ms);
                        (
                            format_duration_ms(left, t.zh),
                            PluginProgress {
                                done: (spent.min(span)) as f64,
                                total: span as f64,
                                tone: tone.clone(),
                            },
                        )
                    } else {
                        (
                            format_duration_ms(spent, t.zh),
                            PluginProgress {
                                done: 50.,
                                total: 100.,
                                tone: tone.clone(),
                            },
                        )
                    }
                } else {
                    let d = done.unwrap_or(0.);
                    let tot = total.unwrap_or(100.).max(f64::EPSILON);
                    (
                        format_percent(d / tot),
                        PluginProgress {
                            done: d,
                            total: tot,
                            tone: tone.clone(),
                        },
                    )
                };
                Some(
                    card_surface(t)
                        .w_full()
                        .p(px(12.))
                        .gap(px(8.))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(t.c("shell-ink"))
                                        .child(label.clone().unwrap_or_default()),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .child(figure),
                                ),
                        )
                        .child(render_progress_bar(&prog, t))
                        .when_some(note.as_ref(), |el, n| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(n.clone()),
                            )
                        })
                        .into_any_element(),
                )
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
                self.render_page_chart(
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
                self.render_page_table(
                    block_key,
                    id.as_deref(),
                    title.as_deref(),
                    columns,
                    rows,
                    sort.as_ref(),
                    paging.as_ref(),
                    *truncated,
                    empty.as_ref(),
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
                    .w_full()
                    .gap(px(6.))
                    .when_some(title.as_ref(), |el, heading| {
                        el.child(
                            div()
                                .text_size(px(14.))
                                .font_weight(text_medium(heading))
                                .text_color(t.c("shell-ink"))
                                .child(heading.clone()),
                        )
                    })
                    .child(self.render_list_rows(
                        block_key,
                        rows,
                        groups,
                        *truncated,
                        empty.as_ref(),
                        id.as_deref(),
                        cx,
                    ))
                    .into_any_element(),
            ),
            PluginPageBlock::Fields { title, items, .. } => Some(
                self.render_fields_block(title.as_deref(), items, now_ms)
                    .into_any_element(),
            ),
            PluginPageBlock::Image {
                alt,
                caption,
                picture,
                ..
            } => {
                let state = picture
                    .as_ref()
                    .map(|pic| self.ensure_view_image_decoded(pic, cx))
                    .unwrap_or(DecodedViewImage::Failed);
                let max_h = if narrow { 300. } else { 480. };
                let box_el = match state {
                    DecodedViewImage::Ready {
                        image,
                        width,
                        height,
                    } => {
                        let (pic_w, pic_h) =
                            picture.as_ref().map_or((0, 0), |p| (p.width, p.height));
                        let display_h =
                            compute_image_display_height(pic_w, pic_h, width, height, narrow);
                        card_surface(t).w_full().p(px(10.)).items_center().child(
                            img(image)
                                .h(px(display_h))
                                .max_h(px(max_h))
                                .w_full()
                                .object_fit(gpui::ObjectFit::Contain)
                                .rounded(px(8.)),
                        )
                    }
                    DecodedViewImage::Pending => {
                        let (pic_w, pic_h) =
                            picture.as_ref().map_or((0, 0), |p| (p.width, p.height));
                        let placeholder_h =
                            compute_image_display_height(pic_w, pic_h, 0, 0, narrow)
                                .clamp(96., max_h);
                        card_surface(t)
                            .w_full()
                            .h(px(placeholder_h))
                            .px(px(16.))
                            .items_center()
                            .justify_center()
                            .gap(px(6.))
                            .child(icon("Image01Icon", 20., t.c("shell-faint")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr("Loading image…", "正在加载图片…")),
                            )
                    }
                    DecodedViewImage::Failed => card_surface(t)
                        .w_full()
                        .py(px(22.))
                        .px(px(16.))
                        .items_center()
                        .gap(px(6.))
                        .child(icon("Image01Icon", 20., t.c("shell-faint")))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Picture not available", "图片无法显示")),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-faint"))
                                .child(alt.clone()),
                        ),
                };
                Some(
                    col()
                        .w_full()
                        .gap(px(6.))
                        .child(box_el)
                        .when_some(caption.as_ref(), |el, cap| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-faint"))
                                    .child(cap.clone()),
                            )
                        })
                        .into_any_element(),
                )
            }
            PluginPageBlock::Code {
                code,
                language,
                title,
                ..
            } => Some(
                col()
                    .w_full()
                    .gap(px(4.))
                    .when_some(title.as_ref(), |el, heading| {
                        el.child(
                            div()
                                .px(px(4.))
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(heading.clone()),
                        )
                    })
                    .child(self.render_plugin_code_block(block_key, code, language.as_deref(), cx))
                    .into_any_element(),
            ),
            PluginPageBlock::Notice {
                id,
                tone,
                title,
                text,
                actions,
            } => {
                let (bg, border, fg, ic) = match tone.as_str() {
                    "success" => (
                        t.c("success-tint"),
                        t.c("success").opacity(0.35),
                        t.c("success"),
                        "CheckmarkCircle02Icon",
                    ),
                    "warning" => (
                        t.c("tone-amber-fill"),
                        t.c("tone-amber-edge"),
                        t.c("tone-amber"),
                        "Alert02Icon",
                    ),
                    "danger" => (
                        t.c("tone-red-fill"),
                        t.c("tone-red-edge"),
                        t.c("tone-red"),
                        "Alert02Icon",
                    ),
                    "info" => (
                        t.c("info-tint"),
                        t.c("border-default"),
                        t.c("focus"),
                        "InformationCircleIcon",
                    ),
                    _ => (
                        t.c("bg-subtle"),
                        t.c("border-subtle"),
                        t.c("shell-muted"),
                        "InformationCircleIcon",
                    ),
                };
                let extra = ActionExtra {
                    block: id.clone(),
                    row: None,
                    values: None,
                    reset_form_id: None,
                };
                Some(
                    row()
                        .w_full()
                        .items_start()
                        .gap(px(10.))
                        .p(px(12.))
                        .rounded(px(10.))
                        .bg(bg)
                        .border_1()
                        .border_color(border)
                        .child(div().pt(px(2.)).child(icon(ic, 16., fg)))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(4.))
                                .when_some(title.as_ref(), |el, heading| {
                                    el.child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(text_medium(heading))
                                            .text_color(t.c("shell-strong"))
                                            .child(heading.clone()),
                                    )
                                })
                                .when_some(text.as_ref(), |el, body| {
                                    el.child(
                                        div()
                                            .text_size(px(12.5))
                                            .line_height(px(18.))
                                            .text_color(t.c("shell-ink"))
                                            .child(body.clone()),
                                    )
                                })
                                .when_some(
                                    self.render_foot_actions(block_key, actions, extra, cx),
                                    |el, bar| el.child(bar),
                                ),
                        )
                        .into_any_element(),
                )
            }
            PluginPageBlock::Tabs { id, tabs } => {
                if tabs.is_empty() {
                    return None;
                }
                let state_key = id.clone().unwrap_or_else(|| block_key.to_owned());
                let picked = self
                    .live_market
                    .views
                    .active_tabs
                    .get(&state_key)
                    .cloned()
                    .filter(|p| tabs.iter().any(|tab| tab.id == *p))
                    .unwrap_or_else(|| tabs[0].id.clone());

                let mut strip = row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(4.))
                    .p(px(3.))
                    .rounded(px(9.))
                    .bg(t.c("segment-track"))
                    .border_1()
                    .border_color(t.c("segment-track-border"));
                for tab in tabs {
                    let active = tab.id == picked;
                    let sk = state_key.clone();
                    let tid = tab.id.clone();
                    strip = strip.child(
                        row()
                            .id(SharedString::from(format!("pv-tab-{state_key}-{}", tab.id)))
                            .role(gpui::Role::Button)
                            .h(px(27.))
                            .px(px(10.))
                            .gap(px(5.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .when(active, |s| {
                                s.bg(t.c("segment-thumb"))
                                    .border_1()
                                    .border_color(t.c("segment-thumb-border"))
                                    .text_color(t.c("segment-text-active"))
                            })
                            .when(!active, |s| {
                                s.text_color(t.c("segment-text"))
                                    .hover(|h| h.bg(t.c("bg-hover")))
                            })
                            .text_size(px(12.5))
                            .font_weight(text_medium(&tab.label))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.live_market
                                    .views
                                    .active_tabs
                                    .insert(sk.clone(), tid.clone());
                                cx.notify();
                            }))
                            .when_some(view_icon_name(tab.icon.as_deref()), |el, ic| {
                                el.child(icon(ic, 13.5, t.c("shell-muted")))
                            })
                            .child(tab.label.clone()),
                    );
                }

                let active_blocks = tabs
                    .iter()
                    .find(|tab| tab.id == picked)
                    .map(|tab| tab.blocks.as_slice())
                    .unwrap_or(&[]);
                let tab_path = format!("{block_key}-tab-{picked}");
                let content = self.render_page_blocks(
                    &tab_path,
                    active_blocks,
                    revision,
                    narrow,
                    depth + 1,
                    window,
                    cx,
                );
                Some(
                    col()
                        .w_full()
                        .gap(px(10.))
                        .child(strip)
                        .child(content)
                        .into_any_element(),
                )
            }
            PluginPageBlock::Columns { columns, .. } => {
                if columns.is_empty() {
                    return None;
                }
                let mut container = if narrow {
                    col().w_full().gap(px(12.))
                } else {
                    row().w_full().items_start().gap(px(12.))
                };
                for (col_idx, column) in columns.iter().enumerate() {
                    let col_path = format!("{block_key}-c{col_idx}");
                    let inner = self.render_page_blocks(
                        &col_path,
                        &column.blocks,
                        revision,
                        narrow,
                        depth + 1,
                        window,
                        cx,
                    );
                    let wrapped = if narrow {
                        div().w_full().child(inner)
                    } else {
                        div().flex_1().min_w_0().child(inner)
                    };
                    container = container.child(wrapped);
                }
                Some(container.into_any_element())
            }
            PluginPageBlock::Form {
                id,
                title,
                fields,
                submit,
                actions,
            } => {
                let form_id = id.clone().unwrap_or_else(|| block_key.to_owned());
                let form_rev = self
                    .live_market
                    .views
                    .form_reset_counts
                    .get(&form_id)
                    .copied()
                    .unwrap_or(0)
                    + revision;
                Some(
                    self.render_plugin_form(
                        &form_id,
                        id.as_deref(),
                        title.as_deref(),
                        form_rev,
                        fields,
                        submit,
                        actions,
                        window,
                        cx,
                    )
                    .into_any_element(),
                )
            }
            PluginPageBlock::Buttons { id, actions } => {
                let extra = ActionExtra {
                    block: id.clone(),
                    row: None,
                    values: None,
                    reset_form_id: None,
                };
                self.render_foot_actions(block_key, actions, extra, cx)
                    .map(IntoElement::into_any_element)
            }
            PluginPageBlock::Disclosure {
                id,
                title,
                note,
                icon: icon_token,
                open,
                blocks,
            } => {
                let state_key = id.clone().unwrap_or_else(|| block_key.to_owned());
                let is_open = self
                    .live_market
                    .views
                    .open_disclosures
                    .get(&state_key)
                    .copied()
                    .unwrap_or(*open);
                let sk = state_key.clone();
                let mut panel = card_surface(t).w_full().child(
                    row()
                        .id(SharedString::from(format!("pv-disc-{state_key}")))
                        .role(gpui::Role::Button)
                        .w_full()
                        .px(px(14.))
                        .py(px(10.))
                        .gap(px(8.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_market
                                .views
                                .open_disclosures
                                .insert(sk.clone(), !is_open);
                            cx.notify();
                        }))
                        .child(icon(
                            if is_open {
                                "ArrowDown01Icon"
                            } else {
                                "ArrowRight01Icon"
                            },
                            14.,
                            t.c("shell-muted"),
                        ))
                        .when_some(view_icon_name(icon_token.as_deref()), |el, ic| {
                            el.child(icon(ic, 15., t.c("shell-muted")))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.))
                                .font_weight(text_medium(title))
                                .text_color(t.c("shell-ink"))
                                .child(title.clone()),
                        )
                        .when_some(note.as_ref(), |el, n| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-faint"))
                                    .child(n.clone()),
                            )
                        }),
                );
                if is_open {
                    let inner_path = format!("{block_key}-disc");
                    let body = self.render_page_blocks(
                        &inner_path,
                        blocks,
                        revision,
                        narrow,
                        depth + 1,
                        window,
                        cx,
                    );
                    panel = panel.child(
                        div()
                            .w_full()
                            .p(px(12.))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .child(body),
                    );
                }
                Some(panel.into_any_element())
            }
            PluginPageBlock::Divider { .. } => Some(
                div()
                    .w_full()
                    .h(px(1.))
                    .my(px(4.))
                    .bg(t.c("border-subtle"))
                    .into_any_element(),
            ),
            PluginPageBlock::Empty {
                id,
                title,
                description,
                icon: icon_token,
                actions,
            } => {
                let extra = ActionExtra {
                    block: id.clone(),
                    row: None,
                    values: None,
                    reset_form_id: None,
                };
                Some(
                    card_surface(t)
                        .w_full()
                        .items_center()
                        .py(px(28.))
                        .px(px(20.))
                        .gap(px(8.))
                        .when_some(view_icon_name(icon_token.as_deref()), |el, ic| {
                            el.child(icon(ic, 22., t.c("shell-muted")))
                        })
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(text_medium(title))
                                .text_color(t.c("shell-ink"))
                                .child(title.clone()),
                        )
                        .when_some(description.as_ref(), |el, desc| {
                            el.child(
                                div()
                                    .max_w(px(420.))
                                    .text_size(px(12.5))
                                    .line_height(px(18.))
                                    .text_color(t.c("shell-muted"))
                                    .child(desc.clone()),
                            )
                        })
                        .when_some(
                            self.render_foot_actions(block_key, actions, extra, cx),
                            |el, bar| el.child(bar.justify_center()),
                        )
                        .into_any_element(),
                )
            }
            PluginPageBlock::Unknown => None,
        }
    }

    fn render_fields_block(
        &self,
        title: Option<&str>,
        items: &[PluginFieldItem],
        now_ms: u64,
    ) -> Div {
        let t = self.theme;
        let mut card = card_surface(t).w_full();
        if let Some(heading) = title {
            card = card.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(13.))
                    .font_weight(text_medium(heading))
                    .text_color(t.c("shell-ink"))
                    .child(heading.to_owned()),
            );
        }
        for (idx, item) in items.iter().enumerate() {
            let formatted = format_plugin_value(&item.value, &item.style(), now_ms, t.zh);
            let value_el: AnyElement = if let Some(tone) = item.tone.as_deref() {
                status_pill(t, formatted, tone_pill(Some(tone))).into_any_element()
            } else {
                div()
                    .text_size(px(13.))
                    .text_color(t.c("shell-ink"))
                    .when(item.mono, |s| s.font_family(MONO_FONT))
                    .child(formatted)
                    .into_any_element()
            };
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        div()
                            .min_w(px(110.))
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(item.label.clone()),
                    )
                    .child(value_el),
            );
        }
        card
    }

    #[allow(clippy::too_many_arguments)]
    fn render_page_table(
        &self,
        block_key: &str,
        block_id: Option<&str>,
        title: Option<&str>,
        columns: &[PluginTableColumn],
        rows: &[PluginTableRow],
        default_sort: Option<&PluginTableSort>,
        paging: Option<&PluginTablePaging>,
        truncated: bool,
        empty: Option<&PluginEmptyText>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_market.views.active_busy_key();
        let waiting =
            block_id.is_some_and(|id| self.live_market.views.asking_table.as_deref() == Some(id));
        let local_sort = self.live_market.views.table_local_sorts.get(block_key);
        let asked_sort = block_id
            .and_then(|id| self.live_market.views.table_asks.get(id))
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

        let has_menu = rows.iter().any(|r| r.actions.len() > 1);
        let align_ends: Vec<bool> = columns.iter().map(|c| column_aligns_end(c, rows)).collect();

        let mut card = card_surface(t).w_full();
        if let Some(heading) = title {
            card = card.child(
                row()
                    .w_full()
                    .justify_between()
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(text_medium(heading))
                            .text_color(t.c("shell-ink"))
                            .child(heading.to_owned()),
                    )
                    .when(waiting, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Loading…", "加载中…")),
                        )
                    }),
            );
        }

        if rows.is_empty() {
            card = card.child(render_empty_box(empty, t));
        } else {
            let mut header = row()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .gap(px(10.))
                .bg(t.c("bg-subtle"))
                .border_b_1()
                .border_color(t.c("border-subtle"));

            for (col_idx, col_def) in columns.iter().enumerate() {
                let end = align_ends[col_idx];
                let own_sort = active_sort.filter(|s| s.column == col_def.key);
                let sort_icon = own_sort.map(|s| {
                    if s.descending {
                        "ArrowDown01Icon"
                    } else {
                        "ArrowUp01Icon"
                    }
                });
                let bk = block_key.to_owned();
                let bid = block_id.map(str::to_owned);
                let col_key = col_def.key.clone();
                let is_paged = paging.is_some();
                let next_sort = match own_sort {
                    None => Some(PluginTableSort {
                        column: col_key.clone(),
                        descending: end,
                    }),
                    Some(cur) if cur.descending == end => Some(PluginTableSort {
                        column: col_key.clone(),
                        descending: !end,
                    }),
                    Some(_) => None,
                };

                let mut cell_head = row()
                    .id(SharedString::from(format!(
                        "pv-th-{block_key}-{}",
                        col_def.key
                    )))
                    .flex_1()
                    .min_w(px(72.))
                    .gap(px(4.))
                    .when(end, |s| s.justify_end())
                    .text_size(px(11.5))
                    .font_weight(text_medium(&col_def.label))
                    .text_color(if own_sort.is_some() {
                        t.c("shell-ink")
                    } else {
                        t.c("shell-muted")
                    })
                    .child(div().truncate().child(col_def.label.clone()));

                if col_def.sortable {
                    cell_head = cell_head
                        .cursor_pointer()
                        .hover(|s| s.text_color(t.c("shell-ink")))
                        .when_some(sort_icon, |el, ic| {
                            el.child(icon(ic, 12., t.c("shell-ink")))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if is_paged && let Some(table_id) = bid.clone() {
                                this.ask_plugin_table(
                                    table_id,
                                    None,
                                    next_sort.clone(),
                                    window,
                                    cx,
                                );
                            } else {
                                this.live_market
                                    .views
                                    .table_local_sorts
                                    .insert(bk.clone(), next_sort.clone());
                                cx.notify();
                            }
                        }));
                }
                header = header.child(cell_head);
            }
            if has_menu {
                header = header.child(div().w(px(30.)).flex_none());
            }
            card = card.child(header);

            for (row_idx, row_data) in ordered_rows.into_iter().enumerate() {
                let first_action = row_data.actions.first().cloned();
                let extra = ActionExtra {
                    block: block_id.map(str::to_owned),
                    row: Some(row_data.id.clone()),
                    values: None,
                    reset_form_id: None,
                };
                let clickable = first_action
                    .as_ref()
                    .is_some_and(|a| !a.disabled && busy.is_none());

                let mut cells_row = row()
                    .id(SharedString::from(format!(
                        "pv-tr-{block_key}-{row_idx}-{}",
                        row_data.id
                    )))
                    .flex_1()
                    .min_w_0()
                    .px(px(12.))
                    .py(px(9.))
                    .gap(px(10.))
                    .when(clickable, |el| {
                        let act = first_action.clone().unwrap();
                        let ex = extra.clone();
                        el.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.trigger_plugin_view_action(
                                    act.clone(),
                                    ex.clone(),
                                    window,
                                    cx,
                                );
                            }))
                    });

                for (col_idx, col_def) in columns.iter().enumerate() {
                    let end = align_ends[col_idx];
                    let cell = row_data.cells.get(&col_def.key);
                    let mut cell_box = col()
                        .flex_1()
                        .min_w(px(72.))
                        .gap(px(2.))
                        .when(end, |s| s.items_end());

                    if let Some(c) = cell {
                        let formatted =
                            format_plugin_value(c.value(), &col_def.style(), now_ms, t.zh);
                        let val_el: AnyElement = if let Some(tone) = c.tone() {
                            status_pill(t, formatted, tone_pill(Some(tone))).into_any_element()
                        } else {
                            div()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(t.c("shell-ink"))
                                .when(col_def.mono, |s| s.font_family(MONO_FONT))
                                .child(formatted)
                                .into_any_element()
                        };
                        cell_box = cell_box.child(
                            row()
                                .gap(px(5.))
                                .when(end, |s| s.justify_end())
                                .when_some(view_icon_name(c.icon()), |el, ic| {
                                    el.child(icon(ic, 13.5, t.c("shell-muted")))
                                })
                                .child(val_el),
                        );
                        if let Some(note) = c.note() {
                            cell_box = cell_box.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("shell-faint"))
                                    .child(note.to_owned()),
                            );
                        }
                    }
                    cells_row = cells_row.child(cell_box);
                }

                let mut full_tr = row()
                    .w_full()
                    .items_center()
                    .when(row_idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(cells_row);

                if has_menu {
                    let menu_slot = if row_data.actions.len() > 1 {
                        let mk = format!("tbl-{block_key}-{}", row_data.id);
                        self.render_row_overflow_menu(
                            &mk,
                            &row_data.actions,
                            &row_data.id,
                            block_id,
                            cx,
                        )
                    } else {
                        div().w(px(28.))
                    };
                    full_tr = full_tr.child(div().pr(px(8.)).child(menu_slot));
                }
                card = card.child(full_tr);
            }
        }

        if truncated {
            let note = if t.zh {
                format!("只显示前 {} 项", rows.len())
            } else {
                format!("Showing the first {}", rows.len())
            };
            card = card.child(
                div()
                    .px(px(14.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(12.))
                    .text_color(t.c("shell-faint"))
                    .child(note),
            );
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
                            format!("第 {} 页，共 {} 页", pg.page, p)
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

                card = card.child(
                    row()
                        .w_full()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .px(px(14.))
                        .py(px(9.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(rows_text.unwrap_or_default()),
                        )
                        .child(
                            row()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-muted"))
                                        .child(page_text),
                                )
                                .child(
                                    button_base(
                                        SharedString::from(format!("pv-pg-prev-{block_key}")),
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
                                            el.on_click(cx.listener(move |this, _, window, cx| {
                                                if let Some(id) = bid_prev.clone() {
                                                    this.ask_plugin_table(
                                                        id,
                                                        Some(prev_page),
                                                        cs.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            }))
                                        },
                                    ),
                                )
                                .child(
                                    button_base(
                                        SharedString::from(format!("pv-pg-next-{block_key}")),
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
                                            el.on_click(cx.listener(move |this, _, window, cx| {
                                                if let Some(id) = bid_next.clone() {
                                                    this.ask_plugin_table(
                                                        id,
                                                        Some(next_page),
                                                        cur_sort.clone(),
                                                        window,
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

        card
    }

    #[allow(clippy::too_many_arguments)]
    fn render_page_chart(
        &self,
        chart: &str,
        title: Option<&str>,
        description: Option<&str>,
        size: &str,
        style: &PluginValueStyle,
        labels: Option<&[String]>,
        times: Option<&[u64]>,
        series: &[PluginChartSeries],
        now_ms: u64,
    ) -> Div {
        let t = self.theme;
        let plot_height = match size {
            "small" => 110.,
            "large" => 210.,
            _ => 155.,
        };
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

        let mut card = card_surface(t).w_full().p(px(14.)).gap(px(10.));
        if title.is_some() || description.is_some() {
            card = card.child(
                col()
                    .gap(px(2.))
                    .when_some(title, |el, heading| {
                        el.child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(text_medium(heading))
                                .text_color(t.c("shell-ink"))
                                .child(heading.to_owned()),
                        )
                    })
                    .when_some(description, |el, desc| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(desc.to_owned()),
                        )
                    }),
            );
        }

        if series.is_empty() || point_labels.is_empty() {
            return card.child(
                div()
                    .py(px(20.))
                    .text_size(px(12.5))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("No data yet", "还没有数据")),
            );
        }

        if chart == "donut" {
            let slices = donut_slices(&point_labels, &series[0].values, t.tr("Other", "其他"));
            if slices.is_empty() {
                return card.child(
                    div()
                        .py(px(20.))
                        .text_size(px(12.5))
                        .text_color(t.c("shell-faint"))
                        .child(t.tr("No data yet", "还没有数据")),
                );
            }
            let total: f64 = slices.iter().map(|s| s.value).sum();
            let mut bar = row()
                .w_full()
                .h(px(16.))
                .rounded(px(999.))
                .overflow_hidden()
                .bg(t.c("bg-subtle"))
                .gap(px(1.));
            for slice in &slices {
                bar = bar.child(
                    div()
                        .h_full()
                        .w(gpui::relative(slice.share as f32))
                        .bg(t.c(slice.color_key)),
                );
            }
            let mut legend = col().w_full().gap(px(6.));
            for slice in &slices {
                legend = legend.child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            row()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .w(px(9.))
                                        .h(px(9.))
                                        .rounded(px(3.))
                                        .bg(t.c(slice.color_key)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(t.c("shell-ink"))
                                        .child(slice.name.clone()),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .child(format_number_value(
                                            slice.value,
                                            style,
                                            now_ms,
                                            t.zh,
                                        )),
                                )
                                .child(
                                    div()
                                        .min_w(px(42.))
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-faint"))
                                        .child(format_percent(slice.share)),
                                ),
                        ),
                );
            }
            return card
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr("Total", "合计")),
                        )
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .child(format_number_value(total, style, now_ms, t.zh)),
                        ),
                )
                .child(bar)
                .child(legend);
        }

        // Bar, stacked-bar, line, and area charts rendered natively in GPUI.
        let count = point_labels.len();
        let scale = chart_scale(chart, series, count, 4);
        let range = (scale.max - scale.min).max(f64::EPSILON);

        let mut legend = row().w_full().flex_wrap().gap(px(12.));
        for (s_idx, s) in series.iter().enumerate() {
            let color = t.c(SERIES_COLOR_KEYS[s_idx % SERIES_COLOR_KEYS.len()]);
            let latest = s.values.iter().rev().find_map(|v| *v);
            legend = legend.child(
                row()
                    .gap(px(5.))
                    .child(div().w(px(8.)).h(px(8.)).rounded(px(2.)).bg(color))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("shell-muted"))
                            .child(s.name.clone()),
                    )
                    .when_some(latest, |el, val| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(format_number_value(val, style, now_ms, t.zh)),
                        )
                    }),
            );
        }

        let max_bars = count.min(36);
        let step = (count / max_bars).max(1);
        let sampled: Vec<usize> = (0..count).step_by(step).collect();

        let mut bars_row = row()
            .flex_1()
            .h(px(plot_height))
            .items_end()
            .gap(px(4.))
            .px(px(6.))
            .border_b_1()
            .border_l_1()
            .border_color(t.c("border-subtle"));

        let is_stacked = chart == "stacked-bar";
        let is_line_like = chart == "line" || chart == "area";

        for &pt_idx in &sampled {
            if is_stacked {
                let mut stack = col().flex_1().min_w(px(4.)).h_full().justify_end();
                for (s_idx, s) in series.iter().enumerate().rev() {
                    if let Some(val) = s.values.get(pt_idx).and_then(|v| *v)
                        && val > 0.
                    {
                        let h = ((val / range) as f32 * (plot_height - 6.)).max(2.);
                        stack = stack.child(
                            div()
                                .w_full()
                                .h(px(h))
                                .bg(t.c(SERIES_COLOR_KEYS[s_idx % SERIES_COLOR_KEYS.len()])),
                        );
                    }
                }
                bars_row = bars_row.child(stack);
            } else {
                let mut slot = row()
                    .flex_1()
                    .min_w(px(4.))
                    .h_full()
                    .items_end()
                    .justify_center()
                    .gap(px(2.));
                for (s_idx, s) in series.iter().enumerate() {
                    if let Some(val) = s.values.get(pt_idx).and_then(|v| *v) {
                        let frac = ((val - scale.min) / range).clamp(0., 1.) as f32;
                        let h = (frac * (plot_height - 8.)).max(3.);
                        let color = t.c(SERIES_COLOR_KEYS[s_idx % SERIES_COLOR_KEYS.len()]);
                        let bar = if is_line_like {
                            col()
                                .flex_1()
                                .max_w(px(14.))
                                .h(px(h))
                                .items_center()
                                .child(div().w(px(6.)).h(px(6.)).rounded(px(999.)).bg(color))
                                .child(
                                    div()
                                        .w(px(if chart == "area" { 8. } else { 2. }))
                                        .flex_1()
                                        .bg(color.opacity(if chart == "area" {
                                            0.22
                                        } else {
                                            0.35
                                        })),
                                )
                        } else {
                            col()
                                .flex_1()
                                .max_w(px(18.))
                                .h(px(h))
                                .rounded_t(px(3.))
                                .bg(color)
                        };
                        slot = slot.child(bar);
                    }
                }
                bars_row = bars_row.child(slot);
            }
        }

        let mut y_axis = col()
            .h(px(plot_height))
            .justify_between()
            .items_end()
            .pr(px(6.));
        for &tick in scale.ticks.iter().rev() {
            y_axis = y_axis.child(
                div()
                    .text_size(px(10.5))
                    .text_color(t.c("shell-faint"))
                    .child(format_number_value(tick, style, now_ms, t.zh)),
            );
        }

        let first_label = point_labels.first().cloned().unwrap_or_default();
        let mid_label = if count > 2 {
            point_labels.get(count / 2).cloned().unwrap_or_default()
        } else {
            String::new()
        };
        let last_label = if count > 1 {
            point_labels.last().cloned().unwrap_or_default()
        } else {
            String::new()
        };

        card.child(legend)
            .child(row().w_full().items_end().child(y_axis).child(bars_row))
            .child(
                row()
                    .w_full()
                    .pl(px(42.))
                    .justify_between()
                    .text_size(px(11.))
                    .text_color(t.c("shell-faint"))
                    .child(first_label)
                    .when(!mid_label.is_empty(), |el| el.child(mid_label))
                    .when(!last_label.is_empty(), |el| el.child(last_label)),
            )
    }

    pub(super) fn render_custom_html_notice(
        &self,
        plugin_id: &str,
        view_id: &str,
        plugin_title: &str,
        fallback_view_id: Option<&str>,
        _window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let by_label = if t.zh {
            format!("插件 {plugin_title} 制作的页面")
        } else {
            format!("Page by the plugin {plugin_title}")
        };
        let pid = plugin_id.to_owned();
        let vid = view_id.to_owned();
        let fallback = fallback_view_id.map(str::to_owned);
        let supported = frame_window::supports_native_frame_window();

        let active = self
            .live_market
            .views
            .active_frame
            .as_ref()
            .filter(|f| f.plugin_id == plugin_id && f.view_id == view_id);

        let (status_title, status_desc, is_live, is_opening, trouble) = match active {
            Some(frame) => match &frame.status {
                CustomFrameStatus::Opening => (
                    t.tr("Opening plugin page…", "正在打开插件页面…")
                        .to_owned(),
                    t.tr(
                        "Connecting the isolated page to the plugin script.",
                        "正在连接隔离页面与插件脚本。",
                    )
                    .to_owned(),
                    false,
                    true,
                    frame.trouble.clone(),
                ),
                CustomFrameStatus::Live => (
                    t.tr("Running in isolated window", "正在隔离窗口中运行")
                        .to_owned(),
                    t.tr(
                        "The plugin's custom HTML page is active in its isolated browser window. Messages flow directly between the page and the plugin script.",
                        "插件自定义 HTML 页面已在隔离浏览器窗口中运行，页面与插件脚本正在双向通信。",
                    )
                    .to_owned(),
                    true,
                    false,
                    frame.trouble.clone(),
                ),
                CustomFrameStatus::Stopped(reason) => {
                    let (st, sd) = frame_stopped_copy(reason, t);
                    (
                        st.to_owned(),
                        sd.to_owned(),
                        false,
                        false,
                        frame.trouble.clone(),
                    )
                }
                CustomFrameStatus::Closed => (
                    t.tr("Plugin window closed", "插件窗口已关闭").to_owned(),
                    t.tr(
                        "Reopen the page to continue, or switch to the plain view.",
                        "重新打开页面即可继续交互，或切换到简版视图。",
                    )
                    .to_owned(),
                    false,
                    false,
                    frame.trouble.clone(),
                ),
                CustomFrameStatus::Error(code) => (
                    view_error_title(code, t).to_owned(),
                    t.tr(
                        "Could not open the isolated page on this computer.",
                        "无法在这台电脑上打开隔离页面。",
                    )
                    .to_owned(),
                    false,
                    false,
                    frame.trouble.clone(),
                ),
            },
            None if supported => (
                t.tr("Custom HTML plugin page", "自定义 HTML 插件页面")
                    .to_owned(),
                t.tr(
                    "Runs offline and communicates only with this plugin's script.",
                    "将在离线隔离环境中运行，仅与当前插件脚本通信。",
                )
                .to_owned(),
                false,
                false,
                None,
            ),
            None => (
                t.tr("Custom HTML page unavailable on this OS", "当前系统暂不支持自定义 HTML 帧")
                    .to_owned(),
                t.tr(
                    "This platform cannot open the plugin's HTML view. Use its fallback view below.",
                    "该平台无法打开插件的 HTML 视图，可使用下方的备用视图。",
                )
                .to_owned(),
                false,
                false,
                None,
            ),
        };

        let mut actions_row = row().flex_wrap().gap(px(8.)).pt(px(4.));
        if supported && !(cfg!(windows) && is_live && trouble.is_none()) {
            if is_live {
                let pid_reload = pid.clone();
                let vid_reload = vid.clone();
                actions_row = actions_row
                    .child(
                        button_base(
                            "pv-frame-reload",
                            t.tr("Reload page", "重新加载页面"),
                            Some("ArrowReloadHorizontalIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_custom_frame_window(
                                    pid_reload.clone(),
                                    vid_reload.clone(),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        button_base(
                            "pv-frame-close",
                            t.tr("Close page", "关闭页面"),
                            None,
                            BtnVariant::Danger,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_active_custom_frame(true, cx);
                            cx.notify();
                        })),
                    );
            } else {
                let pid_open = pid.clone();
                let vid_open = vid.clone();
                actions_row = actions_row.child(
                    button_base(
                        "pv-frame-open",
                        if is_opening {
                            t.tr("Opening…", "正在打开…")
                        } else if active.is_some() {
                            t.tr("Reload page", "重新加载页面")
                        } else {
                            t.tr("Open page", "打开页面")
                        },
                        Some("GlobeIcon"),
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(is_opening, |el| el.opacity(0.5))
                    .when(!is_opening, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            this.open_custom_frame_window(
                                pid_open.clone(),
                                vid_open.clone(),
                                window,
                                cx,
                            );
                        }))
                    }),
                );
            }
        }

        #[cfg(windows)]
        let has_fallback = fallback.is_some();
        if let Some(fb_view) = fallback {
            let fb_pid = pid;
            actions_row = actions_row.child(
                button_base(
                    "pv-open-fallback",
                    t.tr("Open plain fallback view", "打开原生降级视图"),
                    Some("ListViewIcon"),
                    if supported {
                        BtnVariant::Secondary
                    } else {
                        BtnVariant::Primary
                    },
                    BtnSize::Sm,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_market_view(
                        fb_pid.clone(),
                        fb_view.clone(),
                        BTreeMap::new(),
                        window,
                        cx,
                    );
                })),
            );
        }

        #[cfg(windows)]
        if is_live
            && trouble.is_none()
            && let Some(frame) = self
                .live_market
                .views
                .custom_frames
                .get(&self.custom_frame_key_for(plugin_id, view_id))
            && let Some(guard) = frame.guard.as_ref()
        {
            let height = frame.height.map(|h| f32::from(h) + 40.).unwrap_or_else(|| {
                (f32::from(_window.viewport_size().height) - 152.).clamp(260., 1200.)
            });
            return col()
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .when(has_fallback, |el| el.child(actions_row))
                .child(
                    div()
                        .w_full()
                        .h(px(height))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(guard.surface().element(t)),
                );
        }
        card_surface(t)
            .w_full()
            .p(px(20.))
            .gap(px(10.))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon("GlobeIcon", 18., t.c("focus")))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(text_medium(&by_label))
                            .text_color(t.c("shell-strong"))
                            .child(by_label),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(text_medium(&status_title))
                    .text_color(t.c("shell-ink"))
                    .child(status_title),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("shell-muted"))
                    .child(status_desc),
            )
            .when_some(trouble, |el, err| {
                let text = match err.detail {
                    Some(d) => format!("{}: {d}", view_error_title(&err.code, t)),
                    None => view_error_title(&err.code, t).to_owned(),
                };
                el.child(
                    row()
                        .w_full()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("tone-amber-fill"))
                        .border_1()
                        .border_color(t.c("tone-amber-edge"))
                        .child(icon("Alert02Icon", 14., t.c("tone-amber")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .text_color(t.c("shell-ink"))
                                .child(text),
                        ),
                )
            })
            .child(actions_row)
    }
}
