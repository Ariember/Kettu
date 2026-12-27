use std::sync::Arc;

use gpui::{
    Context, Div, MouseButton, ObjectFit, Role, SharedString, StyledImage as _, canvas, div, img,
    prelude::*, px, rgba,
};
use gpui_component::tooltip::Tooltip;

use super::{Picture, Problem, Source, ThreadImages};
use crate::{
    Workbench,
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
            strip = strip.child(self.tile(&gallery, index, cx));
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
            grid = grid.child(self.tile(&gallery, index, cx));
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

    fn tile(&self, gallery: &Gallery, index: usize, cx: &mut Context<Workbench>) -> Div {
        let t = gallery.theme;
        let session = gallery.session;
        let pictures = gallery.pictures.clone();
        let picture = &pictures[index];
        let item = self.get(picture);
        let single = !gallery.compact && pictures.len() == 1;
        let radius = px(if gallery.compact { 8. } else { 7. });
        let id: SharedString = format!(
            "thread-image-{session}-{}-{}-{index}",
            gallery.message, gallery.segment
        )
        .into();
        let name = picture.name(t);
        let mut cell = row()
            .relative()
            .justify_center()
            .min_w_0()
            .overflow_hidden()
            .rounded(radius)
            .bg(t.c("bg-subtle"));
        if gallery.compact {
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
        let label = match item {
            Some(Ok(loaded)) => {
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
                cell = cell
                    .child(icon("Image01Icon", 15., t.c("text-disabled")))
                    .child(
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
                t.tr("Loading image…", "正在加载图片…").to_owned()
            }
        };
        if !gallery.compact && index + 1 == VISIBLE && extra > 0 {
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
                if retry {
                    app.retry_thread_image(session, &pictures[index], cx);
                } else {
                    app.open_thread_gallery(session, pictures.clone(), index, window, cx);
                }
            }));
        div()
            .min_w_0()
            .when(!gallery.compact && !single, |d| d.flex_1())
            .when(single, |d| d.max_w_full())
            .child(button)
    }
}
