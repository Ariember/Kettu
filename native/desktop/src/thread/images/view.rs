use std::sync::Arc;

use gpui::{
    Context, Div, MouseButton, ObjectFit, Role, SharedString, StyledImage as _, canvas, div, img,
    prelude::*, px, rgba,
};
use gpui_component::tooltip::Tooltip;

use super::{Picture, Problem, Source, ThreadImages, drawn};
use crate::{
    Workbench,
    session::ImageDrawing,
    thread::cards::CardContext,
    ui::{Theme, col, icon, row, test_target},
};

const VISIBLE: usize = 3;
const TOOL_CANDIDATES: usize = 12;

struct Gallery {
    session: usize,
    message: usize,
    segment: usize,
    pictures: Arc<[Picture]>,
    compact: bool,
    theme: Theme,
}

#[derive(Clone, Copy)]
struct Drawing {
    width: f32,
    height: f32,
    more: usize,
}

fn tile_id(session: usize, message: usize, segment: usize, index: usize) -> SharedString {
    format!("thread-image-{session}-{message}-{segment}-{index}").into()
}

impl ThreadImages {
    // Probe only the tail for replacements when a tool names deleted files.
    // Earlier images still count toward the badge and remain in the viewer.
    pub(super) fn strip_pictures(
        &self,
        mut pictures: Vec<Picture>,
        visible: usize,
    ) -> Option<(Arc<[Picture]>, usize)> {
        let start = pictures.len().saturating_sub(TOOL_CANDIDATES);
        for i in (start..pictures.len()).rev() {
            if matches!(pictures[i].source, Source::File { .. })
                && matches!(
                    self.get(&pictures[i]),
                    Some(Err(Problem::Missing
                        | Problem::Invalid
                        | Problem::Forbidden
                        | Problem::TooLarge))
                )
            {
                pictures.remove(i);
            }
        }
        let first = pictures.len().saturating_sub(visible).max(start);
        (first < pictures.len()).then(|| (pictures.into(), first))
    }

    pub(in crate::thread) fn strip(
        &self,
        card: CardContext<'_>,
        pictures: Vec<Picture>,
        cx: &mut Context<Workbench>,
    ) -> Option<Div> {
        let visible = if card.width < 260. {
            1
        } else if card.width < 320. {
            2
        } else {
            VISIBLE
        };
        let (pictures, first) = self.strip_pictures(pictures, visible)?;
        let gallery = Gallery {
            session: card.session_ix,
            message: card.msg_ix,
            segment: 0,
            pictures,
            compact: true,
            theme: card.t,
        };
        let mut strip = row().flex_none().gap(px(4.));
        for index in first..gallery.pictures.len() {
            strip = strip.child(self.tile(&gallery, index, None, cx));
        }
        if first > 0 {
            let session = card.session_ix;
            strip = strip.child(
                div()
                    .id(("tool-more-images", card.msg_ix))
                    .px(px(3.))
                    .rounded(px(4.))
                    .text_size(px(11. * card.t.ui_scale()))
                    .text_color(card.t.c("text-secondary"))
                    .role(Role::Button)
                    .aria_label(card.t.tr("More images", "更多图片"))
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|s| s.bg(card.t.c("bg-hover")))
                    .focus_visible(|s| s.bg(card.t.c("bg-selected")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |app, _, window, cx| {
                        cx.stop_propagation();
                        app.open_thread_gallery(session, gallery.pictures.clone(), 0, window, cx);
                    }))
                    .child(format!("+{first}")),
            );
        }
        Some(strip)
    }

    pub(in crate::thread) fn gallery(
        &self,
        session: usize,
        message: usize,
        segment: usize,
        pictures: &[Picture],
        t: Theme,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let gallery = Gallery {
            session,
            message,
            segment,
            pictures: pictures.into(),
            compact: false,
            theme: t,
        };
        let mut grid = row().w_full().max_w(px(600.)).min_w_0().gap(px(6.));
        for index in 0..pictures.len().min(VISIBLE) {
            grid = grid.child(self.tile(&gallery, index, None, cx));
        }
        if let [picture] = pictures
            && let Some(Ok(loaded)) = self.get(picture)
        {
            let (w, h) = loaded.dimensions;
            return col().min_w_0().max_w_full().gap(px(4.)).child(grid).child(
                row()
                    .max_w_full()
                    .min_w_0()
                    .gap(px(6.))
                    .text_size(px(11. * t.ui_scale()))
                    .line_height(px(16. * t.ui_scale()))
                    .text_color(t.c("text-tertiary"))
                    .child(div().min_w_0().truncate().child(picture.name(t)))
                    .child(div().flex_none().child(format!("{w} × {h}"))),
            );
        }
        grid
    }

    pub(in crate::thread) fn drawing_placeholder(
        card: CardContext<'_>,
        stage: ImageDrawing,
    ) -> Div {
        let t = card.t;
        let waiting = stage == ImageDrawing::Drawing;
        let label = if waiting {
            t.tr("Generating image", "正在生成图片")
        } else {
            t.tr("Not made", "没画出来")
        };
        let reason = match stage {
            ImageDrawing::Quota => {
                Some(t.tr("Image generation usage limit reached", "图片生成额度已用完"))
            }
            ImageDrawing::Connection => Some(t.tr("The connection dropped", "连接断开了")),
            ImageDrawing::Timeout => Some(t.tr("No answer in time", "等太久没有回应")),
            ImageDrawing::Refused => Some(t.tr(
                "The prompt did not pass the content check",
                "提示词没通过内容检查",
            )),
            _ => None,
        };
        let side = drawn::SINGLE_HEIGHT * t.ui_scale().min(card.width / drawn::WIDTH);
        // The first thumbnail uses this same id, so an already visible wait
        // state becomes its arrival animation without a synthetic media key.
        let tile = col()
            .id(tile_id(card.session_ix, card.msg_ix, 0, 0))
            .role(Role::Status)
            .aria_label(
                reason.map_or_else(|| label.to_owned(), |detail| format!("{label} · {detail}")),
            )
            .size(px(side))
            .flex_none()
            .overflow_hidden()
            .rounded(px(7.))
            .bg(t.c("bg-hover"))
            .border(px(0.5))
            .border_color(t.c("border-subtle"))
            .items_center()
            .justify_center();
        let tile = if waiting {
            tile.child(drawn::Surface {
                image: None,
                theme: t,
            })
        } else {
            tile.gap(px(4.))
                .px(px(12.))
                .text_center()
                .text_size(px(t.ui))
                .text_color(t.c("text-primary"))
                .child(icon(
                    "AlertCircleIcon",
                    18.,
                    t.c("text-tertiary").opacity(0.55),
                ))
                .when(side > 88., |d| {
                    d.child(label).when_some(reason, |d, text| {
                        d.child(
                            div()
                                .min_w_0()
                                .max_w_full()
                                .line_clamp(2)
                                .text_size(px(12. * t.ui_scale()))
                                .text_color(t.c("text-tertiary"))
                                .child(text),
                        )
                    })
                })
        };
        test_target(
            row(),
            if waiting {
                "drawn-wait"
            } else {
                "drawn-failed"
            },
        )
        .min_w_0()
        .max_w_full()
        .child(tile)
    }

    pub(in crate::thread) fn drawn_gallery(
        &self,
        card: CardContext<'_>,
        pictures: &[Picture],
        cx: &mut Context<Workbench>,
    ) -> Div {
        let session = card.session_ix;
        let message = card.msg_ix;
        let t = card.t;
        let gallery = Gallery {
            session,
            message,
            segment: 0,
            pictures: pictures.into(),
            compact: false,
            theme: t,
        };
        let layout = self.drawn_layout(pictures);
        let expanded = self.drawn.expanded(message);
        let folded = !expanded && layout.hidden > 0;
        let scale = t.ui_scale().min(card.width / drawn::WIDTH);
        let gap = px(drawn::GAP * scale);
        let mut grid = col().items_start().min_w_0().max_w_full().gap(gap);
        for (i, line) in layout.rows.iter().enumerate() {
            if folded && i == drawn::PREVIEW_ROWS {
                break;
            }
            let mut strip = row().min_w_0().max_w_full().gap(gap);
            for index in line.range.clone() {
                let ratio = layout.ratios[index];
                let mut height = line.height * scale;
                if pictures.len() == 1
                    && let Some(Ok(loaded)) = self.get(&pictures[0])
                {
                    // Never enlarge a tiny original to fill its available space.
                    let (w, h) = loaded.dimensions;
                    height = height.min(h as f32).min(w as f32 / ratio);
                }
                let more = if folded && index + 1 == pictures.len() - layout.hidden {
                    layout.hidden
                } else {
                    0
                };
                let drawing = Drawing {
                    width: ratio * height,
                    height,
                    more,
                };
                strip = strip.child(self.tile(&gallery, index, Some(drawing), cx));
            }
            grid = grid.child(strip);
        }
        if expanded && layout.hidden > 0 {
            let label = t.tr("Show less", "收起");
            let less = test_target(row(), "drawn-less")
                .id(("drawn-less", message))
                .role(Role::Button)
                .aria_label(label)
                .aria_expanded(true)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .px(px(8.))
                .py(px(2.))
                .ml(px(-8.))
                .rounded(px(5.))
                .text_size(px(12. * t.ui_scale()))
                .text_color(t.c("text-tertiary"))
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                .focus_visible(|s| s.bg(t.c("bg-selected")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    app.show_drawn_gallery(session, message, &gallery.pictures, false, window, cx);
                }))
                .child(label);
            grid = grid.child(less);
        }
        grid
    }

    fn tile(
        &self,
        gallery: &Gallery,
        index: usize,
        drawing: Option<Drawing>,
        cx: &mut Context<Workbench>,
    ) -> Div {
        let t = gallery.theme;
        let session = gallery.session;
        let pictures = gallery.pictures.clone();
        let picture = &pictures[index];
        let item = self.get(picture);
        let single = !gallery.compact && pictures.len() == 1;
        let radius = px(if gallery.compact { 8. } else { 7. });
        let id = tile_id(session, gallery.message, gallery.segment, index);
        let name = picture.name(t);
        let mut cell = row()
            .relative()
            .justify_center()
            .min_w_0()
            .overflow_hidden()
            .rounded(radius)
            .bg(t.c("bg-subtle"));
        if let Some(place) = drawing {
            cell = cell
                .group("drawn-image")
                .flex_none()
                .w(px(place.width))
                .h(px(place.height));
        } else if gallery.compact {
            cell = cell.flex_none().w(px(38.)).h(px(26.));
        } else if single && let Some(Ok(loaded)) = item {
            let (w, h) = loaded.dimensions;
            let scale = 1.0_f32.min(600. / w as f32).min(400. / h as f32);
            cell = cell
                .w(px(w as f32 * scale))
                .max_w_full()
                .h(px(h as f32 * scale));
        } else {
            cell = cell.flex_1().h(px(96.));
        }
        let extra = pictures.len().saturating_sub(VISIBLE);
        let mut retry = false;
        let mut label = match item {
            Some(Ok(loaded)) => {
                if drawing.is_some() {
                    cell = cell.child(drawn::Surface {
                        image: Some(loaded.thumb.clone()),
                        theme: t,
                    });
                } else {
                    cell = cell.child(
                        img(loaded.thumb.clone())
                            .size_full()
                            .rounded(radius)
                            .object_fit(if single {
                                ObjectFit::Contain
                            } else {
                                ObjectFit::Cover
                            }),
                    );
                }
                name
            }
            Some(Err(error)) => {
                retry = true;
                cell = cell.child(icon("RefreshIcon", 14., t.c("text-secondary")));
                let reason = error.label(t);
                if single {
                    cell = cell.child(
                        div()
                            .ml(px(6.))
                            .text_size(px(12.))
                            .text_color(t.c("text-secondary"))
                            .child(reason),
                    );
                }
                format!("{reason} · {}", t.tr("Retry", "重试"))
            }
            None => {
                let view = cx.weak_entity();
                let picture = picture.clone();
                // A virtual list can measure a row far outside the viewport.
                // Start work only if its thumbnail intersects the visible clip.
                cell = if drawing.is_some() {
                    cell.child(drawn::Surface {
                        image: None,
                        theme: t,
                    })
                } else {
                    cell.child(icon("Image01Icon", 15., t.c("text-disabled")))
                };
                if self.pending.len() < super::MAX_PENDING
                    && !self.pending.values().any(|pending| pending == &picture)
                {
                    cell = cell.child(
                        canvas(
                            move |bounds, window, cx| {
                                if bounds.intersects(&window.content_mask().bounds) {
                                    cx.defer(move |cx| {
                                        let _ = view.update(cx, |app, cx| {
                                            app.request_thread_image(session, picture, false, cx)
                                        });
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    );
                }
                t.tr("Loading image…", "正在加载图片…").to_owned()
            }
        };
        let message = gallery.message;
        let more = drawing.map_or(0, |place| place.more);
        if more > 0 {
            label = if t.zh {
                format!("再显示 {more} 张图片")
            } else if more == 1 {
                "Show 1 more image".to_owned()
            } else {
                format!("Show {more} more images")
            };
            cell = cell.child(
                test_target(row(), "drawn-more")
                    .absolute()
                    .inset_0()
                    .justify_center()
                    .rounded(radius)
                    .bg(t.c("media-badge"))
                    .text_color(t.c("media-foreground"))
                    .text_size(px(18. * t.ui_scale()))
                    .child(format!("+{more}")),
            );
        } else if drawing.is_some() && !single && matches!(item, Some(Ok(_))) {
            cell = cell.child(
                row()
                    .absolute()
                    .left(px(6.))
                    .top(px(6.))
                    .h(px(20.))
                    .px(px(6.))
                    .rounded(px(6.))
                    .bg(t.c("media-badge"))
                    .text_color(t.c("media-foreground"))
                    .text_size(px(11.))
                    .opacity(0.)
                    .group_hover("drawn-image", |s| s.opacity(1.))
                    .child(format!("#{}", index + 1)),
            );
        } else if drawing.is_none() && !gallery.compact && index + 1 == VISIBLE && extra > 0 {
            cell = cell.child(
                div()
                    .absolute()
                    .right(px(6.))
                    .bottom(px(6.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .bg(rgba(0x000000a0))
                    .text_color(t.c("media-foreground"))
                    .text_size(px(11.))
                    .line_height(px(18.))
                    .child(format!("+{extra}")),
            );
        }
        let button = test_target(cell, &id)
            .id(id)
            .role(Role::Button)
            .when(more > 0, |d| d.aria_expanded(false))
            .aria_label(label.clone())
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .hover(|s| s.opacity(0.85))
            .active(|s| s.opacity(0.70))
            .focus_visible(|s| s.border_2().border_color(t.c("focus-ring-color")))
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                if more > 0 {
                    app.show_drawn_gallery(session, message, &pictures, true, window, cx);
                } else if retry {
                    app.retry_thread_image(session, &pictures[index], cx);
                } else {
                    app.open_thread_gallery(session, pictures.clone(), index, window, cx);
                }
            }));
        div()
            .min_w_0()
            .when(drawing.is_none() && !gallery.compact && !single, |d| {
                d.flex_1()
            })
            .when(single, |d| d.max_w_full())
            .child(button)
    }
}
