//! Live artifacts library and in-page native reader for GPUI `--live` mode.
//! Interactive content runs only in the isolated artifact WebView. Native
//! readers remain available for unsupported content and runtime failures.
use gpui::{AnyElement, Div, FontWeight, SharedString, div, prelude::*, px};
use gpui_component::{
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use serde_json::json;
use time::OffsetDateTime;

use crate::{
    Workbench,
    artifacts_live::{
        ARTIFACT_TITLE_MAX_CHARS, ArtifactContent, ArtifactDetail, ArtifactSummary, CachedMarkdown,
        CommentTarget, CommentThread, DetailTab, DocumentAnchor, LiveArrange, LiveKind,
        MARKDOWN_BATCH_SIZE, MarkdownBlock, Sheet,
        annotations::{
            CommentsTab, can_locate_thread, match_doc_block_index, open_order, resolved_order,
            thread_matches_current_page, thread_numbers, thread_state,
        },
        artifact_error_label,
        comments_ops::thread_has_unsent_owner_comment,
        days_left_in_trash, format_bytes_short, format_relative_time,
        images::{ImageEntry, is_artifact_image_path},
    },
    host::live as host_live,
    pages::kit::{
        action_btn, artifact_card_shadow, chip_btn, empty_card, mix, pill_badge, px_val, seg_btn,
        seg_track, status_dot, surface_card,
    },
    ui::{SCROLLBAR_WIDTH, Theme, col, icon, row},
};

mod canvas;
mod deck_pane;
mod editing;
mod export;
mod frame;
mod gallery;
mod images;
mod office;
mod plugin_actions;
mod runtime;
mod slides;
mod sync;
mod viewer;

pub(crate) use gallery::GalleryState;

#[derive(Clone, Copy)]
struct PageMetrics {
    width: f32,
    height: f32,
    inner_w: f32,
    pad_x: f32,
    pad_top: f32,
    pad_bot: f32,
    gutter: f32,
}

fn now_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

fn truncate_snippet(text: &str, max_chars: usize) -> String {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() <= max_chars {
        return trimmed;
    }
    trimmed.chars().take(max_chars).collect()
}

impl Workbench {
    fn render_cached_markdown(
        &self,
        cache: &CachedMarkdown,
        comments: Option<&[CommentThread]>,
        can_comment: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        if cache.blocks.is_empty() {
            return col().child(
                div()
                    .text_size(px(12.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Empty document.", "空文档。")),
            );
        }

        let mut pins_by_block: Vec<Vec<(String, usize)>> = vec![Vec::new(); cache.blocks.len()];
        if let Some(threads) = comments {
            let nums = thread_numbers(threads);
            for thread in threads.iter().filter(|th| !th.resolved) {
                if let Some(bidx) = match_doc_block_index(&cache.blocks, thread)
                    && let Some(&n) = nums.get(&thread.id)
                {
                    pins_by_block[bidx].push((thread.id.clone(), n));
                }
            }
        }

        let shown = cache.visible_limit.min(cache.blocks.len());
        let remaining = cache.blocks.len().saturating_sub(shown);
        let focused_block = self.live_artifacts.focused_doc_block;
        let focused_thread = self.live_artifacts.focused_thread_id.as_deref();

        let mut blocks_col = col()
            .id("live-doc-blocks")
            .max_h(px(640.0))
            .overflow_y_scroll()
            .track_scroll(&self.live_artifacts.doc_scroll)
            .w_full()
            .min_w_0()
            .gap(px(8.0));

        for (bidx, block) in cache.blocks[..shown].iter().enumerate() {
            let block_pins = &pins_by_block[bidx];
            let is_focused = focused_block == Some(bidx)
                || focused_thread.is_some_and(|ft| block_pins.iter().any(|(tid, _)| tid == ft));

            let inner: AnyElement = match block {
                MarkdownBlock::Heading { level, text, .. } => {
                    let size = match level {
                        1 => t.prose + 6.0,
                        2 => t.prose + 3.5,
                        3 => t.prose + 1.5,
                        _ => t.prose,
                    };
                    div()
                        .w_full()
                        .min_w_0()
                        .mt(px(4.0))
                        .whitespace_normal()
                        .text_size(px(size))
                        .line_height(px(size + 8.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(text.clone())
                        .into_any_element()
                }
                MarkdownBlock::Paragraph { text, .. } => div()
                    .w_full()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(t.prose))
                    .line_height(px(22.0))
                    .text_color(t.c("text-primary"))
                    .child(text.clone())
                    .into_any_element(),
                MarkdownBlock::Quote { text, .. } => div()
                    .w_full()
                    .min_w_0()
                    .pl(px(12.0))
                    .py(px(2.0))
                    .border_l_2()
                    .border_color(t.c("border-strong"))
                    .whitespace_normal()
                    .text_size(px(t.prose))
                    .line_height(px(22.0))
                    .text_color(t.c("text-secondary"))
                    .child(text.clone())
                    .into_any_element(),
                MarkdownBlock::Code { lang, text, .. } => {
                    if matches!(lang.as_deref(), Some("mermaid" | "mmd")) {
                        let scope = crate::panes::markdown::preview_scope(
                            bidx,
                            self.live_artifacts.selected_id.as_deref().unwrap_or("doc"),
                        );
                        let theme = crate::panes::markdown::build_theme(
                            t,
                            self.settings.prose_family(),
                            self.settings.code_family(),
                        );
                        let wb_copy = cx.entity().downgrade();
                        kettu_markdown::MermaidBlockView::new(
                            ("live-doc-mermaid", bidx),
                            text.clone(),
                            &theme,
                        )
                        .state_scope(scope)
                        .on_copy(std::rc::Rc::new(move |_, _, cx| {
                            if let Some(entity) = wb_copy.upgrade() {
                                entity.update(cx, |this, cx| {
                                    this.notice(this.theme.tr("Code copied", "已复制代码"), cx);
                                });
                            }
                        }))
                        .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .min_w_0()
                            .p(px(12.0))
                            .rounded(px(8.0))
                            .bg(t.c("bg-subtle"))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(t.c("text-primary"))
                            .whitespace_normal()
                            .child(text.clone())
                            .into_any_element()
                    }
                }
                MarkdownBlock::ListItem { depth, text, .. } => div()
                    .w_full()
                    .min_w_0()
                    .pl(px((*depth as f32) * 14.0))
                    .whitespace_normal()
                    .text_size(px(t.prose))
                    .line_height(px(21.0))
                    .text_color(t.c("text-primary"))
                    .child(format!("• {text}"))
                    .into_any_element(),
                MarkdownBlock::Image { alt, path, .. } => self
                    .render_live_image_box(
                        "live-doc-inline-img",
                        bidx,
                        path,
                        Some(alt.as_str()),
                        300.0,
                        cx,
                    )
                    .into_any_element(),
                MarkdownBlock::Rule { .. } => div()
                    .w_full()
                    .h(px(1.0))
                    .my(px(4.0))
                    .bg(t.c("border-subtle"))
                    .into_any_element(),
            };

            let commentable = can_comment && !matches!(block, MarkdownBlock::Rule { .. });
            let has_header = !block_pins.is_empty() || is_focused;
            let comment_target = commentable.then(|| CommentTarget::DocumentSection {
                offset: block.offset() as u64,
                tag: block.tag().to_owned(),
                text: truncate_snippet(block.plain_text(), 120),
            });

            let mut wrap = col()
                .id(("live-doc-block", bidx))
                .w_full()
                .min_w_0()
                .gap(px(4.0))
                .rounded(px(8.0))
                .when(is_focused, |el| {
                    el.p(px(8.0))
                        .border_1()
                        .border_color(t.c("control-on"))
                        .bg(t.c("bg-selected"))
                })
                .when(!is_focused && !block_pins.is_empty(), |el| {
                    el.pl(px(8.0))
                        .border_l_2()
                        .border_color(t.c("kind-document"))
                });

            if has_header {
                let mut meta = row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(6.0));
                let mut left_pins = row().flex_wrap().gap(px(4.0));
                for (pidx, (tid, num)) in block_pins.iter().take(6).enumerate() {
                    let target_tid = tid.clone();
                    let active_pin = focused_thread == Some(tid.as_str());
                    left_pins = left_pins.child(
                        chip_btn(
                            ("live-doc-pin", bidx * 16 + pidx),
                            format!("#{num}"),
                            active_pin,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.locate_live_artifact_thread(&target_tid, cx);
                        })),
                    );
                }
                meta = meta.child(left_pins);
                if let Some(target) = comment_target.clone() {
                    meta = meta.child(
                        chip_btn(
                            ("live-doc-block-comment", bidx),
                            t.tr("Comment", "评论"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.start_live_artifact_comment(target.clone(), window, cx);
                            },
                        )),
                    );
                }
                wrap = wrap.child(meta).child(inner);
            } else if let Some(target) = comment_target {
                wrap = wrap.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap(px(8.0))
                        .child(div().flex_1().min_w_0().child(inner))
                        .child(
                            div()
                                .id(("live-doc-block-cite", bidx))
                                .flex_none()
                                .mt(px(2.0))
                                .p(px(4.0))
                                .rounded(px(6.0))
                                .opacity(0.55)
                                .cursor_pointer()
                                .hover(|s| s.opacity(1.0).bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.start_live_artifact_comment(target.clone(), window, cx);
                                }))
                                .child(icon("Comment01Icon", 12.0, t.c("text-tertiary"))),
                        ),
                );
            } else {
                wrap = wrap.child(inner);
            }

            blocks_col = blocks_col.child(wrap);
        }

        let mut out = col().w_full().min_w_0().gap(px(8.0)).child(blocks_col);

        if remaining > 0 {
            let next_step = remaining.min(MARKDOWN_BATCH_SIZE);
            let label = if t.zh {
                format!("继续加载 {next_step} 段（剩余 {remaining} 段）")
            } else {
                format!("Show {next_step} more blocks ({remaining} remaining)")
            };
            out = out.child(row().pt(px(8.0)).child(
                action_btn("live-art-md-more", Some("ArrowDown01Icon"), label, false, t).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(cache) = &mut this.live_artifacts.markdown_cache {
                            cache.show_more();
                            cx.notify();
                        }
                    }),
                ),
            ));
        }

        if cache.truncated_blocks || cache.truncated_bytes {
            out = out.child(
                div()
                    .pt(px(6.0))
                    .w_full()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .text_color(t.c("settings-warn-ink"))
                    .child(t.tr(
                        "Long document capped for smooth native rendering.",
                        "文档较长，已按原生流畅上限截断展示。",
                    )),
            );
        }
        out
    }
}

fn notice_banner(
    icon_name: &'static str,
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    danger: bool,
    t: Theme,
    trailing: Option<AnyElement>,
) -> Div {
    let (bg, border, fg) = if danger {
        (t.c("danger-tint"), t.c("danger-border"), t.c("danger"))
    } else {
        (
            t.c("settings-warn-bg"),
            t.c("border-default"),
            t.c("settings-warn-ink"),
        )
    };
    row()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .justify_between()
        .gap(px(10.0))
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(10.0))
                .child(icon(icon_name, 16.0, fg))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .whitespace_normal()
                                .text_size(px(12.5))
                                .line_height(px(17.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .w_full()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .line_height(px(17.0))
                                .text_color(t.c("text-secondary"))
                                .child(body.into()),
                        ),
                ),
        )
        .when_some(trailing, |el, btn| el.child(btn))
}

fn loading_skeleton(cols: usize, card_w: f32, gap_x: f32, t: Theme) -> Div {
    let mut rows = col().w_full().gap(px(14.0));
    let count = (cols * 2).clamp(2, 6);
    for chunk in (0..count).collect::<Vec<_>>().chunks(cols.max(1)) {
        let mut r = row().gap(px(gap_x));
        for _ in chunk {
            r = r.child(
                col()
                    .w(px(card_w))
                    .p(px(12.0))
                    .gap(px(10.0))
                    .rounded(px(16.0))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-surface"))
                    .child(
                        div()
                            .w(gpui::relative(0.65))
                            .h(px(14.0))
                            .rounded(px(4.0))
                            .bg(t.c("bg-subtle")),
                    )
                    .child(
                        div()
                            .w(gpui::relative(0.45))
                            .h(px(10.0))
                            .rounded(px(4.0))
                            .bg(t.c("bg-subtle")),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(72.0))
                            .rounded(px(10.0))
                            .bg(t.c("bg-subtle")),
                    ),
            );
        }
        rows = rows.child(r);
    }
    rows
}

fn render_sheet_table(
    sheet: &Sheet,
    sheet_idx: usize,
    can_edit: bool,
    t: Theme,
    cx: &mut gpui::Context<Workbench>,
) -> Div {
    let mut out = col().w_full().min_w_0().gap(px(8.0));
    if sheet.rows.is_empty() {
        return out.child(empty_card(
            "GridTableIcon",
            t.tr("Empty sheet", "空工作表"),
            t.tr(
                "This sheet has no non-empty cells.",
                "该工作表暂无单元格内容。",
            ),
            t,
        ));
    }
    let mut table = col()
        .w_full()
        .rounded(px(10.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-surface"))
        .overflow_hidden();

    let mut hdr = row()
        .bg(t.c("bg-subtle"))
        .px(px(8.0))
        .py(px(6.0))
        .gap(px(8.0));
    hdr = hdr.child(
        div()
            .w(px(34.0))
            .flex_none()
            .text_size(px(11.0))
            .text_color(t.c("text-tertiary"))
            .child("#"),
    );
    for col_name in &sheet.headers {
        hdr = hdr.child(
            div()
                .flex_1()
                .min_w(px(64.0))
                .truncate()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-secondary"))
                .child(col_name.clone()),
        );
    }
    table = table.child(hdr);

    for (idx, cells) in sheet.rows.iter().enumerate() {
        let mut r = row()
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .px(px(8.0))
            .py(px(5.0))
            .gap(px(8.0))
            .when(idx == 0, |el| el.bg(t.c("bg-app")));
        r = r.child(
            div()
                .w(px(34.0))
                .flex_none()
                .text_size(px(11.0))
                .text_color(t.c("text-tertiary"))
                .child((idx + 1).to_string()),
        );
        for (col_idx, cell) in cells.iter().enumerate() {
            let val = cell.clone();
            let cell_div = div()
                .id(("live-sheet-cell", idx * 64 + col_idx))
                .flex_1()
                .min_w(px(64.0))
                .truncate()
                .rounded(px(4.0))
                .px(px(4.0))
                .py(px(1.0))
                .text_size(px(12.0))
                .text_color(t.c("text-primary"))
                .when(can_edit, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_live_sheet_cell_edit(
                                sheet_idx,
                                idx,
                                col_idx,
                                val.clone(),
                                window,
                                cx,
                            );
                        }))
                })
                .child(cell.clone());
            r = r.child(cell_div);
        }
        table = table.child(r);
    }
    out = out.child(table);
    if sheet.truncated {
        out = out.child(
            div()
                .w_full()
                .whitespace_normal()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(if t.zh {
                    format!(
                        "当前展示前 {} 行 × {} 列（总计 {} 行 × {} 列）。",
                        sheet.rows.len(),
                        sheet.headers.len(),
                        sheet.total_rows,
                        sheet.total_cols
                    )
                } else {
                    format!(
                        "Showing first {} rows × {} cols (out of {} × {}).",
                        sheet.rows.len(),
                        sheet.headers.len(),
                        sheet.total_rows,
                        sheet.total_cols
                    )
                }),
        );
    }
    out
}

impl Workbench {
    fn ensure_live_artifacts_search_input(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.live_artifacts.search_input.is_some() {
            return;
        }
        let ph = self.theme.tr("Search artifacts", "搜索产物");
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.live_artifacts.gallery.show_header();
                    cx.notify();
                }
            },
        );
        self.live_artifacts.subscriptions.push(sub);
        self.live_artifacts.search_input = Some(entity);
    }

    pub(super) fn render_live_artifacts_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        self.ensure_live_artifacts_search_input(window, cx);
        self.ensure_live_artifacts_loaded(cx);

        if self.live_artifacts.selected_id.is_none() {
            return self.render_live_gallery(width, height, window, cx);
        }

        let viewport = px_val(window.viewport_size().width);
        let gutter = SCROLLBAR_WIDTH;
        let container = (width - gutter).max(0.);
        let compact = container <= 540. || viewport <= 760.;
        let small = container <= 440. || viewport <= 660.;
        let (pad_x, pad_top, pad_bot) = if small {
            (14., 28., 36.)
        } else if compact {
            (18., 32., 40.)
        } else {
            (32., 40., 56.)
        };
        let inner_w = (container.min(1120.) - 2. * pad_x).max(0.);
        let metrics = PageMetrics {
            width,
            height,
            inner_w,
            pad_x,
            pad_top,
            pad_bot,
            gutter,
        };

        self.render_live_artifact_detail_page(metrics, window, cx)
    }

    fn wrap_live_artifacts_scroll(
        &self,
        id: &'static str,
        m: PageMetrics,
        content: Div,
    ) -> AnyElement {
        div()
            .id(id)
            .w(px(m.width.max(0.0)))
            .h(px(m.height.max(0.0)))
            .bg(self.theme.c("bg-app"))
            .overflow_y_scrollbar()
            .pl(px(m.pad_x))
            .pr(px(m.pad_x + m.gutter))
            .pt(px(m.pad_top))
            .pb(px(m.pad_bot))
            .child(content)
            .into_any_element()
    }

    fn render_live_mutation_banners(&self, _now: i64, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();

        if let Some(draft) = &self.live_artifacts.renaming {
            let current = draft.input.read(cx).value();
            let trimmed = current.trim();
            let too_long = trimmed.chars().count() > ARTIFACT_TITLE_MAX_CHARS;
            let valid = !trimmed.is_empty() && !too_long;
            return Some(
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("border-strong"))
                    .bg(t.c("bg-surface"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Rename artifact", "重命名产物")),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w(px(160.0))
                                    .h(px(30.0))
                                    .px(px(10.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(if too_long {
                                        t.c("danger-border")
                                    } else {
                                        t.c("border-default")
                                    })
                                    .bg(t.c("bg-app"))
                                    .child(
                                        Input::new(&draft.input)
                                            .readonly(busy)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .w_full()
                                            .text_size(px(12.5))
                                            .text_color(t.c("text-primary"))
                                            .px_0()
                                            .py_0(),
                                    ),
                            )
                            .child(
                                action_btn(
                                    "live-art-rename-save",
                                    Some("Tick02Icon"),
                                    if busy {
                                        t.tr("Saving…", "保存中…")
                                    } else {
                                        t.tr("Rename", "重命名")
                                    },
                                    true,
                                    t,
                                )
                                .when(!valid || busy, |el| el.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if valid && !this.live_artifacts.is_action_busy() {
                                            this.submit_live_artifact_rename(cx);
                                        }
                                    },
                                )),
                            )
                            .child(
                                action_btn(
                                    "live-art-rename-cancel",
                                    Some("Cancel01Icon"),
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if this.live_artifacts.is_action_busy() {
                                            return;
                                        }
                                        this.live_artifacts.renaming = None;
                                        this.live_artifacts.action_error = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .when(too_long, |el| {
                        el.child(div().text_size(px(11.5)).text_color(t.c("danger")).child(
                            t.tr("Use 120 characters or fewer.", "标题不能超过 120 个字符。"),
                        ))
                    }),
            );
        }

        if let Some(trashed) = self.live_artifacts.trashed_notice.clone() {
            let undo_id = trashed.id.clone();
            let msg = if t.zh {
                format!("已把「{}」移到最近删除", trashed.title)
            } else {
                format!("Moved “{}” to Recently deleted", trashed.title)
            };
            return Some(notice_banner(
                "Delete02Icon",
                msg,
                t.tr(
                    "Kept in Recently deleted for 30 days.",
                    "会在最近删除里保留 30 天。",
                ),
                false,
                t,
                Some(
                    row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(
                            action_btn(
                                "live-art-trashed-undo",
                                Some("DeletePutBackIcon"),
                                t.tr("Undo", "撤销"),
                                true,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.restore_live_artifact(undo_id.clone(), cx);
                                },
                            )),
                        )
                        .child(
                            action_btn(
                                "live-art-trashed-dismiss",
                                Some("Cancel01Icon"),
                                t.tr("Dismiss", "关闭"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.trashed_notice = None;
                                cx.notify();
                            })),
                        )
                        .into_any_element(),
                ),
            ));
        }

        if let Some(confirm) = &self.live_artifacts.confirm_erase {
            let heading = if t.zh {
                format!("永久删除「{}」？", confirm.title)
            } else {
                format!("Permanently delete “{}”?", confirm.title)
            };
            let body = if t.zh {
                format!(
                    "它的 {} 个版本会从这台电脑上删掉，找不回来。",
                    confirm.versions
                )
            } else {
                format!(
                    "Its {} version(s) will be removed from this computer and cannot be recovered.",
                    confirm.versions
                )
            };
            return Some(notice_banner(
                "Delete02Icon",
                heading,
                body,
                true,
                t,
                Some(
                    row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            action_btn(
                                "live-art-erase-cancel",
                                Some("Cancel01Icon"),
                                t.tr("Cancel", "取消"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.confirm_erase = None;
                                cx.notify();
                            })),
                        )
                        .child(
                            action_btn(
                                "live-art-erase-confirm",
                                Some("Delete02Icon"),
                                if busy {
                                    t.tr("Deleting…", "正在删除…")
                                } else {
                                    t.tr("Delete permanently", "永久删除")
                                },
                                true,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_live_artifact_erase(cx);
                            })),
                        )
                        .into_any_element(),
                ),
            ));
        }

        if let Some(confirm) = &self.live_artifacts.confirm_delete_comment {
            let body = if t.zh {
                format!(
                    "这条评论串包含 {} 条消息或已发给智能体，删除后无法恢复。",
                    confirm.message_count
                )
            } else {
                format!(
                    "This thread has {} message(s) or was sent to an agent. Deleting it cannot be undone.",
                    confirm.message_count
                )
            };
            return Some(notice_banner(
                "Delete02Icon",
                t.tr("Delete comment thread?", "删除这条评论串？"),
                body,
                true,
                t,
                Some(
                    row()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            action_btn(
                                "live-art-del-comment-cancel",
                                None,
                                t.tr("Cancel", "取消"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.confirm_delete_comment = None;
                                cx.notify();
                            })),
                        )
                        .child(
                            action_btn(
                                "live-art-del-comment-confirm",
                                Some("Delete02Icon"),
                                if busy {
                                    t.tr("Deleting…", "删除中…")
                                } else {
                                    t.tr("Delete thread", "确认删除")
                                },
                                true,
                                t,
                            )
                            .when(busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_live_delete_comment(cx);
                            })),
                        )
                        .into_any_element(),
                ),
            ));
        }

        if let Some(save) = &self.live_artifacts.saving_to_project {
            let conflict = save.conflict_path.clone();
            let heading = if t.zh {
                format!("保存 v{} 到项目「{}」", save.version, save.project_name)
            } else {
                format!("Save v{} to project “{}”", save.version, save.project_name)
            };
            return Some(
                col()
                    .w_full()
                    .p(px(12.0))
                    .gap(px(8.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(if conflict.is_some() {
                        t.c("danger-border")
                    } else {
                        t.c("border-strong")
                    })
                    .bg(t.c("bg-surface"))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(heading),
                    )
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "Relative .md path inside this authorized project (no .. or .git).",
                                "仅允许保存到已授权项目内的相对 .md 路径（不可越界或写入 .git）。",
                            )),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .flex_1()
                                    .min_w(px(160.0))
                                    .h(px(30.0))
                                    .px(px(10.0))
                                    .rounded(px(7.0))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .bg(t.c("bg-app"))
                                    .child(
                                        Input::new(&save.input)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .w_full()
                                            .text_size(px(12.5))
                                            .text_color(t.c("text-primary"))
                                            .px_0()
                                            .py_0(),
                                    ),
                            )
                            .when(conflict.is_none(), |el| {
                                el.child(
                                    action_btn(
                                        "live-art-save-submit",
                                        Some("Tick02Icon"),
                                        if busy {
                                            t.tr("Saving…", "保存中…")
                                        } else {
                                            t.tr("Save .md", "保存 .md")
                                        },
                                        true,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.5))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.submit_live_artifact_save_to_project(false, cx);
                                        },
                                    )),
                                )
                            })
                            .child(
                                action_btn(
                                    "live-art-save-cancel",
                                    Some("Cancel01Icon"),
                                    t.tr("Cancel", "取消"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_artifacts.saving_to_project = None;
                                        this.live_artifacts.action_error = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                chip_btn(
                                    "live-art-save-sync-toggle",
                                    if save.sync {
                                        t.tr("Keep synced: On", "保持同步：开")
                                    } else {
                                        t.tr("Keep synced: Off", "保持同步：关")
                                    },
                                    save.sync,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(d) = &mut this.live_artifacts.saving_to_project {
                                        d.sync = !d.sync;
                                    }
                                    cx.notify();
                                })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .whitespace_normal()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Every later version of this document is written back to this file when synced.",
                                        "开启后，这份文档之后的每个版本都会自动写回这个文件。",
                                    )),
                            ),
                    )
                    .when_some(conflict, |el, existing| {
                        let msg = if t.zh {
                            format!("文件 “{existing}” 已存在，为避免误覆盖请显式确认替换。")
                        } else {
                            format!(
                                "“{existing}” already exists. Confirm explicitly to replace it."
                            )
                        };
                        el.child(notice_banner(
                            "Alert02Icon",
                            t.tr("File already exists", "目标文件已存在"),
                            msg,
                            true,
                            t,
                            Some(
                                action_btn(
                                    "live-art-save-replace",
                                    Some("Tick02Icon"),
                                    if busy {
                                        t.tr("Replacing…", "覆盖中…")
                                    } else {
                                        t.tr("Replace file", "确认覆盖保存")
                                    },
                                    true,
                                    t,
                                )
                                .when(busy, |b| b.opacity(0.5))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.submit_live_artifact_save_to_project(true, cx);
                                }))
                                .into_any_element(),
                            ),
                        ))
                    }),
            );
        }

        None
    }

    fn render_live_artifact_detail_page(
        &mut self,
        metrics: PageMetrics,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        if matches!(
            self.live_artifacts.detail.as_ref().map(|d| &d.content),
            Some(ArtifactContent::Canvas(_))
        ) {
            self.ensure_live_canvas_filter_input(window, cx);
        }
        self.sync_live_artifact_frame_theme();
        let t = self.theme;
        let selected_id = self.live_artifacts.selected_id.clone().unwrap_or_default();
        let detail = self.live_artifacts.detail.as_ref();
        if self.live_artifacts.slides_presenting
            && let Some(d) = detail.cloned()
            && matches!(&d.content, ArtifactContent::Slides { .. })
        {
            let present = self.render_live_slides_presentation(&d, metrics.inner_w, cx);
            let page_col = col()
                .w(px(metrics.inner_w))
                .min_w_0()
                .max_w(px(metrics.inner_w))
                .mx_auto()
                .child(present);
            return self.wrap_live_artifacts_scroll("live-art-present-scroll", metrics, page_col);
        }
        let now = now_ms();
        let viewer = self.live_artifacts.viewer;
        let mut notices = Vec::new();
        if let Some(d) = detail
            && (self.live_artifacts.frame.is_detached()
                || (!viewer.inline(d)
                    && matches!(
                        self.live_artifacts.frame.status,
                        crate::artifacts_live::frame::FrameStatus::Error(_)
                    )))
            && let Some(frame_banner) = self.render_live_frame_banner(d, cx)
        {
            notices.push(frame_banner);
        }

        if let Some(code) = self.live_artifacts.detail_error.as_deref() {
            let retry_id = selected_id.clone();
            let retry_ver = self
                .live_artifacts
                .requested_version
                .or_else(|| self.live_artifacts.detail.as_ref().map(|d| d.version));
            notices.push(notice_banner(
                "Alert02Icon",
                t.tr("Could not read artifact version", "无法读取产物版本"),
                artifact_error_label(code, t),
                true,
                t,
                Some(
                    action_btn(
                        "live-art-detail-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_live_artifact_read(retry_id.clone(), retry_ver, false, cx);
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if let Some(code) = self.live_artifacts.action_error.as_deref() {
            notices.push(notice_banner(
                "Alert02Icon",
                t.tr("Action failed", "操作失败"),
                artifact_error_label(code, t),
                true,
                t,
                Some(
                    action_btn(
                        "live-art-detail-dismiss-err",
                        Some("Cancel01Icon"),
                        t.tr("Dismiss", "关闭"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_artifacts.action_error = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if let Some(saved_path) = self.live_artifacts.saved_notice.clone() {
            let msg = if t.zh {
                format!("已将当前文档版本保存到项目文件：{saved_path}")
            } else {
                format!("Saved this document version to project file: {saved_path}")
            };
            notices.push(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(10.0))
                    .px(px(14.0))
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("success-tint"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(icon("CheckmarkCircle02Icon", 16.0, t.c("success")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(msg),
                            ),
                    )
                    .child(
                        action_btn(
                            "live-art-saved-dismiss",
                            Some("Cancel01Icon"),
                            t.tr("Dismiss", "关闭"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_artifacts.saved_notice = None;
                            cx.notify();
                        })),
                    ),
            );
        }

        if let Some(consent_banner) = self.render_live_consent_banner(cx) {
            notices.push(consent_banner);
        }

        if let Some(save_back_banner) = self.render_live_save_back_banner(cx) {
            notices.push(save_back_banner);
        }

        if let Some(banner) = self.render_live_export_banners(cx) {
            notices.push(banner);
        }

        if let Some(banner) = self.render_live_sync_banners(cx) {
            notices.push(banner);
        }

        if let Some(banner) = self.render_live_mutation_banners(now, cx) {
            notices.push(banner);
        }

        if let Some(d) = detail {
            if let Some(presence) = self.render_live_presence_strip(&d.summary.id) {
                notices.push(presence);
            }
            if let Some(sync_strip) = self.render_live_sync_strip(d, cx) {
                notices.push(sync_strip);
            }
            if d.summary.deleted_at.is_some() {
                notices.push(notice_banner(
                    "Delete02Icon",
                    t.tr("In Recently deleted", "位于「最近删除」"),
                    t.tr(
                        "Restore this artifact to rename it, restore a version, or comment.",
                        "恢复该产物后即可重命名、恢复版本或发起评论。",
                    ),
                    false,
                    t,
                    None,
                ));
            } else if d.version < d.latest_version {
                let jump_id = d.summary.id.clone();
                let latest_ver = d.latest_version;
                let target_ver = d.version;
                let heading = if t.zh {
                    format!("正在查看历史版本 v{}（最新为 v{}）", target_ver, latest_ver)
                } else {
                    format!(
                        "Viewing earlier version v{} (latest is v{})",
                        target_ver, latest_ver
                    )
                };
                notices.push(notice_banner(
                    "Clock01Icon",
                    heading,
                    t.tr(
                        "You can switch back to latest or restore this version as a new latest version.",
                        "可切回最新版，或直接将此版本恢复为新的最新版本（不会丢弃历史）。",
                    ),
                    false,
                    t,
                    Some(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                action_btn(
                                    "live-art-jump-latest",
                                    Some("ArrowRight01Icon"),
                                    if t.zh {
                                        format!("回到最新 v{latest_ver}")
                                    } else {
                                        format!("View latest v{latest_ver}")
                                    },
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_live_artifact_read(
                                        jump_id.clone(),
                                        Some(latest_ver),
                                        true,
                                        cx,
                                    );
                                })),
                            )
                            .child(
                                action_btn(
                                    "live-art-banner-restore-ver",
                                    Some("DeletePutBackIcon"),
                                    t.tr("Restore this version", "恢复这个版本"),
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.restore_live_artifact_version(target_ver, cx);
                                })),
                            )
                            .into_any_element(),
                    ),
                ));
            }

            if viewer.inspector && self.live_artifacts.side_tab == DetailTab::Versions {
                if let Some(changes) = &d.changes {
                    notices.push(canvas::render_version_changes_strip(changes, t, cx));
                } else if let Some(code) = d.changes_error.as_deref() {
                    notices.push(canvas::render_version_changes_error_strip(code, t));
                }
            }
        }

        self.artifact_viewer_body(metrics, notices, cx)
    }

    fn render_doc_anchor_bar(
        &self,
        anchors: &[DocumentAnchor],
        can_comment: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        if !can_comment || anchors.is_empty() {
            return None;
        }
        let t = self.theme;
        let repinning = self.live_artifacts.repinning_thread_id.is_some();
        let mut chips = row().flex_wrap().gap(px(6.0));
        for (i, anchor) in anchors.iter().take(6).enumerate() {
            let target = CommentTarget::DocumentSection {
                offset: anchor.offset,
                tag: anchor.tag.clone(),
                text: anchor.text.clone(),
            };
            let label = if anchor.text.chars().count() > 28 {
                let short: String = anchor.text.chars().take(28).collect();
                format!("<{}> {short}…", anchor.tag)
            } else {
                format!("<{}> {}", anchor.tag, anchor.text)
            };
            chips = chips.child(
                chip_btn(("live-doc-anchor-cite", i), label, repinning, t).on_click(cx.listener(
                    move |this, _, window, cx| {
                        if this.live_artifacts.repinning_thread_id.is_some() {
                            this.apply_live_comment_repin(target.clone(), cx);
                        } else {
                            this.start_live_artifact_comment(target.clone(), window, cx);
                        }
                    },
                )),
            );
        }
        Some(
            col()
                .w_full()
                .p(px(10.0))
                .gap(px(6.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(if repinning {
                    t.c("control-on")
                } else {
                    t.c("border-subtle")
                })
                .bg(t.c("bg-surface"))
                .child(
                    row()
                        .gap(px(6.0))
                        .child(icon(
                            if repinning {
                                "Location01Icon"
                            } else {
                                "Comment01Icon"
                            },
                            13.0,
                            t.c("text-tertiary"),
                        ))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .child(if repinning {
                                    t.tr(
                                        "Pick a section to repin the comment thread:",
                                        "点击段落以重新定位评论：",
                                    )
                                } else {
                                    t.tr("Cite a section to comment:", "引用文档段落发起评论：")
                                }),
                        ),
                )
                .child(chips),
        )
    }

    fn render_live_reader(
        &mut self,
        detail: &ArtifactDetail,
        reader_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let can_comment = detail.can_comment();
        if let Some(editor) = self.render_live_document_editor(cx) {
            return editor;
        }
        match &detail.content {
            ArtifactContent::Document {
                truncated,
                image_count,
                images,
                anchors,
                ..
            } => {
                for path in images.iter().take(3) {
                    if self.live_artifacts.images.entry(path).is_none() {
                        self.request_live_artifact_image(path.clone(), cx);
                    }
                }
                let mut box_col = col().w_full().min_w_0().gap(px(10.0));
                if *truncated {
                    box_col = box_col.child(notice_banner(
                        "InformationCircleIcon",
                        t.tr("Native document preview", "原生文档阅读视图"),
                        t.tr(
                            "Content truncated at native preview limit. Export .md or Word for full text.",
                            "内容超过原生预览上限已截断，完整内容请使用导出。",
                        ),
                        false,
                        t,
                        None,
                    ));
                }
                if let Some(cache) = &self.live_artifacts.markdown_cache {
                    let headings: Vec<(usize, u8, String)> = cache
                        .headings()
                        .into_iter()
                        .map(|(idx, lvl, txt)| (idx, lvl, txt.to_owned()))
                        .collect();
                    if headings.len() >= 2 {
                        let outline_open = self.live_artifacts.doc_outline_open;
                        let mut outline_card = col()
                            .w_full()
                            .p(px(10.0))
                            .gap(px(6.0))
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(t.c("border-subtle"))
                            .bg(t.c("bg-surface"))
                            .child(
                                row()
                                    .id("live-doc-outline-toggle")
                                    .w_full()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.live_artifacts.doc_outline_open =
                                            !this.live_artifacts.doc_outline_open;
                                        cx.notify();
                                    }))
                                    .child(
                                        row()
                                            .gap(px(6.0))
                                            .child(crate::ui::chevron(
                                                "live-doc-outline-chev",
                                                outline_open,
                                                12.5,
                                                t.c("text-tertiary"),
                                                t,
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("text-secondary"))
                                                    .child(if t.zh {
                                                        format!("文档目录（{}）", headings.len())
                                                    } else {
                                                        format!("Outline ({})", headings.len())
                                                    }),
                                            ),
                                    ),
                            );
                        if outline_open {
                            let mut chips = row().flex_wrap().gap(px(6.0));
                            for (h_idx, (block_idx, _lvl, text)) in
                                headings.iter().take(24).enumerate()
                            {
                                let active =
                                    self.live_artifacts.focused_doc_block == Some(*block_idx);
                                let target_idx = *block_idx;
                                let label = if text.chars().count() > 30 {
                                    let short: String = text.chars().take(30).collect();
                                    format!("{short}…")
                                } else {
                                    text.clone()
                                };
                                let slug_txt: String = text
                                    .to_lowercase()
                                    .chars()
                                    .map(|c| if c.is_alphanumeric() { c } else { '-' })
                                    .collect();
                                let slug = slug_txt.trim_matches('-').to_owned();
                                chips = chips.child(
                                    chip_btn(("live-doc-outline-h", h_idx), label, active, t)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.jump_to_doc_block(target_idx, cx);
                                            if !slug.is_empty() {
                                                this.keep_live_artifact_position(
                                                    json!({ "kind": "section", "slug": slug }),
                                                    None,
                                                    cx,
                                                );
                                            }
                                        })),
                                );
                            }
                            outline_card = outline_card.child(chips);
                        }
                        box_col = box_col.child(outline_card);
                    }
                }
                if let Some(anchor_bar) = self.render_doc_anchor_bar(anchors, can_comment, cx) {
                    box_col = box_col.child(anchor_bar);
                }
                let inline_paths: std::collections::HashSet<String> = self
                    .live_artifacts
                    .markdown_cache
                    .as_ref()
                    .map(|c| {
                        c.blocks
                            .iter()
                            .filter_map(|b| match b {
                                MarkdownBlock::Image { path, .. } => Some(path.clone()),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let rendered = match self.live_artifacts.markdown_cache.clone() {
                    Some(cache) => self.render_cached_markdown(
                        &cache,
                        detail.comments.as_deref(),
                        can_comment,
                        cx,
                    ),
                    None => col().child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Empty document.", "空文档。")),
                    ),
                };
                box_col = box_col.child(
                    surface_card(t)
                        .w_full()
                        .min_w_0()
                        .p(px(20.0))
                        .bg(t.c("bg-surface"))
                        .child(rendered),
                );
                let extra_images: Vec<&String> = images
                    .iter()
                    .filter(|p| !inline_paths.contains(*p))
                    .collect();
                if !extra_images.is_empty() {
                    let mut gallery = surface_card(t)
                        .w_full()
                        .min_w_0()
                        .p(px(14.0))
                        .gap(px(10.0))
                        .child(
                            row()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(if t.zh {
                                            format!("文档图片（{}）", extra_images.len())
                                        } else {
                                            format!("Document images ({})", extra_images.len())
                                        }),
                                )
                                .when(*image_count > images.len(), |el| {
                                    el.child(pill_badge(
                                        format!("{} / {image_count}", images.len()),
                                        t.c("bg-subtle"),
                                        t.c("text-tertiary"),
                                    ))
                                }),
                        );
                    for (img_idx, path) in extra_images.iter().enumerate() {
                        gallery = gallery.child(self.render_live_image_box(
                            "live-doc-gallery-img",
                            img_idx,
                            path,
                            None,
                            240.0,
                            cx,
                        ));
                    }
                    box_col = box_col.child(gallery);
                }
                box_col
            }
            ArtifactContent::Diagram { pages, .. } => {
                let mut out = col().w_full().min_w_0().gap(px(10.0));
                if pages.is_empty() {
                    return out.child(empty_card(
                        "Flowchart01Icon",
                        t.tr("No diagram pages", "图表没有页面"),
                        t.tr("Add a page to view the diagram.", "添加页面后即可预览图表。"),
                        t,
                    ));
                }
                let active = self.live_artifacts.selected_sheet.min(pages.len() - 1);
                let active_page = &pages[active];
                let page_target = CommentTarget::Page {
                    number: active + 1,
                    name: Some(active_page.name.clone()),
                    text: active_page.name.clone(),
                    page_file: None,
                };
                let mut tabs = seg_track(t).flex_wrap();
                for (i, page) in pages.iter().enumerate() {
                    tabs = tabs.child(
                        seg_btn(
                            ("live-diagram-tab", i),
                            page.name.clone(),
                            None,
                            i == active,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_artifacts.selected_sheet = i;
                            cx.notify();
                        })),
                    );
                }
                let repinning = self.live_artifacts.repinning_thread_id.is_some();
                let top = row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(tabs)
                    .when(repinning, |el| {
                        let repin_t = page_target.clone();
                        el.child(
                            action_btn(
                                "live-diagram-repin",
                                Some("Location01Icon"),
                                t.tr("Repin here", "钉到此页"),
                                true,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_live_comment_repin(repin_t.clone(), cx);
                            })),
                        )
                    })
                    .when(can_comment && !repinning, |el| {
                        let comment_t = page_target.clone();
                        el.child(
                            action_btn(
                                "live-diagram-comment",
                                Some("Comment01Icon"),
                                t.tr("Comment on page", "评论此页"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_live_artifact_comment(comment_t.clone(), window, cx);
                            })),
                        )
                    });
                let image = if t.dark {
                    &active_page.dark
                } else {
                    &active_page.light
                };
                let height =
                    (reader_w * active_page.height as f32 / active_page.width.max(1) as f32)
                        .clamp(96., 1600.);
                out = out.child(top);
                out.child(
                    gpui::img(image.clone())
                        .w_full()
                        .h(px(height))
                        .object_fit(gpui::ObjectFit::Contain)
                        .flex_none(),
                )
            }
            ArtifactContent::Slides { .. } => {
                self.render_live_slides_reader(detail, reader_w, can_comment, cx)
            }
            ArtifactContent::Sheet {
                total_sheets,
                truncated,
                sheets,
                raw_json,
            } => {
                let mut out = col().w_full().min_w_0().gap(px(10.0));
                if sheets.is_empty() {
                    return out.child(empty_card(
                        "GridTableIcon",
                        t.tr("No sheets in this workbook", "该表格没有工作表"),
                        t.tr(
                            "The workbook file has no sheets.",
                            "工作簿文件中没有工作表。",
                        ),
                        t,
                    ));
                }
                let active = self.live_artifacts.selected_sheet.min(sheets.len() - 1);
                let active_sheet = &sheets[active];
                let can_edit_cells = detail.can_edit() && raw_json.is_some()
                    && self.live_artifacts.viewer.mode == crate::artifacts_live::frame::InlineMode::Edit;
                let sheet_target = CommentTarget::Page {
                    number: active + 1,
                    name: Some(active_sheet.name.clone()),
                    text: active_sheet.name.clone(),
                    page_file: None,
                };
                let mut tabs = seg_track(t).flex_wrap();
                for (i, sheet) in sheets.iter().enumerate() {
                    let sname = sheet.name.clone();
                    tabs = tabs.child(
                        seg_btn(
                            ("live-sheet-tab", i),
                            sheet.name.clone(),
                            None,
                            i == active,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.live_artifacts.sheet_cell_edit.is_some()
                                && this.artifact_navigation_blocked(cx) {
                                return;
                            }
                            this.live_artifacts.selected_sheet = i;
                            this.live_artifacts.sheet_cell_edit = None;
                            this.keep_live_artifact_position(
                                json!({ "kind": "range", "sheet": sname, "range": "A1" }),
                                None,
                                cx,
                            );
                            cx.notify();
                        })),
                    );
                }
                let repinning = self.live_artifacts.repinning_thread_id.is_some();
                let top = row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(tabs)
                    .when(repinning, |el| {
                        let repin_t = sheet_target.clone();
                        el.child(
                            action_btn(
                                "live-sheet-repin",
                                Some("Location01Icon"),
                                t.tr("Repin here", "钉到此表"),
                                true,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.apply_live_comment_repin(repin_t.clone(), cx);
                            })),
                        )
                    })
                    .when(can_comment && !repinning, |el| {
                        el.child(
                            action_btn(
                                "live-sheet-comment",
                                Some("Comment01Icon"),
                                t.tr("Comment on sheet", "评论本表"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.start_live_artifact_comment(
                                        sheet_target.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    });
                if *truncated {
                    out = out.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(if t.zh {
                                format!("仅显示前 {} / {total_sheets} 个工作表。", sheets.len())
                            } else {
                                format!("Showing first {} of {total_sheets} sheets.", sheets.len())
                            }),
                    );
                }
                out = out.child(top);
                if let Some(cell_bar) = self.render_live_sheet_cell_editor(cx) {
                    out = out.child(cell_bar);
                } else if can_edit_cells {
                    out = out.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Click any cell to edit its value or formula (=SUM(A1:A5)).",
                                "点击任意单元格即可直接编辑数值或公式（如 =SUM(A1:A5)）。",
                            )),
                    );
                }
                out.child(render_sheet_table(active_sheet, active, can_edit_cells, t, cx))
            }
            ArtifactContent::Canvas(ov) => self.render_live_canvas_overview(
                ov,
                detail.comments.as_deref(),
                reader_w,
                can_comment,
                cx,
            ),
            ArtifactContent::Web(web) => self.render_live_web_overview(web, can_comment, cx),
            ArtifactContent::TooLarge { size, max_bytes } => notice_banner(
                "Alert02Icon",
                t.tr(
                    "Artifact exceeds preview size limit",
                    "产物超出预览大小限制",
                ),
                if t.zh {
                    format!(
                        "该版本内容大小为 {}，超过安全预览上限（{}），已跳过加载。你仍可查看文件清单与版本记录。",
                        format_bytes_short(*size),
                        format_bytes_short(*max_bytes)
                    )
                } else {
                    format!(
                        "This version is {}, above the preview size limit ({}). You can still inspect its file list and versions.",
                        format_bytes_short(*size),
                        format_bytes_short(*max_bytes)
                    )
                },
                false,
                t,
                None,
            ),
            ArtifactContent::Empty {} => empty_card(
                "File01Icon",
                t.tr(
                    "No readable content in this version",
                    "该版本暂无可阅读内容",
                ),
                t.tr(
                    "The version entry file is missing or cannot be parsed.",
                    "该版本缺少入口文件或格式无法解析。",
                ),
                t,
            ),
            ArtifactContent::Unsupported {} => notice_banner(
                "BrowserIcon",
                t.tr(
                    "Preview unavailable for this artifact type",
                    "暂无法预览该类型的产物",
                ),
                t.tr(
                    "You can still switch versions, inspect the file list, and leave comments on the side.",
                    "你仍可在侧栏切换历史版本、查看文件清单并参与评论。",
                ),
                false,
                t,
                None,
            ),
        }
    }

    fn render_live_inspector(
        &self,
        detail: &ArtifactDetail,
        now: i64,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let tab = self.live_artifacts.side_tab;
        let open_comments = detail
            .comments
            .as_ref()
            .map(|list| list.iter().filter(|c| !c.resolved).count());

        let mut tabs = seg_track(t).w_full();
        for (section, id, label, count) in [
            (
                DetailTab::Versions,
                "live-art-tab-versions",
                t.tr("Versions", "版本"),
                Some(detail.versions.len()),
            ),
            (
                DetailTab::Comments,
                "live-art-tab-comments",
                t.tr("Comments", "评论"),
                open_comments,
            ),
            (
                DetailTab::Files,
                "live-art-tab-files",
                t.tr("Files", "文件"),
                Some(detail.files.len()),
            ),
        ] {
            tabs = tabs.child(
                seg_btn(id, label, count, tab == section, t)
                    .flex_1()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.live_artifacts.side_tab == section {
                            return;
                        }
                        if section == DetailTab::Comments
                            && this
                                .live_artifacts
                                .detail
                                .as_ref()
                                .is_some_and(ArtifactDetail::can_comment)
                        {
                            this.artifact_mode(
                                crate::artifacts_live::frame::InlineMode::Comment,
                                window,
                                cx,
                            );
                        } else {
                            this.show_artifact_inspector(section, cx);
                        }
                    })),
            );
        }

        let body = match tab {
            DetailTab::Versions => self.render_live_versions_tab(detail, now, cx),
            DetailTab::Comments => self.render_live_comments_tab(detail, now, cx),
            DetailTab::Files => self.render_live_files_tab(detail, cx),
        };

        col()
            .w_full()
            .min_w_0()
            .p(px(12.0))
            .gap(px(10.0))
            .bg(t.c("bg-surface"))
            .child(tabs)
            .child(body)
    }

    fn render_live_versions_tab(
        &self,
        detail: &ArtifactDetail,
        now: i64,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let is_deleted = detail.summary.deleted_at.is_some();
        let mut out = col().gap(px(6.0));
        if detail.versions_truncated {
            out = out.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("settings-warn-ink"))
                    .child(t.tr("Showing latest 200 versions.", "仅展示最近 200 个版本。")),
            );
        }
        if detail.versions.is_empty() {
            return out.child(
                div()
                    .py(px(12.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No version history returned.", "暂无版本历史。")),
            );
        }
        for (i, ver) in detail.versions.iter().enumerate() {
            let viewing = ver.version == detail.version;
            let is_latest = ver.version == detail.latest_version;
            let art_id = detail.summary.id.clone();
            let target_ver = ver.version;
            let author = if ver.by_agent {
                t.tr("Agent", "智能体")
            } else {
                t.tr("You", "你")
            };
            let ago = format_relative_time(ver.created_at, now, t);
            out = out.child(
                crate::ui::test_target(col(), &format!("live-art-ver-{i}"))
                    .id(("live-art-ver", i))
                    .cursor_pointer()
                    .p(px(8.0))
                    .gap(px(4.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(if viewing {
                        t.c("control-on")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(if viewing {
                        t.c("bg-selected")
                    } else {
                        t.c("bg-app")
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_live_artifact_read(
                            art_id.clone(),
                            Some(target_ver),
                            false,
                            cx,
                        );
                    }))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(format!("v{}", ver.version)),
                                    )
                                    .when(is_latest, |el| {
                                        el.child(pill_badge(
                                            t.tr("Latest", "最新"),
                                            t.c("success-tint"),
                                            t.c("success"),
                                        ))
                                    })
                                    .when(viewing && !is_latest, |el| {
                                        el.child(pill_badge(
                                            t.tr("Viewing", "当前查看"),
                                            t.c("settings-warn-bg"),
                                            t.c("settings-warn-ink"),
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(format_bytes_short(ver.size)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(format!("{author} · {ago}")),
                    )
                    .when_some(ver.note.clone(), |el, note| {
                        el.child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(note),
                        )
                    })
                    .when(!is_deleted && !is_latest && viewing, |el| {
                        el.child(
                            row().pt(px(2.0)).child(
                                chip_btn(
                                    ("live-art-ver-restore", i),
                                    t.tr("Restore this version", "恢复为最新版"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.restore_live_artifact_version(target_ver, cx);
                                    },
                                )),
                            ),
                        )
                    }),
            );
        }
        out
    }

    fn render_live_comments_tab(
        &self,
        detail: &ArtifactDetail,
        now: i64,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut out = col().gap(px(8.0));
        let busy_comments = self.live_artifacts.comments_in_flight.is_some();
        if detail.comments_error.is_some() || detail.comments.is_none() {
            let code = detail.comments_error.as_deref().unwrap_or("request_failed");
            out = out.child(notice_banner(
                "Alert02Icon",
                t.tr("Comments could not be loaded", "无法读取评论"),
                artifact_error_label(code, t),
                true,
                t,
                Some(
                    action_btn(
                        "live-art-comments-retry",
                        Some("RefreshIcon"),
                        if busy_comments {
                            t.tr("Retrying…", "重试中…")
                        } else {
                            t.tr("Retry", "重试")
                        },
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.retry_live_artifact_comments(cx);
                    }))
                    .into_any_element(),
                ),
            ));
        }
        let is_deleted = detail.summary.deleted_at.is_some();
        let can_comment = detail.can_comment();
        let action_busy = self.live_artifacts.is_action_busy();

        if can_comment || self.live_artifacts.new_comment.is_some() {
            if let Some(draft) = &self.live_artifacts.new_comment {
                let target_label = draft.target.label(t);
                out = out.child(
                    col()
                        .p(px(10.0))
                        .gap(px(6.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("border-strong"))
                        .bg(t.c("bg-app"))
                        .child(
                            row()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-secondary"))
                                        .child(format!(
                                            "{}: {target_label}",
                                            t.tr("Target", "引用位置")
                                        )),
                                )
                                .when(!matches!(draft.target, CommentTarget::Whole), |el| {
                                    el.child(
                                        chip_btn(
                                            "live-art-comment-reset-target",
                                            t.tr("Whole", "改为整篇"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(d) =
                                                    &mut this.live_artifacts.new_comment
                                                {
                                                    d.target = CommentTarget::Whole;
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .child(
                            row()
                                .h(px(30.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .bg(t.c("bg-surface"))
                                .child(
                                    Input::new(&draft.input)
                                        .readonly(action_busy)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .w_full()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-primary"))
                                        .px_0()
                                        .py_0(),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    crate::ui::test_target(row(), "live-art-comment-submit").child(
                                        action_btn(
                                            "live-art-comment-submit",
                                            Some("Tick02Icon"),
                                            if action_busy {
                                                t.tr("Posting…", "发送中…")
                                            } else {
                                                t.tr("Post comment", "发布评论")
                                            },
                                            true,
                                            t,
                                        )
                                        .when(!can_comment, |b| b.opacity(0.5))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.submit_live_artifact_comment(cx);
                                            }),
                                        ),
                                    ),
                                )
                                .child(
                                    action_btn(
                                        "live-art-comment-cancel",
                                        Some("Cancel01Icon"),
                                        t.tr("Cancel", "取消"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            if this.live_artifacts.is_action_busy() {
                                                return;
                                            }
                                            this.live_artifacts.new_comment = None;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                );
            } else {
                out = out.child(
                    crate::ui::test_target(row(), "live-art-new-comment").child(
                        action_btn(
                            "live-art-new-comment",
                            Some("Comment01Icon"),
                            t.tr("New comment", "发起评论"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_live_artifact_comment(CommentTarget::Whole, window, cx);
                        })),
                    ),
                );
            }
        }
        if !can_comment && !is_deleted {
            out = out.child(
                div()
                    .w_full()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Switch to the latest version to start a new comment.",
                        "切回最新版本即可发起新评论。",
                    )),
            );
        }

        let Some(threads) = &detail.comments else {
            return out;
        };
        if detail.comments_truncated {
            out = out.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("settings-warn-ink"))
                    .child(t.tr(
                        "Showing first 200 comment threads.",
                        "仅展示前 200 条评论串。",
                    )),
            );
        }
        if threads.is_empty() && detail.comments_error.is_some() {
            return out;
        }
        if threads.is_empty() {
            return out.child(
                div()
                    .py(px(12.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No comments on this artifact yet.", "这个产物还没有评论。")),
            );
        }

        let numbers = thread_numbers(threads);
        let open_threads = open_order(threads);
        let resolved_threads = resolved_order(threads);
        let unsent_count = open_threads
            .iter()
            .filter(|th| thread_has_unsent_owner_comment(th))
            .count();
        let active_tab = self.live_artifacts.comments_tab;
        let only_page = self.live_artifacts.comments_only_current_page;
        let supports_page_filter = matches!(
            &detail.content,
            ArtifactContent::Slides { .. }
                | ArtifactContent::Canvas(_)
                | ArtifactContent::Sheet { .. }
                | ArtifactContent::Diagram { .. }
        );

        if self.live_artifacts.repinning_thread_id.is_some() {
            out = out.child(notice_banner(
                "Location01Icon",
                t.tr("Repinning comment", "正在重新定位评论"),
                t.tr(
                    "Select a section, slide, canvas frame, or page element to pin this thread there.",
                    "点击左侧文档段落、幻灯片、画框或网页元素即可重新钉住该评论。",
                ),
                false,
                t,
                Some(
                    action_btn(
                        "live-art-repin-cancel",
                        Some("Cancel01Icon"),
                        t.tr("Cancel", "取消"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_artifacts.repinning_thread_id = None;
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
            ));
        }

        if !is_deleted
            && unsent_count > 0
            && self.resolve_live_artifact_session_idx(detail).is_some()
        {
            let label = if t.zh {
                format!("发送 {unsent_count} 条未发评论到会话")
            } else if unsent_count == 1 {
                "Send 1 unsent comment to session".to_owned()
            } else {
                format!("Send {unsent_count} unsent comments to session")
            };
            out = out.child(
                action_btn(
                    "live-art-comments-send-all",
                    Some("SentIcon"),
                    label,
                    true,
                    t,
                )
                .when(action_busy, |el| el.opacity(0.55))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send_live_comments_to_session(window, cx);
                })),
            );
        }

        out = out.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(6.0))
                .child(
                    seg_track(t)
                        .child(
                            seg_btn(
                                "live-art-comments-open-tab",
                                t.tr("Open", "未解决"),
                                Some(open_threads.len()),
                                active_tab == CommentsTab::Open,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.comments_tab = CommentsTab::Open;
                                cx.notify();
                            })),
                        )
                        .child(
                            seg_btn(
                                "live-art-comments-resolved-tab",
                                t.tr("Resolved", "已解决"),
                                Some(resolved_threads.len()),
                                active_tab == CommentsTab::Resolved,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.comments_tab = CommentsTab::Resolved;
                                cx.notify();
                            })),
                        ),
                )
                .when(supports_page_filter, |el| {
                    el.child(
                        chip_btn(
                            "live-art-comments-this-page",
                            t.tr("This page", "当前页"),
                            only_page,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_artifacts.comments_only_current_page =
                                !this.live_artifacts.comments_only_current_page;
                            cx.notify();
                        })),
                    )
                }),
        );

        let base_list = match active_tab {
            CommentsTab::Open => open_threads,
            CommentsTab::Resolved => resolved_threads,
        };
        let visible_threads: Vec<&CommentThread> = base_list
            .into_iter()
            .filter(|th| {
                !only_page
                    || thread_matches_current_page(
                        detail,
                        self.live_artifacts.selected_slide,
                        self.live_artifacts.selected_sheet,
                        self.live_artifacts.selected_canvas_page_id.as_deref(),
                        th,
                    )
            })
            .collect();

        if visible_threads.is_empty() {
            let empty_msg = if only_page {
                t.tr("No comments on this page/slide.", "当前页/画框暂无评论。")
            } else if active_tab == CommentsTab::Open {
                t.tr("No open comments.", "暂无未解决的评论。")
            } else {
                t.tr("No resolved comments.", "暂无已解决的评论。")
            };
            return out.child(
                div()
                    .py(px(12.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(empty_msg),
            );
        }

        let md_blocks = self
            .live_artifacts
            .markdown_cache
            .as_ref()
            .map(|c| c.blocks.as_slice());

        for (i, thread) in visible_threads.iter().enumerate() {
            let tid = thread.id.clone();
            let reply_tid = thread.id.clone();
            let locate_tid = thread.id.clone();
            let next_resolved = !thread.resolved;
            let replying_here =
                self.live_artifacts.reply_thread_id.as_deref() == Some(thread.id.as_str());
            let focused_here =
                self.live_artifacts.focused_thread_id.as_deref() == Some(thread.id.as_str());
            let pin_num = numbers.get(&thread.id).copied().unwrap_or(i + 1);
            let state = thread_state(thread, &detail.versions);
            let (state_bg, state_fg) = state.colors(t);
            let locatable = can_locate_thread(detail, md_blocks, thread);
            let anchor_header = match (&thread.anchor_page, thread.anchor_text.is_empty()) {
                (Some(page), false) => format!("{page} · “{}”", thread.anchor_text),
                (Some(page), true) => format!("v{} · {page}", thread.anchor_version),
                (None, false) => format!("“{}”", thread.anchor_text),
                (None, true) => format!("v{} · {}", thread.anchor_version, thread.anchor_path),
            };
            let mut card = col()
                .id((gpui::ElementId::from("artifact-comment"), thread.id.clone()))
                .when(focused_here, |c| {
                    c.anchor_scroll(self.live_artifacts.focused_comment_anchor.clone())
                })
                .p(px(10.0))
                .gap(px(6.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(if focused_here {
                    t.c("control-on")
                } else {
                    t.c("border-subtle")
                })
                .bg(if focused_here {
                    t.c("bg-selected")
                } else {
                    t.c("bg-app")
                })
                .child(
                    row()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(6.0))
                                .child(pill_badge(
                                    format!("#{pin_num}"),
                                    t.c("kind-document-tint"),
                                    t.c("kind-document"),
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-secondary"))
                                        .child(anchor_header),
                                ),
                        )
                        .child(pill_badge(state.label(t), state_bg, state_fg)),
                );

            for (msg_idx, msg) in thread.comments.iter().enumerate() {
                let who = if msg.by_agent {
                    t.tr("Agent", "智能体")
                } else {
                    t.tr("You", "你")
                };
                let can_delete_msg = !is_deleted
                    && !thread.resolved
                    && crate::artifacts_live::comments_ops::is_unsent_owner_comment(thread, msg);
                let del_msg_tid = thread.id.clone();
                let del_msg_n = msg.n;
                card = card.child(
                    col()
                        .gap(px(2.0))
                        .pt(px(4.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format!(
                                            "{who} · {}",
                                            format_relative_time(msg.created_at, now, t)
                                        )),
                                )
                                .when(can_delete_msg, |el| {
                                    el.child(
                                        chip_btn(
                                            ("live-art-del-msg", i * 64 + msg_idx),
                                            t.tr("Delete", "删除"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.delete_live_comment_message(
                                                    del_msg_tid.clone(),
                                                    del_msg_n,
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .line_height(px(17.0))
                                .text_color(t.c("text-primary"))
                                .child(msg.body.clone()),
                        ),
                );
            }

            if can_comment || replying_here {
                if replying_here && let Some(input) = &self.live_artifacts.reply_input {
                    card = card.child(
                        col()
                            .gap(px(6.0))
                            .pt(px(6.0))
                            .child(
                                row()
                                    .h(px(30.0))
                                    .px(px(8.0))
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .bg(t.c("bg-surface"))
                                    .child(
                                        Input::new(input)
                                            .readonly(action_busy)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .w_full()
                                            .text_size(px(12.0))
                                            .text_color(t.c("text-primary"))
                                            .px_0()
                                            .py_0(),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(
                                        action_btn(
                                            ("live-art-reply-send", i),
                                            Some("Tick02Icon"),
                                            if action_busy {
                                                t.tr("Sending…", "发送中…")
                                            } else {
                                                t.tr("Reply", "回复")
                                            },
                                            true,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.submit_live_artifact_reply(cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        action_btn(
                                            ("live-art-reply-cancel", i),
                                            Some("Cancel01Icon"),
                                            t.tr("Cancel", "取消"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if this.live_artifacts.is_action_busy() {
                                                    return;
                                                }
                                                this.live_artifacts.reply_thread_id = None;
                                                this.live_artifacts.reply_input = None;
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            ),
                    );
                } else {
                    let repin_tid = thread.id.clone();
                    let delete_thread_copy = (*thread).clone();
                    let needs_repin = thread.anchor_missing;
                    card = card.child(
                        row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .pt(px(4.0))
                            .when(locatable, |el| {
                                el.child(
                                    chip_btn(
                                        ("live-art-locate", i),
                                        t.tr("Locate", "定位"),
                                        focused_here,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.locate_live_artifact_thread(&locate_tid, cx);
                                        },
                                    )),
                                )
                            })
                            .when(needs_repin, |el| {
                                el.child(
                                    chip_btn(
                                        ("live-art-repin-btn", i),
                                        t.tr("Repin", "重新定位"),
                                        self.live_artifacts.repinning_thread_id.as_deref()
                                            == Some(repin_tid.as_str()),
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.start_live_comment_repin(repin_tid.clone(), cx);
                                        },
                                    )),
                                )
                            })
                            .child(
                                chip_btn(
                                    ("live-art-reply-open", i),
                                    t.tr("Reply", "回复"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.start_live_artifact_reply(
                                            reply_tid.clone(),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                chip_btn(
                                    ("live-art-resolve", i),
                                    if thread.resolved {
                                        t.tr("Reopen", "重新打开")
                                    } else {
                                        t.tr("Resolve", "解决")
                                    },
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.toggle_live_artifact_resolve(
                                            tid.clone(),
                                            next_resolved,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                chip_btn(
                                    ("live-art-del-thread", i),
                                    t.tr("Delete", "删除"),
                                    false,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.request_live_delete_comment(&delete_thread_copy, cx);
                                    },
                                )),
                            ),
                    );
                }
            } else if locatable {
                card = card.child(
                    row().pt(px(4.0)).child(
                        chip_btn(
                            ("live-art-locate-del", i),
                            t.tr("Locate", "定位"),
                            focused_here,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.locate_live_artifact_thread(&locate_tid, cx);
                        })),
                    ),
                );
            }
            out = out.child(card);
        }
        out
    }

    fn render_live_files_tab(&self, detail: &ArtifactDetail, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let mut out = col().gap(px(6.0));
        if detail.files_truncated {
            out = out.child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("settings-warn-ink"))
                    .child(t.tr("Showing first 64 files.", "仅展示前 64 个文件。")),
            );
        }
        if detail.files.is_empty() {
            return out.child(
                div()
                    .py(px(12.0))
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("No files listed.", "暂无文件清单。")),
            );
        }
        for (idx, file) in detail.files.iter().enumerate() {
            let is_img = is_artifact_image_path(&file.path);
            let img_entry = is_img
                .then(|| self.live_artifacts.images.entry(&file.path))
                .flatten();
            let path_for_click = file.path.clone();

            let mut file_col = col()
                .w_full()
                .min_w_0()
                .gap(px(6.0))
                .py(px(6.0))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-primary"))
                                        .child(file.path.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(file.mime_type.clone()),
                                ),
                        )
                        .child(
                            row()
                                .flex_none()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format_bytes_short(file.size)),
                                )
                                .when(is_img, |el| match img_entry {
                                    Some(ImageEntry::Ready(_)) => el.child(
                                        chip_btn(
                                            ("live-art-file-img-open", idx),
                                            t.tr("View", "查看"),
                                            true,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_live_artifact_image_lightbox(
                                                    &path_for_click,
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        ),
                                    ),
                                    Some(ImageEntry::Loading) => el.child(pill_badge(
                                        t.tr("Loading…", "加载中…"),
                                        t.c("bg-subtle"),
                                        t.c("text-tertiary"),
                                    )),
                                    Some(ImageEntry::TooLarge { .. }) => el.child(pill_badge(
                                        t.tr("Too large", "超限"),
                                        t.c("settings-warn-bg"),
                                        t.c("settings-warn-ink"),
                                    )),
                                    Some(ImageEntry::Animated { .. }) => el.child(pill_badge(
                                        t.tr("Animated", "动图"),
                                        t.c("bg-subtle"),
                                        t.c("text-tertiary"),
                                    )),
                                    Some(ImageEntry::Unsupported { .. }) => el.child(pill_badge(
                                        t.tr("Unsupported", "不支持"),
                                        t.c("danger-tint"),
                                        t.c("danger"),
                                    )),
                                    Some(ImageEntry::Error(_)) => el.child(
                                        chip_btn(
                                            ("live-art-file-img-retry", idx),
                                            t.tr("Retry", "重试"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.retry_live_artifact_image(
                                                    path_for_click.clone(),
                                                    cx,
                                                );
                                            }),
                                        ),
                                    ),
                                    None => el.child(
                                        chip_btn(
                                            ("live-art-file-img-load", idx),
                                            t.tr("Preview", "预览"),
                                            false,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.request_live_artifact_image(
                                                    path_for_click.clone(),
                                                    cx,
                                                );
                                            }),
                                        ),
                                    ),
                                }),
                        ),
                );
            if is_img && matches!(img_entry, Some(ImageEntry::Ready(_))) {
                file_col = file_col.child(self.render_live_image_box(
                    "live-art-file-img-box",
                    idx,
                    &file.path,
                    None,
                    160.0,
                    cx,
                ));
            }
            out = out.child(file_col);
        }
        out
    }
}
