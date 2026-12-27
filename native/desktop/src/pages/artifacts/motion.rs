use super::{LiveKind, PAGE_INSET, Theme, render_kind_sketch, sketch_page_size};
use crate::{
    shell::glide::bezier,
    ui::motion::{Translate, Tween},
};
use gpui::{
    AnyElement, App, Div, SharedString, Stateful, Window, canvas, div, point, prelude::*, px, size,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

const EASE: [f32; 4] = [0.22, 1., 0.36, 1.];
const COUNT: usize = 9;

fn entry(index: usize, elapsed: f32) -> f32 {
    if index >= COUNT {
        return 1.;
    }
    bezier(((elapsed - index as f32 * 18.) / 240.).clamp(0., 1.), EASE)
}

struct State {
    start: Instant,
    hovered: RefCell<Option<SharedString>>,
    stopped: Cell<bool>,
}

pub(super) struct Grid {
    state: Rc<State>,
    elapsed: f32,
    next: Cell<usize>,
    t: Theme,
}

impl Grid {
    pub(super) fn new(window: &mut Window, cx: &mut App, t: Theme) -> Self {
        let now = cx.background_executor().now();
        let state = window
            .use_keyed_state("artifacts-grid-motion", cx, |_, _| {
                Rc::new(State {
                    start: now,
                    hovered: RefCell::default(),
                    stopped: Cell::new(false),
                })
            })
            .read(cx)
            .clone();
        let elapsed = now.saturating_duration_since(state.start).as_secs_f32() * 1000.;
        if t.reduce_motion || entry(COUNT - 1, elapsed) == 1. {
            state.stopped.set(true);
        }
        if !state.stopped.get() && window.is_visible() {
            window.request_animation_frame();
        }
        Self {
            state,
            elapsed,
            next: Cell::new(0),
            t,
        }
    }

    pub(super) fn tile(&self, card: Stateful<Div>, id: impl Into<SharedString>) -> AnyElement {
        if self.t.reduce_motion {
            return card.into_any_element();
        }
        let id = id.into();
        let owner = self.state.clone();
        let card = card.on_hover(move |&over, window, _| {
            let mut hovered = owner.hovered.borrow_mut();
            if over && !window.last_input_was_touch() {
                *hovered = Some(id.clone());
            } else if hovered.as_ref() == Some(&id) {
                *hovered = None;
            }
            window.refresh();
        });
        if self.state.stopped.get() {
            return card.into_any_element();
        }
        let index = self.next.get();
        self.next.set(index + 1);
        let p = entry(index, self.elapsed);
        if p >= 1. {
            return card.into_any_element();
        }
        let state = self.state.clone();
        Translate {
            offset: point(px(0.), px(12. * (1. - p))),
            child: card
                .opacity(p)
                .on_scroll(move |_, _, _| state.stopped.set(true))
                .into_any_element(),
        }
        .into_any_element()
    }

    pub(super) fn sketch(
        &self,
        id: &str,
        kind: LiveKind,
        title: impl Into<SharedString>,
        width: f32,
    ) -> Div {
        self.sketch_with_thumbnail(id, kind, title, width, None)
    }

    pub(super) fn sketch_with_thumbnail(
        &self,
        id: &str,
        kind: LiveKind,
        title: impl Into<SharedString>,
        width: f32,
        thumbnail: Option<Div>,
    ) -> Div {
        let t = self.t;
        let hovered = self.state.hovered.borrow().as_deref() == Some(id) && !t.reduce_motion;
        let title = title.into();
        let height = sketch_page_size(width).1 + 2. * PAGE_INSET;
        // The host can return 1,000 cards. Reserve their exact dimensions, but
        // only build the page, shadows and glow for visible rows during prepaint.
        div().flex_none().w(px(width)).h(px(height)).child(
            canvas(
                move |bounds, window, cx| {
                    if !bounds.intersects(&window.content_mask().bounds) {
                        return None;
                    }
                    let now = cx.background_executor().now();
                    let lift = window.with_global_id("sketch-lift".into(), |id, window| {
                        window.with_element_state(id, |previous: Option<Tween<1>>, window| {
                            let mut tween = previous.unwrap_or_else(|| Tween::new([0.], now));
                            let ([lift], moving) = tween.sample(
                                [if hovered { 1. } else { 0. }],
                                now,
                                420.,
                                EASE,
                                t.reduce_motion,
                            );
                            if moving && window.is_visible() {
                                window.request_animation_frame();
                            }
                            (lift, tween)
                        })
                    });
                    let mut page = render_kind_sketch(kind, title, width, lift, t, thumbnail)
                        .into_any_element();
                    page.layout_as_root(size(px(width).into(), px(height).into()), window, cx);
                    page.prepaint_at(bounds.origin, window, cx);
                    Some(page)
                },
                |_, page, window, cx| {
                    if let Some(mut page) = page {
                        page.paint(window, cx);
                    }
                },
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_nine_tiles_share_the_entrance_stagger() {
        assert_eq!(entry(0, 0.), 0.);
        assert_eq!(entry(1, 18.), 0.);
        assert!(entry(0, 18.) > 0.);
        assert_eq!(entry(0, 240.), 1.);
        assert_eq!(entry(8, 144.), 0.);
        assert_eq!(entry(8, 384.), 1.);
        assert_eq!(entry(9, 0.), 1.);
    }
}
