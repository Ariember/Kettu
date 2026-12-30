//! Transient notices share one presentation clock. A host action is looked up
//! again when drawn and validated against its owner before it can run.
mod swipe;

use super::{HEADER, glide::bezier};
use crate::{
    Workbench,
    ui::{self, Theme, col, icon, motion, row},
};
use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, KeyDownEvent, MouseButton, Pixels,
    Role, SharedString, Task, WeakFocusHandle, Window, canvas, div, fill, point, prelude::*, px,
};
use std::{
    cell::Cell,
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

const VISIBLE: usize = 3;
const EXIT: Duration = Duration::from_millis(260);
const SLIDE: [f32; 4] = [0.22, 1., 0.36, 1.];

#[derive(PartialEq, Eq)]
pub(crate) enum Source {
    Message(SharedString),
    Sessions(u64),
    Task(u64),
    Event(u64),
}

impl Source {
    fn replaces(&self, old: &Self) -> bool {
        match self {
            Self::Message(_) => self == old,
            _ => std::mem::discriminant(self) == std::mem::discriminant(old),
        }
    }

    fn controls(&self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Message(_) => ("notice", "", "notice-close"),
            Self::Sessions(_) => (
                "archive-undo-toast",
                "archive-undo-action",
                "archive-undo-dismiss",
            ),
            Self::Task(_) => (
                "task-archive-undo-toast",
                "task-archive-undo-action",
                "task-archive-undo-close",
            ),
            Self::Event(_) => (
                "foreground-notice",
                "foreground-notice-open",
                "foreground-notice-close",
            ),
        }
    }
}

type Action = Box<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

enum Activation {
    Run(Action),
    UndoTask(u64),
}

pub(crate) struct Card {
    title: SharedString,
    pub(crate) detail: Option<SharedString>,
    pub(crate) icon: Option<(&'static str, &'static str)>,
    pub(crate) action: Option<Action>,
}

impl Card {
    pub(crate) fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            detail: None,
            icon: None,
            action: None,
        }
    }

    fn archive(title: String, warning: bool, action: Option<Action>) -> Self {
        Self {
            icon: Some(if warning {
                ("Alert02Icon", "toast-warning")
            } else {
                ("Archive01Icon", "toast-muted")
            }),
            action,
            ..Self::new(title)
        }
    }
}

struct Entry {
    id: usize,
    source: Source,
    focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    appear: Instant,
    born: Instant,
    // A manually dismissed event has no deadline or progress line.
    end: Option<Instant>,
}

struct Leaving {
    bounds: Bounds<Pixels>,
    slide: Option<swipe::Slide>,
    plain: bool,
    event: bool,
    has_action: bool,
    card: Card,
    start: Instant,
}

pub(crate) struct Stack {
    entries: VecDeque<Entry>,
    next: usize,
    leaving: Option<Leaving>,
    drag: Option<swipe::Drag>,
    slide: Option<swipe::Slide>,
    timer: Option<Task<()>>,
    frame: Entity<Cell<bool>>,
    focus: FocusHandle,
    return_to: Option<WeakFocusHandle>,
    hovered: bool,
    focused: bool,
    hidden: bool,
    paused: Option<Instant>,
    delay: Duration,
}

impl Stack {
    pub(crate) fn new(cx: &mut Context<Workbench>) -> Self {
        Self {
            entries: VecDeque::new(),
            next: 0,
            leaving: None,
            drag: None,
            slide: None,
            timer: None,
            frame: cx.new(|_| Cell::new(false)),
            focus: cx.focus_handle(),
            return_to: None,
            hovered: false,
            focused: false,
            hidden: false,
            paused: None,
            delay: Duration::ZERO,
        }
    }

    pub(crate) fn message(&self) -> Option<&str> {
        self.entries.iter().find_map(|item| match &item.source {
            Source::Message(text) => Some(text.as_ref()),
            _ => None,
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn clear_messages(&mut self, cx: &mut Context<Workbench>) {
        self.entries
            .retain(|item| !matches!(item.source, Source::Message(_)));
        self.leaving = None;
        self.schedule(cx);
    }

    // Hover, keyboard focus and a minimized window can overlap. Count the
    // union of their pauses once, including for notices arriving mid-pause.
    pub(crate) fn now(&self, cx: &App) -> Instant {
        self.paused
            .unwrap_or_else(|| cx.background_executor().now())
            - self.delay
    }

    pub(crate) fn set_hidden(&mut self, hidden: bool, cx: &mut Context<Workbench>) {
        self.hidden = hidden;
        if hidden {
            self.drag = None;
            self.hovered = false;
        }
        self.sync_pause(cx);
    }

    fn sync_pause(&mut self, cx: &mut Context<Workbench>) {
        let pause = self.hidden || self.focused || self.hovered || self.drag.is_some();
        if pause != self.paused.is_some() {
            let now = cx.background_executor().now();
            if let Some(start) = self.paused.take() {
                self.delay += now.saturating_duration_since(start);
            } else {
                self.paused = Some(now);
            }
            self.schedule(cx);
        }
        if !self.entries.is_empty() {
            cx.notify();
        }
    }

    fn schedule(&mut self, cx: &mut Context<Workbench>) {
        self.timer = None;
        if self.entries.is_empty() {
            self.drag = None;
            self.slide = None;
            self.hovered = false;
            self.focused = false;
            self.return_to = None;
            self.delay = Duration::ZERO;
            self.paused = self.hidden.then(|| cx.background_executor().now());
            return;
        }
        if self.paused.is_some() {
            return;
        }
        let Some(end) = self.entries.iter().filter_map(|e| e.end).min() else {
            return;
        };
        let wait = cx
            .background_executor()
            .timer(end.saturating_duration_since(self.now(cx)));
        self.timer = Some(cx.spawn(async move |view, cx| {
            wait.await;
            let _ = view.update(cx, |app, cx| app.expire_toasts(cx));
        }));
    }

    // Only the window needs to repaint the progress line. Avoid notifying
    // observers of workbench data on every display refresh.
    fn request_frame(&self, window: &Window, cx: &App) {
        if !self.hidden && !self.frame.read(cx).replace(true) {
            let frame = self.frame.clone();
            window.on_next_frame(move |_, cx| {
                frame.read(cx).set(false);
                cx.notify(frame.entity_id());
            });
        }
    }
}

impl Workbench {
    pub(crate) fn notice(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.show_toast(
            Source::Message(text.into().into()),
            Duration::from_secs(4),
            cx,
        );
    }

    pub(crate) fn show_toast(
        &mut self,
        source: Source,
        duration: impl Into<Option<Duration>>,
        cx: &mut Context<Self>,
    ) {
        let stack = &mut self.toasts;
        let born = stack.now(cx);
        let replaced = stack
            .entries
            .iter()
            .position(|entry| source.replaces(&entry.source))
            .and_then(|index| stack.entries.remove(index));
        stack.next = stack.next.wrapping_add(1);
        stack.entries.push_front(Entry {
            id: stack.next,
            source,
            focus: replaced.map_or_else(|| cx.focus_handle(), |old| old.focus),
            bounds: Rc::default(),
            appear: cx.background_executor().now(),
            born,
            end: duration.into().map(|duration| born + duration),
        });
        stack.leaving = None;
        stack.schedule(cx);
        cx.notify();
    }

    fn toast_card(&self, source: &Source, cx: &Context<Self>) -> Option<Card> {
        match *source {
            Source::Message(ref text) => Some(Card::new(text.clone())),
            Source::Event(serial) => self.foreground_card(serial, cx),
            Source::Sessions(serial) => {
                let toast = self
                    .sidebar
                    .selection
                    .archive_undo
                    .active()
                    .filter(|t| t.serial == serial)?;
                Some(Card::archive(
                    toast.message(self.theme),
                    toast.is_warning(),
                    Some(Box::new(move |app, _, cx| {
                        if app
                            .sidebar
                            .selection
                            .archive_undo
                            .active()
                            .is_some_and(|t| t.serial == serial)
                        {
                            app.undo_archived_sessions(cx);
                        }
                    })),
                ))
            }
            Source::Task(serial) => {
                Some(Card::archive(self.task_archive_title(serial)?, false, None))
            }
        }
    }

    fn expire_toasts(&mut self, cx: &mut Context<Self>) {
        let now = self.toasts.now(cx);
        for index in (0..self.toasts.entries.len()).rev() {
            if self.toasts.entries[index].end.is_some_and(|end| end <= now) {
                self.remove_toast(index, cx);
            }
        }
        self.toasts.schedule(cx);
        cx.notify();
    }

    fn remove_toast(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.toasts.entries.remove(index) else {
            return;
        };
        // Dismissing a returning card must fade it out, not finish the snap-back to full opacity.
        let slide = self
            .toasts
            .slide
            .filter(|s| s.id == entry.id && s.to != gpui::Point::default());
        let bounds = slide.map_or_else(|| entry.bounds.get(), |slide| slide.bounds);
        let card = if (index == 0 || slide.is_some())
            && bounds.size.width > px(0.)
            && !self.theme.reduce_motion
        {
            self.toast_card(&entry.source, cx)
        } else {
            None
        };
        match entry.source {
            Source::Sessions(serial) => {
                self.sidebar.selection.archive_undo.dismiss_serial(serial);
            }
            Source::Task(serial) => self.dismiss_task_archive(serial),
            Source::Event(serial) => {
                self.dismiss_foreground_notice(serial, cx);
            }
            Source::Message(_) => {}
        }
        if let Some(mut card) = card {
            self.toasts.leaving = Some(Leaving {
                bounds,
                slide,
                plain: matches!(entry.source, Source::Message(_)),
                event: matches!(entry.source, Source::Event(_)),
                has_action: card.action.take().is_some() || matches!(entry.source, Source::Task(_)),
                card,
                start: cx.background_executor().now(),
            });
        }
    }

    fn close_toast(
        &mut self,
        id: usize,
        action: Option<&Activation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.toasts.entries.iter().position(|e| e.id == id) else {
            return;
        };
        let focused = self.toasts.entries[index]
            .focus
            .contains_focused(window, cx);
        let origin = self
            .toasts
            .return_to
            .as_ref()
            .and_then(WeakFocusHandle::upgrade);
        if let Some(action) = action
            && self.toasts.entries[index]
                .end
                .is_none_or(|end| end > self.toasts.now(cx))
        {
            if let Activation::UndoTask(serial) = action
                && !self.undo_archived_task(*serial, cx)
            {
                return;
            }
            self.toasts.entries.remove(index);
            if let Activation::Run(run) = action {
                run(self, window, cx);
            }
        } else {
            self.remove_toast(index, cx);
        }
        if focused && self.toasts.focus.contains_focused(window, cx) {
            let remaining = &self.toasts.entries;
            let next = remaining
                .iter()
                .skip(index)
                .chain(remaining.iter().take(index).rev())
                .find(|e| self.toast_card(&e.source, cx).is_some());
            if let Some(next) = next {
                next.focus.focus(window, cx);
            } else {
                origin
                    .unwrap_or_else(|| self.focus.clone())
                    .focus(window, cx);
            }
        }
        self.toasts.schedule(cx);
        cx.notify();
    }

    pub(super) fn toast_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.toasts.entries.is_empty()
            || self.overlay.is_some()
            || self.onboarding.is_some()
            || self.has_blocking_non_overlay_popup()
            || self.layout.drawer
        {
            return false;
        }
        let focused = self.toasts.focus.contains_focused(window, cx);
        let key = &event.keystroke;
        if key.modifiers.modified() || crate::keys::is_ime_preedit(key) {
            return focused;
        }
        if key.key == "f8"
            && !self.terminal_inner_focused(window, cx)
            && !self.settings.recording_shortcut()
            && !self.composer.is_composing(cx)
            && self.page != crate::Page::RemoteDesktop
            && !self.has_escape_popup()
        {
            if !focused {
                self.toasts.return_to = window.focused(cx).map(|f| f.downgrade());
            }
            let Some(entry) = self
                .toasts
                .entries
                .iter()
                .find(|e| self.toast_card(&e.source, cx).is_some())
            else {
                return false;
            };
            entry.focus.focus(window, cx);
            self.toasts.focused = true;
            self.toasts.sync_pause(cx);
        } else if focused && key.key == "escape" {
            if !event.is_held
                && let Some(id) = self
                    .toasts
                    .entries
                    .iter()
                    .find(|e| e.focus.contains_focused(window, cx))
                    .map(|e| e.id)
            {
                self.close_toast(id, None, window, cx);
            }
        } else {
            return focused;
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn render_toasts(
        &mut self,
        (left, width): (f32, f32),
        blocked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let now = cx.background_executor().now();
        let t = self.theme;
        if self.toasts.slide.is_some_and(|slide| {
            t.reduce_motion
                || now.saturating_duration_since(slide.start) >= Duration::from_millis(300)
        }) {
            self.toasts.slide = None;
        }
        if self.toasts.leaving.as_ref().is_some_and(|exit| {
            t.reduce_motion || now.saturating_duration_since(exit.start) >= EXIT
        }) {
            self.toasts.leaving = None;
        }
        if self.toasts.entries.is_empty() && self.toasts.leaving.is_none() {
            return None;
        }
        if let Some((index, serial)) =
            self.toasts
                .entries
                .iter()
                .enumerate()
                .find_map(|(index, e)| {
                    if let Source::Event(serial) = e.source {
                        Some((index, serial))
                    } else {
                        None
                    }
                })
            && !self.prune_foreground_notice(serial)
        {
            self.toasts.entries.remove(index);
            self.toasts.schedule(cx);
        }
        // Confirmation surfaces never expose actions on the workspace behind them.
        let mut visible = self
            .toasts
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| !blocked || matches!(entry.source, Source::Message(_)))
            .filter_map(|(row, entry)| self.toast_card(&entry.source, cx).map(|card| (row, card)))
            .take(VISIBLE)
            .collect::<Vec<_>>();
        if self.toasts.drag.as_ref().is_some_and(|drag| {
            !visible
                .iter()
                .any(|(row, _)| self.toasts.entries[*row].id == drag.id)
        }) {
            self.toasts.drag = None;
            self.toasts.sync_pause(cx);
        }
        if visible.is_empty() {
            if self.toasts.hovered || self.toasts.focused {
                self.toasts.hovered = false;
                self.toasts.focused = false;
                self.toasts.return_to = None;
                self.toasts.sync_pause(cx);
            }
            if self.toasts.leaving.is_none() {
                return None;
            }
        }
        // A window losing activation does not move keyboard focus out of a notification.
        let focused = !visible.is_empty() && self.toasts.focus.contains_focused(window, cx);
        if self.toasts.focused != focused {
            self.toasts.focused = focused;
            if !focused {
                self.toasts.return_to = None;
            }
            self.toasts.sync_pause(cx);
        }
        let expanded = self.toasts.hovered || focused || self.toasts.drag.is_some();
        let behind = if expanded {
            0
        } else {
            visible.len().saturating_sub(1)
        };
        visible.truncate(if expanded { VISIBLE } else { 1 });
        let max_width =
            (width - if width <= 600. { 24. } else { 40. }).clamp(1., 384. * t.ui_scale());
        let stack = col()
            .id("notifications")
            .relative()
            .items_center()
            .max_w(px(max_width))
            .gap(px(10.))
            .pb(px(behind as f32 * 10.))
            .track_focus(&self.toasts.focus)
            .tab_stop(false)
            .occlude()
            .role(Role::Group)
            .aria_label(t.tr("Notifications", "通知"))
            .aria_keyshortcuts("F8")
            .on_hover(cx.listener(|app, &over, _, cx| {
                app.toasts.hovered = over && !app.toasts.entries.is_empty();
                app.toasts.sync_pause(cx);
            }));
        let mut children = Vec::with_capacity(visible.len());
        for (index, (item, card)) in visible.into_iter().enumerate() {
            let entry = &self.toasts.entries[item];
            let mut wrapper = div().relative().max_w(px(max_width));
            if index == 0 {
                for depth in (1..=behind).rev() {
                    let inset = 0.025 * depth as f32;
                    let peek = 10. * depth as f32;
                    wrapper = wrapper.child(
                        div()
                            .absolute()
                            .left(gpui::relative(inset))
                            .right(gpui::relative(inset))
                            .top(px(peek))
                            .bottom(px(-peek))
                            .rounded(px(crate::settings::themes::radius("radius-card", 12.)))
                            .shadow_sm()
                            .bg(t.c("toast")),
                    );
                }
            }
            let (offset, alpha) =
                if let Some(drag) = self.toasts.drag.as_ref().filter(|d| d.id == entry.id) {
                    drag.position()
                } else if let Some(slide) = self.toasts.slide.filter(|d| d.id == entry.id) {
                    self.toasts.request_frame(window, cx);
                    slide.sample(now)
                } else if t.reduce_motion {
                    (Default::default(), 1.)
                } else {
                    let age = now.saturating_duration_since(entry.appear).as_secs_f32();
                    let offset = -44. * (1. - bezier(age / 0.44, SLIDE));
                    let alpha = bezier(age / 0.32, [0.25, 0.1, 0.25, 1.]);
                    if age < 0.44 {
                        self.toasts.request_frame(window, cx);
                    }
                    (point(px(0.), px(offset)), alpha)
                };
            if !t.reduce_motion
                && self.toasts.paused.is_none()
                && entry.end.is_some_and(|end| end > self.toasts.now(cx))
            {
                self.toasts.request_frame(window, cx);
            }
            let card = self.toast_body(entry, card, max_width, blocked, cx);
            wrapper = wrapper.child(card);
            let bounds = entry.bounds.clone();
            let wrapper = wrapper.on_children_prepainted(move |rects, _, _| {
                if let Some(rect) = rects.last() {
                    bounds.set(*rect);
                    #[cfg(feature = "visual-tests")]
                    crate::visual_tests::record_target(&format!("toast-card-{index}"), *rect);
                }
            });
            let wrapper = wrapper.id(("toast", entry.id)).opacity(alpha);
            let content = if index > 0 {
                motion::enter(
                    div().child(wrapper),
                    ("toast-expand", entry.id),
                    (0., -16.),
                    260,
                    t,
                )
            } else {
                wrapper.into_any_element()
            };
            children.push(motion::Translate {
                offset,
                child: content,
            });
        }
        let mut top = HEADER + 8.;
        if !blocked && let Some(bar) = self.thread_find_bounds() {
            let center = left + width * 0.5;
            let half = max_width * 0.5 + 8.;
            if bar.left() < px(center + half) && bar.right() > px(center - half) {
                let limit = window.viewport_size().height.as_f32() - 64.;
                top = top.max((bar.bottom().as_f32() + 8.).min(limit));
            }
        }
        let mut area = row()
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(width))
            .justify_center()
            .child(stack.children(children))
            .child(self.track_toast_swipe(cx));
        if let Some(exit) = &self.toasts.leaving
            && (!blocked || exit.plain)
        {
            let p = now.saturating_duration_since(exit.start).as_secs_f32() / EXIT.as_secs_f32();
            self.toasts.request_frame(window, cx);
            let (offset, opacity) = exit.slide.map_or_else(
                || {
                    (
                        point(px(0.), px(-10. * bezier(p, SLIDE))),
                        1. - bezier(p, [0.25, 0.1, 0.25, 1.]),
                    )
                },
                |slide| slide.sample(now),
            );
            area = area.child(
                div()
                    .absolute()
                    .left(exit.bounds.left() - px(left))
                    .top(exit.bounds.top() - px(top))
                    .w(exit.bounds.size.width)
                    .child(motion::Translate {
                        offset,
                        child: card_surface(&exit.card, t, max_width)
                            .w_full()
                            .when(exit.has_action, |d| d.child(action_button(t, exit.event)))
                            .child(close_button(t))
                            .opacity(opacity)
                            .into_any_element(),
                    }),
            );
        }
        Some(area)
    }

    fn toast_body(
        &self,
        entry: &Entry,
        card: Card,
        max_width: f32,
        blocked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let (id, action_id, close_id) = entry.source.controls();
        let serial = entry.id;
        let is_event = matches!(entry.source, Source::Event(_));
        let label = if is_event {
            t.tr("Open", "打开")
        } else {
            t.tr("Undo", "撤销")
        };
        let close = t.tr("Dismiss notification", "关闭通知");
        let mut body = card_surface(&card, t, max_width)
            .id(id)
            .track_focus(&entry.focus)
            .tab_stop(false)
            .role(Role::Alert)
            .aria_label(card.title)
            .when_some(card.detail, |d, detail| d.aria_description(detail))
            .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |app, event: &gpui::MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    if let Some(item) = app.toasts.entries.iter().find(|e| e.id == serial) {
                        app.toasts.drag =
                            Some(swipe::Drag::new(serial, event.position, item.bounds.get()));
                        app.toasts.slide = None;
                        app.toasts.sync_pause(cx);
                    }
                }),
            );
        let action = match entry.source {
            Source::Task(serial) => Some(Activation::UndoTask(serial)),
            _ => card.action.map(Activation::Run),
        };
        if let Some(action) = action {
            let disabled =
                matches!(action, Activation::UndoTask(_)) && self.live_tasks.action_busy();
            body = body.child(
                ui::test_target(action_button(t, is_event), action_id)
                    .id(action_id)
                    .role(Role::Button)
                    .aria_label(label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(disabled, |b| {
                        b.aria_description(t.tr(
                            "Another task action is in progress.",
                            "另一项任务操作正在进行。",
                        ))
                        .opacity(0.45)
                        .cursor(gpui::CursorStyle::OperationNotAllowed)
                    })
                    .when(!disabled, |b| {
                        b.focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("toast-foreground").opacity(0.05)))
                            .active(|s| s.bg(t.c("toast-foreground").opacity(0.1)))
                            .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
                            .on_click(cx.listener(move |app, _, window, cx| {
                                cx.stop_propagation();
                                app.close_toast(serial, Some(&action), window, cx);
                            }))
                    }),
            );
        }
        let button = ui::test_target(close_button(t), close_id)
            .id(close_id)
            .role(Role::Button)
            .aria_label(close)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!blocked, |b| b.focusable().tab_stop(true))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("toast-foreground").opacity(0.08)))
            .active(|s| s.bg(t.c("toast-foreground").opacity(0.14)))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .on_click(cx.listener(move |app, _, window, cx| {
                cx.stop_propagation();
                app.close_toast(serial, None, window, cx);
            }));
        body.child(button)
            .when_some(
                entry
                    .end
                    .filter(|end| !t.reduce_motion && *end > entry.born),
                |d, end| {
                    let remaining = end
                        .saturating_duration_since(self.toasts.now(cx))
                        .as_secs_f32();
                    let duration = (end - entry.born).as_secs_f32();
                    d.child(
                        canvas(
                            |_, _, _| (),
                            move |mut bounds, _, window, _| {
                                bounds.size.width *= remaining / duration;
                                window.paint_quad(fill(
                                    bounds,
                                    t.c("toast-foreground").opacity(0.18),
                                ));
                            },
                        )
                        .absolute()
                        .bottom_0()
                        .left(px(14.))
                        .right(px(14.))
                        .h(px(1.)),
                    )
                },
            )
            .into_any_element()
    }
}

fn action_button(t: Theme, event: bool) -> Div {
    row()
        .flex_shrink_0()
        .h(px(26. * t.ui_scale()))
        .px(px(12.))
        .gap(px(5.))
        .rounded(px(8.))
        .border_1()
        .border_color(t.c("toast-foreground").opacity(0.14))
        .when(!event, |d| {
            d.child(icon("Undo02Icon", 14., t.c("toast-muted")))
        })
        .child(if event {
            t.tr("Open", "打开")
        } else {
            t.tr("Undo", "撤销")
        })
}

fn close_button(t: Theme) -> Div {
    row()
        .flex_shrink_0()
        .size(px(24. * t.ui_scale()))
        .rounded(px(6.))
        .justify_center()
        .child(icon("Cancel01Icon", 14., t.c("toast-muted")))
}

fn card_surface(card: &Card, t: Theme, max_width: f32) -> Div {
    let radius = crate::settings::themes::radius("radius-card", 12.);
    let scale = t.ui_scale();
    let body = row()
        .relative()
        .min_w(px(max_width.min(220.)))
        .max_w(px(max_width))
        .gap(px(10.))
        .pl(px(14.))
        .pr(px(9.))
        .py(px(12.))
        .rounded(px(radius))
        .border(px(0.5))
        .border_color(t.c("toast-foreground").opacity(0.14))
        .shadow_lg()
        .bg(t.c("toast"))
        .text_color(t.c("toast-foreground"))
        .font_weight(ui::ui_medium(t))
        .text_size(px(12.5 * scale))
        .line_height(px(18. * scale))
        .when_some(card.icon, |d, (name, color)| {
            d.child(icon(name, 15., t.c(color)))
        })
        .child(
            col()
                .min_w_0()
                .flex_grow(1.)
                .overflow_hidden()
                .gap(px(3.))
                .child(div().min_w_0().line_clamp(2).child(card.title.clone()))
                .when_some(card.detail.clone(), |d, detail| {
                    d.child(
                        div()
                            .min_w_0()
                            .line_clamp(3)
                            .text_size(px(12. * scale))
                            .text_color(t.c("toast-muted"))
                            .child(detail),
                    )
                }),
        );
    #[cfg(windows)]
    let body = body.child(crate::inline_surface::notification_overlay(radius));
    body
}
