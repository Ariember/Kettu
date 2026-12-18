//! Unified GPUI agent + model picker popover for live sessions and drafts.
use super::model::{
    BodyView, DotTone, HeaderTagTone, HeaderView, OptionsView, PickerLayout, RailItem,
    SessionSnapshot, SpeedTone, StateCard, StateCardAction, build_header, build_rail,
    classify_body, is_intense_effort, show_model_filter, speed_badge_tone,
};
use crate::{
    Page, Workbench,
    composer::{ComposerMenu, inset_ring, popover_shadow},
    host::live::{
        Choice, Live,
        options::{self, Group, Kind, Pick},
    },
    settings::SectionId,
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};
use gpui::{
    Anchor, AnyElement, Context, CursorStyle, Div, FontWeight, Hsla, MouseButton, MouseDownEvent,
    Pixels, SharedString, Size, Stateful, anchored, deferred, div, point, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

pub(super) fn dot_color(tone: DotTone, t: Theme) -> Hsla {
    match tone {
        DotTone::Accent => t.c("control-on"),
        DotTone::Attention => t.c("attention-dot"),
        DotTone::Danger => t.c("danger"),
    }
}

fn segment_thumb_border(t: Theme) -> Hsla {
    t.c("composer-border")
        .opacity(if t.dark { 0.85 } else { 0.65 })
}

struct RowStyle {
    key: &'static str,
    index: usize,
    height: f32,
    selected: bool,
    highlighted: bool,
    disabled: bool,
}

fn model_row(t: Theme, style: RowStyle, title: &str) -> Stateful<Div> {
    let active_bg = style.selected || (style.highlighted && !style.disabled);
    row()
        .id((style.key, style.index))
        .min_h(px(style.height))
        .w_full()
        .flex_shrink_0()
        .px(px(8.))
        .py(px(4.))
        .gap(px(8.))
        .rounded(px(6.))
        .aria_label(SharedString::new(title))
        .aria_selected(style.selected)
        .when(active_bg, |d| d.bg(t.c("bg-selected")))
        .when(style.highlighted && !style.disabled, |d| {
            d.shadow(inset_ring(t.c("focus-ring-color")))
        })
        .when(style.disabled, |d| d.role(gpui::Role::Group).opacity(0.55))
        .when(!style.disabled, |d| {
            d.cursor_pointer()
                .role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                .hover(|s| s.bg(t.c("bg-hover")))
        })
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(px(t.ui))
                .font_weight(if style.selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if style.selected {
                    t.c("composer-ink")
                } else {
                    t.c("text-primary")
                })
                .child(title.to_owned()),
        )
}

fn skeleton_rows(t: Theme, compact: bool) -> Div {
    let widths = if compact {
        [84., 112., 72.]
    } else {
        [104., 144., 88.]
    };
    col()
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(4.))
        .gap(px(4.))
        .children(widths.into_iter().map(|w| {
            col()
                .w_full()
                .px(px(8.))
                .py(px(8.))
                .gap(px(6.))
                .rounded(px(6.))
                .child(
                    div()
                        .h(px(11.))
                        .w(px(w))
                        .rounded(px(5.))
                        .bg(t.c("bg-hover")),
                )
                .child(
                    div()
                        .h(px(9.))
                        .w(px(w + 52.))
                        .rounded(px(4.))
                        .bg(t.c("bg-hover").opacity(0.65)),
                )
        }))
}

fn hint_banner(t: Theme, text: &'static str) -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(10.))
        .py(px(4.))
        .text_size(px(11.5))
        .line_height(px(15.))
        .whitespace_normal()
        .text_color(t.c("text-tertiary"))
        .child(text)
}

fn empty_match_row(t: Theme) -> Div {
    div()
        .w_full()
        .py(px(16.))
        .px(px(12.))
        .text_center()
        .text_size(px(12.))
        .text_color(t.c("text-tertiary"))
        .child(t.tr("No models match", "没有匹配的模型"))
}

impl Workbench {
    pub(super) fn render_live_model_popover(
        &self,
        live: &Live,
        composer_width: f32,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let id = self.active;
        let session = &self.sessions[id];
        let (vp_w, vp_h) = (viewport.width.as_f32(), viewport.height.as_f32());
        let mut layout = PickerLayout::compute(composer_width, vp_w, vp_h);
        let mut snap = SessionSnapshot::from_live(session, live, self.live_reason(id));
        if let Some(preview) = &session.live.preview {
            snap.agent_id = &preview.id;
            snap.checked = preview.checked.as_deref();
            snap.slot_error = preview.error.as_deref();
            snap.checking = snap.checked.is_none() && snap.slot_error.is_none();
            snap.options = OptionsView::Ready(&[]);
        }

        // Load options lazily when a checked draft or active session has not fetched them yet.
        let needs_options = matches!(snap.options, OptionsView::Missing)
            && ((!snap.is_draft && snap.live_reason.is_none())
                || (snap.is_draft && snap.checked.is_some()));
        if needs_options {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.active == id
                        && this.composer.open_menu == Some(ComposerMenu::Model)
                        && this.sessions[id].option_state().is_none()
                    {
                        this.load_options(cx);
                    }
                });
            });
        }

        let rail_items = build_rail(&snap, t);
        // Reserve space for the unfiltered rows so typing never moves the search box.
        let models = snap
            .checked
            .map(|a| a.models.len())
            .or_else(|| snap.options.group(Kind::Model).map(|g| g.choices.len()));
        if let Some(count) = models {
            let controls = [Kind::Effort, Kind::Speed]
                .into_iter()
                .filter(|&kind| snap.options.group(kind).is_some())
                .count();
            let filter = if show_model_filter(count) { 32. } else { 0. };
            let content = 44.
                + filter
                + count as f32 * (layout.row_height + 1.)
                + controls as f32 * 68.
                + if snap.running { 28. } else { 0. };
            let rail_height = 60. + rail_items.len() as f32 * (layout.slot_size + 3.);
            layout.height = layout.height.min(content.max(rail_height).max(220.));
        }
        let token = session.option_state().map_or(0, |s| s.token);
        let rail_loading = snap.is_draft && snap.live_agents.is_none() && rail_items.is_empty();

        let rail = self.render_picker_rail(id, &rail_items, rail_loading, layout, cx);
        let right = self.render_picker_right_column(id, &snap, token, layout, cx);

        let surface = row()
            .id("live-models")
            .w(px(layout.width))
            .h(px(layout.height))
            .items_stretch()
            .overflow_hidden()
            .rounded(px(12.))
            .border_1()
            .border_color(t.c("composer-line-strong"))
            .bg(t.c("bg-surface"))
            .text_color(t.c("text-primary"))
            .shadow(popover_shadow(t))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                if this.composer.open_menu == Some(ComposerMenu::Model) {
                    this.composer.dismissed_at = Some((ComposerMenu::Model, ev.position));
                    this.composer.open_menu = None;
                    cx.notify();
                }
            }))
            .child(rail)
            .child(right);

        deferred(
            anchored()
                .anchor(Anchor::BottomRight)
                .offset(point(px(0.), px(-6.)))
                .snap_to_window_with_margin(px(8.))
                .child(surface),
        )
        .with_priority(100)
        .into_any_element()
    }

    fn render_picker_rail(
        &self,
        id: usize,
        items: &[RailItem],
        loading_skeleton: bool,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let mut list = col()
            .id("live-agent-rail")
            .flex_1()
            .min_h_0()
            .w_full()
            .py(px(6.))
            .gap(px(3.))
            .overflow_y_scroll();

        if loading_skeleton {
            list = list.children((0..3).map(|_| {
                row()
                    .w_full()
                    .h(px(layout.slot_size))
                    .flex_shrink_0()
                    .justify_center()
                    .child(
                        div()
                            .size(px(layout.slot_size))
                            .rounded(px(8.))
                            .bg(t.c("bg-hover")),
                    )
            }));
        } else {
            for (n, entry) in items.iter().enumerate() {
                let agent_id = entry.id.clone();
                let tooltip_text = SharedString::new(entry.tooltip.clone());
                let aria_desc = tooltip_text.clone();
                let ring_bg = if entry.selected {
                    t.c("bg-selected")
                } else {
                    t.c("bg-surface")
                };
                let btn = row()
                    .id(("live-agent", n))
                    .relative()
                    .size(px(layout.slot_size))
                    .justify_center()
                    .rounded(px(8.))
                    .aria_label(SharedString::new(entry.name.clone()))
                    .aria_selected(entry.selected)
                    .when(entry.selected, |d| d.bg(t.c("bg-selected")))
                    .when(entry.disabled, |d| {
                        d.role(gpui::Role::Group)
                            .aria_description(aria_desc)
                            .cursor(CursorStyle::OperationNotAllowed)
                    })
                    .when(!entry.disabled, |d| {
                        d.role(gpui::Role::Tab)
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                            .when(!entry.selected, |s| s.hover(|h| h.bg(t.c("bg-hover"))))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.active == id && this.sessions[id].is_draft() {
                                    this.preview_agent(agent_id.clone(), cx);
                                }
                            }))
                    })
                    .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
                    .child(
                        div()
                            .when(entry.disabled, |d| d.opacity(0.32))
                            .when(!entry.disabled && entry.dimmed, |d| d.opacity(0.48))
                            .child(icon(
                                entry.icon,
                                layout.mark_size,
                                agent_mark_color(entry.icon, t),
                            )),
                    )
                    .when_some(entry.dot, |d, tone| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(4.))
                                .right(px(4.))
                                .size(px(7.))
                                .rounded_full()
                                .border_1()
                                .border_color(ring_bg)
                                .bg(dot_color(tone, t)),
                        )
                    });

                list = list.child(
                    row()
                        .relative()
                        .w_full()
                        .h(px(layout.slot_size))
                        .flex_shrink_0()
                        .justify_center()
                        .when(entry.selected, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .w(px(3.))
                                    .h(px(14.))
                                    .rounded_tr(px(2.))
                                    .rounded_br(px(2.))
                                    .bg(t.c("control-on")),
                            )
                        })
                        .child(btn),
                );
            }
        }

        let manage_label = t.tr("Manage agents…", "管理智能体…");
        let manage_btn = row()
            .w_full()
            .py(px(6.))
            .flex_shrink_0()
            .justify_center()
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .id("live-agent-manage")
                    .size(px(layout.slot_size))
                    .justify_center()
                    .rounded(px(8.))
                    .role(gpui::Role::Button)
                    .aria_label(manage_label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(manage_label).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.composer.open_menu = None;
                        this.settings.open_section(SectionId::Agents);
                        this.navigate(Page::Settings, window, cx);
                    }))
                    .child(icon("Settings02Icon", 16., t.c("text-secondary"))),
            );

        col()
            .w(px(layout.rail_width))
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .justify_between()
            .border_r_1()
            .border_color(t.c("border-subtle"))
            .child(list)
            .child(manage_btn)
    }

    fn render_picker_right_column(
        &self,
        id: usize,
        snap: &SessionSnapshot<'_>,
        token: u32,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let header = build_header(snap, t);
        let body = classify_body(snap, t);
        let head = self.render_picker_head(id, snap.agent_id, &header, layout, cx);

        let body_el = match &body {
            BodyView::Skeleton => skeleton_rows(t, layout.compact),
            BodyView::State(card) => self.render_state_card(id, snap.agent_id, card, layout, cx),
            BodyView::DraftModels {
                agent_id,
                choices,
                selected,
            } => self.render_draft_models(id, agent_id, choices, *selected, layout, cx),
            BodyView::SessionReady { has_models, .. } => {
                if *has_models && let Some(group) = snap.options.group(Kind::Model) {
                    self.render_session_models(id, group, snap.running, token, layout, cx)
                } else {
                    self.render_fixed_model_notice(snap, layout)
                }
            }
        };

        let settings = self.render_settings_section(id, snap, &body, token, layout, cx);

        col()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .child(head)
            .child(
                col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(body_el),
            )
            .when_some(settings, |d, section| d.child(section))
    }

    fn render_picker_head(
        &self,
        id: usize,
        agent_id: &str,
        header: &HeaderView,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let sub_color = match header.tag_tone {
            HeaderTagTone::Muted => t.c("text-tertiary"),
            HeaderTagTone::Attention => t.c("attention"),
            HeaderTagTone::Danger => t.c("danger"),
        };
        let left = row()
            .min_w_0()
            .flex_1()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("composer-ink"))
                    .child(header.title.clone()),
            )
            .when_some(header.subtitle.as_ref(), |d, sub| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .text_color(sub_color)
                        .child(format!("· {sub}")),
                )
            });

        let mut head = row()
            .h(px(32.))
            .flex_shrink_0()
            .px(px(10.))
            .pt(px(2.))
            .justify_between()
            .gap(px(8.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(left);

        if header.locked_session {
            let lock_tip = t.tr(
                "Agent is fixed for this conversation",
                "当前会话无法更换智能体",
            );
            head = head.child(
                row()
                    .id("live-session-lock")
                    .flex_shrink_0()
                    .gap(px(4.))
                    .px(px(5.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(t.c("bg-subtle"))
                    .tooltip(move |window, cx| Tooltip::new(lock_tip).build(window, cx))
                    .child(icon("SquareLock02Icon", 11.5, t.c("text-tertiary")))
                    .when(!layout.compact, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Current session", "当前会话")),
                        )
                    }),
            );
        } else if header.can_retry_agent && !agent_id.is_empty() {
            let key = agent_id.to_owned();
            let retry_tip = t.tr("Retry agent check", "重新检查智能体");
            head = head.child(
                row()
                    .id("live-head-retry")
                    .size(px(22.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(px(5.))
                    .role(gpui::Role::Button)
                    .aria_label(retry_tip)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |window, cx| Tooltip::new(retry_tip).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.active == id && this.sessions[id].is_draft() {
                            this.preview_agent(key.clone(), cx);
                        }
                    }))
                    .child(icon("RefreshIcon", 13., t.c("text-secondary"))),
            );
        }

        head
    }

    fn render_draft_models(
        &self,
        id: usize,
        agent_id: &str,
        choices: &[Choice],
        selected: Option<&str>,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        if choices.is_empty() {
            let agent = agent_id.to_owned();
            let preview = self.sessions[id].live.preview.is_some();
            return col()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(px(16.))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .text_center()
                        .child(t.tr("Using the host default model", "使用主机默认模型")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .text_center()
                        .whitespace_normal()
                        .child(t.tr(
                            "This agent is ready to start with its default model.",
                            "该智能体已就绪，将使用默认模型开始会话。",
                        )),
                )
                .when(preview, |d| {
                    d.child(
                        row()
                            .id("accept-default-model")
                            .mt(px(6.))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .bg(t.c("bg-selected"))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .cursor_pointer()
                            .role(gpui::Role::Button)
                            .child(t.tr("Use default model", "使用默认模型"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.active == id {
                                    this.accept_preview(&agent, None, cx);
                                    this.composer.open_menu = None;
                                    this.composer.focus(window, cx);
                                }
                            })),
                    )
                });
        }

        let visible: Vec<(usize, &Choice)> = choices
            .iter()
            .enumerate()
            .filter(|(index, choice)| self.model_visible(*index, &choice.name))
            .collect();

        let mut list = col()
            .id("live-model-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(4.))
            .gap(px(1.))
            .overflow_y_scroll()
            .track_scroll(&self.composer.model_picker.scroll);

        if visible.is_empty() {
            list = list.child(empty_match_row(t));
        } else {
            for (index, choice) in visible {
                let active = self.sessions[id].live.preview.is_none()
                    && selected == Some(choice.id.as_str());
                let highlighted = self.model_highlighted(index);
                let key = choice.id.clone();
                let agent = agent_id.to_owned();
                let style = RowStyle {
                    key: "live-choice",
                    index,
                    height: layout.row_height,
                    selected: active,
                    highlighted,
                    disabled: false,
                };
                list = list.child(
                    model_row(t, style, &choice.name)
                        .when(active, |d| {
                            d.child(icon("Tick02Icon", 14., t.c("control-on")))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.active != id
                                || !this.sessions[id].is_draft()
                                || this.composer.open_menu != Some(ComposerMenu::Model)
                            {
                                return;
                            }
                            if active {
                                this.composer.open_menu = None;
                                this.composer.focus(window, cx);
                                cx.notify();
                            } else {
                                this.pick_draft_option(
                                    ComposerMenu::Model,
                                    &agent,
                                    key.clone(),
                                    window,
                                    cx,
                                );
                            }
                        })),
                );
            }
        }

        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(show_model_filter(choices.len()), |d| {
                d.child(self.model_filter_bar())
            })
            .child(list)
    }

    fn render_session_models(
        &self,
        id: usize,
        group: &Group,
        running: bool,
        token: u32,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let queued = group.choices.iter().any(|c| c.pending);
        let hint = if group.disabled {
            Some(t.tr("Available when the agent is idle.", "智能体空闲后可选。"))
        } else if queued {
            Some(t.tr(
                "Select the current value to cancel the queued change.",
                "选择当前值可取消排队中的更改。",
            ))
        } else if running {
            Some(t.tr("Changes apply after this turn.", "本轮结束后切换模型。"))
        } else {
            None
        };

        let visible: Vec<(usize, &options::Item)> = group
            .choices
            .iter()
            .enumerate()
            .filter(|(index, choice)| self.model_visible(*index, &choice.name))
            .collect();

        let mut list = col()
            .id("live-model-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(4.))
            .gap(px(1.))
            .overflow_y_scroll()
            .track_scroll(&self.composer.model_picker.scroll);

        if visible.is_empty() {
            list = list.child(empty_match_row(t));
        } else {
            for (index, choice) in visible {
                let pick = Pick {
                    token,
                    kind: Kind::Model,
                    index,
                };
                let unchanged = choice.pending || (choice.selected && !queued);
                let style = RowStyle {
                    key: "live-model",
                    index,
                    height: layout.row_height,
                    selected: choice.selected,
                    highlighted: self.model_highlighted(index),
                    disabled: group.disabled,
                };
                list = list.child(
                    model_row(t, style, &choice.name)
                        .when(choice.pending, |d| {
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(t.c("control-on-tint"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .child(t.tr("Queued", "待切换")),
                            )
                        })
                        .when(choice.selected, |d| {
                            d.child(icon("Tick02Icon", 14., t.c("control-on")))
                        })
                        .when(!group.disabled, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                if this.active != id
                                    || this.composer.open_menu != Some(ComposerMenu::Model)
                                {
                                    return;
                                }
                                if unchanged {
                                    this.composer.open_menu = None;
                                    this.composer.focus(window, cx);
                                    cx.notify();
                                } else {
                                    this.change_option(id, pick, false, cx);
                                }
                            }))
                        }),
                );
            }
        }

        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(show_model_filter(group.choices.len()), |d| {
                d.child(self.model_filter_bar())
            })
            .when_some(hint, |d, text| d.child(hint_banner(t, text)))
            .child(list)
    }

    fn render_fixed_model_notice(&self, snap: &SessionSnapshot<'_>, layout: PickerLayout) -> Div {
        let t = self.theme;
        let model = snap
            .host_model
            .or_else(|| snap.active_agent_name())
            .unwrap_or(t.tr("Host default", "主机默认模型"));
        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(if layout.compact { 12. } else { 18. }))
            .items_center()
            .justify_center()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .text_center()
                    .child(model.to_owned()),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .text_center()
                    .whitespace_normal()
                    .child(t.tr(
                        "Model cannot be changed for this session.",
                        "当前会话不支持切换模型。",
                    )),
            )
    }

    fn render_state_card(
        &self,
        id: usize,
        agent_id: &str,
        card: &StateCard,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let icon_color = if card.tinted_mark {
            agent_mark_color(card.icon, t)
        } else if card.danger_icon {
            t.c("danger")
        } else if card.icon == "FolderMark" {
            t.c("project-folder-body")
        } else {
            t.c("text-tertiary")
        };

        let mut actions = row().mt(px(8.)).gap(px(8.)).flex_wrap().justify_center();

        if let Some((action, action_label)) = card.primary_action {
            let key = agent_id.to_owned();
            let show_refresh = matches!(
                action,
                StateCardAction::RetryLive
                    | StateCardAction::RetryAgent
                    | StateCardAction::ReloadOptions
            );
            actions = actions.child(
                row()
                    .id("live-state-action")
                    .h(px(28.))
                    .px(px(12.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(t.c("primary-from"))
                    .text_color(t.c("primary-foreground"))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .role(gpui::Role::Button)
                    .aria_label(action_label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("primary-hover-from")))
                    .when(show_refresh, |d| {
                        d.child(icon("RefreshIcon", 13., t.c("primary-foreground")))
                    })
                    .child(action_label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.active != id {
                            return;
                        }
                        match action {
                            StateCardAction::RetryLive => this.retry_live(id, window, cx),
                            StateCardAction::RetryAgent | StateCardAction::CheckAgent => {
                                if this.sessions[id].is_draft() && !key.is_empty() {
                                    this.preview_agent(key.clone(), cx);
                                }
                            }
                            StateCardAction::ReloadOptions => this.load_options(cx),
                            StateCardAction::ChooseProject => {
                                this.composer.open_menu = Some(ComposerMenu::Project);
                                cx.notify();
                            }
                            StateCardAction::OpenSettings => {
                                this.composer.open_menu = None;
                                this.settings.open_section(SectionId::Agents);
                                this.navigate(Page::Settings, window, cx);
                            }
                        }
                    })),
            );
        }

        if card.show_settings {
            let settings_label = t.tr("Settings", "设置");
            actions = actions.child(
                row()
                    .id("live-state-settings")
                    .h(px(28.))
                    .px(px(10.))
                    .gap(px(5.))
                    .rounded(px(8.))
                    .bg(t.c("bg-selected"))
                    .text_color(t.c("text-primary"))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .role(gpui::Role::Button)
                    .aria_label(settings_label)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .child(icon("Settings02Icon", 13., t.c("text-secondary")))
                    .child(settings_label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.composer.open_menu = None;
                        this.settings.open_section(SectionId::Agents);
                        this.navigate(Page::Settings, window, cx);
                    })),
            );
        }

        let has_actions = card.primary_action.is_some() || card.show_settings;
        col()
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(if layout.compact { 14. } else { 22. }))
            .py(px(14.))
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(div().mb(px(2.)).child(icon(
                card.icon,
                if layout.compact { 24. } else { 28. },
                icon_color,
            )))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("composer-ink"))
                    .text_center()
                    .whitespace_normal()
                    .child(card.title.clone()),
            )
            .child(
                div()
                    .max_w(px(250.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(t.c("text-tertiary"))
                    .text_center()
                    .whitespace_normal()
                    .child(card.desc.clone()),
            )
            .when(has_actions, |d| d.child(actions))
    }

    fn render_settings_section(
        &self,
        id: usize,
        snap: &SessionSnapshot<'_>,
        body: &BodyView<'_>,
        token: u32,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        match body {
            BodyView::DraftModels { .. } => match snap.options {
                OptionsView::Missing | OptionsView::Loading => Some(
                    row()
                        .flex_shrink_0()
                        .px(px(10.))
                        .py(px(7.))
                        .justify_between()
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Effort", "思考强度")),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Loading…", "加载中…")),
                        ),
                ),
                OptionsView::Saving => Some(
                    div()
                        .flex_shrink_0()
                        .px(px(10.))
                        .py(px(7.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Applying selection…", "正在应用所选配置…")),
                ),
                OptionsView::Failed(err) => {
                    let retry = t.tr("Retry", "重试");
                    Some(
                        row()
                            .flex_shrink_0()
                            .px(px(10.))
                            .py(px(7.))
                            .justify_between()
                            .gap(px(8.))
                            .border_t_1()
                            .border_color(t.c("border-subtle"))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("danger"))
                                    .child(options::error_label(err, t)),
                            )
                            .child(
                                row()
                                    .id("live-options-retry")
                                    .flex_shrink_0()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .gap(px(4.))
                                    .rounded(px(5.))
                                    .bg(t.c("bg-selected"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .role(gpui::Role::Button)
                                    .aria_label(retry)
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(|s| {
                                        s.shadow(inset_ring(t.c("focus-ring-color")))
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .child(icon("RefreshIcon", 11., t.c("text-secondary")))
                                    .child(retry)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.active == id
                                            && this.composer.open_menu == Some(ComposerMenu::Model)
                                        {
                                            this.load_options(cx);
                                        }
                                    })),
                            ),
                    )
                }
                OptionsView::Ready(_) => self.render_segmented_groups(id, snap, token, layout, cx),
            },
            BodyView::SessionReady {
                has_settings: true, ..
            } => self.render_segmented_groups(id, snap, token, layout, cx),
            _ => None,
        }
    }

    fn render_segmented_groups(
        &self,
        id: usize,
        snap: &SessionSnapshot<'_>,
        token: u32,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let effort = snap.options.group(Kind::Effort);
        let speed = snap.options.group(Kind::Speed);
        if effort.is_none() && speed.is_none() {
            return None;
        }
        let t = self.theme;
        let section = col()
            .id("live-model-settings")
            .flex_shrink_0()
            .max_h(px((layout.height * 0.46).max(96.)))
            .overflow_y_scroll()
            .px(px(8.))
            .py(px(6.))
            .gap(px(8.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .when_some(effort, |d, group| {
                d.child(self.render_segmented_control(id, group, "live-effort", token, layout, cx))
            })
            .when_some(speed, |d, group| {
                d.child(self.render_segmented_control(id, group, "live-speed", token, layout, cx))
            });

        Some(col().flex_shrink_0().child(section))
    }

    fn render_segmented_control(
        &self,
        id: usize,
        group: &Group,
        key: &'static str,
        token: u32,
        layout: PickerLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let queued = group.choices.iter().any(|c| c.pending);
        let title = match group.kind {
            Kind::Effort => t.tr("Effort", "思考强度"),
            Kind::Speed => t.tr("Speed", "速度"),
            _ => t.tr("Option", "选项"),
        };
        let active_name = group
            .choices
            .iter()
            .find(|c| c.selected)
            .map(|c| c.name.as_str());
        let (hint_text, hint_color): (Option<String>, Hsla) = if group.disabled {
            (
                Some(t.tr("Available when idle", "空闲后可选").into()),
                t.c("text-tertiary"),
            )
        } else if queued {
            (
                Some(
                    t.tr("Queued · click current to cancel", "待切换 · 点当前项取消")
                        .into(),
                ),
                t.c("control-on"),
            )
        } else if group.kind == Kind::Speed {
            (
                Some(
                    t.tr("Faster tiers may cost more", "更快档位可能增加费用")
                        .into(),
                ),
                t.c("text-tertiary"),
            )
        } else if let Some(name) = active_name {
            let color = if is_intense_effort(name) {
                t.c("composer-ultra-text")
            } else {
                t.c("text-tertiary")
            };
            (Some(name.to_owned()), color)
        } else {
            (None, t.c("text-tertiary"))
        };

        let thumb_border = segment_thumb_border(t);
        let wrap = group.choices.len() > 4 || (layout.compact && group.choices.len() > 3);

        let track = row()
            .w_full()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(t.c("segment-track"))
            .when(wrap, |d| d.flex_wrap())
            .when(group.disabled, |d| d.opacity(0.5))
            .children(group.choices.iter().enumerate().map(|(index, choice)| {
                let pick = Pick {
                    token,
                    kind: group.kind,
                    index,
                };
                let unchanged = choice.pending || (choice.selected && !queued);
                let intense = match group.kind {
                    Kind::Effort => is_intense_effort(&choice.name),
                    Kind::Speed => speed_badge_tone(&choice.name) == Some(SpeedTone::Intense),
                    _ => false,
                };
                let fg = if choice.pending {
                    t.c("control-on")
                } else if choice.selected && intense {
                    if group.kind == Kind::Speed {
                        t.c("warning")
                    } else {
                        t.c("composer-ultra-text")
                    }
                } else if choice.selected {
                    t.c("segment-text-active")
                } else {
                    t.c("segment-text")
                };

                row()
                    .id((key, index))
                    .flex_1()
                    .min_w(px(if wrap { 64. } else { 0. }))
                    .h(px(24.))
                    .px(px(6.))
                    .gap(px(3.))
                    .justify_center()
                    .rounded(px(6.))
                    .aria_label(SharedString::new(choice.name.clone()))
                    .aria_selected(choice.selected)
                    .when(choice.selected, |d| {
                        d.bg(t.c("segment-thumb"))
                            .border_1()
                            .border_color(thumb_border)
                    })
                    .when(!choice.selected && choice.pending, |d| {
                        d.bg(t.c("control-on-tint"))
                            .border_1()
                            .border_color(t.c("control-on").opacity(0.55))
                    })
                    .when(group.disabled, |d| {
                        d.role(gpui::Role::Group).cursor_default()
                    })
                    .when(!group.disabled, |d| {
                        d.role(gpui::Role::Button)
                            .cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|s| s.shadow(inset_ring(t.c("focus-ring-color"))))
                            .when(!choice.selected && !choice.pending, |s| {
                                s.hover(|h| {
                                    h.bg(t.c("bg-hover")).text_color(t.c("segment-text-hover"))
                                })
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.active != id
                                    || this.composer.open_menu != Some(ComposerMenu::Model)
                                {
                                    return;
                                }
                                if unchanged {
                                    this.composer.open_menu = None;
                                    this.composer.focus(window, cx);
                                    cx.notify();
                                } else {
                                    this.change_option(id, pick, false, cx);
                                }
                            }))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(choice.name.clone()),
                    )
            }));

        col()
            .w_full()
            .flex_shrink_0()
            .gap(px(5.))
            .child(
                row()
                    .px(px(2.))
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(title),
                    )
                    .when_some(hint_text, |d, hint| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(hint_color)
                                .child(hint),
                        )
                    }),
            )
            .child(track)
    }
}
