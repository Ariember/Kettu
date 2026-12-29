//! Artifact writes in the conversation use the library's offline preview and theme.
use std::cell::Cell;

use gpui::{
    Anchor, ClipboardItem, Context, Div, FontWeight, MouseButton, Pixels, Point, Role, Window,
    anchored, canvas, deferred, div, point, prelude::*, px, relative,
};
use gpui_component::tooltip::Tooltip;

use super::{CardContext, float_shadows};
use crate::{
    Workbench,
    artifacts_live::{ArtifactSummary, LiveKind, artifact_error_label},
    pages::{
        artifacts::{page_sketch, preview_panel, sketch_shadow},
        kit::{artifact_card_shadow, artifact_page_lift_shadow},
    },
    review_live::{Review, ReviewDecision, ReviewDecisionRequest, error_text},
    ui::{
        Theme, col, icon,
        motion::{Translate, Tween},
        row, test_target,
    },
};

pub(in crate::thread) struct Menu {
    digest: String,
    at: Point<Pixels>,
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Created,
    Updated,
    Deleted,
}

impl Form {
    fn of(review: &Review) -> Self {
        match review.op.as_deref() {
            Some("delete") => Self::Deleted,
            Some("update" | "restore") => Self::Updated,
            _ => Self::Created,
        }
    }
}

struct Motion {
    hovered: Cell<bool>,
    lift: Cell<Tween<1>>,
    menu_anchor: Cell<Point<Pixels>>,
}

fn version_label(review: &Review) -> Option<String> {
    let entry = review.artifact.as_deref()?;
    let version = entry.version?;
    if Form::of(review) == Form::Updated && entry.writes > 0 && version > entry.writes {
        return Some(format!("v{} → v{version}", version - entry.writes));
    }
    Some(format!("v{version}"))
}

fn metadata(
    review: &Review,
    item: Option<&ArtifactSummary>,
    date: Option<i64>,
    busy: bool,
    t: Theme,
) -> Div {
    let kind = item.map(|i| i.kind);
    let scale = t.ui_scale();
    let action = match review.op.as_deref() {
        _ if busy => t.tr("Opening…", "正在打开…"),
        _ if item.is_some_and(|i| i.deleted_at.is_some()) => t.tr("Deleted", "已删除"),
        Some("delete") if item.is_some() => t.tr("Restored", "已恢复"),
        Some("delete") => t.tr("Deleted", "已删除"),
        Some("restore") => t.tr("Restored", "已恢复"),
        Some("update") => t.tr("Updated", "已更新"),
        Some("create") => t.tr("Created", "已创建"),
        _ => t.tr("Artifact", "产物"),
    };
    let mut line = row()
        .min_w_0()
        .overflow_hidden()
        .gap(px(6.))
        .text_size(px(12.5 * scale))
        .line_height(px(18. * scale))
        .text_color(t.c("shell-muted"))
        .whitespace_nowrap()
        .child(
            row()
                .flex_none()
                .size(px(16. * scale))
                .rounded(px(5.))
                .justify_center()
                .bg(kind.map_or(t.c("shell-chip"), |k| k.colors(t).1))
                .child(icon(
                    kind.map_or("Layers01Icon", LiveKind::icon_name),
                    11. * scale,
                    t.c("shell-faint"),
                )),
        );
    let time = date.filter(|at| *at > 0).map(|at| {
        let now = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
        crate::thread::format_came_at(at, now, t.zh)
    });
    let version = version_label(review);
    let parts = [
        kind.map(|k| k.label(t)),
        Some(action),
        version.as_deref(),
        time.as_deref(),
    ];
    for (index, part) in parts.into_iter().flatten().enumerate() {
        if index > 0 {
            line = line.child(
                div()
                    .text_color(t.c("shell-muted").opacity(0.55))
                    .child("·"),
            );
        }
        line = line.child(div().min_w_0().truncate().child(part.to_owned()));
    }
    line
}

fn blank(t: Theme) -> Div {
    col()
        .size_full()
        .gap(px(4.))
        .p(px(8.))
        .children([0.6, 1., 1., 0.7].into_iter().map(|width| {
            div()
                .w(relative(width))
                .h(px(3.))
                .rounded(px(2.))
                .bg(t.c("shell-line-strong"))
        }))
}

fn preview(
    form: Form,
    title: &str,
    kind: Option<LiveKind>,
    thumbnail: Option<Div>,
    lift: f32,
    card: CardContext<'_>,
) -> Div {
    let t = card.t;
    let scale = t.ui_scale();
    let available = (card.width - 14.).max(0.);
    let (width, height, inset, top) = match form {
        Form::Created => (available, 266., 0.07, 18.),
        Form::Updated => (
            if card.width <= 480. {
                available
            } else {
                (232. * scale).min(available * 0.51)
            },
            140.,
            0.13,
            22.,
        ),
        Form::Deleted => ((92. * scale).min(available * 0.35), 60. * scale, 0.15, 9.),
    };
    let page_w = width * (1. - 2. * inset);
    let page_h = if form == Form::Deleted {
        height
    } else if kind == Some(LiveKind::Diagram) {
        height - top - if form == Form::Updated { 13. } else { 18. }
    } else {
        page_w * 10. / 16.
    };
    let mut panel = preview_panel(kind.filter(|_| form != Form::Deleted), t)
        .w(px(width))
        .h(px(height));
    if form == Form::Updated {
        panel = panel.child(Translate {
            offset: point(px(0.), px(-5. * lift)),
            child: div()
                .absolute()
                .top(px(13.))
                .left(relative(0.165))
                .w(relative(0.67))
                .h(px((page_h + 9.).min(120.)))
                .rounded(px(6.))
                .shadow(sketch_shadow(t))
                .bg(t.c("shell-card"))
                .opacity(if t.dark { 0.8 } else { 0.55 })
                .into_any_element(),
        });
    }
    let sketch = match kind {
        Some(kind) if form != Form::Deleted => {
            page_sketch(kind, title.to_owned().into(), page_w, t)
        }
        _ => blank(t),
    };
    panel = panel.child(Translate {
        offset: point(px(0.), px(-3. * lift)),
        child: div()
            .absolute()
            .left(px(width * inset))
            .top(px(top))
            .w(px(page_w))
            .h(px(page_h))
            .rounded(px(6.))
            .overflow_hidden()
            .bg(t.c("shell-card"))
            .shadow(sketch_shadow(t))
            .group_hover("artifact-tile", move |s| {
                s.shadow(artifact_page_lift_shadow(t))
            })
            .child(sketch)
            .children(thumbnail)
            .into_any_element(),
    });
    test_target(div(), &format!("thread-artifact-preview-{}", card.msg_ix))
        .flex_none()
        .child(panel)
}

fn request(review: &Review, card: CardContext<'_>) -> Option<ReviewDecisionRequest> {
    if !card.focused
        || !card.review_ready
        || Form::of(review) == Form::Deleted
        || !review
            .actions
            .iter()
            .any(|action| action.id == ReviewDecision::Open)
    {
        return None;
    }
    Some(ReviewDecisionRequest {
        session_ix: card.session_ix,
        msg_ix: card.msg_ix,
        anchor: card.review_anchor?.to_owned(),
        digest: review.digest.clone(),
        decision: ReviewDecision::Open,
        option_id: None,
        note: None,
        action_id: None,
        state: None,
    })
}

pub(super) fn render(
    title: &str,
    review: &Review,
    card: CardContext<'_>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = card.t;
    let scale = t.ui_scale();
    let state = card.artifacts;
    let form = Form::of(review);
    let deleted = form == Form::Deleted;
    let horizontal = deleted || (form == Form::Updated && card.width > 480.);
    let title = if review.artifact.is_none() {
        title.strip_prefix("Artifact · ").unwrap_or(title)
    } else {
        title
    };
    let entry = review.artifact.as_deref();
    let item = entry.and_then(|e| state.thread_item(&e.key));
    let trashed = item.is_some_and(|i| i.deleted_at.is_some());
    let version = entry.and_then(|e| e.version);
    let now = cx.background_executor().now();
    let motion =
        window.use_keyed_state(("thread-artifact-motion", card.msg_ix), cx, |_, _| Motion {
            hovered: Cell::new(false),
            lift: Cell::new(Tween::new([0.], now)),
            menu_anchor: Cell::default(),
        });
    let m = motion.read(cx);
    let mut tween = m.lift.get();
    let target = m.hovered.get() && !deleted && !trashed && !t.reduce_motion;
    let ([lift], moving) = tween.sample(
        [if target { 1. } else { 0. }],
        now,
        420.,
        [0.22, 1., 0.36, 1.],
        t.reduce_motion,
    );
    m.lift.set(tween);
    if moving && window.is_visible() {
        window.request_animation_frame();
    }
    let busy = card.review_anchor.is_some_and(|a| {
        card.live_review
            .is_in_flight(card.session_ix, a, &review.digest)
    });
    let error = card.review_anchor.and_then(|a| {
        card.live_review
            .error_for(card.session_ix, a, &review.digest)
    });
    let live = card.focused && card.review_ready && card.review_anchor.is_some();
    let open = request(review, card).filter(|_| !busy && !trashed);
    let (image, info) = match (item, version) {
        (Some(item), Some(v))
            if live && !deleted && !trashed && item.supported && v > 0 && v <= item.version =>
        {
            let (image, info) = state.thumbnails.thread_preview(item, v, t, cx);
            (Some(image), info)
        }
        _ => (None, None),
    };
    let date = info.map(|v| v.created_at).or_else(|| {
        item.filter(|i| Some(i.version) == version)
            .map(|i| i.updated_at)
    });
    let note = info
        .and_then(|v| v.note.as_ref())
        .filter(|_| form == Form::Updated);
    let mut head = col()
        .min_w_0()
        .gap(px(2.))
        .when(horizontal, |el| el.flex_1())
        .when(!horizontal, |el| el.w_full())
        .pr(px(if trashed { 84. } else { 46. }))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14. * scale))
                .line_height(px(21. * scale))
                .text_color(t.c(if deleted || trashed {
                    "shell-muted"
                } else {
                    "shell-strong"
                }))
                .child(title.to_owned()),
        )
        .child(metadata(review, item, date, busy, t))
        .when_some(note, |el, note| {
            el.child(
                div()
                    .mt(px(3.))
                    .line_clamp(2)
                    .text_color(t.c("shell-muted"))
                    .text_size(px(12.5 * scale))
                    .line_height(px(18. * scale))
                    .child(note.clone()),
            )
        });
    head = match form {
        Form::Created => head.pt(px(8.)).pb(px(10.)).pl(px(10.)),
        Form::Updated if horizontal => head.py(px(15.)),
        Form::Updated => head.pt(px(10.)).pb(px(13.)).pl(px(13.)),
        Form::Deleted => head,
    };
    let stage = preview(form, title, item.map(|i| i.kind), image, lift, card);
    let menu = card.artifact_menu.filter(|m| m.digest == review.digest);
    let hovered = motion.clone();
    let mut tile = col()
        .id(("thread-artifact", card.msg_ix))
        .group("artifact-tile")
        .relative()
        .w_full()
        .min_w_0()
        .when(horizontal, |el| el.flex_row().items_center().gap(px(14.)))
        .p(px(6.))
        .rounded(px(20.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .shadow(artifact_card_shadow(t, false))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    tile = if form == Form::Created {
        tile.child(head).child(stage)
    } else {
        tile.child(stage).child(head)
    };
    tile = tile.when_some(open, |el, req| {
        let click = req.clone();
        let right = req.digest.clone();
        let keyboard = req.digest.clone();
        let more = req.digest.clone();
        let pos = motion.clone();
        let key_pos = motion.clone();
        let shown = menu.is_some();
        let tooltip = title.to_owned();
        el.role(Role::Button)
            .aria_label(format!("{} {title}", t.tr("Open artifact", "打开产物")))
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.border_color(t.c("focus")))
            .cursor_pointer()
            .hover(|s| {
                s.border_color(t.c("shell-line-strong"))
                    .shadow(artifact_card_shadow(t, true))
            })
            .active(|s| s.bg(t.c("bg-subtle")))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_hover(move |over, window, cx| {
                hovered
                    .read(cx)
                    .hovered
                    .set(*over && !window.last_input_was_touch());
                window.refresh();
            })
            .on_click(cx.listener(move |app, _, _, cx| {
                cx.stop_propagation();
                app.thread.artifact_menu = None;
                app.send_review_decision(click.clone(), cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |app, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    app.thread.artifact_menu = Some(Menu {
                        digest: right.clone(),
                        at: event.position,
                    });
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(move |app, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.shift && event.keystroke.key == "f10" {
                    cx.stop_propagation();
                    app.thread.artifact_menu = Some(Menu {
                        digest: keyboard.clone(),
                        at: key_pos.read(cx).menu_anchor.get(),
                    });
                    cx.notify();
                }
            }))
            .child(
                row()
                    .on_children_prepainted(move |bounds, _, cx| {
                        if let Some(b) = bounds.first() {
                            pos.read(cx)
                                .menu_anchor
                                .set(point(b.right(), b.bottom() + px(9.)));
                        }
                    })
                    .id(("thread-artifact-more", card.msg_ix))
                    .absolute()
                    .right(px(10.))
                    .top(px(10.))
                    .size(px(26.))
                    .justify_center()
                    .rounded_full()
                    .bg(t.c("shell-chip"))
                    .role(Role::Button)
                    .aria_label(t.tr("More actions", "更多操作"))
                    .aria_expanded(shown)
                    .focusable()
                    .tab_stop(true)
                    .when(!shown, |el| {
                        el.opacity(0.)
                            .group_hover("artifact-tile", |s| s.opacity(1.))
                    })
                    .focus_visible(|s| s.opacity(1.).bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("shell-chip-hover")))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        cx.stop_propagation();
                        app.thread.artifact_menu = (!shown).then(|| Menu {
                            digest: more.clone(),
                            at: motion.read(cx).menu_anchor.get(),
                        });
                        cx.notify();
                    }))
                    .child(
                        test_target(row(), &format!("thread-artifact-more-{}", card.msg_ix))
                            .child(icon("MoreHorizontalIcon", 15., t.c("shell-muted"))),
                    ),
            )
            .when_some(menu, |el, menu| el.child(actions(menu, req, item, t, cx)))
    });
    if live && let Some(item) = item.filter(|i| i.deleted_at.is_some()) {
        let id = item.id.clone();
        let label = t.tr("Restore", "恢复");
        tile = tile.child(
            test_target(row(), "thread-artifact-restore")
                .id(("thread-artifact-restore", card.msg_ix))
                .role(Role::Button)
                .aria_label(label)
                .absolute()
                .right(px(12.))
                .when(deleted, |el| el.top(px((60. * scale + 14. - 28.) / 2.)))
                .when(!deleted, |el| el.bottom(px(14.)))
                .px(px(10.))
                .h(px(28.))
                .rounded(px(8.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .text_size(px(12.5 * scale))
                .text_color(t.c("shell-text"))
                .when(state.is_action_busy(), |el| el.opacity(0.5))
                .when(!state.is_action_busy(), |el| {
                    el.focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .focus_visible(|s| s.border_color(t.c("focus")))
                        .on_click(cx.listener(move |app, _, _, cx| {
                            cx.stop_propagation();
                            app.restore_live_artifact(id.clone(), cx);
                        }))
                })
                .child(label),
        );
    }
    if live && entry.is_some() && state.needs_list_load() {
        let view = cx.weak_entity();
        tile = tile.child(
            canvas(
                move |bounds, window, cx| {
                    if bounds.intersects(&window.content_mask().bounds) {
                        cx.defer(move |cx| {
                            let _ = view.update(cx, |app, cx| app.ensure_live_artifacts_loaded(cx));
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
    }
    let failure = error.map(|e| error_text(&e.code, t)).or_else(|| {
        state
            .list_error
            .as_deref()
            .map(|code| artifact_error_label(code, t))
    });
    test_target(col(), &format!("thread-artifact-{}", card.msg_ix))
        .w_full()
        .min_w_0()
        .gap(px(4.))
        .child(tile)
        .when_some(failure, |el, label| {
            el.child(
                row()
                    .gap(px(6.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("danger"))
                    .child(label)
                    .when(
                        live && state.list_error.is_some() && error.is_none(),
                        |el| {
                            el.child(
                                div()
                                    .id(("thread-artifact-reload", card.msg_ix))
                                    .role(Role::Button)
                                    .focusable()
                                    .tab_stop(true)
                                    .cursor_pointer()
                                    .text_color(t.c("shell-text"))
                                    .underline()
                                    .on_click(cx.listener(|app, _, _, cx| {
                                        app.request_live_artifacts_list(cx)
                                    }))
                                    .child(t.tr("Retry", "重试")),
                            )
                        },
                    ),
            )
        })
}

fn actions(
    menu: &Menu,
    req: ReviewDecisionRequest,
    item: Option<&ArtifactSummary>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> impl IntoElement + use<> {
    let mut panel = col()
        .id("thread-artifact-menu")
        .role(Role::Menu)
        .w(px(232.))
        .p(px(4.))
        .rounded(px(10.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow(float_shadows(t))
        .occlude()
        .cursor_default()
        .on_mouse_down_out(cx.listener(|app, _, _, cx| {
            app.thread.artifact_menu = None;
            cx.notify();
        }));
    let option = |name: &'static str, glyph, label: &'static str| {
        test_target(row(), name)
            .id(name)
            .role(Role::MenuItem)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .w_full()
            .h(px(32. * t.ui_scale()))
            .px(px(8.))
            .gap(px(8.))
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .focus_visible(|s| s.bg(t.c("bg-selected")))
            .text_size(px(t.ui))
            .text_color(t.c("shell-text"))
            .child(icon(glyph, 15., t.c("shell-muted")))
            .child(label)
    };
    panel = panel.child(
        option(
            "artifact-entry-open",
            "ArrowUpRight01Icon",
            t.tr("Open", "打开"),
        )
        .on_click(cx.listener(move |app, _, _, cx| {
            cx.stop_propagation();
            app.thread.artifact_menu = None;
            app.send_review_decision(req.clone(), cx);
        })),
    );
    if let Some(item) = item
        && let Some(uri) = crate::composer::artifact_uri(&item.id)
    {
        let id = item.id.clone();
        panel = panel
            .child(
                option(
                    "artifact-entry-copy",
                    "Copy01Icon",
                    t.tr("Copy reference", "复制引用"),
                )
                .on_click(cx.listener(move |app, _, _, cx| {
                    cx.stop_propagation();
                    app.thread.artifact_menu = None;
                    cx.write_to_clipboard(ClipboardItem::new_string(uri.clone()));
                    app.notice(t.tr("Reference copied", "已复制引用"), cx);
                })),
            )
            .child(
                option(
                    "artifact-entry-attach",
                    "Attachment01Icon",
                    t.tr("Add to message", "添加到消息"),
                )
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.thread.artifact_menu = None;
                    app.attach_live_artifact(&id, window, cx);
                })),
            );
    }
    panel = panel.child(
        option(
            "artifact-entry-library",
            "Layers01Icon",
            t.tr("View all artifacts", "查看全部产物"),
        )
        .on_click(cx.listener(|app, _, window, cx| {
            cx.stop_propagation();
            app.thread.artifact_menu = None;
            app.navigate(crate::Page::Artifacts, window, cx);
        })),
    );
    deferred(
        anchored()
            .position(menu.at)
            .anchor(Anchor::TopRight)
            .snap_to_window_with_margin(px(8.))
            .child(panel),
    )
    .with_priority(100)
}
