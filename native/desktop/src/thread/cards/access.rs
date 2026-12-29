//! Upstream-aligned AccessCard (PermissionRequest) and separator Marker renderers.
use gpui::{
    BoxShadow, Context, Div, FontWeight, HighlightStyle, InteractiveElement as _, MouseButton,
    ParentElement as _, Role, StatefulInteractiveElement as _, Styled as _, StyledText, div,
    linear_color_stop, linear_gradient, prelude::FluentBuilder as _, px,
};

use super::CardContext;
use crate::{
    Workbench,
    review_live::{ReviewDecision, ReviewDecisionRequest},
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SettledKind {
    Allowed,
    Denied,
    Expired,
}

pub(super) struct SettledCard {
    pub kind: SettledKind,
    pub headline: String,
    pub action: String,
    pub note: String,
}

pub(super) struct PreviewItem {
    pub label: String,
    pub meta: Option<String>,
}

pub(super) struct PendingCard {
    pub agent_mark: &'static str,
    pub aria_label: String,
    pub title: StyledText,
    pub glyph: &'static str,
    pub target: String,
    pub badge: Option<&'static str>,
    pub reason: Option<gpui::AnyElement>,
    pub preview_title: String,
    pub preview: Vec<PreviewItem>,
    pub deny_label: &'static str,
    pub allow_label: &'static str,
    pub always_label: Option<&'static str>,
    pub incomplete_scope: bool,
    pub error: Option<&'static str>,
    pub disabled: bool,
    pub digest: String,
    pub anchor: Option<String>,
    pub allow: Option<ReviewDecision>,
    pub can_always: bool,
    pub can_deny: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonTone {
    Deny,
    Allow,
    Always,
}

struct ActionButtonProps {
    id: (&'static str, u64),
    label: &'static str,
    glyph: &'static str,
    shortcut: Option<&'static str>,
    tone: ButtonTone,
    enabled: bool,
    stretch: bool,
    focused: bool,
}

fn action_button(props: ActionButtonProps, t: Theme) -> gpui::Stateful<Div> {
    let ActionButtonProps {
        id,
        label,
        glyph,
        shortcut,
        tone,
        enabled,
        stretch,
        focused,
    } = props;
    let fg = match tone {
        ButtonTone::Deny => t.c("danger"),
        ButtonTone::Allow => t.c("primary-foreground"),
        ButtonTone::Always => t.c("success"),
    };
    let hover = match tone {
        ButtonTone::Deny => t.c("danger-tint"),
        ButtonTone::Allow => t.c("primary-hover-from"),
        ButtonTone::Always => t.c("success-tint"),
    };
    let base = row();
    #[cfg(feature = "visual-tests")]
    let base = {
        let target_name = format!("{}-{}", id.0, id.1 & 0xffff_ffff);
        base.on_children_prepainted(move |bounds, _, _| {
            if focused && !bounds.is_empty() {
                let mut left = bounds[0].origin.x;
                let mut top = bounds[0].origin.y;
                let mut right = bounds[0].right();
                let mut bottom = bounds[0].bottom();
                for rect in &bounds[1..] {
                    left = left.min(rect.origin.x);
                    top = top.min(rect.origin.y);
                    right = right.max(rect.right());
                    bottom = bottom.max(rect.bottom());
                }
                crate::visual_tests::record_target(
                    &target_name,
                    gpui::Bounds::from_corners(gpui::point(left, top), gpui::point(right, bottom)),
                );
            }
        })
    };
    base.id(id)
        .role(Role::Button)
        .aria_label(label)
        .when(stretch, |d| d.flex_1())
        .when(!stretch, |d| d.flex_none())
        .justify_center()
        .gap(px(6.))
        .h(px(30.))
        .pl(px(11.))
        .pr(px(if tone == ButtonTone::Always { 12. } else { 10. }))
        .rounded(px(8.))
        .text_size(px(t.ui))
        .line_height(px(20.))
        .font_weight(crate::ui::text_medium(label))
        .text_color(fg)
        .when(tone == ButtonTone::Allow, |d| d.bg(t.c("primary-from")))
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(|s| s.opacity(0.88))
                .when(focused, |b| {
                    b.focusable().tab_stop(true).focus_visible(|s| {
                        s.shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color")))
                    })
                })
        })
        .when(!enabled, |d| d.opacity(0.6))
        .child(icon(glyph, 14., fg))
        .child(label)
        .when_some(shortcut, |d, key| {
            let (key_bg, key_fg) = match tone {
                ButtonTone::Allow => (fg.opacity(0.16), fg.opacity(0.72)),
                _ => (t.c("bg-selected"), t.c("thread-quiet")),
            };
            d.child(
                row()
                    .justify_center()
                    .min_w(px(18.))
                    .h(px(18.))
                    .px(px(4.))
                    .rounded(px(4.))
                    .bg(key_bg)
                    .text_size(px(10.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(key_fg)
                    .child(key),
            )
        })
}

pub(super) fn request_title(agent: &str, action: &str, t: Theme) -> StyledText {
    let connector = t.tr(" wants to ", " 想要");
    let text = format!("{agent}{connector}{action}");
    let action_start = agent.len() + connector.len();
    styled_with_bold(
        text,
        &[
            (0, agent.len()),
            (action_start, action_start + action.len()),
        ],
        t,
    )
}

pub(super) fn styled_with_bold(
    text: String,
    bold_ranges: &[(usize, usize)],
    t: Theme,
) -> StyledText {
    let mut highlights = Vec::with_capacity(bold_ranges.len());
    for &(start, end) in bold_ranges {
        if start < end && end <= text.len() {
            highlights.push((
                start..end,
                HighlightStyle {
                    color: Some(t.c("thread-ink")),
                    font_weight: Some(crate::ui::text_medium(&text[start..end])),
                    ..Default::default()
                },
            ));
        }
    }
    StyledText::new(text).with_highlights(highlights)
}

pub(super) fn render_settled(spec: SettledCard, msg_ix: usize, focused: bool, t: Theme) -> Div {
    let (glyph, icon_color) = match spec.kind {
        SettledKind::Allowed => ("CheckmarkCircle02Icon", t.c("success")),
        SettledKind::Denied => ("CancelCircleIcon", t.c("danger")),
        SettledKind::Expired => ("Clock01Icon", t.c("thread-quiet")),
    };

    let head = if spec.action.is_empty() {
        let end = spec.headline.len();
        StyledText::new(spec.headline.clone()).with_highlights([(
            0..end,
            HighlightStyle {
                color: Some(t.c("thread-ink")),
                font_weight: Some(crate::ui::text_medium(&spec.headline)),
                ..Default::default()
            },
        )])
    } else {
        let head_len = spec.headline.len();
        let full = format!("{} · {}", spec.headline, spec.action);
        let full_len = full.len();
        StyledText::new(full).with_highlights([
            (
                0..head_len,
                HighlightStyle {
                    color: Some(t.c("thread-ink")),
                    font_weight: Some(crate::ui::text_medium(&spec.headline)),
                    ..Default::default()
                },
            ),
            (
                head_len..full_len,
                HighlightStyle {
                    color: Some(t.c("thread-quiet")),
                    font_weight: Some(FontWeight::NORMAL),
                    ..Default::default()
                },
            ),
        ])
    };

    let radius = crate::settings::themes::radius("radius-code", 9.6);
    let settled = row()
        .w_full()
        .min_w_0()
        .min_h(px(56.))
        .pl(px(16.))
        .pr(px(10.))
        .py(px(10.))
        .gap(px(10.))
        .items_center()
        .rounded(px(radius))
        .bg(t.c("bg-code-block"))
        .shadow(vec![
            BoxShadow::new(px(0.), px(0.), t.c("code-block-border"))
                .spread_radius(px(0.5))
                .inset(),
        ])
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .size(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(glyph, 16., icon_color)),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(0.))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui))
                        .line_height(px(20.))
                        .child(head),
                )
                .when(!spec.note.is_empty(), |d| {
                    d.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(16.))
                            .text_color(t.c("thread-quiet"))
                            .child(spec.note),
                    )
                }),
        );

    let wrapper = div()
        .w_full()
        .min_w_0()
        .when(crate::settings::themes::custom(), |d| {
            d.font_family("Inter")
        })
        .child(settled);
    #[cfg(feature = "visual-tests")]
    let wrapper = wrapper.on_children_prepainted(move |bounds, _, _| {
        if focused && let Some(&rect) = bounds.first() {
            crate::visual_tests::record_target(&format!("access-settled-{msg_ix}"), rect);
        }
    });
    let _ = (msg_ix, focused);
    wrapper
}

pub(super) fn render_separator_marker(text: StyledText, t: Theme) -> Div {
    let border = t.c("border-default");
    row()
        .w_full()
        .min_w_0()
        .min_h(px(16.))
        .items_center()
        .gap(px(8.))
        .child(div().flex_1().min_w(px(16.)).h(px(1.)).bg(linear_gradient(
            90.,
            linear_color_stop(border.opacity(0.), 0.),
            linear_color_stop(border, 0.6),
        )))
        .child(
            row()
                .flex_initial()
                .min_w_0()
                .items_center()
                .gap(px(6.))
                .child(icon("InformationCircleIcon", 14., t.c("thread-muted")))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(t.ui - 1.))
                        .line_height(px(16.))
                        .text_color(t.c("thread-muted"))
                        .child(text),
                ),
        )
        .child(div().flex_1().min_w(px(16.)).h(px(1.)).bg(linear_gradient(
            90.,
            linear_color_stop(border, 0.4),
            linear_color_stop(border.opacity(0.), 1.),
        )))
}

pub(super) fn render_pending(
    spec: PendingCard,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = card.t;
    let narrow = card.width < 340.;
    let hide_kbd = narrow || card.width < if t.zh { 380. } else { 440. };
    let session_ix = card.session_ix;
    let msg_ix = card.msg_ix;
    let key = ((session_ix as u64) << 32) | (msg_ix as u64);
    let enabled = !spec.disabled && card.focused && spec.anchor.is_some();

    let key_anchor = spec.anchor.clone();
    let key_digest = spec.digest.clone();
    let allow = spec.allow.filter(|_| !spec.incomplete_scope);
    let key_deny = enabled && spec.can_deny;

    let avatar = div()
        .flex_none()
        .size(px(28.))
        .rounded(px(7.))
        .bg(t.c("bg-surface"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("border-subtle")))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(icon(
            spec.agent_mark,
            16.,
            crate::sidebar::agent_mark_color(spec.agent_mark, t),
        ));

    let heading = col()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(px(t.ui))
                .line_height(px(20.))
                .text_color(t.c("thread-prose"))
                .child(spec.title)
                .when_some(spec.badge, |d, label| {
                    d.flex().flex_wrap().items_center().gap(px(6.)).child(
                        div()
                            .flex_none()
                            .rounded(px(4.))
                            .bg(t.c("bg-subtle"))
                            .px(px(6.))
                            .text_size(px(11. * t.ui_scale()))
                            .line_height(px(18. * t.ui_scale()))
                            .text_color(t.c("text-tertiary"))
                            .child(label),
                    )
                }),
        )
        .when(!spec.target.is_empty(), |d| {
            d.child(
                row()
                    .w_full()
                    .min_w_0()
                    .mt(px(2.))
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(12.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(spec.glyph, 12., t.c("thread-quiet"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font(card.settings.code_font())
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(t.c("thread-ink"))
                            .child(spec.target),
                    ),
            )
        });

    let head = row()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(10.))
        .pt(px(12.))
        .pr(px(12.))
        .pl(px(14.))
        .child(avatar)
        .child(heading);

    // A focused child handles Enter on key-up. Keep the card shortcut from firing first.
    let child_key = |event: &gpui::KeyDownEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
        if event.keystroke.key == "enter" {
            cx.stop_propagation();
        }
    };
    let has_preview = !spec.preview.is_empty();
    let mut body = col()
        .w_full()
        .min_w_0()
        .when(!has_preview && !spec.incomplete_scope, |d| d.pb(px(14.)))
        .child(head)
        .when_some(spec.reason, |d, reason| {
            d.child(
                div()
                    .min_w_0()
                    .mt(px(6.))
                    .mr(px(14.))
                    .ml(px(if narrow { 16. } else { 52. }))
                    .pl(px(10.))
                    .border_l_2()
                    .border_color(t.c("bg-selected"))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(t.c("thread-prose"))
                    .whitespace_normal()
                    .on_key_down(child_key)
                    .child(reason),
            )
        });

    if has_preview {
        let count_text = spec.preview.len().to_string();
        let label_row = row()
            .w_full()
            .min_w_0()
            .px(px(6.))
            .mb(px(4.))
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(t.c("thread-quiet"))
                    .child(spec.preview_title),
            )
            .child(
                row()
                    .flex_none()
                    .justify_center()
                    .items_center()
                    .min_w(px(16.))
                    .h(px(16.))
                    .px(px(4.))
                    .rounded(px(4.))
                    .bg(t.c("bg-surface"))
                    .shadow(crate::ui::elevated_card_shadow(t, t.c("border-subtle")))
                    .text_size(px(10.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("thread-prose"))
                    .child(count_text),
            );

        let inner_w = (card.width - 16.).max(0.);
        let cols = if spec.preview.len() > 1 {
            ((inner_w + 8.) / 248.).floor().max(1.) as usize
        } else {
            1
        };

        let render_item = |item: PreviewItem| {
            row()
                .w_full()
                .min_w_0()
                .min_h(px(26.))
                .px(px(6.))
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(4.8))
                                .rounded(px(999.))
                                .bg(t.c("thread-quiet")),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font(card.settings.code_font())
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(t.c("thread-ink"))
                        .child(item.label),
                )
                .when_some(item.meta, |d, meta| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(t.c("thread-quiet"))
                            .child(meta),
                    )
                })
        };

        let mut list = col().w_full().min_w_0();
        if cols <= 1 {
            for item in spec.preview {
                list = list.child(render_item(item));
            }
        } else {
            let mut items = spec.preview.into_iter().peekable();
            while items.peek().is_some() {
                let mut grid_row = row().w_full().min_w_0().gap(px(8.));
                for _ in 0..cols {
                    if let Some(item) = items.next() {
                        grid_row =
                            grid_row.child(div().flex_1().min_w_0().child(render_item(item)));
                    } else {
                        grid_row = grid_row.child(div().flex_1().min_w_0());
                    }
                }
                list = list.child(grid_row);
            }
        }

        body = body.child(
            col()
                .w_full()
                .min_w_0()
                .mt(px(10.))
                .pt(px(8.))
                .px(px(8.))
                .pb(px(6.))
                .border_t(px(0.5))
                .border_color(t.c("border-subtle"))
                .child(label_row)
                .child(list),
        );
    }

    if spec.incomplete_scope {
        body = body.child(
            row()
                .min_w_0()
                .mt(px(8.))
                .mx(px(14.))
                .mb(px(10.))
                .gap(px(6.))
                .items_start()
                .child(div().pt(px(2.)).child(icon("Alert02Icon", 12.5, t.c("warning"))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(t.c("thread-quiet"))
                        .whitespace_normal()
                        .child(t.tr(
                            "Full scope cannot be shown safely here, so confirmation is disabled. You can decline safely.",
                            "无法在此完整展示全部影响范围，已禁止确认操作；可安全拒绝。",
                        )),
                ),
        );
    }

    let mut buttons = row()
        .on_key_down(child_key)
        .w_full()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .pt(px(8.))
        .pr(px(12.))
        .pb(px(10.))
        .pl(px(14.))
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"));

    if spec.can_deny {
        let anchor = spec.anchor.clone();
        let digest = spec.digest.clone();
        let deny_btn = action_button(
            ActionButtonProps {
                id: ("access-deny", key),
                label: spec.deny_label,
                glyph: "Cancel01Icon",
                shortcut: (!hide_kbd).then_some("Esc"),
                tone: ButtonTone::Deny,
                enabled,
                stretch: narrow,
                focused: card.focused,
            },
            t,
        )
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .when(enabled, |d| {
            d.on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if let Some(anchor) = anchor.clone() {
                    this.send_review_decision(
                        ReviewDecisionRequest {
                            session_ix,
                            msg_ix,
                            anchor,
                            digest: digest.clone(),
                            decision: ReviewDecision::Skip,
                            option_id: None,
                            note: None,
                            action_id: None,
                            state: None,
                        },
                        cx,
                    );
                    this.composer.focus(window, cx);
                }
            }))
        });
        buttons = buttons.child(deny_btn);
    }

    if let Some(decision) = allow {
        let anchor = spec.anchor.clone();
        let digest = spec.digest.clone();
        let allow_btn = action_button(
            ActionButtonProps {
                id: ("access-allow", key),
                label: spec.allow_label,
                glyph: "Tick02Icon",
                shortcut: (!hide_kbd).then_some("↵"),
                tone: ButtonTone::Allow,
                enabled,
                stretch: narrow,
                focused: card.focused,
            },
            t,
        )
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .when(enabled, |d| {
            d.on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if let Some(anchor) = anchor.clone() {
                    this.send_review_decision(
                        ReviewDecisionRequest {
                            session_ix,
                            msg_ix,
                            anchor,
                            digest: digest.clone(),
                            decision,
                            option_id: None,
                            note: None,
                            action_id: None,
                            state: None,
                        },
                        cx,
                    );
                    this.composer.focus(window, cx);
                }
            }))
        });
        buttons = buttons.child(allow_btn);
    }

    if let Some(always_label) = spec.always_label
        && spec.can_always
        && !spec.incomplete_scope
    {
        let anchor = spec.anchor.clone();
        let digest = spec.digest.clone();
        let always_btn = action_button(
            ActionButtonProps {
                id: ("access-always", key),
                label: always_label,
                glyph: "TickDouble02Icon",
                shortcut: None,
                tone: ButtonTone::Always,
                enabled,
                stretch: narrow,
                focused: card.focused,
            },
            t,
        )
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .when(enabled, |d| {
            d.on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if let Some(anchor) = anchor.clone() {
                    this.send_review_decision(
                        ReviewDecisionRequest {
                            session_ix,
                            msg_ix,
                            anchor,
                            digest: digest.clone(),
                            decision: ReviewDecision::All,
                            option_id: None,
                            note: None,
                            action_id: None,
                            state: None,
                        },
                        cx,
                    );
                    this.composer.focus(window, cx);
                }
            }))
        });
        buttons = buttons.child(always_btn);
    }

    let has_any_button = spec.can_deny
        || allow.is_some()
        || (spec.always_label.is_some() && spec.can_always && !spec.incomplete_scope);

    let radius = crate::settings::themes::radius("radius-card", 12.);
    let surface = col()
        .id(("access-card", key))
        .when(card.focused, |d| d.focusable().tab_stop(true))
        .aria_label(spec.aria_label)
        .focus_visible(|s| s.shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color"))))
        .on_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                let mods = ev.keystroke.modifiers;
                if !card.focused
                    || ev.is_held
                    || crate::keys::is_ime_preedit(&ev.keystroke)
                    || mods.alt
                    || mods.shift
                    || mods.control
                    || mods.platform
                {
                    return;
                }
                let decision = match (ev.keystroke.key.as_str(), allow) {
                    ("enter", Some(decision)) if enabled => decision,
                    ("escape", _) if key_deny => ReviewDecision::Skip,
                    _ => return,
                };
                cx.stop_propagation();
                window.prevent_default();
                if let Some(anchor) = key_anchor.clone() {
                    this.send_review_decision(
                        ReviewDecisionRequest {
                            session_ix,
                            msg_ix,
                            anchor,
                            digest: key_digest.clone(),
                            decision,
                            option_id: None,
                            note: None,
                            action_id: None,
                            state: None,
                        },
                        cx,
                    );
                    this.composer.focus(window, cx);
                }
            }),
        )
        .w_full()
        .min_w_0()
        .rounded(px(radius))
        .bg(t.c("bg-surface"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("border-default")))
        .overflow_hidden()
        .child(body)
        .when(has_any_button, |d| d.child(buttons));

    let wrapper = col()
        .w_full()
        .min_w_0()
        .when(crate::settings::themes::custom(), |d| {
            d.font_family("Inter")
        })
        .child(surface)
        .when_some(spec.error, |d, err| {
            d.child(
                div()
                    .w_full()
                    .min_w_0()
                    .mt(px(6.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(t.c("danger"))
                    .whitespace_normal()
                    .child(err),
            )
        });
    #[cfg(feature = "visual-tests")]
    let wrapper = wrapper.on_children_prepainted(move |bounds, _, _| {
        if card.focused
            && let Some(&rect) = bounds.first()
        {
            crate::visual_tests::record_target(&format!("access-card-{msg_ix}"), rect);
        }
    });
    wrapper
}
