//! Session panes share the same workbench and host subscriptions. The tree
//! owns geometry only. Closing or replacing a pane never deletes a session.
mod model;

use crate::{
    Page, Workbench,
    layout::HEADER,
    sidebar,
    ui::{self, Theme, icon, row},
};
use gpui::{
    AnyElement, Context, CursorStyle, DragMoveEvent, Empty, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, Point, Render, Window, div, prelude::*, px,
};
use model::{Divider, Model};
pub(crate) use model::{Model as SplitModel, TreeNode as SplitTreeNode};

#[derive(Default)]
pub(crate) struct Split {
    model: Option<Model>,
    hover: Option<Hint>,
    resize_dirty: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Hint {
    session: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct SessionDrag(pub usize);

pub(crate) struct DragLabel {
    title: String,
    agent: &'static str,
    t: Theme,
    offset: Point<Pixels>,
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .absolute()
            .left(self.offset.x + px(10.))
            .top(self.offset.y + px(8.))
            .h(px(32.))
            .max_w(px(240.))
            .pl(px(8.))
            .pr(px(10.))
            .gap(px(9.))
            .rounded(px(8.))
            .bg(self.t.c("bg-surface"))
            .text_size(px(self.t.ui))
            .text_color(self.t.c("text-primary"))
            .shadow_lg()
            .child(icon(
                self.agent,
                14.,
                sidebar::agent_mark_color(self.agent, self.t),
            ))
            .child(div().min_w_0().truncate().child(self.title.clone()))
    }
}

impl Split {
    pub(crate) fn pane_box(
        &self,
        session: usize,
        width: f32,
        height: f32,
    ) -> Option<gpui::Bounds<Pixels>> {
        self.model
            .as_ref()?
            .layout(width, height)
            .0
            .into_iter()
            .find(|leaf| leaf.session == session)
            .map(|leaf| {
                gpui::Bounds::new(
                    gpui::point(px(leaf.x), px(leaf.y)),
                    gpui::size(px(leaf.w), px(leaf.h)),
                )
            })
    }
    pub(crate) fn is_split(&self) -> bool {
        self.model.is_some()
    }

    pub(crate) fn is_resizing(&self) -> bool {
        self.resize_dirty
    }

    pub(crate) fn export_tree(&self) -> Option<(SplitTreeNode<usize>, usize)> {
        self.model.as_ref().map(Model::export_tree)
    }

    pub(crate) fn install_restored(&mut self, model: SplitModel) {
        self.model = Some(model);
        self.hover = None;
        self.resize_dirty = false;
    }

    pub(crate) fn numbered_pane(&self, number: usize) -> Option<usize> {
        self.model
            .as_ref()?
            .order()
            .get(number.checked_sub(1)?)
            .copied()
    }

    pub(crate) fn contains(&self, index: usize) -> bool {
        self.model.as_ref().is_some_and(|tree| tree.contains(index))
    }

    pub(crate) fn navigate(&mut self, index: usize) {
        if let Some(tree) = self.model.as_mut() {
            if !tree.contains(index) {
                tree.replace(tree.active(), index);
            }
            tree.focus(index);
        }
    }

    fn remove(&mut self, index: usize) -> Option<usize> {
        let tree = self.model.as_mut()?;
        if !tree.close(index) {
            return None;
        }
        let next = tree.active();
        if tree.len() == 1 {
            self.model = None;
        }
        Some(next)
    }

    fn candidate(
        &self,
        active: usize,
        session: usize,
        point: Point<Pixels>,
        width: f32,
        height: f32,
    ) -> Option<(Model, Hint)> {
        let mut tree = self.model.clone().unwrap_or_else(|| Model::new(active));
        let (pane, side) = tree.hit(point.x.as_f32(), point.y.as_f32(), width, height, session)?;
        if !tree.drop_session(session, pane, side, width, height) {
            return None;
        }
        let leaf = tree
            .layout(width, height)
            .0
            .into_iter()
            .find(|leaf| leaf.session == session)?;
        let hint = Hint {
            session,
            x: leaf.x,
            y: leaf.y,
            w: leaf.w,
            h: leaf.h,
        };
        Some((tree, hint))
    }
}

impl Workbench {
    pub(crate) fn session_drag(
        &self,
        index: usize,
    ) -> impl Fn(&SessionDrag, Point<Pixels>, &mut Window, &mut gpui::App) -> gpui::Entity<DragLabel>
    + use<> {
        let t = self.theme;
        let title = self.sessions[index].title.clone();
        let agent = self.sessions[index].agent;
        move |_, offset, _, cx| {
            cx.new(|_| DragLabel {
                title: title.clone(),
                agent,
                t,
                offset,
            })
        }
    }

    pub(crate) fn focus_split(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != index && self.split.contains(index) {
            self.open_session(index, window, cx);
        }
    }

    fn beside(&self, index: usize, below: bool, window: &Window) -> Option<Model> {
        if index == self.active
            || self.split.contains(index)
            || self.sessions.get(index).is_none_or(|s| s.archived)
        {
            return None;
        }
        let size = window.viewport_size();
        let rect = self
            .layout
            .geometry(size.width.as_f32(), size.height.as_f32(), self.pane);
        let mut model = self
            .split
            .model
            .clone()
            .unwrap_or_else(|| Model::new(self.active));
        let side = if below {
            model::Side::Bottom
        } else {
            model::Side::Right
        };
        model
            .drop_session(index, Some(self.active), side, rect.content, rect.height)
            .then_some(model)
    }

    pub(crate) fn can_open_session_in_split(
        &self,
        index: usize,
        below: bool,
        window: &Window,
    ) -> bool {
        self.beside(index, below, window).is_some()
    }

    pub(crate) fn open_session_in_split(
        &mut self,
        index: usize,
        below: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(model) = self.beside(index, below, window) {
            self.split.model = Some(model);
            self.open_session(index, window, cx);
        } else {
            self.dismiss(window, cx);
            self.notice(
                self.theme
                    .tr("No room for another pane.", "没有足够的空间打开新窗格。"),
                cx,
            );
        }
    }

    pub(crate) fn close_split(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) = self.split.remove(index) {
            if self.active != next {
                self.open_session(next, window, cx);
            } else {
                self.dismiss(window, cx);
                self.sync_live_sessions(cx);
            }
        }
    }

    fn session_moved(
        &mut self,
        event: &DragMoveEvent<SessionDrag>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rect = event.bounds;
        let next = self
            .split
            .candidate(
                self.active,
                event.drag(cx).0,
                event.event.position - rect.origin,
                rect.size.width.as_f32(),
                rect.size.height.as_f32(),
            )
            .map(|(_, hint)| hint);
        if self.split.hover != next {
            self.split.hover = next;
            cx.notify();
        }
    }

    fn drop_session(&mut self, drag: &SessionDrag, window: &mut Window, cx: &mut Context<Self>) {
        let session = drag.0;
        self.split.hover = None;
        cx.notify();
        if self.overlay.is_some()
            || self.page != Page::Chat
            || self.sessions.get(session).is_none_or(|s| s.archived)
        {
            return;
        }
        let size = window.viewport_size();
        let f = self
            .layout
            .frame(size.width.as_f32(), size.height.as_f32(), self.pane);
        let point = window.mouse_position()
            - gpui::point(px(f.left), px(crate::layout::BAND + crate::layout::GAP));
        let Some((tree, _)) =
            self.split
                .candidate(self.active, session, point, f.content, f.height)
        else {
            return;
        };
        self.split.model = (tree.len() > 1).then_some(tree);
        self.open_session(session, window, cx);
    }

    pub(crate) fn session_area(
        &mut self,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let single = Model::new(self.active);
        let (leaves, bars) = self.split.model.as_ref().unwrap_or(&single).layout(w, h);
        let mut container = div()
            .id("session-area")
            .relative()
            .size_full()
            .on_drag_move::<SessionDrag>(cx.listener(Self::session_moved))
            .on_drop(cx.listener(Self::drop_session))
            .on_drag_move::<Resize>(cx.listener(Self::drag_session_edge))
            .on_drop(cx.listener(Self::finish_resize_edge));
        for leaf in leaves {
            let index = leaf.session;
            let active = self.active == index;
            let width = (leaf.w - 2.).max(1.);
            let content_h = (leaf.h - HEADER - 2.).max(1.);
            let header = self.session_header(index, width, cx);
            let chat = self.chat(index, width, content_h, window, cx);
            let body = div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(chat)
                .when(!active, |body| {
                    // The first click focuses a pane. An inactive permission
                    // or send button must never act on the old focus.
                    body.child(
                        div()
                            .id("activate-pane")
                            .absolute()
                            .inset_0()
                            .block_mouse_except_scroll()
                            .role(gpui::Role::Button)
                            .aria_label(t.tr("Focus pane", "聚焦窗格"))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.focus_split(index, window, cx);
                                }),
                            ),
                    )
                });
            let sheet = ui::sheet(t)
                .when(active && self.split.is_split(), |s| {
                    s.border_color(t.c("border-strong"))
                })
                .child(header)
                .child(body);
            container = container.child(
                div()
                    .id(("session-pane", index))
                    .absolute()
                    .top(px(leaf.y))
                    .left(px(leaf.x))
                    .w(px(leaf.w))
                    .h(px(leaf.h))
                    .child(sheet),
            );
        }
        for (index, bar) in bars.into_iter().enumerate() {
            container = container.child(self.session_edge(
                index,
                bar,
                self.split.model.as_ref().unwrap_or(&single),
                cx,
            ));
        }
        if !cx.has_active_drag() {
            self.split.hover = None;
            if std::mem::take(&mut self.split.resize_dirty) {
                self.schedule_live_split_save(cx);
            }
        }
        if let Some(rect) = self.split.hover {
            container = container.child(
                div()
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .rounded(px(12.))
                    .bg(t.c("selection"))
                    .border_1()
                    .border_color(t.c("focus")),
            );
        }
        container.into_any_element()
    }

    fn session_edge(
        &self,
        index: usize,
        bar: Divider,
        tree: &Model,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ink = self.theme.c("border-strong");
        let focused_ink = self.theme.c("control-on-tint");
        let vertical = bar.vertical;
        let group = gpui::SharedString::from(format!("split-handle-{index}"));
        let stroke = div()
            .when(vertical, |line| line.h_full().w(px(1.)))
            .when(!vertical, |line| line.w_full().h(px(1.)))
            .group_hover(group.clone(), move |style| style.bg(ink));
        div()
            .id(("split-handle", index))
            .group(group)
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .left(px(bar.x))
            .top(px(bar.y))
            .w(px(bar.w))
            .h(px(bar.h))
            .cursor(if vertical {
                CursorStyle::ResizeColumn
            } else {
                CursorStyle::ResizeRow
            })
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(focused_ink))
            .on_drag(
                Resize {
                    base: tree.clone(),
                    bar: bar.clone(),
                },
                |_, _, _, cx| cx.new(|_| Empty),
            )
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let forward = match (vertical, ev.keystroke.key.as_str()) {
                    (true, "left") | (false, "up") => false,
                    (true, "right") | (false, "down") => true,
                    _ => return,
                };
                let step = if ev.keystroke.modifiers.shift {
                    48.
                } else {
                    8.
                };
                if let Some(tree) = this.split.model.as_mut()
                    && tree.resize(&bar, if forward { step } else { -step })
                {
                    this.schedule_live_split_save(cx);
                    cx.notify();
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(stroke)
            .into_any_element()
    }

    fn drag_session_edge(
        &mut self,
        ev: &DragMoveEvent<Resize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = ev.drag(cx);
        let bar = &state.bar;
        let mut tree = state.base.clone();
        let pt = ev.event.position - ev.bounds.origin;
        let delta = if bar.vertical {
            pt.x.as_f32() - bar.x - bar.w / 2.
        } else {
            pt.y.as_f32() - bar.y - bar.h / 2.
        };
        tree.resize(bar, delta);
        if self.split.is_split() {
            self.split.model = Some(tree);
            self.split.resize_dirty = true;
            cx.notify();
        }
    }

    fn finish_resize_edge(&mut self, _: &Resize, _: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.split.resize_dirty) {
            self.remember_live_split(cx);
        }
    }
}

struct Resize {
    base: Model,
    bar: Divider,
}
