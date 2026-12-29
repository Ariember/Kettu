//! Direct writes are bodyless work steps. Only proposals need an access card.
use super::{CardContext, ToolKind, ToolMeta, ToolStatus, access, agent_display_name, tool_tile};
use crate::{
    Workbench,
    review_live::{
        CardTarget, MemoryConfig, Review, ReviewDecision, ReviewDecisionRequest, ReviewStatus,
        ReviewUnsupported, error_text, preview_excerpt,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    Context, Div, InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;

pub(super) const GLYPH: &str = "Notebook01Icon";

pub(super) fn status(review: &Review) -> ToolStatus {
    if review.status == ReviewStatus::Undone {
        ToolStatus::Cancelled
    } else {
        ToolStatus::Completed
    }
}

pub(super) fn step_meta(review: &Review, t: Theme) -> ToolMeta {
    let verb = match review.op.as_deref() {
        Some("remember") => t.tr("Remembered", "记住了"),
        Some("update") => t.tr("Updated memory", "改了记忆"),
        Some("forget") => t.tr("Forgot", "忘掉了"),
        _ => t.tr("Memory", "记忆"),
    };
    ToolMeta {
        kind: ToolKind::Regular,
        status: status(review),
        has_real_body: false,
        is_hook_failure: false,
        glyph: GLYPH,
        verb: verb.into(),
        target: review.memory.as_ref().map(|m| m.title.clone().into()),
        diff_counts: None,
    }
}

fn busy(review: &Review, card: CardContext<'_>) -> bool {
    card.review_anchor.is_some_and(|anchor| {
        card.live_review
            .is_in_flight(card.session_ix, anchor, &review.digest)
            || card
                .live_review
                .awaiting_for(card.session_ix, anchor, &review.digest)
                .is_some()
    })
}

fn error(review: &Review, card: CardContext<'_>) -> Option<&'static str> {
    let err = card
        .live_review
        .error_for(card.session_ix, card.review_anchor?, &review.digest)?;
    Some(error_text(&err.code, card.t))
}

fn with_error(body: Div, review: &Review, card: CardContext<'_>) -> Div {
    let Some(message) = error(review, card) else {
        return body;
    };
    col().w_full().min_w_0().gap(px(4.)).child(body).child(
        div()
            .text_color(card.t.c("danger"))
            .text_size(px(card.t.ui - 1.))
            .child(message),
    )
}

fn link(
    body: Div,
    review: &Review,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let t = card.t;
    let title = review
        .memory
        .as_ref()
        .map(|m| m.title.clone())
        .unwrap_or_default();
    let body = body
        .id(("memory-open", card.msg_ix as u64))
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx));
    let Some(anchor) = card
        .review_anchor
        .filter(|_| card.focused && card.review_ready && !busy(review, card))
    else {
        return body;
    };
    let Some(link) = review
        .bot_links
        .iter()
        .find(|l| l.key == "open_memory" && l.kind == "memory" && l.clickable)
    else {
        return body;
    };
    let target = CardTarget {
        session_ix: card.session_ix,
        anchor: anchor.to_owned(),
        digest: review.digest.clone(),
    };
    let key = link.key.clone();
    body.role(Role::Button)
        .aria_label(format!(
            "{} {}",
            t.tr("Open memory", "打开记忆"),
            link.label
        ))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.bg(t.c("thread-hover")))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("thread-ink")))
        .active(|s| s.bg(t.c("bg-selected")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.open_review_bot_link(target.clone(), key.clone(), cx);
        }))
}

pub(super) fn render_step(
    review: &Review,
    meta: &ToolMeta,
    on_rail: bool,
    height: f32,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let CardContext {
        t,
        msg_ix,
        session_ix,
        ..
    } = card;
    let undone = meta.status == ToolStatus::Cancelled;
    let title = meta.target.clone().unwrap_or_default();
    let head = row()
        .min_w_0()
        .min_h(px(height))
        .pl(px(if on_rail { 10. } else { 6. }))
        .pr(px(10.))
        .gap(px(8.))
        .rounded(px(if on_rail { 10. } else { 8. }))
        .text_size(px(t.ui))
        .line_height(px(20. * t.ui_scale()))
        .text_color(t.c(if on_rail {
            "thread-ink"
        } else {
            "thread-quiet"
        }))
        .when(!on_rail, |d| {
            d.ml(px(-6.))
                .font_weight(crate::ui::text_medium(&meta.verb))
                .child(
                    row()
                        .size(px(16.))
                        .flex_none()
                        .justify_center()
                        .child(div().size(px(6.)).rounded_full().bg(t.c("thread-rail"))),
                )
        })
        .when(on_rail, |d| d.flex_1())
        .child(tool_tile(GLYPH, !on_rail, t))
        .child(
            row()
                .min_w_0()
                .gap(px(if on_rail { 8. } else { 0.3 * t.ui }))
                .child(div().flex_none().child(meta.verb.clone()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(on_rail, |d| d.text_color(t.c("thread-muted")))
                        .child(title.clone()),
                ),
        )
        .when(undone, |d| {
            d.child(
                div()
                    .flex_none()
                    .text_size(px(12. * t.ui_scale()))
                    .text_color(t.c("thread-muted"))
                    .child(t.tr("Undone", "已撤销")),
            )
        });
    let mut step = row().w_full().min_w_0().child(link(head, review, card, cx));
    let undoable = !undone
        && review
            .actions
            .iter()
            .any(|action| action.id == ReviewDecision::Undo);
    if undoable {
        let enabled = card
            .review_anchor
            .filter(|_| card.focused && card.review_ready && !busy(review, card));
        let digest = review.digest.clone();
        let label = if t.zh {
            format!("撤销“{title}”")
        } else {
            format!("Undo “{title}”")
        };
        let undo = row()
            .id(("memory-undo", msg_ix as u64))
            .role(Role::Button)
            .aria_label(label)
            .flex_none()
            .h(px(24. * t.ui_scale()))
            .px(px(6.))
            .gap(px(4.))
            .rounded(px(6.))
            .text_size(px(12. * t.ui_scale()))
            .text_color(t.c("thread-muted"))
            .when(enabled.is_none(), |d| d.opacity(0.5))
            .when_some(enabled.map(str::to_owned), |d, anchor| {
                d.focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("thread-hover")))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("thread-ink")))
                    .active(|s| s.bg(t.c("bg-selected")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.send_review_decision(
                            ReviewDecisionRequest {
                                session_ix,
                                msg_ix,
                                anchor: anchor.clone(),
                                digest: digest.clone(),
                                decision: ReviewDecision::Undo,
                                option_id: None,
                                note: None,
                                action_id: None,
                                state: None,
                            },
                            cx,
                        );
                    }))
            })
            .child(icon("Undo02Icon", 12., t.c("thread-muted")))
            .child(t.tr("Undo", "撤销"));
        step = step.child(undo);
    }
    #[cfg(feature = "visual-tests")]
    let step = step.on_children_prepainted(move |bounds, _, _| {
        if card.focused {
            for (name, rect) in ["memory-step", "memory-undo"].iter().zip(bounds) {
                crate::visual_tests::record_target(&format!("{name}-{msg_ix}"), rect);
            }
        }
    });
    with_error(step, review, card)
}

struct ProposalWords {
    action: &'static str,
    allow: &'static str,
    deny: &'static str,
    accepted: &'static str,
    declined: &'static str,
}

pub(super) fn proposal(
    review: &Review,
    config: &MemoryConfig,
    agent_mark: &'static str,
    name: Option<&str>,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let t = card.t;
    let bot = config.layer == "bot";
    if config.step || !(bot || config.layer == "global") {
        return None;
    }
    let op = review.op.as_deref()?;
    let words = include!(concat!(env!("OUT_DIR"), "/memory_proposals.rs"));
    let target = config.title.clone();
    if matches!(
        review.status,
        ReviewStatus::Applied | ReviewStatus::Declined
    ) {
        let accepted = review.status == ReviewStatus::Applied;
        let settled = access::render_settled(
            access::SettledCard {
                kind: if accepted {
                    access::SettledKind::Allowed
                } else {
                    access::SettledKind::Denied
                },
                headline: if accepted {
                    words.accepted
                } else {
                    words.declined
                }
                .to_owned(),
                action: String::new(),
                note: target,
            },
            card.msg_ix,
            card.focused,
            t,
        );
        let body = div()
            .w_full()
            .min_w_0()
            .child(link(settled, review, card, cx));
        return Some(with_error(body, review, card));
    }
    if review.status != ReviewStatus::Pending {
        return None;
    }
    let agent = name.unwrap_or_else(|| agent_display_name(agent_mark));
    let reason = review.preview.as_deref().map(|text| {
        let session_ix = card.session_ix;
        let expanded = card
            .review_anchor
            .is_some_and(|a| card.live_review.preview_expanded(session_ix, a));
        let (shown, more) = preview_excerpt(text, expanded);
        let toggle = card.review_anchor.filter(|_| more && card.focused);
        col()
            .w_full()
            .min_w_0()
            .child(shown)
            .when_some(toggle.map(str::to_owned), |d, anchor| {
                let label = if expanded {
                    t.tr("Show less", "收起")
                } else {
                    t.tr("Show more", "展开")
                };
                d.child(
                    div()
                        .id(("memory-more", card.msg_ix as u64))
                        .role(Role::Button)
                        .aria_label(label)
                        .aria_expanded(expanded)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .text_color(t.c("thread-muted"))
                        .hover(|s| s.text_color(t.c("thread-ink")))
                        .focus_visible(|s| s.bg(t.c("thread-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_review_preview(session_ix, anchor.clone(), cx);
                        }))
                        .child(label),
                )
            })
            .into_any_element()
    });
    let has = |id| review.actions.iter().any(|a| a.id == id);
    Some(access::render_pending(
        access::PendingCard {
            agent_mark,
            aria_label: format!(
                "{agent}{}{} · {target}",
                t.tr(" wants to ", " 想要"),
                words.action
            ),
            title: access::request_title(agent, words.action, t),
            badge: (!bot).then(|| t.tr("Global memory always asks", "全局记忆始终需确认")),
            glyph: GLYPH,
            target,
            reason,
            preview_title: String::new(),
            preview: vec![],
            deny_label: words.deny,
            allow_label: words.allow,
            always_label: None,
            incomplete_scope: review.unsupported == Some(ReviewUnsupported::IncompleteScope),
            error: error(review, card),
            disabled: !card.review_ready || busy(review, card),
            digest: review.digest.clone(),
            anchor: card.review_anchor.map(str::to_owned),
            allow: has(ReviewDecision::Remember).then_some(ReviewDecision::Remember),
            can_always: false,
            can_deny: has(ReviewDecision::Skip),
        },
        card,
        cx,
    ))
}
