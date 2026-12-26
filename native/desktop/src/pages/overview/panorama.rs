use crate::{
    shell::glide::bezier,
    ui::{Theme, scrollbar},
};
use gpui::{App, Div, Pixels, ScrollHandle, Window, div, point, prelude::*, px};
use std::{cell::Cell, rc::Rc, time::Instant};

#[derive(Clone, Default)]
pub(super) struct Panorama {
    scroll: ScrollHandle,
    running: Rc<Cell<Pixels>>,
}

impl Panorama {
    pub(super) fn body(&self, content: Div, narrow: bool, t: Theme) -> Div {
        let running = self.running.clone();
        let content = content.on_children_prepainted(move |children, _, _| {
            if let [cards, jobs, ..] = children.as_slice() {
                running.set(jobs.top() - cards.top());
                #[cfg(feature = "visual-tests")]
                crate::visual_tests::record_target("ov-running-section", *jobs);
            }
        });
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .id("ov-pano-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(if narrow { px(16.) } else { px(32.) })
                    .pt(if narrow { px(16.) } else { px(22.) })
                    .pb(px(48.))
                    .child(content),
            )
            .child(scrollbar("ov-pano-bar", &self.scroll, t))
    }

    pub(super) fn reveal(&self, window: &mut Window, cx: &mut App, t: Theme) {
        let start = self.scroll.offset().y;
        let end = -self.running.get().min(self.scroll.max_offset().y);
        if t.reduce_motion || start == end {
            self.scroll.set_offset(point(px(0.), end));
            window.refresh();
            return;
        }
        let now = cx.background_executor().now();
        self.animate(start, start, end, now, window);
    }

    fn animate(&self, start: Pixels, last: Pixels, end: Pixels, at: Instant, window: &mut Window) {
        let view = self.clone();
        window.on_next_frame(move |window, cx| {
            // Yield to a wheel gesture or scrollbar drag immediately.
            if !window.is_visible() || view.scroll.offset().y != last {
                return;
            }
            let elapsed = cx
                .background_executor()
                .now()
                .saturating_duration_since(at)
                .as_secs_f32();
            let p = bezier(elapsed / 0.24, [0.25, 0.1, 0.25, 1.]);
            let next = start + (end - start) * p;
            view.scroll.set_offset(point(px(0.), next));
            if p < 1. {
                view.animate(start, next, end, at, window);
            }
            window.refresh();
        });
    }
}
