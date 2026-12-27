//! GPUI interactive editing panels for live artifacts:
//! - Page Tweaks (`artifacts.setParams`)
//! - Direct HTML Element Editor (`artifacts.editElement`)
//! - Document, diagram, slide and sheet cell editors (`writeContent`)
use gpui::{Div, FontWeight, div, prelude::*, px};
use gpui_component::input::{Input, Textarea};
use serde_json::json;

use crate::{
    Workbench,
    artifacts_live::{ArtifactContent, editing::PageParam, frame::InlineMode},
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

    fn cancel_live_typed_edit(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        if self.live_artifacts.is_action_busy() {
            return;
        }
        self.live_artifacts.doc_edit = None;
        self.live_artifacts.slide_edit = None;
        self.live_artifacts.sheet_cell_edit = None;
        self.live_artifacts.action_error = None;
        self.artifact_mode(InlineMode::View, window, cx);
    }

    fn typed_edit_actions(
        &self,
        cancel: &'static str,
        save: &'static str,
        label: &'static str,
        submit: fn(&mut Self, &mut gpui::Context<Self>),
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();
        row()
            .gap(px(6.0))
            .child(
                crate::ui::test_target(div(), cancel).child(
                    action_btn(
                        cancel,
                        Some("Cancel01Icon"),
                        t.tr("Cancel", "取消"),
                        false,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .when(!busy, |el| {
                        el.on_click(cx.listener(|this, _, window, cx| {
                            this.cancel_live_typed_edit(window, cx);
                        }))
                    }),
                ),
            )
            .child(
                crate::ui::test_target(div(), save).child(
                    action_btn(
                        save,
                        Some("Tick02Icon"),
                        if busy {
                            t.tr("Saving…", "正在保存…")
                        } else {
                            label
                        },
                        true,
                        t,
                    )
                    .when(busy, |el| el.opacity(0.55))
                    .when(!busy, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            if this.live_artifacts.typed_edits_dirty(cx) {
                                submit(this, cx);
                            } else {
                                this.cancel_live_typed_edit(window, cx);
                            }
                        }))
                    }),
                ),
            )
    }

    fn diagram_editor_controls(&self, cx: &mut gpui::Context<Self>) -> Div {
        let t = self.theme;
        let form = self
            .live_artifacts
            .doc_edit
            .as_ref()
            .and_then(|d| d.labels.as_ref());
        let mut modes = seg_track(t);
        for (id, label, field) in [
            ("diagram-labels", t.tr("Labels", "文字"), Some(0)),
            ("diagram-source", t.tr("JSON source", "JSON 源码"), None),
        ] {
            let selected = form.is_some() == field.is_some();
            modes = modes.child(
                seg_btn(id, label, None, selected, t)
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                    .when(!selected, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            this.select_live_diagram_field(field, window, cx);
                        }))
                    }),
            );
        }
        let mut controls = col().w_full().gap(px(8.)).child(row().child(modes));
        if self.live_artifacts.action_error.as_deref() == Some("invalid_entry") {
            controls = controls.child(div().text_size(px(12.)).text_color(t.c("danger")).child(
                t.tr(
                    "Check the diagram JSON. Each page needs a name and each node needs text.",
                    "请检查图的 JSON 格式。每页都需要页名，节点文字不能为空。",
                ),
            ));
        }
        let Some(form) = form else { return controls };
        controls.child(
            gpui::uniform_list(
                "live-diagram-labels",
                form.len,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let Some(draft) = &this.live_artifacts.doc_edit else {
                        return Vec::new();
                    };
                    let Some(labels) = &draft.labels else {
                        return Vec::new();
                    };
                    range
                        .map(|index| {
                            let selected = labels.active == index;
                            let title = labels.title(index, t);
                            let text = if selected {
                                draft.input.read(cx).text().to_string()
                            } else {
                                labels.text(index).to_owned()
                            };
                            row()
                                .id(("diagram-label", index))
                                .role(gpui::Role::Button)
                                .aria_label(title.clone())
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                                .w_full()
                                .h(px(30.))
                                .gap(px(10.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .text_size(px(12.))
                                .cursor_pointer()
                                .when(selected, |s| s.bg(t.c("bg-selected")))
                                .when(!selected, |s| s.hover(|s| s.bg(t.c("bg-hover"))))
                                .child(
                                    div()
                                        .w(gpui::relative(0.4))
                                        .truncate()
                                        .text_color(t.c("text-primary"))
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(t.c("text-secondary"))
                                        .child(text.replace('\n', " ")),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select_live_diagram_field(Some(index), window, cx);
                                }))
                        })
                        .collect()
                }),
            )
            .w_full()
            .h(px(30. * form.len.min(6) as f32)),
        )
    }

    /// The diagram labels and JSON modes edit the same versioned source.
    pub(super) fn render_live_document_editor(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        if self.live_artifacts.viewer.mode != InlineMode::Edit {
            return None;
        }
        let draft = self.live_artifacts.doc_edit.as_ref()?;
        let t = self.theme;
        let busy = self.live_artifacts.is_action_busy();
        let diagram = matches!(
            self.live_artifacts.detail.as_ref().map(|d| &d.content),
            Some(ArtifactContent::Diagram { .. })
        );
        let (heading, color) = if diagram {
            (t.tr("Editing diagram", "正在编辑图"), t.c("kind-diagram"))
        } else {
            (
                t.tr("Editing document", "正在编辑文档"),
                t.c("kind-document"),
            )
        };
        let input_label = draft
            .labels
            .as_ref()
            .map_or_else(|| heading.to_owned(), |form| form.title(form.active, t));
        let height = if draft.labels.is_some() { 104. } else { 340. };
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
                                .child(icon("PencilEdit02Icon", 15.0, color))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(heading),
                                )
                                .child(pill_badge(
                                    format!("v{}", draft.base_version),
                                    t.c("bg-subtle"),
                                    t.c("text-tertiary"),
                                )),
                        )
                        .child(self.typed_edit_actions(
                            "live-art-doc-edit-cancel",
                            "live-art-doc-edit-save",
                            t.tr("Save as new version", "存为新版本"),
                            Self::submit_live_document_edit,
                            cx,
                        )),
                )
                .when(diagram, |el| el.child(self.diagram_editor_controls(cx)))
                .when(draft.labels.is_some(), |el| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(input_label.clone()),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .min_h(px(height + 20.))
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Textarea::new(&draft.input)
                                .readonly(busy)
                                .aria_label(input_label)
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .h(px(height))
                                .text_size(px(13.0))
                                .text_color(t.c("text-primary")),
                        ),
                ),
        )
    }

    /// Direct slide editor saving through `writeContent`.
    pub(super) fn render_live_slide_editor(&self, cx: &mut gpui::Context<Self>) -> Option<Div> {
        if self.live_artifacts.viewer.mode != InlineMode::Edit {
            return None;
        }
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
                        .flex_wrap()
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
                        .child(self.typed_edit_actions(
                            "live-art-slide-edit-cancel",
                            "live-art-slide-edit-save",
                            t.tr("Save slide", "保存幻灯片"),
                            Self::submit_live_slide_edit,
                            cx,
                        )),
                )
                .when(draft.show_title, |el| {
                    el.child(
                        row()
                            .h(px(30.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-app"))
                            .child(
                                Input::new(&draft.title_input)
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
                })
                .when(draft.show_subtitle, |el| {
                    el.child(
                        row()
                            .h(px(30.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-app"))
                            .child(
                                Input::new(&draft.subtitle_input)
                                    .readonly(busy)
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
                })
                .when(draft.show_bullets, |el| {
                    el.child(
                        div()
                            .p(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-app"))
                            .child(
                                Textarea::new(&draft.bullets_input)
                                    .readonly(busy)
                                    .appearance(false)
                                    .bordered(false)
                                    .w_full()
                                    .h(px(90.0))
                                    .text_size(px(12.0))
                                    .text_color(t.c("text-primary")),
                            ),
                    )
                })
                .child(
                    div()
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-app"))
                        .child(
                            Textarea::new(&draft.notes_input)
                                .readonly(busy)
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
        if self.live_artifacts.viewer.mode != InlineMode::Edit {
            return None;
        }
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
                .child(self.typed_edit_actions(
                    "live-art-cell-cancel",
                    "live-art-cell-save",
                    t.tr("Save cell", "保存单元格"),
                    Self::submit_live_sheet_cell_edit,
                    cx,
                )),
        )
    }
}
