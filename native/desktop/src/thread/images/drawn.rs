//! Generated pictures share a row height. The open state belongs to this
//! session's transcript, not to the lifetime of a virtual list item.
use super::{Picture, ThreadImages};
use crate::{
    Message, Workbench,
    shell::glide::bezier,
    ui::{Theme, icon, row},
};
use gpui::{
    App, Bounds, Context, IntoElement, ListOffset, ObjectFit, RenderImage, RenderOnce, Window,
    canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::Instant,
};

pub(super) const WIDTH: f32 = 600.;
pub(super) const GAP: f32 = 8.;
pub(super) const PREVIEW_ROWS: usize = 2;
pub(super) const SINGLE_HEIGHT: f32 = 270.;
const ROW_HEIGHT: f32 = 220.;
const MAX_COLUMNS: usize = 6;

type Sizes = Vec<(u32, u32)>;

#[derive(Default)]
pub(super) struct Galleries {
    opened: VecDeque<usize>,
    // A size-only cache survives prepends and window resizes. Entries cannot
    // hold onto pictures or their file paths after the thumbnail is evicted.
    layouts: RefCell<HashMap<Sizes, Rc<Layout>>>,
}

impl Galleries {
    pub(super) fn changed(&mut self, from: usize, prepended: usize) {
        if prepended == 0 {
            self.opened.retain(|&index| index < from);
        } else {
            for index in &mut self.opened {
                if *index >= from {
                    *index += prepended;
                }
            }
        }
    }

    pub(super) fn expanded(&self, index: usize) -> bool {
        self.opened.contains(&index)
    }

    fn show_all(&mut self, index: usize, all: bool) {
        self.opened.retain(|&i| i != index);
        if all {
            self.opened.push_back(index);
            if self.opened.len() > 500 {
                self.opened.pop_front();
            }
        }
    }

    fn layout(&self, sizes: Sizes) -> Rc<Layout> {
        let mut cache = self.layouts.borrow_mut();
        if let Some(existing) = cache.get(&sizes) {
            return existing.clone();
        }
        let layout = Rc::new(Layout::new(&sizes));
        if cache.len() >= super::CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(sizes, layout.clone());
        layout
    }
}

impl ThreadImages {
    pub(super) fn drawn_layout(&self, pictures: &[Picture]) -> Rc<Layout> {
        let sizes = pictures
            .iter()
            .map(|picture| {
                self.entries
                    .get(picture)
                    .and_then(|entry| entry.result.as_ref().ok())
                    .map_or((0, 0), |loaded| loaded.dimensions)
            })
            .collect();
        self.drawn.layout(sizes)
    }
}

impl Workbench {
    pub(super) fn show_drawn_gallery(
        &mut self,
        session: usize,
        message: usize,
        pictures: &[Picture],
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.sessions.get(session) else {
            return;
        };
        if self.active != session
            || message >= row.list.item_count()
            || !matches!(
                row.messages.get(message),
                Some(Message::Tool { info: Some(info), .. })
                    if info.generated_images && info.images.as_slice() == pictures
            )
        {
            return;
        }
        let Some(images) = self.thread.images.get_mut(&session) else {
            return;
        };
        images.drawn.show_all(message, all);
        // The clicked control goes away. Hold the visible rows steady when
        // expanding and avoid a stale offset inside the removed rows on close.
        let top = row.list.logical_scroll_top();
        row.list.remeasure_items(message..message + 1);
        row.list.scroll_to(
            if top.item_ix < message || (all && top.item_ix == message) {
                top
            } else {
                ListOffset {
                    item_ix: message,
                    offset_in_item: px(0.),
                }
            },
        );
        window.focus(self.thread.focus_handle.as_ref().unwrap_or(&self.focus), cx);
        cx.notify();
    }
}

#[derive(IntoElement)]
pub(super) struct Surface {
    pub(super) image: Option<Arc<RenderImage>>,
    pub(super) theme: Theme,
}

#[derive(Clone, Copy)]
enum Stage {
    Loading(Instant),
    Arriving(Instant),
    Ready,
}

impl RenderOnce for Surface {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.theme;
        let now = Instant::now();
        // Restored thumbnails never replay the entrance. Only a placeholder
        // that was visible can start it, under the corresponding tile id.
        let state = window.use_keyed_state("drawn-stage", cx, |_, _| Cell::new(Stage::Ready));
        let stage = state.read(cx);
        let Some(image) = self.image else {
            let start = match stage.get() {
                Stage::Loading(start) => start,
                _ => now,
            };
            return row()
                .relative()
                .size_full()
                .justify_center()
                .child(icon("Image01Icon", 18., t.c("text-tertiary").opacity(0.55)))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            if t.reduce_motion || !bounds.intersects(&window.content_mask().bounds)
                            {
                                return;
                            }
                            state.read(cx).set(Stage::Loading(start));
                            window.request_animation_frame();
                            let p = (start.elapsed().as_secs_f32() / 1.8).fract();
                            let x = bounds.left() + bounds.size.width * (2. * p - 0.5);
                            let width = bounds.size.width * 0.2;
                            let color = t.c("text-primary");
                            let dim = color.opacity(0.);
                            let bright = color.opacity(0.06);
                            for (left, a, b) in [(x - width, dim, bright), (x, bright, dim)] {
                                let half = Bounds::new(
                                    point(left, bounds.top()),
                                    size(width, bounds.size.height),
                                );
                                let gradient = linear_gradient(
                                    90.,
                                    linear_color_stop(a, 0.),
                                    linear_color_stop(b, 1.),
                                );
                                window.paint_quad(fill(half, gradient));
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .into_any_element();
        };
        let progress = match stage.get() {
            _ if t.reduce_motion => 1.,
            Stage::Loading(_) => {
                stage.set(Stage::Arriving(now));
                0.
            }
            Stage::Arriving(start) => {
                bezier(start.elapsed().as_secs_f32() / 0.22, [0.22, 1., 0.36, 1.])
            }
            Stage::Ready => 1.,
        };
        if progress >= 1. {
            stage.set(Stage::Ready);
        } else {
            window.request_animation_frame();
        }
        div()
            .size_full()
            .opacity(progress)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if !bounds.intersects(&window.content_mask().bounds) {
                            return;
                        }
                        let fit = ObjectFit::Contain.get_bounds(bounds, image.size(0));
                        let scale = 1. + 0.02 * (1. - progress);
                        let picture = Bounds::centered_at(
                            fit.center(),
                            size(fit.size.width * scale, fit.size.height * scale),
                        );
                        if let Err(error) =
                            window.paint_image(bounds, picture, px(7.).into(), image, 0, false)
                        {
                            eprintln!("Cannot paint generated picture: {error}");
                        }
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}

pub(super) struct Row {
    pub(super) range: Range<usize>,
    pub(super) height: f32,
}

pub(super) struct Layout {
    pub(super) ratios: Vec<f32>,
    pub(super) rows: Vec<Row>,
    pub(super) hidden: usize,
}

impl Layout {
    fn new(sizes: &[(u32, u32)]) -> Self {
        let ratios: Vec<_> = sizes
            .iter()
            .map(|&(w, h)| match (w, h) {
                (0, _) | (_, 0) => 1.,
                _ => (w as f32 / h as f32).clamp(0.25, 4.),
            })
            .collect();
        let rows = match sizes {
            [] => vec![],
            [_] => vec![Row {
                range: 0..1,
                height: SINGLE_HEIGHT.min(480. / ratios[0]),
            }],
            _ => balanced_rows(&ratios),
        };
        let left = rows
            .get(PREVIEW_ROWS)
            .map_or(0, |row| sizes.len() - row.range.start);
        let fits = rows.iter().map(|row| row.height + GAP).sum::<f32>()
            <= PREVIEW_ROWS as f32 * (ROW_HEIGHT + GAP);
        Self {
            ratios,
            rows,
            hidden: if left == 1 && fits { 0 } else { left },
        }
    }
}

#[derive(Clone, Copy)]
struct Split {
    height: f32,
    cost: f32,
    depth: usize,
    previous: usize,
}

// Keep the cheapest way to end each prefix with 1..=6 pictures. Backlinks
// avoid copying each candidate's whole row list. The host caps a call at 24.
fn balanced_rows(ratios: &[f32]) -> Vec<Row> {
    let mut paths = vec![[None; MAX_COLUMNS + 1]; ratios.len() + 1];
    paths[0][0] = Some(Split {
        height: ROW_HEIGHT,
        cost: 0.,
        depth: 0,
        previous: 0,
    });
    for end in 1..=ratios.len() {
        let mut sum = 0.;
        for count in 1..=MAX_COLUMNS.min(end) {
            sum += ratios[end - count];
            let gap = (count - 1) as f32 * GAP;
            let limit = (WIDTH - gap) / sum;
            let mut best: Option<Split> = None;
            for (previous, before) in paths[end - count].iter().enumerate() {
                let Some(before) = before else { continue };
                let height = before.height.min(limit);
                let side = height * (sum / count as f32).sqrt();
                let mut cost = before.cost + (side / 200.).ln().powi(2) * count as f32;
                if before.depth > 0 {
                    cost += 2. * (height / before.height).ln().powi(2);
                }
                if count < ratios.len() {
                    let slack = (WIDTH - gap - height * sum).max(0.) / WIDTH;
                    cost += slack * if end == ratios.len() { 0.8 } else { 2. };
                }
                if before.depth >= PREVIEW_ROWS {
                    cost += 0.5;
                }
                if best.is_none_or(|path| cost < path.cost) {
                    best = Some(Split {
                        cost,
                        height,
                        depth: before.depth + 1,
                        previous,
                    });
                }
            }
            paths[end][count] = best;
        }
    }
    let mut end = ratios.len();
    let (mut count, best) = paths[end]
        .iter()
        .enumerate()
        .filter_map(|(i, choice)| choice.map(|part| (i, part)))
        .min_by(|(_, a), (_, b)| a.cost.total_cmp(&b.cost))
        .expect("a single picture always fits");
    let mut rows = Vec::with_capacity(best.depth);
    while end > 0 {
        let split = paths[end][count].expect("reachable row");
        rows.push(Row {
            range: end - count..end,
            height: split.height,
        });
        end -= count;
        count = split.previous;
    }
    rows.reverse();
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_portrait_and_unloaded_pictures_fit_without_reordering() {
        let sizes = [(1800, 900), (210, 840), (0, 0), (300, 300), (1800, 120)];
        let layout = Layout::new(&sizes);
        assert_eq!(layout.ratios, [2., 0.25, 1., 1., 4.]);
        let mut next = 0;
        let mut above = ROW_HEIGHT;
        for row in &layout.rows {
            assert_eq!(row.range.start, next);
            assert!(row.height > 0. && row.height <= above);
            let width = layout.ratios[row.range.clone()].iter().sum::<f32>() * row.height
                + (row.range.len() - 1) as f32 * GAP;
            assert!(width <= WIDTH + 0.01);
            next = row.range.end;
            above = row.height;
        }
        assert_eq!(next, sizes.len());
        let squares = Layout::new(&[(512, 512); 12]);
        assert_eq!(squares.hidden, 6);
        assert_eq!(squares.rows[0].range, 0..3);
        assert_eq!(squares.rows[1].range, 3..6);
    }

    #[test]
    fn gallery_disclosure_follows_history_but_not_replacement_messages() {
        let mut state = Galleries::default();
        state.show_all(2, true);
        state.changed(0, 9);
        assert!(state.expanded(11));
        state.changed(12, 0);
        assert!(state.expanded(11));
        state.changed(11, 0);
        assert!(!state.expanded(11));
    }
}
