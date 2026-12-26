//! The thread margin follows the loaded prompts. Full text search and older
//! history stay in the outline card so scrolling never has to index message text.
use std::{
    cell::RefCell,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, Bounds, ClickEvent, Context, FontWeight, MouseButton, MouseMoveEvent, Rgba, Role,
    Task, UniformListScrollHandle, Window, canvas, div, fill, point, prelude::*, px, size,
    uniform_list,
};

use super::{
    Mode,
    outline::{outline_count, outline_shadow},
};
use crate::{
    Message, Page, Workbench,
    session::Session,
    ui::{Theme, col, motion, row, test_target},
};

// Geometry follows https://github.com/KettuAI/Kettu/blob/e7581846d/src/renderer/src/features/session/outline/rail.ts
const REST: f32 = 5.;
const OPEN: f32 = 10.;
const ROW: f32 = 32.;
const HEADER: f32 = 28.;
const PAD: f32 = 5.;
const EDGE: f32 = 8.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Key {
    row: usize,
    history: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Hover {
    anchor: usize,
    turn: usize,
}

#[derive(Default)]
pub(super) struct Rail {
    key: Option<Key>,
    len: usize,
    prompts: Vec<usize>,
    hover: Option<Hover>,
    over_marks: bool,
    over_list: bool,
    hovered_row: Option<usize>,
    popup_top: Option<f32>,
    opening: Option<Task<()>>,
    show_list: bool,
    close: Option<Task<()>>,
    scroll: UniformListScrollHandle,
}

impl Rail {
    fn sync(&mut self, key: Key, messages: &[Message]) -> bool {
        let reset = self.key != Some(key) || messages.len() < self.len;
        if reset {
            self.key = Some(key);
            self.len = 0;
            self.prompts.clear();
        } else if messages.len() == self.len
            && matches!(messages.last(), Some(Message::User(_)))
                == self.prompts.last().is_some_and(|ix| *ix + 1 == self.len)
        {
            return false;
        }
        // An append can also replace the old tail. Revisit just that slot.
        let from = self.len.saturating_sub(1);
        let old_count = self.prompts.len();
        if self.prompts.last() == Some(&from) {
            self.prompts.pop();
        }
        self.prompts.extend(
            messages[from..]
                .iter()
                .enumerate()
                .filter_map(|(i, msg)| matches!(msg, Message::User(_)).then_some(from + i)),
        );
        self.len = messages.len();
        if reset || self.prompts.len() != old_count {
            self.fold();
        }
        reset
    }

    fn fold(&mut self) {
        self.opening = None;
        self.show_list = false;
        self.close = None;
        self.hover = None;
        self.over_marks = false;
        self.over_list = false;
        self.hovered_row = None;
        self.popup_top = None;
    }

    fn should_close(&self, key: Key) -> bool {
        self.key == Some(key) && self.hover.is_some() && !self.over_marks && !self.over_list
    }

    fn turn_at(&self, msg_ix: usize) -> usize {
        self.prompts
            .partition_point(|ix| *ix <= msg_ix)
            .saturating_sub(1)
    }

    fn message_span(&self, turns: Range<usize>) -> Range<usize> {
        // An older page may begin mid-answer. It has no loaded prompt to jump to.
        self.prompts[turns.start]..self.prompts.get(turns.end).copied().unwrap_or(self.len)
    }

    fn visible_popup(&mut self, shape: Geometry, available: f32) -> Option<Popup> {
        if !self.show_list {
            return None;
        }
        if available + 64. - shape.width() >= 154.
            && let Some(popup) = shape.popup(self.hover?, self.popup_top)
        {
            return Some(popup);
        }
        // Unmounting the list on resize does not dispatch a hover-leave event.
        self.over_list = false;
        self.hovered_row = None;
        if !self.over_marks {
            self.fold();
        }
        None
    }
}

#[derive(Clone, Copy)]
struct Geometry {
    turns: usize,
    dashes: usize,
    height: f32,
    middle: f32,
    compact: bool,
    row: f32,
    header: f32,
}

impl Geometry {
    fn new(turns: usize, height: f32, margin: f32, scale: f32, complete: bool) -> Option<Self> {
        if turns < 2 || height < 40. {
            return None;
        }
        let mut dashes = turns.min(((height * 0.5 + OPEN - 2.) / OPEN).floor() as usize);
        let mut middle = height * 0.5;
        let row = ROW * scale;
        let header = if complete { HEADER * scale } else { 0. };
        if height >= header + 2. * (EDGE + PAD + row) {
            // On short screens the open rail must still leave room for a
            // centered row under the header, even at the opposite anchor.
            let edge = EDGE + PAD + row / 2.;
            let reach = OPEN - REST / 2.;
            let gap = (OPEN - REST) / 2.;
            let fit = ((height - header) / 2. - edge + gap) / reach;
            dashes = dashes.min(fit.floor() as usize);
            middle = middle.max(header + edge + dashes as f32 * reach - gap);
        }
        // The left width grip begins 15px before the text column.
        Some(Self {
            turns,
            dashes,
            height,
            middle,
            compact: margin - 15. < 40.,
            row,
            header,
        })
    }

    fn width(self) -> f32 {
        if self.compact { 22. } else { 36. }
    }

    fn dash(self, turn: usize) -> usize {
        turn * self.dashes / self.turns
    }

    fn turns_for(self, dash: usize) -> Range<usize> {
        let first = |i: usize| (i * self.turns).div_ceil(self.dashes);
        first(dash)..first(dash + 1)
    }

    fn top(self, anchor: Option<usize>) -> f32 {
        let rest = self.middle - REST * self.dashes as f32 / 2.;
        match anchor {
            None => rest,
            Some(i) => rest - (i as f32 + 0.5) * (OPEN - REST),
        }
    }

    fn point(self, y: f32, previous: Option<Hover>) -> Hover {
        let anchor = previous
            .map(|p| p.anchor)
            .unwrap_or_else(|| (((y - self.top(None)) / REST) as usize).min(self.dashes - 1));
        let position = ((y - self.top(Some(anchor))) / OPEN).max(0.);
        let dash = (position as usize).min(self.dashes - 1);
        let turns = self.turns_for(dash);
        let local = ((position - dash as f32) * turns.len() as f32) as usize;
        let turn = turns.start + local.min(turns.len() - 1);
        Hover { anchor, turn }
    }

    fn center(self, point: Hover) -> f32 {
        let dash = self.dash(point.turn);
        let turns = self.turns_for(dash);
        let fraction = ((point.turn - turns.start) as f32 + 0.5) / turns.len() as f32;
        self.top(Some(point.anchor)) + OPEN * (dash as f32 + fraction)
    }

    // Align the pointed row first, then move the popup when its scroll reaches
    // either end. This also keeps short lists aligned across the horizontal gap.
    fn popup(self, point: Hover, previous: Option<f32>) -> Option<Popup> {
        let head = self.header + PAD;
        let space = self.height - 2. * (EDGE + PAD) - self.header;
        if space < 2. * self.row {
            return None;
        }
        // Reserve room for the first and last rows at this anchor. A list
        // filling the whole viewport can leave the edge rows unreachable.
        let first = self.center(Hover { turn: 0, ..point });
        let last = self.center(Hover {
            turn: self.turns - 1,
            ..point
        });
        let above = last - EDGE - head + self.row / 2.;
        let below = self.height - EDGE - PAD - first + self.row / 2.;
        let rows = (space.min(above).min(below) / self.row)
            .floor()
            .clamp(1., 9.)
            .min(self.turns as f32);
        let height = rows * self.row;
        let bottom = self.height - EDGE - height - head - PAD;
        let target = self.center(point);
        let center = (point.turn as f32 + 0.5) * self.row;
        let min = (center + self.row / 2. - height).max(0.);
        let max = (center - self.row / 2.)
            .min(self.turns as f32 * self.row - height)
            .max(min);
        let wanted = previous.map_or(center - height / 2., |y| {
            y.clamp(EDGE, bottom) + head + center - target
        });
        let top = (target - head - (center - wanted.clamp(min, max))).clamp(EDGE, bottom);
        let scroll = (center - (target - top - head)).clamp(min, max);
        Some(Popup {
            top,
            height,
            scroll,
        })
    }
}

#[derive(Clone, Copy)]
struct Popup {
    top: f32,
    height: f32,
    scroll: f32,
}

fn prompt_preview(text: &str, t: Theme) -> String {
    let head: String = text.chars().take(160).collect();
    let label = head.split_whitespace().collect::<Vec<_>>().join(" ");
    if label.is_empty() {
        t.tr("No text", "没有文字").into()
    } else {
        label
    }
}

fn matches_label(count: usize, zh: bool) -> String {
    match (count, zh) {
        (_, true) => format!("{count} 处"),
        (1, false) => "1 match".into(),
        _ => format!("{count} matches"),
    }
}

fn dash_length(compact: bool, distance: Option<usize>, reading: bool, hits: Option<usize>) -> f32 {
    let (rest, current, lengths, found) = if compact {
        (6., 11., [15., 11., 9., 7.], [4., 7., 10., 14.])
    } else {
        (8., 14., [20., 15., 12., 10.], [5., 10., 14., 20.])
    };
    if distance.is_none()
        && let Some(count) = hits
    {
        return found[count.min(3)];
    }
    let length: f32 = distance.map_or(rest, |d| lengths[d.min(3)]);
    if reading { length.max(current) } else { length }
}

#[derive(Clone, Copy)]
struct Dash {
    center: f32,
    width: f32,
    color: Rgba,
}

struct DashMotion {
    center: motion::Tween<1>,
    width: motion::Tween<1>,
    color: motion::Tween<4>,
}

impl DashMotion {
    fn new(dash: Dash, now: Instant) -> Self {
        let Rgba { r, g, b, a } = dash.color;
        Self {
            center: motion::Tween::new([dash.center], now),
            width: motion::Tween::new([dash.width], now),
            color: motion::Tween::new([r, g, b, a], now),
        }
    }

    fn sample(&mut self, dash: Dash, now: Instant, reduced: bool) -> (Dash, bool) {
        let ease = [0.22, 1., 0.36, 1.];
        let ([center], spreading) = self.center.sample([dash.center], now, 260., ease, reduced);
        let ([width], stretching) = self.width.sample([dash.width], now, 180., ease, reduced);
        let Rgba { r, g, b, a } = dash.color;
        let ([r, g, b, a], fading) =
            self.color
                .sample([r, g, b, a], now, 150., [0.2, 0.8, 0.2, 1.], reduced);
        (
            Dash {
                center,
                width,
                color: Rgba { r, g, b, a },
            },
            spreading || stretching || fading,
        )
    }
}

// The hit area follows the pointer immediately. Only the paint coordinates ease into place.
fn rail_marks(targets: Vec<Dash>, top: f32, inset: f32, reduced: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let state = window.use_keyed_state("outline-dashes", cx, |_, _| {
                RefCell::new(Vec::<DashMotion>::new())
            });
            let mut dashes = state.read(cx).borrow_mut();
            let now = Instant::now();
            if dashes.len() != targets.len() {
                dashes.clear();
                dashes.extend(targets.iter().map(|&target| DashMotion::new(target, now)));
            }
            let mut moving = false;
            for (dash, target) in dashes.iter_mut().zip(targets) {
                let (face, active) = dash.sample(target, now, reduced);
                moving |= active;
                let origin = bounds.origin + point(px(inset), px(face.center - top - 1.));
                let rect = Bounds::new(origin, size(px(face.width), px(2.)));
                window.paint_quad(fill(rect, face.color).corner_radii(px(1.)));
            }
            if moving {
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .inset_0()
}

impl Workbench {
    fn rail_session(&self, key: Key) -> Option<&Session> {
        if self.page != Page::Chat
            || self.active != key.row
            || self.overlay.is_some()
            || self.finder.rail.key != Some(key)
        {
            return None;
        }
        self.sessions
            .get(key.row)
            .filter(|session| session.history_revision == key.history && !session.archived)
    }

    fn point_rail(&mut self, key: Key, shape: Geometry, y: f32, cx: &mut Context<Self>) {
        let Some(session) = self.rail_session(key) else {
            return;
        };
        let local = y - session.list.viewport_bounds().origin.y.as_f32();
        let rail = &mut self.finder.rail;
        rail.close = None;
        if rail.prompts.len() != shape.turns {
            return;
        }
        if !rail.show_list && rail.opening.is_none() {
            rail.opening = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let rail = &mut this.finder.rail;
                    if rail.key == Some(key) && rail.over_marks {
                        rail.show_list = true;
                        cx.notify();
                    }
                });
            }));
        }
        let next = shape.point(local, rail.hover);
        if rail.hover != Some(next) || rail.hovered_row.is_some() {
            rail.hover = Some(next);
            rail.hovered_row = None;
            if let Some(popup) = shape.popup(next, rail.popup_top) {
                rail.popup_top = Some(popup.top);
                rail.scroll
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(gpui::point(px(0.), px(-popup.scroll)));
            }
            cx.notify();
        }
    }

    fn leave_rail(&mut self, key: Key, cx: &mut Context<Self>) {
        if !self.finder.rail.should_close(key) {
            return;
        }
        self.finder.rail.opening = None;
        let delay = if self.finder.rail.show_list { 220 } else { 160 };
        self.finder.rail.close = Some(cx.spawn(async move |this, cx| {
            // Leave enough time to cross the gap between the marks and the list.
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.finder.rail.should_close(key) {
                    this.finder.rail.fold();
                    cx.notify();
                }
            });
        }));
    }

    fn activate_rail(
        &mut self,
        key: Key,
        target: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.rail_session(key) else {
            return;
        };
        if let Some(ix) = target {
            if !matches!(session.messages.get(ix), Some(Message::User(_))) {
                return;
            }
            let rail = &mut self.finder.rail;
            rail.sync(key, &self.sessions[key.row].messages);
            let Ok(turn) = rail.prompts.binary_search(&ix) else {
                return;
            };
            let range = rail.message_span(turn..turn + 1);
            rail.fold();
            self.reveal_outline_turn(key.row, range, window, cx);
        } else {
            self.finder.rail.fold();
            self.begin_search(Mode::Outline, window, cx);
        }
    }

    pub(crate) fn render_outline_rail(
        &mut self,
        index: usize,
        available: f32,
        column: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, bool)> {
        let session = self.sessions.get(index)?;
        if session.archived || self.overlay.is_some() {
            self.finder.rail.fold();
            return None;
        }
        let t = self.theme;
        let key = Key {
            row: index,
            history: session.history_revision,
        };
        let rail = &mut self.finder.rail;
        let reset = rail.sync(key, &session.messages);
        let height = session.list.viewport_bounds().size.height.as_f32();
        let margin = (available - column) * 0.5 + 32.;
        if reset && height == 0. && rail.prompts.len() >= 2 {
            window.request_animation_frame();
        }
        let complete = !self.host.as_ref().is_some_and(|host| host.has_more(index));
        let Some(shape) = Geometry::new(rail.prompts.len(), height, margin, t.ui_scale(), complete)
        else {
            rail.fold();
            return None;
        };
        if rail.hover.is_some_and(|point| point.anchor >= shape.dashes) {
            rail.fold();
        }
        let popup = rail.visible_popup(shape, available);
        let hover = rail.hover;
        let reading = if session.list.is_following_tail() {
            shape.turns - 1
        } else {
            rail.turn_at(session.list.logical_scroll_top().item_ix)
        };
        let highlighted = rail.hovered_row.or_else(|| hover.map(|p| p.turn));
        let pitch = if hover.is_some() { OPEN } else { REST };
        let label = t.tr("Jump to message", "跳转到消息");
        let top = shape.top(hover.map(|point| point.anchor));
        let marks = test_target(col(), "outline-rail")
            .id(("thread-outline", index))
            .role(Role::Button)
            .aria_label(label)
            .tab_stop(true)
            .focusable()
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .cursor_pointer()
            .absolute()
            .left_0()
            .top(px(top))
            .w(px(shape.width()))
            .h(px(pitch * shape.dashes as f32))
            .on_hover(cx.listener(move |this, &over, window, cx| {
                if this.finder.rail.key != Some(key) {
                    return;
                }
                this.finder.rail.over_marks = over;
                if over {
                    this.point_rail(key, shape, window.mouse_position().y.as_f32(), cx);
                } else {
                    this.leave_rail(key, cx);
                }
            }))
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                this.point_rail(key, shape, event.position.y.as_f32(), cx);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let target = if event.is_keyboard() {
                    None
                } else {
                    let Some(session) = this.rail_session(key) else {
                        return;
                    };
                    let y = event.position().y.as_f32()
                        - session.list.viewport_bounds().origin.y.as_f32();
                    let turn = shape.point(y, this.finder.rail.hover).turn;
                    let Some(&msg) = this.finder.rail.prompts.get(turn) else {
                        return;
                    };
                    Some(msg)
                };
                this.activate_rail(key, target, window, cx);
            }));
        let mut dashes = Vec::with_capacity(shape.dashes);
        for i in 0..shape.dashes {
            let distance = highlighted.map(|turn| shape.dash(turn).abs_diff(i));
            let span = rail.message_span(shape.turns_for(i));
            let matches = self.thread.find.outline_hits(index, span);
            let hits = matches.map(|(count, _)| count);
            let current = hits.is_none() && i == shape.dash(reading);
            let color = if hits.is_some_and(|n| n > 0) {
                t.c("attention-dot").opacity(
                    if matches.is_some_and(|(_, active)| active) || distance == Some(0) {
                        1.
                    } else {
                        0.6
                    },
                )
            } else if distance == Some(0) {
                t.c("thread-ink")
            } else if hits == Some(0) {
                t.c("thread-line-strong").opacity(0.6)
            } else if current {
                t.c("thread-muted")
            } else if distance == Some(1) {
                t.c("thread-faint")
            } else {
                t.c("thread-line-strong")
            };
            dashes.push(Dash {
                center: top + (i as f32 + 0.5) * pitch,
                width: dash_length(shape.compact, distance, current, hits),
                color: color.to_rgb(),
            });
        }
        let inset = if shape.compact { 5. } else { 14. };
        let marks = marks.child(rail_marks(dashes, top, inset, t.reduce_motion));
        let mut layer = div().absolute().inset_0().child(marks);
        if let Some(popup) = popup {
            layer = layer.child(self.rail_list(key, shape, popup, available, reading, cx));
        }
        Some((layer.into_any_element(), shape.compact))
    }

    fn rail_list(
        &self,
        key: Key,
        shape: Geometry,
        popup: Popup,
        available: f32,
        reading: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = self.theme;
        let rail = &self.finder.rail;
        let highlighted = rail.hovered_row.or_else(|| rail.hover.map(|p| p.turn));
        let scale = t.ui_scale();
        let fill = Rc::new(motion::GlideFill::default());
        let highlight = fill.layer(motion::Fill::Rail, t);
        let list = uniform_list(
            ("outline-rail-turns", key.row),
            shape.turns,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let mut items = Vec::with_capacity(range.len());
                let Some(session) = this.rail_session(key) else {
                    return items;
                };
                for turn in range {
                    let Some(&ix) = this.finder.rail.prompts.get(turn) else {
                        continue;
                    };
                    let Some(Message::User(text)) = session.messages.get(ix) else {
                        continue;
                    };
                    let label = prompt_preview(text, t);
                    let span = this.finder.rail.message_span(turn..turn + 1);
                    let matches = this.thread.find.outline_hits(key.row, span);
                    let selected = matches.map_or(turn == reading, |(_, active)| active);
                    let hits = matches.map_or(0, |(count, _)| count);
                    let ink = if hits > 0 {
                        t.c("attention")
                    } else if highlighted == Some(turn) || selected {
                        t.c("thread-ink")
                    } else if matches.is_some() {
                        t.c("thread-faint").opacity(0.7)
                    } else {
                        t.c("thread-muted")
                    };
                    let working = session.running && turn + 1 == shape.turns;
                    let suffix = if hits > 0 {
                        Some(matches_label(hits, t.zh))
                    } else if working {
                        Some(t.tr("Working", "工作中").to_owned())
                    } else {
                        None
                    };
                    let description = suffix
                        .as_ref()
                        .map_or_else(|| label.clone(), |status| format!("{label} {status}"));
                    items.push(
                        row()
                            .id(("rail-prompt", ix))
                            .relative()
                            .h(px(shape.row))
                            .w_full()
                            .gap(px(10.))
                            .role(Role::Button)
                            .aria_label(description)
                            .text_color(ink)
                            .when(selected, |item| item.font_weight(FontWeight::MEDIUM))
                            .px(px(8.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(highlighted == Some(turn), |r| r.child(fill.target()))
                            .on_hover(cx.listener(move |this, &over: &bool, _, cx| {
                                let rail = &mut this.finder.rail;
                                if rail.key == Some(key) && over != (rail.hovered_row == Some(turn))
                                {
                                    rail.hovered_row = over.then_some(turn);
                                    cx.notify();
                                }
                            }))
                            .active(|s| s.bg(t.c("bg-selected")))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .when_some(suffix, |item, status| {
                                if hits > 0 {
                                    item.child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11. * scale))
                                            .text_color(ink.opacity(0.7))
                                            .child(status),
                                    )
                                } else {
                                    item.child(crate::sidebar::render_turn_dots(
                                        ("outline-working", key.row),
                                        t,
                                    ))
                                }
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.activate_rail(key, Some(ix), window, cx);
                            }))
                            .into_any_element(),
                    );
                }
                items
            }),
        )
        .track_scroll(&self.finder.rail.scroll)
        .h(px(popup.height))
        .w_full();
        let label = t.tr("Jump to message", "跳转到消息");
        let card = test_target(col(), "outline-popup")
            .id(("outline-rail-popup", key.row))
            .relative()
            .occlude()
            .w_full()
            .px(px(4.))
            .py(px(PAD - 1.))
            .rounded(px(9.))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .shadow(outline_shadow(t))
            .text_size(px(12.5 * scale))
            .line_height(px(18. * scale))
            .text_color(t.c("text-primary"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_hover(cx.listener(move |this, &over, _, cx| {
                if this.finder.rail.key != Some(key) {
                    return;
                }
                this.finder.rail.over_list = over;
                if over {
                    this.finder.rail.close = None;
                } else {
                    this.leave_rail(key, cx);
                }
            }))
            .when(shape.header > 0., |card| {
                card.child(
                    row()
                        .id("open-full-outline")
                        .h(px(shape.header))
                        .text_size(px(11. * scale))
                        .px(px(8.))
                        .gap(px(6.))
                        .cursor_pointer()
                        .role(Role::Button)
                        .aria_label(label)
                        .text_color(t.c("text-secondary"))
                        .hover(|s| s.text_color(t.c("control-on")))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .truncate()
                                .child(outline_count(shape.turns, None, t.zh)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.activate_rail(key, None, window, cx);
                        })),
                )
            })
            .child(div().relative().child(highlight).child(list));
        div()
            .absolute()
            .top(px(popup.top))
            .left(px(shape.width() + 4.))
            .w(px((available + 64. - shape.width() - 14.).min(280. * scale)))
            .child(motion::enter(
                card,
                ("outline-rail-enter", key.row),
                (-4., 0.),
                150,
                t,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dash_motion_staggers_color_length_and_spread_and_respects_reduced_motion() {
        let now = Instant::now();
        let from = Dash {
            center: 10.,
            width: 8.,
            color: gpui::black().to_rgb(),
        };
        let to = Dash {
            center: 22.,
            width: 20.,
            color: gpui::white().to_rgb(),
        };
        let mut dash = DashMotion::new(from, now);
        let (start, moving) = dash.sample(to, now, false);
        assert!(moving);
        assert_eq!((start.center, start.width), (10., 8.));
        let (middle, moving) = dash.sample(to, now + Duration::from_millis(180), false);
        assert!(moving);
        assert_eq!((middle.color.r, middle.width), (1., 20.));
        assert!(middle.center > from.center && middle.center < to.center);
        let (reduced, moving) = dash.sample(from, now + Duration::from_millis(181), true);
        assert!(!moving);
        assert_eq!(
            (reduced.color.r, reduced.center, reduced.width),
            (0., 10., 8.)
        );
    }

    #[test]
    fn packed_and_open_marks_stay_clear_of_text_and_keep_pointer_anchor() {
        assert!(Geometry::new(1, 512., 60., 1., true).is_none());
        assert!(Geometry::new(3, 0., 32., 1., true).is_none());
        for height in [40., 121., 500., 1400.] {
            for turns in [2, 3, 20, 26, 77, 5_000] {
                for margin in [32., 54., 55., 140.] {
                    let shape = Geometry::new(turns, height, margin, 1., true).unwrap();
                    assert_eq!(shape.compact, margin < 55.);
                    assert!(shape.width() + 4. <= margin);
                    if !shape.compact {
                        assert!(shape.width() + 4. <= margin - 15.);
                    }
                    for dash in 0..shape.dashes {
                        let y = shape.top(None) + (dash as f32 + 0.5) * REST;
                        let p = shape.point(y, None);
                        assert_eq!(p.anchor, dash);
                        assert_eq!(shape.dash(p.turn), dash);
                        assert_eq!(p, shape.point(y, Some(p)));
                        assert!(shape.top(Some(dash)) >= 0.);
                        assert!(shape.top(Some(dash)) + shape.dashes as f32 * OPEN <= height);
                        assert_eq!(shape.point(0., Some(p)).turn, 0);
                        assert_eq!(shape.point(height, Some(p)).turn, turns - 1);
                    }
                }
            }
        }
    }

    #[test]
    fn popup_aligns_the_pointed_row_and_keeps_it_visible_at_both_edges() {
        for (turns, height) in [
            (2, 126.),
            (26, 253.),
            (9, 500.),
            (26, 500.),
            (120, 960.),
            (5_000, 500.),
        ] {
            let shape = Geometry::new(turns, height, 55., 1., true).unwrap();
            for anchor in [0, shape.dashes / 2, shape.dashes - 1] {
                let mut top = None;
                for turn in 0..turns {
                    let point = Hover { anchor, turn };
                    let center = shape.center(point);
                    assert_eq!(shape.point(center, Some(point)), point);
                    let popup = shape.popup(point, top).unwrap();
                    let offset = turn as f32 * ROW - popup.scroll;
                    assert!(offset >= -0.01 && offset + ROW <= popup.height + 0.01);
                    assert!(popup.top >= EDGE);
                    assert!(popup.top + HEADER + 2. * PAD + popup.height <= shape.height - EDGE);
                    let row_y = popup.top + PAD + HEADER + offset + ROW / 2.;
                    assert!((row_y - center).abs() < 0.02, "turn {turn} of {turns}");
                    top = Some(popup.top);
                }
            }
        }
    }

    #[test]
    fn scaled_hover_rows_remain_under_the_pointer_with_and_without_a_count_header() {
        for scale in [12. / 13., 1., 16. / 13., 1.5] {
            for complete in [false, true] {
                let shape = Geometry::new(72, 640., 60., scale, complete).unwrap();
                assert_eq!(shape.header, if complete { HEADER * scale } else { 0. });
                assert_eq!(shape.row, ROW * scale);
                for anchor in [0, shape.dashes / 2, shape.dashes - 1] {
                    let mut top = None;
                    for turn in 0..shape.turns {
                        let point = Hover { anchor, turn };
                        let popup = shape.popup(point, top).unwrap();
                        let offset = turn as f32 * shape.row - popup.scroll;
                        assert!(offset >= -0.01 && offset + shape.row <= popup.height + 0.01);
                        let center = popup.top + PAD + shape.header + offset + shape.row / 2.;
                        assert!((center - shape.center(point)).abs() < 0.01);
                        top = Some(popup.top);
                    }
                }
            }
        }
    }

    #[test]
    fn crossing_to_the_list_keeps_it_open_in_either_event_order() {
        let key = Key { row: 3, history: 2 };
        let mut rail = Rail {
            key: Some(key),
            hover: Some(Hover { anchor: 0, turn: 1 }),
            over_marks: true,
            ..Default::default()
        };
        assert!(!rail.should_close(key));
        rail.over_list = true;
        rail.over_marks = false;
        assert!(!rail.should_close(key));
        rail.over_list = false;
        assert!(rail.should_close(key));
        rail.over_marks = true;
        assert!(!rail.should_close(key));
        rail.over_marks = false;
        assert!(!rail.should_close(Key { history: 3, ..key }));
        rail.fold();
        assert!(!rail.should_close(key));
    }

    #[test]
    fn shrinking_the_viewport_clears_a_removed_popups_hover() {
        for (height, width) in [(100., 600.), (400., 95.)] {
            let mut rail = Rail {
                hover: Some(Hover { anchor: 1, turn: 1 }),
                show_list: true,
                over_list: true,
                hovered_row: Some(0),
                ..Default::default()
            };
            assert!(
                rail.visible_popup(Geometry::new(2, 400., 32., 1., true).unwrap(), 600.)
                    .is_some()
            );
            assert!(
                rail.visible_popup(Geometry::new(2, height, 32., 1., true).unwrap(), width)
                    .is_none()
            );
            assert!(rail.hover.is_none());
            assert!(!rail.over_list && !rail.show_list);
            assert!(rail.hovered_row.is_none());
        }
    }

    #[test]
    fn a_partial_page_only_maps_find_hits_from_the_first_prompt_onward() {
        let mut rail = Rail::default();
        let messages = [
            Message::Assistant("needle".into()),
            Message::User("first".into()),
            Message::Assistant("answer".into()),
            Message::User("second".into()),
        ];
        rail.sync(Key { row: 0, history: 0 }, &messages);
        assert_eq!(rail.message_span(0..1), 1..3);
        assert_eq!(rail.message_span(1..2), 3..4);
        assert_eq!(rail.message_span(0..2), 1..4);
    }

    #[test]
    fn loading_older_messages_or_switching_rows_rebuilds_only_prompt_positions() {
        let mut rail = Rail::default();
        let mut messages = vec![
            Message::User("first".into()),
            Message::Assistant("text".into()),
        ];
        let first = Key { row: 0, history: 0 };
        assert!(rail.sync(first, &messages));
        messages.push(Message::User("second".into()));
        assert!(!rail.sync(first, &messages));
        assert_eq!(rail.prompts, [0, 2]);
        assert_eq!(rail.turn_at(1), 0);
        assert_eq!(rail.turn_at(2), 1);
        rail.hover = Some(Hover { anchor: 0, turn: 0 });
        messages.push(Message::Assistant("streaming".into()));
        rail.sync(first, &messages);
        assert!(rail.hover.is_some());
        messages[3] = Message::User("replacement".into());
        rail.sync(first, &messages);
        assert_eq!(rail.prompts, [0, 2, 3]);
        assert!(rail.hover.is_none());
        messages.insert(0, Message::User("older".into()));
        assert!(rail.sync(
            Key {
                history: 1,
                ..first
            },
            &messages
        ));
        assert_eq!(rail.prompts, [0, 1, 3, 4]);
        let other = [Message::Assistant("none".into())];
        assert!(rail.sync(Key { row: 1, ..first }, &other));
        assert!(rail.prompts.is_empty());
    }
}
