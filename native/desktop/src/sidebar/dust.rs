//! Keep only paint data while a pending or confirmed deletion hides a row.
use super::{Metrics, SidebarState, Theme};
use crate::Session;
use gpui::{
    App, Bounds, ContentMask, Hsla, IntoElement, Pixels, RenderOnce, SharedString, Styled,
    TransformationMatrix, Window, canvas, div, point, px, size,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Instant};

const SWEEP_MS: f32 = 190.;
const FOLD_MS: f32 = 270.;
const END_MS: f32 = 680.;

pub(super) struct Row {
    pub bounds: Bounds<Pixels>,
    pub ink: Hsla,
    pub mark: Hsla,
    pub trailing: Option<SharedString>,
    pub pitch: Pixels,
}

struct Burst {
    id: usize,
    start: Instant,
    row: Row,
    title: SharedString,
    icon: &'static str,
    scroll: Pixels,
}

#[derive(Default)]
pub(super) struct Dust {
    pub rows: Rc<RefCell<HashMap<usize, Row>>>,
    active: RefCell<Vec<Rc<Burst>>>,
}

impl SidebarState {
    pub(crate) fn scatter_deleted_row(&self, id: usize, session: &Session, t: Theme, cx: &App) {
        if t.reduce_motion || session.archived || !self.panel_was_visible {
            return;
        }
        let Some(row) = self.dust.rows.borrow_mut().remove(&id) else {
            return;
        };
        if !self.scroll_handle.bounds().intersects(&row.bounds) {
            return;
        }
        let title = if session.title.trim().is_empty() {
            t.tr("Untitled session", "未命名会话").into()
        } else {
            session.title.clone().into()
        };
        self.dust.active.borrow_mut().push(Rc::new(Burst {
            id,
            start: cx.background_executor().now(),
            row,
            title,
            icon: session.agent,
            scroll: self.scroll_handle.offset().y,
        }));
    }

    pub(crate) fn clear_delete_motion(&self) {
        self.dust.rows.borrow_mut().clear();
        self.dust.active.borrow_mut().clear();
    }
}

impl Dust {
    pub(super) fn begin(&self, sessions: &[Session], ids: &mut Vec<usize>, t: Theme, cx: &App) {
        self.rows.borrow_mut().clear();
        let now = cx.background_executor().now();
        self.active.borrow_mut().retain(|burst| {
            if t.reduce_motion
                || burst.age(now) >= END_MS
                || !sessions
                    .get(burst.id)
                    .is_some_and(|row| row.live.is_unlisted() || row.live.deleting())
            {
                return false;
            }
            // Only the sidebar's disclosure needs a slot. It has no hitbox or focus target.
            let index = ids.partition_point(|&id| id < burst.id);
            ids.insert(index, burst.id);
            true
        });
    }

    pub(super) fn gap(&self, id: usize, t: Theme, cx: &App) -> Option<Gap> {
        let active = self.active.borrow();
        let burst = active.iter().find(|b| b.id == id)?;
        Some(Gap {
            id,
            pitch: burst.row.pitch,
            open: burst.age(cx.background_executor().now()) < FOLD_MS,
            theme: t,
        })
    }

    pub(super) fn layer(
        &self,
        t: Theme,
        scroll: gpui::ScrollHandle,
    ) -> Option<impl IntoElement + use<>> {
        let active = self.active.borrow();
        if active.is_empty() {
            return None;
        }
        let bursts = active.clone();
        Some(
            canvas(
                |_, _, _| (),
                move |viewport, _, window, cx| {
                    let now = cx.background_executor().now();
                    let m = Metrics::new(
                        window.scale_factor(),
                        t.ui_scale(),
                        viewport.size.width.as_f32(),
                    );
                    let budget = 3000. / bursts.len() as f32;
                    window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
                        for burst in &bursts {
                            let mut rect = burst.row.bounds;
                            rect.origin.y += scroll.offset().y - burst.scroll;
                            if !rect.intersects(&viewport) {
                                continue;
                            }
                            let frame = Frame {
                                age: burst.age(now),
                                bounds: rect,
                                step: ((rect.size.width.as_f32() * t.ui * 1.4 / budget).sqrt())
                                    .max(1.),
                            };
                            frame.paint(burst, m, t, window, cx);
                        }
                    });
                    window.request_animation_frame();
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

impl Burst {
    fn age(&self, now: Instant) -> f32 {
        now.saturating_duration_since(self.start).as_secs_f32() * 1000.
    }
}

#[derive(IntoElement)]
pub(super) struct Gap {
    id: usize,
    pitch: Pixels,
    open: bool,
    theme: Theme,
}

impl RenderOnce for Gap {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        crate::ui::disclosure_opt(
            ("delete-gap", self.id),
            self.open,
            self.theme,
            window,
            cx,
            |_, _| {
                div()
                    .w_full()
                    .flex_shrink_0()
                    .h(self.pitch)
                    .into_any_element()
            },
        )
        .unwrap_or_else(|| div().absolute().into_any_element())
    }
}

struct Frame {
    age: f32,
    bounds: Bounds<Pixels>,
    step: f32,
}

impl Frame {
    fn paint(&self, burst: &Burst, m: Metrics, t: Theme, window: &mut Window, cx: &App) {
        let center = self.bounds.center().y;
        let mark = Bounds::new(
            point(self.bounds.left() + px(1.), center - px(7.)),
            size(px(14.), px(14.)),
        );
        self.fragments(mark, window, |offset, alpha, window| {
            window.paint_svg(
                Bounds::new(mark.origin + offset, mark.size),
                burst.icon.into(),
                None,
                TransformationMatrix::unit(),
                burst.row.mark.opacity(alpha),
                cx,
            )
        });
        let left = self.bounds.left() + px(16.) + m.snap(8.);
        self.text(burst.title.clone(), left, px(t.ui), burst.row.ink, window);
        if let Some(trailing) = &burst.row.trailing {
            self.text(
                trailing.clone(),
                self.bounds.right() + m.snap(6.),
                m.text(11.),
                t.c("text-tertiary"),
                window,
            );
        }
        #[cfg(feature = "visual-tests")]
        crate::visual_tests::record_target(&format!("delete-dust-{}", burst.id), self.bounds);
    }

    fn text(
        &self,
        text: SharedString,
        left: Pixels,
        font_size: Pixels,
        ink: Hsla,
        window: &mut Window,
    ) {
        let run = window.text_style().to_run(text.len());
        let line = window
            .text_system()
            .shape_line(text, font_size, &[run], None);
        let baseline = self.bounds.center().y + (line.ascent - line.descent) * 0.5;
        let end = if left < self.bounds.right() {
            self.bounds.right()
        } else {
            left + line.width
        };
        let mut glyphs = line
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(move |glyph| (run.font_id, glyph)))
            .peekable();
        while let Some((font, glyph)) = glyphs.next() {
            let x = left + glyph.position.x;
            if x >= end {
                break;
            }
            let right = left + glyphs.peek().map_or(line.width, |(_, g)| g.position.x);
            let rect = Bounds::new(
                point(x, self.bounds.top()),
                size(right.min(end) - x, self.bounds.size.height),
            );
            let origin = point(x, baseline + glyph.position.y);
            self.fragments(rect, window, |offset, alpha, window| {
                if glyph.is_emoji {
                    window.paint_emoji(origin + offset, font, glyph.id, font_size)
                } else {
                    window.paint_glyph(
                        origin + offset,
                        font,
                        glyph.id,
                        font_size,
                        ink.opacity(alpha),
                    )
                }
            });
        }
    }

    // Move the clip and its atlas sprite together so each chip contains the original ink.
    fn fragments(
        &self,
        rect: Bounds<Pixels>,
        window: &mut Window,
        mut paint: impl FnMut(gpui::Point<Pixels>, f32, &mut Window) -> gpui::Result<()>,
    ) {
        let width = rect.size.width.as_f32();
        let height = rect.size.height.as_f32();
        if width <= 0. || height <= 0. {
            return;
        }
        let start =
            (rect.left() - self.bounds.left()).as_f32() / self.bounds.size.width.as_f32().max(1.);
        let elapsed = self.age - start.min(1.) * SWEEP_MS;
        if elapsed >= END_MS - SWEEP_MS {
            return;
        }
        if elapsed <= 0. {
            let _ = window.with_content_mask(Some(ContentMask { bounds: rect }), |window| {
                paint(Default::default(), 1., window)
            });
            return;
        }
        let scale = window.scale_factor();
        let step = (self.step * scale).round().max(1.) / scale;
        let mut rng = fastrand::Rng::with_seed(start.to_bits() as u64);
        for col in 0..(width / step).ceil() as usize {
            let x = col as f32 * step;
            for row in 0..(height / step).ceil() as usize {
                let y = row as f32 * step;
                let Some((offset, alpha)) = fragment(&mut rng, elapsed, scale) else {
                    continue;
                };
                let bounds = Bounds::new(
                    rect.origin + point(px(x), px(y)) + offset,
                    size(px(step.min(width - x)), px(step.min(height - y))),
                );
                let result = window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint(offset, alpha, window)
                });
                if result.is_err() {
                    return;
                }
            }
        }
    }
}

fn fragment(
    rng: &mut fastrand::Rng,
    elapsed: f32,
    scale: f32,
) -> Option<(gpui::Point<Pixels>, f32)> {
    // Consume the same number of samples even after a chip fades, so its neighbors stay on course.
    let p = ((elapsed - 48. * rng.f32()) / (270. + 165. * rng.f32())).clamp(0., 1.);
    let drift = 12. + 46. * rng.f32();
    let lift = 42. * rng.f32() - 7.;
    let snap = |value: f32| px((value * scale).round() / scale);
    (p < 1.).then(|| {
        (
            point(snap(drift * p * p), snap(-lift * p)),
            (1. - p) * (1. - p),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_start_on_the_ink_drift_right_and_up_and_fade_before_the_layer_expires() {
        let mut start = fastrand::Rng::with_seed(42);
        let mut middle = start.clone();
        let mut end = start.clone();
        let mut lift = px(0.);
        for _ in 0..100 {
            assert_eq!(
                fragment(&mut start, 0., 1.5),
                Some((Default::default(), 1.))
            );
            let (offset, alpha) = fragment(&mut middle, 200., 1.5).unwrap();
            assert!(offset.x > px(0.) && alpha > 0. && alpha < 1.);
            lift -= offset.y;
            assert!(fragment(&mut end, END_MS - SWEEP_MS, 1.5).is_none());
        }
        assert!(lift > px(0.));
    }
}
