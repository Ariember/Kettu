//! GPUI interactive editing panels for live artifacts:
//! - Page Tweaks (`artifacts.setParams`)
//! - Direct HTML Element Editor (`artifacts.editElement`)
//! - Direct Document Markdown Editor, Slide Editor, and Sheet Cell Editor (`writeContent`)
use gpui::{Div, FontWeight, div, prelude::*, px};
use gpui_component::input::{Input, Textarea};
use serde_json::json;

use crate::{
    Workbench,
    artifacts_live::editing::PageParam,
    pages::kit::{action_btn, chip_btn, pill_badge, seg_btn, seg_track, surface_card},
    ui::{col, icon, row},
};

const WEIGHT_OPTIONS: [&str; 4] = ["400", "500", "600", "700"];
const ALIGN_OPTIONS: [&str; 3] = ["left", "center", "right"];

impl Workbench {
    /// Upstream Tweaks panel for `<script data-kettu-params>` declared on Web or Canvas HTML pages.
    pub(super) fn render_live_params_panel(
        &self,
        path: &str,
        params: &[PageParam],
        can_edit: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        if params.is_empty() {
            return None;
        }
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();
        let drafts = &self.live_artifacts.param_drafts;
        let has_changes =
            drafts.path == path && (!drafts.values.is_empty() || !drafts.text_inputs.is_empty());
        let save_path = path.to_owned();

        let mut card = surface_card(t)
            .w_full()
            .min_w_0()
            .p(px(14.0))
            .gap(px(10.0))
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon("SlidersHorizontalIcon", 14.0, t.c("kind-web")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Tweaks", "参数调节")),
                            )
                            .child(pill_badge(
                                format!("{}", params.len()),
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            )),
                    )
                    .when(can_edit && has_changes, |el| {
                        let apply_p = save_path.clone();
                        el.child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    action_btn(
                                        "live-art-params-reset",
                                        None,
                                        t.tr("Reset", "还原"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_artifacts.param_drafts.values.clear();
                                            this.live_artifacts.param_drafts.text_inputs.clear();
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        "live-art-params-apply",
                                        Some("Tick02Icon"),
                                        if busy {
                                            t.tr("Saving…", "正在保存…")
                                        } else {
                                            t.tr("Save tweaks", "保存调节")
                                        },
                                        true,
                                        t,
                                    )
                                    .when(busy, |b| b.opacity(0.55))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.submit_live_set_params(apply_p.clone(), cx);
                                        },
                                    )),
                                ),
                        )
                    }),
            );

        for (i, param) in params.iter().enumerate() {
            let p_name = param.name().to_owned();
            let p_label = param.label().to_owned();
            let p_path = path.to_owned();
            let current = if drafts.path == path {
                drafts
                    .values
                    .get(param.name())
                    .cloned()
                    .unwrap_or_else(|| param.default_json_value())
            } else {
                param.default_json_value()
            };

            let control: Div = match param {
                PageParam::Boolean { .. } => {
                    let is_on = current.as_bool().unwrap_or(false);
                    let pn = p_name.clone();
                    let pp = p_path.clone();
                    row().child(
                        chip_btn(
                            ("live-art-param-bool", i),
                            if is_on {
                                t.tr("On", "开")
                            } else {
                                t.tr("Off", "关")
                            },
                            is_on,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if can_edit {
                                this.set_live_param_draft(&pp, pn.clone(), json!(!is_on), cx);
                            }
                        })),
                    )
                }
                PageParam::Number {
                    min,
                    max,
                    step,
                    unit,
                    ..
                } => {
                    let cur = current.as_f64().unwrap_or(*min);
                    let min_v = *min;
                    let max_v = *max;
                    let step_v = *step;
                    let pn_dec = p_name.clone();
                    let pp_dec = p_path.clone();
                    let pn_inc = p_name.clone();
                    let pp_inc = p_path.clone();
                    row()
                        .gap(px(6.0))
                        .child(chip_btn(("live-art-param-dec", i), "−", false, t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if can_edit {
                                    let next = (cur - step_v).clamp(min_v, max_v);
                                    let rounded = (next * 1000.0).round() / 1000.0;
                                    this.set_live_param_draft(
                                        &pp_dec,
                                        pn_dec.clone(),
                                        json!(rounded),
                                        cx,
                                    );
                                }
                            }),
                        ))
                        .child(pill_badge(
                            format!("{cur}{unit}"),
                            t.c("bg-subtle"),
                            t.c("text-primary"),
                        ))
                        .child(chip_btn(("live-art-param-inc", i), "+", false, t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if can_edit {
                                    let next = (cur + step_v).clamp(min_v, max_v);
                                    let rounded = (next * 1000.0).round() / 1000.0;
                                    this.set_live_param_draft(
                                        &pp_inc,
                                        pn_inc.clone(),
                                        json!(rounded),
                                        cx,
                                    );
                                }
                            }),
                        ))
                }
                PageParam::Choice { options, .. } => {
                    let cur = current.as_str().unwrap_or("").to_owned();
                    let mut opts = row().flex_wrap().gap(px(4.0));
                    for (j, opt) in options.iter().enumerate() {
                        let active = opt == &cur;
                        let next_opt = opt.clone();
                        let pn = p_name.clone();
                        let pp = p_path.clone();
                        opts = opts.child(
                            chip_btn(
                                ("live-art-param-choice", i * 32 + j),
                                opt.clone(),
                                active,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if can_edit {
                                        this.set_live_param_draft(
                                            &pp,
                                            pn.clone(),
                                            json!(next_opt.clone()),
                                            cx,
                                        );
                                    }
                                },
                            )),
                        );
                    }
                    opts
                }
                PageParam::Color { .. } => {
                    let cur = current.as_str().unwrap_or("#2563eb").to_owned();
                    let presets = [
                        "#2563eb", "#0ea5e9", "#10b981", "#f59e0b", "#ef4444", "#8b5cf6",
                    ];
                    let mut swatches = row().flex_wrap().gap(px(4.0)).child(pill_badge(
                        cur.clone(),
                        t.c("bg-subtle"),
                        t.c("text-primary"),
                    ));
                    for (j, hex) in presets.iter().enumerate() {
                        let active = cur.eq_ignore_ascii_case(hex);
                        let pn = p_name.clone();
                        let pp = p_path.clone();
                        let next_hex = (*hex).to_owned();
                        swatches = swatches.child(
                            chip_btn(("live-art-param-color", i * 16 + j), *hex, active, t)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if can_edit {
                                        this.set_live_param_draft(
                                            &pp,
                                            pn.clone(),
                                            json!(next_hex.clone()),
                                            cx,
                                        );
                                    }
                                })),
                        );
                    }
                    swatches
                }
                PageParam::Text { .. } => {
                    let cur = current.as_str().unwrap_or("").to_owned();
                    if drafts.path == path
                        && let Some(inp) = drafts.text_inputs.get(param.name())
                    {
                        row()
                            .w(px(180.0))
                            .h(px(26.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-app"))
                            .child(
                                Input::new(inp)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary"))
                                    .px_0()
                                    .py_0(),
                            )
                    } else {
                        let pn = p_name.clone();
                        let pp = p_path.clone();
                        let init = cur.clone();
                        row().gap(px(4.0)).child(
                            chip_btn(
                                ("live-art-param-text", i),
                                if cur.is_empty() {
                                    t.tr("Edit…", "编辑…").to_owned()
                                } else {
                                    cur
                                },
                                false,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    if can_edit {
                                        this.start_live_text_param_edit(
                                            &pp,
                                            pn.clone(),
                                            init.clone(),
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            )),
                        )
                    }
                }
            };

            card = card.child(
                row()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.0))
                    .py(px(4.0))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(p_label),
                    )
                    .child(control),
            );
        }

        Some(card)
    }

    /// Upstream `EditPanel`: direct text + inline style editor calling `artifacts.editElement`.
    pub(super) fn render_live_element_editor(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let draft = self.live_artifacts.element_edit.as_ref()?;
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();

        let field_box =
            |label: &'static str, input: &gpui::Entity<gpui_component::input::InputState>| {
                col()
                    .flex_1()
                    .min_w(px(110.0))
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(label),
                    )
                    .child(
                        row()
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-app"))
                            .child(
                                Input::new(input)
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
            };

        let mut card = surface_card(t)
            .w_full()
            .min_w_0()
            .p(px(14.0))
            .gap(px(10.0))
            .border_color(t.c("control-on"))
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .child(icon("PencilEdit02Icon", 14.0, t.c("kind-web")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(format!(
                                        "{} <{}>",
                                        t.tr("Edit element", "编辑元素"),
                                        draft.tag
                                    )),
                            )
                            .child(pill_badge(
                                format!("{} @{}", draft.path, draft.offset),
                                t.c("bg-subtle"),
                                t.c("text-tertiary"),
                            )),
                    )
                    .child(
                        action_btn(
                            "live-art-el-edit-close",
                            Some("Cancel01Icon"),
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_artifacts.element_edit = None;
                            cx.notify();
                        })),
                    ),
            );

        if let Some(text_inp) = &draft.text_input {
            card = card.child(field_box(t.tr("Text", "文字"), text_inp));
        }

        card = card
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(field_box(t.tr("Color", "文字颜色"), &draft.color_input))
                    .child(field_box(t.tr("Background", "背景色"), &draft.bg_input))
                    .child(field_box(t.tr("Font size", "字号"), &draft.size_input)),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(field_box(t.tr("Padding", "内边距"), &draft.padding_input))
                    .child(field_box(t.tr("Radius", "圆角"), &draft.radius_input)),
            );

        let mut weights = seg_track(t);
        for (i, w) in WEIGHT_OPTIONS.iter().enumerate() {
            let active = draft.weight == *w;
            let next_w = (*w).to_owned();
            weights = weights.child(
                seg_btn(("live-art-el-weight", i), *w, None, active, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(d) = &mut this.live_artifacts.element_edit {
                            d.weight = if d.weight == next_w {
                                String::new()
                            } else {
                                next_w.clone()
                            };
                        }
                        cx.notify();
                    },
                )),
            );
        }

        let mut aligns = seg_track(t);
        for (i, al) in ALIGN_OPTIONS.iter().enumerate() {
            let active = draft.align == *al;
            let next_a = (*al).to_owned();
            aligns = aligns.child(
                seg_btn(("live-art-el-align", i), *al, None, active, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(d) = &mut this.live_artifacts.element_edit {
                            d.align = if d.align == next_a {
                                String::new()
                            } else {
                                next_a.clone()
                            };
                        }
                        cx.notify();
                    },
                )),
            );
        }

        card = card.child(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(8.0))
                .child(row().flex_wrap().gap(px(8.0)).child(weights).child(aligns))
                .child(
                    action_btn(
                        "live-art-el-edit-save",
                        Some("Tick02Icon"),
                        if busy {
                            t.tr("Saving…", "正在保存…")
                        } else {
                            t.tr("Save as new version", "存为新版本")
                        },
                        true,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.submit_live_element_edit(cx);
                    })),
                ),
        );

        Some(card)
    }

    /// Direct Markdown document editor saving through `writeContent` (`artifacts.runtime` `content.write`).
    pub(super) fn render_live_document_editor(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let draft = self.live_artifacts.doc_edit.as_ref()?;
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();
        Some(
            surface_card(t)
                .w_full()
                .min_w_0()
                .p(px(16.0))
                .gap(px(10.0))
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(icon("PencilEdit02Icon", 15.0, t.c("kind-document")))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(t.tr("Editing document", "正在编辑文档")),
                                )
                                .child(pill_badge(
                                    format!("base v{}", draft.base_version),
                                    t.c("bg-subtle"),
                                    t.c("text-tertiary"),
                                )),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    action_btn(
                                        "live-art-doc-edit-cancel",
                                        Some("Cancel01Icon"),
                                        t.tr("Cancel", "取消"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_artifacts.doc_edit = None;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        "live-art-doc-edit-save",
                                        Some("Tick02Icon"),
                                        if busy {
                                            t.tr("Saving…", "正在保存…")
                                        } else {
                                            t.tr("Save as new version", "存为新版本")
                                        },
                                        true,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.55))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.submit_live_document_edit(cx);
                                        },
                                    )),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_h(px(360.0))
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Textarea::new(&draft.input)
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .h(px(340.0))
                                .text_size(px(13.0))
                                .text_color(t.c("text-primary")),
                        ),
                ),
        )
    }

    /// Direct slide editor saving through `writeContent`.
    pub(super) fn render_live_slide_editor(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let draft = self.live_artifacts.slide_edit.as_ref()?;
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();
        Some(
            surface_card(t)
                .w_full()
                .min_w_0()
                .p(px(14.0))
                .gap(px(8.0))
                .border_color(t.c("control-on"))
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(if t.zh {
                                    format!("编辑第 {} 页幻灯片", draft.slide_index + 1)
                                } else {
                                    format!("Edit slide {}", draft.slide_index + 1)
                                }),
                        )
                        .child(
                            row()
                                .gap(px(6.0))
                                .child(
                                    action_btn(
                                        "live-art-slide-edit-cancel",
                                        None,
                                        t.tr("Cancel", "取消"),
                                        false,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_artifacts.slide_edit = None;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        "live-art-slide-edit-save",
                                        Some("Tick02Icon"),
                                        if busy {
                                            t.tr("Saving…", "保存中…")
                                        } else {
                                            t.tr("Save slide", "保存幻灯片")
                                        },
                                        true,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.55))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.submit_live_slide_edit(cx);
                                        },
                                    )),
                                ),
                        ),
                )
                .child(
                    row()
                        .h(px(30.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(&draft.title_input)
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
                    row()
                        .h(px(30.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Input::new(&draft.subtitle_input)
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
                    div()
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Textarea::new(&draft.bullets_input)
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .h(px(90.0))
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary")),
                        ),
                )
                .child(
                    div()
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Textarea::new(&draft.notes_input)
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .h(px(64.0))
                                .text_size(px(12.0))
                                .text_color(t.c("text-primary")),
                        ),
                ),
        )
    }

    /// Direct spreadsheet cell formula/value bar saving through `writeContent`.
    pub(super) fn render_live_sheet_cell_editor(
        &self,
        cx: &mut gpui::Context<Self>,
    ) -> Option<Div> {
        let draft = self.live_artifacts.sheet_cell_edit.as_ref()?;
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();
        Some(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(8.0))
                .p(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(t.c("control-on"))
                .bg(t.c("bg-app"))
                .child(pill_badge(
                    draft.address.clone(),
                    t.c("kind-sheet-tint"),
                    t.c("kind-sheet"),
                ))
                .child(
                    row()
                        .flex_1()
                        .min_w(px(160.0))
                        .h(px(30.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-surface"))
                        .child(
                            Input::new(&draft.input)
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
                        "live-art-cell-save",
                        Some("Tick02Icon"),
                        if busy {
                            t.tr("Saving…", "保存中…")
                        } else {
                            t.tr("Save cell", "保存单元格")
                        },
                        true,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.submit_live_sheet_cell_edit(cx);
                    })),
                )
                .child(
                    action_btn(
                        "live-art-cell-cancel",
                        Some("Cancel01Icon"),
                        t.tr("Cancel", "取消"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.live_artifacts.sheet_cell_edit = None;
                        cx.notify();
                    })),
                ),
        )
    }
}
