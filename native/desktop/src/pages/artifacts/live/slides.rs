//! Native Slides reader with aspect framing, directory/grid jump, keyboard navigation,
//! and focused presentation mode (respecting light/dark themes and IME/input focus hygiene).
use gpui::{
    Div, Entity, FocusHandle, Focusable as _, FontWeight, KeyDownEvent, div, prelude::*, px,
};
use gpui_component::input::{InputState, TextareaState};
use serde_json::json;

use crate::{
    Page, Workbench,
    artifacts_live::{
        ArtifactContent, ArtifactDetail, CommentTarget, Slide, SlideColumn,
        annotations::{match_slide_index, thread_numbers},
        frame::InlineMode,
    },
    pages::kit::{action_btn, chip_btn, empty_card, pill_badge, surface_card},
    ui::{Theme, col, icon, row},
};

use super::images::{ImageBoxSpec, ImageStore};

pub(super) struct SlideCardOpts<'a> {
    pub(super) total: usize,
    pub(super) aspect: Option<&'a str>,
    pub(super) stage_w: f32,
    pub(super) presenting: bool,
    pub(super) show_notes: bool,
    pub(super) slide_pins: &'a [(String, usize)],
    pub(super) image_store: ImageStore,
}

fn aspect_ratio(aspect: Option<&str>) -> f32 {
    match aspect {
        Some("4:3") => 4.0 / 3.0,
        _ => 16.0 / 9.0,
    }
}

pub(super) fn slide_short_title(slide: &Slide, t: Theme) -> String {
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

fn render_slide_column(column: &SlideColumn, body_sz: f32, body_lh: f32, t: Theme) -> Div {
    let mut box_col = col()
        .flex_1()
        .min_w(px(140.0))
        .p(px(12.0))
        .gap(px(6.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-app"));
    if let Some(heading) = &column.heading {
        box_col = box_col.child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(body_sz))
                .line_height(px(body_lh))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(heading.clone()),
        );
    }
    if let Some(text) = &column.text {
        box_col = box_col.child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(body_sz - 0.5))
                .line_height(px(body_lh - 1.0))
                .text_color(t.c("text-secondary"))
                .child(text.clone()),
        );
    }
    for bullet in &column.bullets {
        box_col = box_col.child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(body_sz - 0.5))
                .line_height(px(body_lh - 1.0))
                .text_color(t.c("text-primary"))
                .child(format!("• {bullet}")),
        );
    }
    box_col
}

impl Workbench {
    pub(super) fn render_slide_card(
        &self,
        slide: &Slide,
        opts: SlideCardOpts<'_>,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let SlideCardOpts {
            total,
            aspect,
            stage_w,
            presenting,
            show_notes,
            slide_pins,
            image_store,
        } = opts;
        let t = self.theme;
        let compact = !presenting && stage_w < 460.0;
        let ratio = aspect_ratio(aspect);
        let min_h = (stage_w / ratio).clamp(
            if presenting {
                320.0
            } else if compact {
                176.0
            } else {
                220.0
            },
            if presenting {
                540.0
            } else if compact {
                300.0
            } else {
                400.0
            },
        );
        let pad = if presenting {
            28.0
        } else if compact {
            14.0
        } else {
            20.0
        };
        let title_sz = if presenting {
            23.0
        } else if compact {
            15.5
        } else {
            18.0
        };
        let body_sz = if presenting {
            15.0
        } else if compact {
            12.5
        } else {
            13.5
        };
        let body_lh = if presenting {
            23.0
        } else if compact {
            18.5
        } else {
            20.0
        };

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
        if !presenting && !slide_pins.is_empty() {
            for (pin_idx, (tid, num)) in slide_pins.iter().take(6).enumerate() {
                let target_tid = tid.clone();
                let focused =
                    self.live_artifacts.focused_thread_id.as_deref() == Some(tid.as_str());
                badges = badges.child(
                    chip_btn(
                        ("live-slide-pin", slide.index * 16 + pin_idx),
                        format!("#{num}"),
                        focused,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.locate_live_artifact_thread(&target_tid, cx);
                    })),
                );
            }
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
        if slide.left_column.is_some() || slide.right_column.is_some() {
            let mut cols_row = row()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .items_stretch()
                .gap(px(10.0));
            if let Some(left) = &slide.left_column {
                cols_row = cols_row.child(render_slide_column(left, body_sz, body_lh, t));
            }
            if let Some(right) = &slide.right_column {
                cols_row = cols_row.child(render_slide_column(right, body_sz, body_lh, t));
            }
            card = card.child(cols_row);
        } else if !slide.bullets.is_empty() {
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
        let img_prefix = match image_store {
            ImageStore::FullPage => "live-slide-img",
            ImageStore::DeckPane => "live-deck-slide-img",
        };
        if !slide.images.is_empty() {
            let max_h = if presenting {
                360.0
            } else if compact {
                190.0
            } else {
                260.0
            };
            for (img_idx, img) in slide.images.iter().enumerate() {
                card = card.child(self.render_live_image_box_with(
                    ImageBoxSpec {
                        id_prefix: img_prefix,
                        index: slide.index * 16 + img_idx,
                        path: &img.path,
                        alt: img.alt.as_deref(),
                        max_h,
                        store: image_store,
                    },
                    cx,
                ));
            }
        } else if let Some(path) = slide.image.as_deref() {
            let max_h = if presenting {
                360.0
            } else if compact {
                190.0
            } else {
                260.0
            };
            card = card.child(self.render_live_image_box_with(
                ImageBoxSpec {
                    id_prefix: img_prefix,
                    index: slide.index * 16,
                    path,
                    alt: slide.image_alt.as_deref(),
                    max_h,
                    store: image_store,
                },
                cx,
            ));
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
        if !presenting
            && show_notes
            && let Some(notes) = &slide.notes
        {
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
                        row()
                            .gap(px(5.0))
                            .child(icon("Note01Icon", 12.0, t.c("text-tertiary")))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Speaker notes", "演讲备注")),
                            ),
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
        let is_area_focused = |inp: &Entity<TextareaState>| {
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
            || self.live_artifacts.slide_edit.as_ref().is_some_and(|d| {
                is_focused(&d.title_input)
                    || is_focused(&d.subtitle_input)
                    || is_area_focused(&d.bullets_input)
                    || is_area_focused(&d.notes_input)
            })
    }

    pub(super) fn present_live_slides(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.live_artifacts.viewer.menu = None;
        if self.live_artifacts.is_action_busy()
            || self.live_artifacts.is_detail_loading()
            || self.artifact_navigation_blocked(cx)
        {
            cx.notify();
            return;
        }
        self.artifact_mode(InlineMode::View, window, cx);
        self.live_artifacts.slides_presenting = true;
        self.live_artifacts.slides_grid = false;
        self.focus_live_slides(window, cx);
        cx.notify();
    }

    fn select_live_slide(
        &mut self,
        index: usize,
        close_grid: bool,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let editing = self.live_artifacts.viewer.mode == InlineMode::Edit;
        if self.live_artifacts.is_action_busy() || (editing && self.artifact_navigation_blocked(cx))
        {
            return;
        }
        let changed = self.live_artifacts.selected_slide != index;
        self.live_artifacts.selected_slide = index;
        if close_grid {
            self.live_artifacts.slides_grid = false;
        }
        if editing
            && !self.live_artifacts.slides_grid
            && (changed || self.live_artifacts.slide_edit.is_none())
        {
            self.start_live_slide_edit(index, window, cx);
        }
        if changed {
            self.keep_live_artifact_position(
                json!({ "kind": "slide", "number": index + 1, "slug": null }),
                None,
                cx,
            );
        }
        self.focus_live_slides(window, cx);
        cx.notify();
    }

    fn toggle_live_slide_grid(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        if self.live_artifacts.slides_grid {
            self.select_live_slide(self.live_artifacts.selected_slide, true, window, cx);
        } else if !self.live_artifacts.is_action_busy()
            && (self.live_artifacts.slide_edit.is_none() || !self.artifact_navigation_blocked(cx))
        {
            self.live_artifacts.slide_edit = None;
            self.live_artifacts.slides_grid = true;
            self.focus_live_slides(window, cx);
            cx.notify();
        }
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
        let current = self.live_artifacts.selected_slide;
        let destination = match key.key.as_str() {
            "left" | "up" | "pageup" => Some(current.saturating_sub(1)),
            "right" | "down" | "pagedown" | "space" => Some((current + 1).min(max_idx)),
            "home" => Some(0),
            "end" => Some(max_idx),
            _ => None,
        };
        let handled = match key.key.as_str() {
            _ if destination.is_some() => {
                self.select_live_slide(destination.unwrap_or(current), false, window, cx);
                true
            }
            "g" => {
                self.toggle_live_slide_grid(window, cx);
                true
            }
            "escape" => {
                if self.live_artifacts.slides_grid {
                    self.toggle_live_slide_grid(window, cx);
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
        open_counts: &[usize],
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
                let comment_count = open_counts.get(idx).copied().unwrap_or(0);
                let has_img = slide.image.is_some() || !slide.images.is_empty();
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
                            this.select_live_slide(idx, true, window, cx);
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
                                    row()
                                        .gap(px(4.0))
                                        .when(has_img, |el| {
                                            el.child(icon(
                                                "Image01Icon",
                                                11.0,
                                                t.c("text-tertiary"),
                                            ))
                                        })
                                        .when(comment_count > 0, |el| {
                                            el.child(pill_badge(
                                                comment_count.to_string(),
                                                t.c("kind-document-tint"),
                                                t.c("kind-document"),
                                            ))
                                        })
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(10.5))
                                                .text_color(t.c("text-tertiary"))
                                                .child(slide.layout.clone()),
                                        ),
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
            raw_json,
        } = &detail.content
        else {
            return col();
        };
        let can_edit_slides = detail.can_edit() && raw_json.is_some();
        let editing = self.live_artifacts.viewer.mode == InlineMode::Edit;
        let repinning = self.live_artifacts.repinning_thread_id.is_some();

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
        // Preload active slide images lazily (bounded to 2 per slide).
        let preload_paths: Vec<String> = if !active_slide.images.is_empty() {
            active_slide
                .images
                .iter()
                .take(2)
                .map(|i| i.path.clone())
                .collect()
        } else {
            active_slide.image.iter().cloned().collect()
        };
        for path in preload_paths {
            if self.live_artifacts.images.entry(&path).is_none() {
                self.request_live_artifact_image(path, cx);
            }
        }
        let mut open_counts = vec![0_usize; slide_count];
        let mut active_pins: Vec<(String, usize)> = Vec::new();
        if let Some(threads) = &detail.comments {
            let nums = thread_numbers(threads);
            for thread in threads.iter().filter(|th| !th.resolved) {
                if let Some(sidx) = match_slide_index(slides, thread) {
                    open_counts[sidx] += 1;
                    if sidx == active
                        && let Some(&n) = nums.get(&thread.id)
                    {
                        active_pins.push((thread.id.clone(), n));
                    }
                }
            }
        }
        let grid_open = self.live_artifacts.slides_grid;
        let show_notes = !self.live_artifacts.slides_notes_hidden;
        let has_notes = active_slide.notes.is_some();
        let slide_target = CommentTarget::Page {
            number: active_slide.index,
            name: active_slide.title.clone(),
            text: active_slide.title.clone().unwrap_or_default(),
            page_file: None,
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
                            this.toggle_live_slide_grid(window, cx);
                        })),
                    )
                    .when(has_notes && !grid_open, |el| {
                        el.child(
                            action_btn(
                                "live-slide-notes-toggle",
                                Some("Note01Icon"),
                                if show_notes {
                                    t.tr("Hide notes", "隐藏备注")
                                } else {
                                    t.tr("Notes", "显示备注")
                                },
                                show_notes,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_artifacts.slides_notes_hidden =
                                    !this.live_artifacts.slides_notes_hidden;
                                cx.notify();
                            })),
                        )
                    })
                    .when(!editing, |el| {
                        el.child(
                            action_btn(
                                "live-slide-present",
                                Some("PlayIcon"),
                                t.tr("Present", "演示"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.present_live_slides(window, cx);
                                },
                            )),
                        )
                    })
                    .when(can_edit_slides && !grid_open && !editing, |el| {
                        el.child(
                            action_btn(
                                "live-slide-edit-open",
                                Some("PencilEdit02Icon"),
                                t.tr("Edit slide", "编辑本页"),
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.artifact_mode(InlineMode::Edit, window, cx);
                                },
                            )),
                        )
                    })
                    .when(can_edit_slides && !grid_open && editing, |el| {
                        el.child(
                            chip_btn("live-slide-add", t.tr("+ Slide", "+ 新建页"), false, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.mutate_live_slides_structure("add", active, cx);
                                })),
                        )
                        .child(
                            chip_btn("live-slide-dup", t.tr("Duplicate", "复制"), false, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.mutate_live_slides_structure("duplicate", active, cx);
                                })),
                        )
                        .when(active > 0, |r| {
                            r.child(
                                chip_btn("live-slide-up", "↑", false, t).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.mutate_live_slides_structure("up", active, cx);
                                    },
                                )),
                            )
                        })
                        .when(active + 1 < slide_count, |r| {
                            r.child(chip_btn("live-slide-down", "↓", false, t).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.mutate_live_slides_structure("down", active, cx);
                                }),
                            ))
                        })
                        .when(slide_count > 1, |r| {
                            r.child(
                                chip_btn("live-slide-del", t.tr("Delete", "删除"), false, t)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.mutate_live_slides_structure("remove", active, cx);
                                    })),
                            )
                        })
                    })
                    .when(repinning, |el| {
                        let repin_t = slide_target.clone();
                        el.child(
                            action_btn(
                                "live-slide-repin",
                                Some("Location01Icon"),
                                t.tr("Repin here", "钉到此页"),
                                true,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.apply_live_comment_repin(repin_t.clone(), cx);
                                },
                            )),
                        )
                    })
                    .when(can_comment && !repinning, |el| {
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
                            let index = this.live_artifacts.selected_slide.saturating_sub(1);
                            this.select_live_slide(index, false, window, cx);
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
                                let index =
                                    (this.live_artifacts.selected_slide + 1).min(slide_count - 1);
                                this.select_live_slide(index, false, window, cx);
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
            body = body.child(self.render_slides_grid(slides, active, reader_w, &open_counts, cx));
        } else {
            if let Some(slide_editor) = self.render_live_slide_editor(cx) {
                body = body.child(slide_editor);
            }
            if slide_count > 1 {
                let mut outline = row().w_full().min_w_0().flex_wrap().gap(px(6.0));
                for (i, slide) in slides.iter().enumerate() {
                    let count = open_counts.get(i).copied().unwrap_or(0);
                    let label = if count > 0 {
                        format!("{} ({count})", slide_short_title(slide, t))
                    } else {
                        slide_short_title(slide, t)
                    };
                    outline = outline.child(
                        chip_btn(("live-slide-outline", i), label, i == active, t).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.select_live_slide(i, true, window, cx);
                            }),
                        ),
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
                    .child(self.render_slide_card(
                        active_slide,
                        SlideCardOpts {
                            total: *total_slides,
                            aspect: aspect.as_deref(),
                            stage_w: reader_w,
                            presenting: false,
                            show_notes,
                            slide_pins: &active_pins,
                            image_store: ImageStore::FullPage,
                        },
                        cx,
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
        let preload_paths: Vec<String> = if !active_slide.images.is_empty() {
            active_slide
                .images
                .iter()
                .take(2)
                .map(|i| i.path.clone())
                .collect()
        } else {
            active_slide.image.iter().cloned().collect()
        };
        for path in preload_paths {
            if self.live_artifacts.images.entry(&path).is_none() {
                self.request_live_artifact_image(path, cx);
            }
        }
        let open_counts = vec![0_usize; slide_count];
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
            self.render_slides_grid(slides, active, stage_w, &open_counts, cx)
        } else {
            col()
                .w_full()
                .max_w(px(stage_w))
                .mx_auto()
                .child(self.render_slide_card(
                    active_slide,
                    SlideCardOpts {
                        total: *total_slides,
                        aspect: aspect.as_deref(),
                        stage_w,
                        presenting: true,
                        show_notes: false,
                        slide_pins: &[],
                        image_store: ImageStore::FullPage,
                    },
                    cx,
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
