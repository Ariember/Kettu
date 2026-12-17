//! Pin the summary to the actual visible tool rows. A bottom-aligned list
//! following the tail can report an end sentinel as its logical scroll top.
use std::{cell::Cell, ops::RangeInclusive, rc::Rc};

use super::{cards, sticky_offset};
use crate::Workbench;
use gpui::{AnyElement, Bounds, Context, Div, Pixels, canvas, point, prelude::*, px, size};

#[derive(Clone, Copy)]
struct Visible {
    start: usize,
    end: usize,
    offset: Pixels,
}

#[derive(Default)]
pub(super) struct Header(Rc<Cell<Option<Visible>>>);

impl Header {
    pub(super) fn observe(
        &self,
        row: Div,
        run: RangeInclusive<usize>,
        index: usize,
        gap: Pixels,
        padding: Pixels,
    ) -> Div {
        let slot = self.0.clone();
        row.on_children_prepainted(move |children, window, _| {
            let Some(bounds) = children.first() else {
                return;
            };
            let viewport = window.content_mask().bounds;
            let start = *run.start();
            let end = *run.end();
            // The real header still occupies the top of the first item.
            let top = bounds.top() + if index == start { gap } else { px(0.) };
            if (top < viewport.top() || (index > start && top == viewport.top()))
                && bounds.bottom() > viewport.top()
            {
                slot.set(Some(Visible {
                    start,
                    end,
                    offset: px(0.),
                }));
            }
            // Push the header out with the last step so it cannot cover the
            // closing button or the following answer.
            if index == end
                && let Some(visible) = slot.get()
                && visible.start == start
            {
                let remaining =
                    bounds.bottom() - viewport.top() - padding - px(cards::TOOL_GROUP_CLOSE_HEIGHT);
                slot.set(
                    sticky_offset(Some(remaining)).map(|offset| Visible { offset, ..visible }),
                );
            }
        })
    }

    /// This canvas comes after the list. Build its interactive child during
    /// prepaint so it uses this frame's geometry, even on a fast scroll.
    pub(super) fn layer(
        &self,
        session_ix: usize,
        width: f32,
        cx: &Context<Workbench>,
    ) -> impl IntoElement + use<> {
        let slot = self.0.clone();
        slot.set(None);
        let render = cx.processor(move |app, group: Visible, _, cx| {
            cards::render_tool_group_sticky(
                &app.sessions[session_ix].messages,
                group.start,
                group.end,
                width,
                app.theme,
                cx,
            )
            .w(px(width))
            .into_any_element()
        });
        canvas(
            move |viewport: Bounds<Pixels>, window, cx| -> Option<AnyElement> {
                let group = slot.take()?;
                let mut element = render(group, window, cx);
                let width = px(width).min(viewport.size.width);
                element.layout_as_root(
                    size(width.into(), px(cards::TOOL_GROUP_STICKY_HEIGHT).into()),
                    window,
                    cx,
                );
                let origin = point(
                    viewport.left() + (viewport.size.width - width) * 0.5,
                    viewport.top() + group.offset,
                );
                element.prepaint_at(origin, window, cx);
                Some(element)
            },
            |_, element, window, cx| {
                if let Some(mut element) = element {
                    element.paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}
