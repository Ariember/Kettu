//! Directory cards use a fixed row height so the live grid can keep a single page scroller.
use gpui::{AnyElement, Div, MouseButton, SharedString, Stateful, div, prelude::*, px};

use crate::Workbench;
use crate::catalog::data::TileBrand;
use crate::catalog::widgets::text_medium;
use crate::market_live::images::{ResolvedTileImage, render_market_tile_sized};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, icon, motion::Tween, row, test_target};

pub(super) const CARD_GAP: f32 = 12.;

pub(super) fn card_height(t: Theme) -> f32 {
    // Border, padding and gaps, then the tile, two lines of copy and the publisher line.
    2. + 27. + 10. + 12. + (40. + 38. + 18.) * t.ui_scale()
}

pub(super) fn card_columns(width: f32, t: Theme) -> usize {
    let min = 218. * t.ui_scale();
    if width + SCROLLBAR_WIDTH + 48. > 760. && width >= 3. * min + 2. * CARD_GAP {
        3
    } else if width >= 2. * min + CARD_GAP {
        2
    } else {
        1
    }
}

pub(super) fn card_grid(cards: Vec<AnyElement>, columns: usize) -> Div {
    let mut grid = col().w_full().gap(px(CARD_GAP));
    let mut iter = cards.into_iter().peekable();
    while iter.peek().is_some() {
        let mut line = row().w_full().flex_none().items_stretch().gap(px(CARD_GAP));
        for _ in 0..columns {
            line = line.child(div().flex_1().min_w_0().children(iter.next()));
        }
        grid = grid.child(line);
    }
    grid
}

pub(super) struct MarketEntryView {
    pub id: SharedString,
    pub tile: TileBrand,
    pub image: Option<ResolvedTileImage>,
    pub title: SharedString,
    pub publisher: SharedString,
    pub handle: Option<String>,
    pub verified: bool,
    pub kind_label: Option<&'static str>,
    pub description: SharedString,
    pub installs: Option<u64>,
    pub link: bool,
    pub installed: bool,
    pub busy: bool,
}

#[derive(IntoElement)]
struct CardSurface {
    id: SharedString,
    card: Stateful<Div>,
    theme: Theme,
}

impl RenderOnce for CardSurface {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        let t = self.theme;
        let now = cx.background_executor().now();
        let state = window.use_keyed_state(
            SharedString::from(format!("{}-hover", self.id)),
            cx,
            |_, _| (false, Tween::new([0.], now)),
        );
        let ([alpha], moving) = state.update(cx, |(over, tween), _| {
            tween.sample(
                [if *over { 1. } else { 0. }],
                now,
                140.,
                [0.25, 0.1, 0.25, 1.],
                t.reduce_motion,
            )
        });
        if moving {
            window.request_animation_frame();
        }
        self.card
            .bg(t.c("bg-hover").opacity(alpha))
            .border_color(
                t.c("border-subtle")
                    .blend(t.c("border-default").opacity(alpha)),
            )
            .on_hover(move |&over, _, cx| {
                state.update(cx, |(current, _), cx| {
                    *current = over;
                    cx.notify();
                });
            })
    }
}

fn action(entry: &MarketEntryView, t: Theme) -> Stateful<Div> {
    let (label, color) = if entry.busy {
        (t.tr("Installing…", "安装中…"), t.c("shell-muted"))
    } else if entry.installed {
        (t.tr("Installed", "已安装"), t.c("fill-ink"))
    } else if entry.link {
        (t.tr("Connect", "连接"), t.c("success"))
    } else {
        (t.tr("Install", "安装"), t.c("control-on"))
    };
    let id = SharedString::from(format!("{}-act", entry.id));
    let inactive = entry.busy || entry.installed;
    let scale = t.ui_scale();
    test_target(row(), &id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(format!("{} {}", label, entry.title))
        .flex_none()
        .h(px(26. * scale))
        .min_w(px(52.))
        .px(px(if inactive { 7. } else { 11. }))
        .gap(px(3.))
        .justify_center()
        .rounded_full()
        .whitespace_nowrap()
        .text_size(px(12.5 * scale))
        .line_height(px(16. * scale))
        .font_weight(text_medium(label))
        .bg(color.opacity(if inactive {
            0.07
        } else if entry.link {
            0.13
        } else {
            0.10
        }))
        .text_color(color.blend(t.c("fill-ink").opacity(0.24)))
        .when(!entry.busy, |el| {
            el.cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(move |s| s.border_1().border_color(t.c("focus")))
                .hover(move |s| s.bg(color.opacity(if inactive { 0.12 } else { 0.19 })))
        })
        .when(entry.busy, |el| el.cursor_default())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(label)
}

pub(super) fn render_entry_card(
    entry: MarketEntryView,
    query: &str,
    t: Theme,
    on_open: impl Fn(&mut Workbench, &mut gpui::Window, &mut gpui::Context<Workbench>) + 'static,
    on_action: impl Fn(&mut Workbench, &mut gpui::Window, &mut gpui::Context<Workbench>) + 'static,
    cx: &mut gpui::Context<Workbench>,
) -> AnyElement {
    let scale = t.ui_scale();
    let busy = entry.busy;
    let get = action(&entry, t).on_click(cx.listener(move |this, _, window, cx| {
        cx.stop_propagation();
        if !busy {
            on_action(this, window, cx);
        }
    }));
    let marked = |text: &SharedString| {
        if query.is_empty() {
            text.clone().into_any_element()
        } else {
            crate::search::archive_highlight(text, query, t)
        }
    };
    let publisher = row()
        .min_w_0()
        .gap(px(3.))
        .child(div().min_w_0().truncate().child(entry.publisher.clone()))
        .when(entry.verified, |el| {
            el.child(icon(
                "CheckmarkBadge01Icon",
                12.5 * scale,
                t.c("control-on"),
            ))
        });
    let by = if let Some(handle) = entry.handle {
        let id = SharedString::from(format!("{}-publisher", entry.id));
        test_target(publisher, &id)
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(entry.publisher)
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.text_color(t.c("control-on")).underline())
            .cursor_pointer()
            .hover(|s| s.text_color(t.c("fill-ink")).underline())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.show_market_publisher(handle.clone(), window, cx);
            }))
            .into_any_element()
    } else {
        publisher.into_any_element()
    };
    let card = col()
        .id(entry.id.clone())
        .role(gpui::Role::Button)
        .aria_label(entry.title.clone())
        .aria_description(entry.description.clone())
        .w_full()
        .min_w_0()
        .h(px(card_height(t)))
        .px(px(14.))
        .pt(px(14.))
        .pb(px(13.))
        .border_1()
        .rounded(px(14.))
        .overflow_hidden()
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(move |s| s.border_color(t.c("focus")))
        .on_click(cx.listener(move |this, _, window, cx| on_open(this, window, cx)))
        .child(
            row()
                .w_full()
                .h(px(40. * scale))
                .flex_none()
                .gap(px(11.))
                .child(render_market_tile_sized(
                    entry.image.as_ref(),
                    entry.tile,
                    40. * scale,
                    t,
                ))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .max_h(px(40. * scale))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_none()
                                .overflow_hidden()
                                .text_ellipsis()
                                .line_clamp(2)
                                .text_size(px(14. * scale))
                                .line_height(px(20. * scale))
                                .font_weight(text_medium(&entry.title))
                                .text_color(t.c("fill-ink"))
                                .child(marked(&entry.title)),
                        )
                        .when_some(entry.kind_label, |el, label| {
                            el.child(
                                div()
                                    .flex_none()
                                    .truncate()
                                    .text_size(px(12. * scale))
                                    .line_height(px(17. * scale))
                                    .text_color(t.c("shell-muted"))
                                    .child(label),
                            )
                        }),
                )
                .child(get),
        )
        .child(
            div()
                .mt(px(10.))
                .h(px(38. * scale))
                .flex_none()
                .overflow_hidden()
                .text_ellipsis()
                .line_clamp(2)
                .text_size(px(t.ui))
                .line_height(px(19. * scale))
                .text_color(t.c("text-secondary"))
                .child(marked(&entry.description)),
        )
        .child(
            row()
                .w_full()
                .min_w_0()
                .mt_auto()
                .gap(px(6.))
                .justify_between()
                .text_size(px(12. * scale))
                .line_height(px(18. * scale))
                .text_color(t.c("shell-muted"))
                .child(by)
                .when_some(entry.installs.filter(|n| *n > 0), |el, count| {
                    el.child(
                        row()
                            .flex_none()
                            .gap(px(3.))
                            .child(icon(
                                if entry.link {
                                    "PlugSocketIcon"
                                } else {
                                    "Download04Icon"
                                },
                                12. * scale,
                                t.c("shell-muted"),
                            ))
                            .child(count.to_string()),
                    )
                }),
        );
    test_target(div(), &entry.id)
        .w_full()
        .min_w_0()
        .child(CardSurface {
            id: entry.id,
            card,
            theme: t,
        })
        .into_any_element()
}
