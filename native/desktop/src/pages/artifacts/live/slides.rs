//! Native Slides reader with aspect framing, directory/grid jump, keyboard navigation,
//! and focused presentation mode (respecting light/dark themes and IME/input focus hygiene).
use gpui::{
    Div, Entity, FocusHandle, Focusable as _, FontWeight, KeyDownEvent, div, prelude::*, px,
};
use gpui_component::input::InputState;

use crate::{
    Page, Workbench,
    artifacts_live::{ArtifactContent, ArtifactDetail, CommentTarget, Slide},
    pages::kit::{action_btn, chip_btn, empty_card, pill_badge, surface_card},
    ui::{Theme, col, row},
};

fn aspect_ratio(aspect: Option<&str>) -> f32 {
    match aspect {
        Some("4:3") => 4.0 / 3.0,
        _ => 16.0 / 9.0,
    }
}

fn slide_short_title(slide: &Slide, t: Theme) -> String {
    if let Some(title) = slide
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if title.chars().count() > 26 {
            let short: String = title.chars().take(26).collect();
            return format!("{}. {short}…", slide.index);
        }
        return format!("{}. {title}", slide.index);
    }
    if t.zh {
        format!("第 {} 页", slide.index)
    } else {
        format!("Slide {}", slide.index)
    }
}

fn render_slide_card(
    slide: &Slide,
    total: usize,
    aspect: Option<&str>,
    stage_w: f32,
    presenting: bool,
    t: Theme,
) -> Div {
    let ratio = aspect_ratio(aspect);
    let min_h = (stage_w / ratio).clamp(
        if presenting { 320.0 } else { 220.0 },
        if presenting { 540.0 } else { 400.0 },
    );
    let pad = if presenting { 28.0 } else { 20.0 };
    let title_sz = if presenting { 23.0 } else { 18.0 };
    let body_sz = if presenting { 15.0 } else { 13.5 };
    let body_lh = if presenting { 23.0 } else { 20.0 };

    let mut card = surface_card(t)
        .w_full()
        .min_w_0()
        .min_h(px(min_h))
        .p(px(pad))
        .gap(px(if presenting { 14.0 } else { 12.0 }))
        .bg(t.c("bg-surface"));

    let mut badges = row().flex_wrap().gap(px(6.0)).child(pill_badge(
        format!("{} / {}", slide.index, total),
        t.c("kind-slides-tint"),
        t.c("kind-slides"),
    ));
    if let Some(asp) = aspect {
        badges = badges.child(pill_badge(
            asp.to_owned(),
            t.c("bg-subtle"),
            t.c("text-secondary"),
        ));
    }

    card = card.child(
        row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(badges)
            .child(pill_badge(
                slide.layout.clone(),
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            )),
    );

    if let Some(title) = &slide.title {
        card = card.child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(title_sz))
                .line_height(px(title_sz + 8.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(title.clone()),
        );
    }
    if let Some(sub) = &slide.subtitle {
        card = card.child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(body_sz))
                .line_height(px(body_lh))
                .text_color(t.c("text-secondary"))
                .child(sub.clone()),
        );
    }
    if let Some(quote) = &slide.quote {
        card = card.child(
            col()
                .w_full()
                .min_w_0()
                .pl(px(12.0))
                .py(px(6.0))
                .border_l_2()
                .border_color(t.c("kind-slides"))
                .gap(px(4.0))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(body_sz + 1.5))
                        .line_height(px(body_lh + 3.0))
                        .text_color(t.c("text-primary"))
                        .child(format!("“{quote}”")),
                )
                .when_some(slide.attribution.clone(), |el, attr| {
                    el.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-tertiary"))
                            .child(format!("— {attr}")),
                    )
                }),
        );
    }
    if !slide.stats.is_empty() {
        let mut stats_row = row().w_full().flex_wrap().gap(px(10.0));
        for stat in &slide.stats {
            stats_row = stats_row.child(
                col()
                    .min_w(px(110.0))
                    .p(px(10.0))
                    .gap(px(2.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-subtle"))
                    .child(
                        div()
                            .text_size(px(if presenting { 22.0 } else { 18.0 }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(stat.value.clone()),
                    )
                    .when_some(stat.label.clone(), |el, label| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(label),
                        )
                    }),
            );
        }
        card = card.child(stats_row);
    }
    if !slide.bullets.is_empty() {
        let mut list = col().w_full().min_w_0().gap(px(6.0));
        for bullet in &slide.bullets {
            list = list.child(
                div()
                    .w_full()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(body_sz))
                    .line_height(px(body_lh))
                    .text_color(t.c("text-primary"))
                    .child(format!("• {bullet}")),
            );
        }
        card = card.child(list);
    }
    if !slide.columns.is_empty() || !slide.rows.is_empty() {
        let mut tbl = col()
            .w_full()
            .min_w_0()
            .rounded(px(8.0))
            .border_1()
            .border_color(t.c("border-subtle"))
            .overflow_hidden();
        if !slide.columns.is_empty() {
            let mut hdr = row()
                .bg(t.c("bg-subtle"))
                .px(px(8.0))
                .py(px(6.0))
                .gap(px(8.0));
            for c in &slide.columns {
                hdr = hdr.child(
                    div()
                        .flex_1()
                        .min_w(px(56.0))
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(c.clone()),
                );
            }
            tbl = tbl.child(hdr);
        }
        for r in &slide.rows {
            let mut line = row()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .px(px(8.0))
                .py(px(5.0))
                .gap(px(8.0));
            for cell in r {
                line = line.child(
                    div()
                        .flex_1()
                        .min_w(px(56.0))
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(cell.clone()),
                );
            }
            tbl = tbl.child(line);
        }
        card = card.child(tbl);
    }
    if !presenting && let Some(notes) = &slide.notes {
        card = card.child(
            col()
                .w_full()
                .min_w_0()
                .mt(px(4.0))
                .pt(px(10.0))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .gap(px(3.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Speaker notes", "演讲备注")),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(t.c("text-secondary"))
                        .child(notes.clone()),
                ),
        );
    }
    card
}

impl Workbench {
    fn ensure_live_slides_focus(&mut self, cx: &mut gpui::Context<Self>) -> FocusHandle {
        self.live_artifacts
            .slides_focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    fn focus_live_slides(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        let focus = self.ensure_live_slides_focus(cx);
        window.focus(&focus, cx);
    }

    fn slides_text_input_focused(&self, window: &gpui::Window, cx: &gpui::Context<Self>) -> bool {
        let is_focused = |inp: &Entity<InputState>| {
            let state = inp.read(cx);
            state.focus_handle(cx).is_focused(window) || state.is_composing()
        };
        self.live_artifacts
            .renaming
            .as_ref()
            .is_some_and(|d| is_focused(&d.input))
            || self
                .live_artifacts
                .new_comment
                .as_ref()
                .is_some_and(|d| is_focused(&d.input))
            || self
                .live_artifacts
                .reply_input
                .as_ref()
                .is_some_and(is_focused)
            || self
                .live_artifacts
                .saving_to_project
                .as_ref()
                .is_some_and(|d| is_focused(&d.input))
            || self
                .live_artifacts
                .search_input
                .as_ref()
                .is_some_and(is_focused)
    }

    fn handle_live_slides_key(
        &mut self,
        event: &KeyDownEvent,
        slide_count: usize,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let key = &event.keystroke;
        let m = key.modifiers;
        let slides_focused = self
            .live_artifacts
            .slides_focus
            .as_ref()
            .is_some_and(|f| f.is_focused(window) || f.contains_focused(window, cx));
        if self.page != Page::Artifacts
            || slide_count == 0
            || !slides_focused
            || key.is_ime_in_progress()
            || m.control
            || m.alt
            || m.platform
            || m.shift
            || self.slides_text_input_focused(window, cx)
        {
            return;
        }
        let max_idx = slide_count.saturating_sub(1);
        let handled = match key.key.as_str() {
            "left" | "up" | "pageup" => {
                self.live_artifacts.selected_slide =
                    self.live_artifacts.selected_slide.saturating_sub(1);
                true
            }
            "right" | "down" | "pagedown" | "space" => {
                self.live_artifacts.selected_slide =
                    (self.live_artifacts.selected_slide + 1).min(max_idx);
                true
            }
            "home" => {
                self.live_artifacts.selected_slide = 0;
                true
            }
            "end" => {
                self.live_artifacts.selected_slide = max_idx;
                true
            }
            "g" => {
                self.live_artifacts.slides_grid = !self.live_artifacts.slides_grid;
                true
            }
            "escape" => {
                if self.live_artifacts.slides_grid {
                    self.live_artifacts.slides_grid = false;
                    true
                } else if self.live_artifacts.slides_presenting {
                    self.live_artifacts.slides_presenting = false;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if handled {
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn render_slides_grid(
        &self,
        slides: &[Slide],
        active: usize,
        stage_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let gap = 10.0_f32;
        let cols = ((stage_w + gap) / (190.0 + gap)).floor().clamp(1.0, 4.0) as usize;
        let card_w = ((stage_w - gap * (cols.saturating_sub(1) as f32)) / (cols as f32))
            .floor()
            .max(140.0);

        let mut rows = col().w_full().min_w_0().gap(px(gap));
        for (row_idx, chunk) in slides.chunks(cols).enumerate() {
            let mut line = row().w_full().min_w_0().gap(px(gap));
            for (offset, slide) in chunk.iter().enumerate() {
                let idx = row_idx * cols + offset;
                let selected = idx == active;
                let summary = slide
                    .subtitle
                    .as_deref()
                    .or_else(|| slide.bullets.first().map(String::as_str))
                    .or(slide.quote.as_deref())
                    .unwrap_or("");
                line = line.child(
                    col()
                        .id(("live-slide-grid-item", idx))
                        .w(px(card_w))
                        .min_h(px(108.0))
                        .p(px(12.0))
                        .gap(px(6.0))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(if selected {
                            t.c("kind-slides")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if selected {
                            t.c("kind-slides-tint")
                        } else {
                            t.c("bg-surface")
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.live_artifacts.selected_slide = idx;
                            this.live_artifacts.slides_grid = false;
                            this.focus_live_slides(window, cx);
                            cx.notify();
                        }))
                        .child(
                            row()
                                .justify_between()
                                .gap(px(6.0))
                                .child(pill_badge(
                                    format!("#{}", slide.index),
                                    if selected {
                                        t.c("bg-surface")
                                    } else {
                                        t.c("bg-subtle")
                                    },
                                    t.c("kind-slides"),
                                ))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(10.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(slide.layout.clone()),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(slide_short_title(slide, t)),
                        )
                        .when(!summary.is_empty(), |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-secondary"))
                                    .child(summary.to_owned()),
                            )
                        }),
                );
            }
            rows = rows.child(line);
        }
        rows
    }

    pub(super) fn render_live_slides_reader(
        &mut self,
        detail: &ArtifactDetail,
        reader_w: f32,
        can_comment: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let ArtifactContent::Slides {
            deck_title,
            aspect,
            total_slides,
            truncated,
            slides,
        } = &detail.content
        else {
            return col();
        };

        if slides.is_empty() {
            return col().w_full().min_w_0().child(empty_card(
                "Presentation01Icon",
                t.tr("No slides in this version", "该版本暂无幻灯片"),
                t.tr(
                    "The slides file contains zero slides.",
                    "幻灯片文件中没有页面。",
                ),
                t,
            ));
        }

        let focus = self.ensure_live_slides_focus(cx);
        let slide_count = slides.len();
        let active = self.live_artifacts.selected_slide.min(slide_count - 1);
        let active_slide = &slides[active];
        let grid_open = self.live_artifacts.slides_grid;
        let slide_target = CommentTarget::Page {
            number: active_slide.index,
            name: active_slide.title.clone(),
            text: active_slide.title.clone().unwrap_or_default(),
        };

        let mut heading = row().flex_wrap().gap(px(6.0)).child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-secondary"))
                .child(format!(
                    "{}{}",
                    deck_title.as_deref().unwrap_or(""),
                    if *truncated {
                        t.tr(" (truncated)", "（已截断）")
                    } else {
                        ""
                    }
                )),
        );
        if let Some(asp) = aspect.as_deref() {
            heading = heading.child(pill_badge(
                asp.to_owned(),
                t.c("bg-subtle"),
                t.c("text-tertiary"),
            ));
        }

        let nav = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .justify_between()
            .gap(px(8.0))
            .child(heading)
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            "live-slide-grid-toggle",
                            Some("GridViewIcon"),
                            if grid_open {
                                t.tr("Single slide", "单页视图")
                            } else {
                                t.tr("Grid", "总览")
                            },
                            grid_open,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_artifacts.slides_grid = !this.live_artifacts.slides_grid;
                            this.focus_live_slides(window, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "live-slide-present",
                            Some("PlayIcon"),
                            t.tr("Present", "演示"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_artifacts.slides_presenting = true;
                            this.live_artifacts.slides_grid = false;
                            this.focus_live_slides(window, cx);
                            cx.notify();
                        })),
                    )
                    .when(can_comment, |el| {
                        el.child(
                            action_btn(
                                "live-slide-comment",
                                Some("Comment01Icon"),
                                t.tr("Comment on slide", "评论本页"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.start_live_artifact_comment(
                                        slide_target.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    })
                    .child(
                        action_btn(
                            "live-slide-prev",
                            Some("ArrowLeft01Icon"),
                            t.tr("Prev", "上一页"),
                            false,
                            t,
                        )
                        .when(active == 0, |el| el.opacity(0.45))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.live_artifacts.selected_slide > 0 {
                                this.live_artifacts.selected_slide -= 1;
                            }
                            this.focus_live_slides(window, cx);
                            cx.notify();
                        })),
                    )
                    .child(pill_badge(
                        format!("{} / {}", active + 1, slide_count),
                        t.c("bg-subtle"),
                        t.c("text-primary"),
                    ))
                    .child(
                        action_btn(
                            "live-slide-next",
                            Some("ArrowRight01Icon"),
                            t.tr("Next", "下一页"),
                            false,
                            t,
                        )
                        .when(active + 1 >= slide_count, |el| el.opacity(0.45))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let max_idx = slide_count.saturating_sub(1);
                                if this.live_artifacts.selected_slide < max_idx {
                                    this.live_artifacts.selected_slide += 1;
                                }
                                this.focus_live_slides(window, cx);
                                cx.notify();
                            },
                        )),
                    ),
            );

        let mut body = col()
            .id("live-slides-reader")
            .track_focus(&focus)
            .w_full()
            .min_w_0()
            .gap(px(12.0))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.handle_live_slides_key(event, slide_count, window, cx);
            }))
            .child(nav);

        if grid_open {
            body = body.child(self.render_slides_grid(slides, active, reader_w, cx));
        } else {
            if slide_count > 1 {
                let mut outline = row().w_full().min_w_0().flex_wrap().gap(px(6.0));
                for (i, slide) in slides.iter().enumerate() {
                    outline = outline.child(
                        chip_btn(
                            ("live-slide-outline", i),
                            slide_short_title(slide, t),
                            i == active,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.live_artifacts.selected_slide = i;
                                this.focus_live_slides(window, cx);
                                cx.notify();
                            },
                        )),
                    );
                }
                body = body.child(outline);
            }
            body = body.child(
                div()
                    .id("live-slide-reader-stage")
                    .w_full()
                    .min_w_0()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.focus_live_slides(window, cx);
                    }))
                    .child(render_slide_card(
                        active_slide,
                        *total_slides,
                        aspect.as_deref(),
                        reader_w,
                        false,
                        t,
                    )),
            );
        }

        col().w_full().min_w_0().child(body)
    }

    pub(super) fn render_live_slides_presentation(
        &mut self,
        detail: &ArtifactDetail,
        inner_w: f32,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let ArtifactContent::Slides {
            deck_title,
            aspect,
            total_slides,
            slides,
            ..
        } = &detail.content
        else {
            return col();
        };
        if slides.is_empty() {
            return col();
        }

        let focus = self.ensure_live_slides_focus(cx);
        let slide_count = slides.len();
        let active = self.live_artifacts.selected_slide.min(slide_count - 1);
        let active_slide = &slides[active];
        let grid_open = self.live_artifacts.slides_grid;
        let stage_w = inner_w.min(960.0);

        let title = deck_title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&detail.title)
            .to_owned();

        let top_bar = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(title),
                    )
                    .child(pill_badge(
                        format!("{} / {}", active + 1, slide_count),
                        t.c("kind-slides-tint"),
                        t.c("kind-slides"),
                    ))
                    .when_some(aspect.clone(), |el, asp| {
                        el.child(pill_badge(asp, t.c("bg-subtle"), t.c("text-tertiary")))
                    }),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            "live-present-grid",
                            Some("GridViewIcon"),
                            if grid_open {
                                t.tr("Back to slide", "回到当前页")
                            } else {
                                t.tr("All slides (G)", "全部页面 (G)")
                            },
                            grid_open,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_artifacts.slides_grid = !this.live_artifacts.slides_grid;
                            this.focus_live_slides(window, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "live-present-exit",
                            Some("Cancel01Icon"),
                            t.tr("Exit (Esc)", "退出演示 (Esc)"),
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.live_artifacts.slides_presenting = false;
                            this.live_artifacts.slides_grid = false;
                            this.focus_live_slides(window, cx);
                            cx.notify();
                        })),
                    ),
            );

        let stage_inner = if grid_open {
            self.render_slides_grid(slides, active, stage_w, cx)
        } else {
            col()
                .w_full()
                .max_w(px(stage_w))
                .mx_auto()
                .child(render_slide_card(
                    active_slide,
                    *total_slides,
                    aspect.as_deref(),
                    stage_w,
                    true,
                    t,
                ))
        };

        let bottom_bar = row()
            .w_full()
            .min_w_0()
            .flex_wrap()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr(
                        "Keys: ← / → navigate · Home / End · G grid · Esc exit",
                        "快捷键：← / → 翻页 · Home / End · G 总览 · Esc 退出",
                    )),
            )
            .child(
                row()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            "live-present-prev",
                            Some("ArrowLeft01Icon"),
                            t.tr("Prev", "上一页"),
                            false,
                            t,
                        )
                        .when(active == 0, |el| el.opacity(0.45))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.live_artifacts.selected_slide > 0 {
                                this.live_artifacts.selected_slide -= 1;
                            }
                            this.focus_live_slides(window, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "live-present-next",
                            Some("ArrowRight01Icon"),
                            t.tr("Next", "下一页"),
                            false,
                            t,
                        )
                        .when(active + 1 >= slide_count, |el| el.opacity(0.45))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let max_idx = slide_count.saturating_sub(1);
                                if this.live_artifacts.selected_slide < max_idx {
                                    this.live_artifacts.selected_slide += 1;
                                }
                                this.focus_live_slides(window, cx);
                                cx.notify();
                            },
                        )),
                    ),
            );

        let stage = col()
            .id("live-slides-present")
            .track_focus(&focus)
            .w_full()
            .min_w_0()
            .gap(px(16.0))
            .p(px(16.0))
            .rounded(px(14.0))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-subtle"))
            .on_click(cx.listener(|this, _, window, cx| {
                this.focus_live_slides(window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.handle_live_slides_key(event, slide_count, window, cx);
            }))
            .child(top_bar)
            .child(stage_inner)
            .child(bottom_bar);

        col().w_full().min_w_0().child(stage)
    }
}
