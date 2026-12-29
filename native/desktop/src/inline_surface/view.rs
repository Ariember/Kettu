use super::{Command, Surface, Theme, ime, keyboard, picker, pointer};
use gpui::{
    App, Bounds, Context, CursorStyle, EntityId, FocusHandle, HitboxBehavior, IntoElement,
    MouseButton, MouseUpEvent, Pixels, Point, RenderImage, RenderOnce, Subscription, Task, Window,
    WindowId, canvas, div, prelude::*, px,
};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Viewport {
    width: u32,
    height: u32,
    scale: f32,
}

impl Viewport {
    pub(super) fn new(bounds: Bounds<Pixels>, mask: Bounds<Pixels>, scale: f32) -> Option<Self> {
        if bounds.intersect(&mask).is_empty() {
            return None;
        }
        let physical = |edge: Pixels| (edge.as_f32() * scale).round() as i32;
        let width = physical(bounds.right())
            .saturating_sub(physical(bounds.left()))
            .max(0) as u32;
        let height = physical(bounds.bottom())
            .saturating_sub(physical(bounds.top()))
            .max(0) as u32;
        (width != 0 && height != 0).then_some(Self {
            width,
            height,
            scale,
        })
    }

    fn resize(self) -> Command {
        Command::Resize {
            width: self.width,
            height: self.height,
            scale: self.scale,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PaintError {
    Oversize,
    Upload,
}

// Toolbars may have gaps with no hitbox of their own. Their pixels are
// composited normally. Exclude only their rounded footprint from web input.
struct Overlay {
    bounds: Bounds<Pixels>,
    mask: Bounds<Pixels>,
    radius: f32,
}

impl Overlay {
    fn contains(&self, p: Point<Pixels>) -> bool {
        let b = self.bounds;
        if !b.contains(&p) || !self.mask.contains(&p) {
            return false;
        }
        let r = self
            .radius
            .min(b.size.width.as_f32() * 0.5)
            .min(b.size.height.as_f32() * 0.5);
        let dx = (r - (p.x - b.left()).min(b.right() - p.x).as_f32()).max(0.);
        let dy = (r - (p.y - b.top()).min(b.bottom() - p.y).as_f32()).max(0.);
        dx * dx + dy * dy <= r * r
    }
}

pub(super) struct View {
    pub(super) surface: Surface,
    owner: EntityId,
    window: WindowId,
    wake: async_channel::Sender<()>,
    generation: Cell<u64>,
    painted: Cell<Option<Viewport>>,
    visible: Cell<Option<Viewport>>,
    dark: Cell<bool>,
    collecting: Cell<bool>,
    modal: Cell<bool>,
    overlays: RefCell<Vec<Overlay>>,
    uploaded: RefCell<Option<Arc<RenderImage>>>,
    paint_error: Cell<Option<PaintError>>,
    pub(super) focus: FocusHandle,
    entered: Cell<bool>,
    focused: Cell<bool>,
    pub(super) pointer: pointer::Pointer,
    pub(super) keyboard: keyboard::Keyboard,
    pub(super) ime: ime::Composition,
    pub(super) picker: RefCell<Option<Rc<picker::Popup>>>,
    clip: Cell<Bounds<Pixels>>,
}

struct Snapshot {
    failed: bool,
    enabled: bool,
    image: Option<Arc<RenderImage>>,
    cursor: CursorStyle,
    ime: Option<[f32; 4]>,
    picker: Option<Arc<super::Picker>>,
    focus: bool,
    copied: Option<String>,
}

struct Mount {
    view: Rc<View>,
    _redraw: Task<()>,
    _keys: Subscription,
    _activation: Subscription,
    _visibility: Subscription,
}

thread_local! {
    static VIEWS: RefCell<Vec<Weak<View>>> = const { RefCell::new(Vec::new()) };
}

fn visit(window: &Window, mut callback: impl FnMut(&View)) {
    let id = window.window_handle().window_id();
    VIEWS.with_borrow_mut(|views| {
        views.retain(|weak| {
            let Some(view) = weak.upgrade() else {
                return false;
            };
            if view.window == id {
                callback(&view);
            }
            true
        });
    });
}

impl Mount {
    fn new(surface: Surface, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (wake, redraw) = async_channel::bounded(1);
        let view = Rc::new(View {
            surface,
            owner: cx.entity_id(),
            window: window.window_handle().window_id(),
            wake,
            generation: Cell::new(0),
            painted: Cell::default(),
            visible: Cell::default(),
            dark: Cell::default(),
            collecting: Cell::default(),
            modal: Cell::default(),
            overlays: RefCell::default(),
            uploaded: RefCell::default(),
            paint_error: Cell::default(),
            focus: cx.focus_handle().tab_stop(true),
            entered: Cell::default(),
            focused: Cell::default(),
            pointer: pointer::Pointer::default(),
            keyboard: keyboard::Keyboard::default(),
            ime: ime::Composition::default(),
            picker: RefCell::default(),
            clip: Cell::default(),
        });
        VIEWS.with_borrow_mut(|views| views.push(Rc::downgrade(&view)));
        let keys = view.clone();
        cx.on_release(|mount, cx| {
            let view = &mount.view;
            view.hide();
            let mut state = view.surface.0.lock().unwrap();
            let image = if state.owner == Some(view.owner) {
                state.owner = None;
                state.redraw = None;
                state.image.take()
            } else {
                None
            };
            drop(state);
            drop(image);
            if let Some(image) = view.uploaded.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Self {
            view,
            _redraw: cx.spawn(async move |mount, cx| {
                while redraw.recv().await.is_ok() {
                    if mount.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }),
            _keys: cx.intercept_keystrokes(move |event, window, cx| {
                if keys.window == window.window_handle().window_id()
                    && keys.focus.is_focused(window)
                {
                    keys.key_down(event, window, cx);
                }
            }),
            _activation: cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.view.blur();
                }
                cx.notify();
            }),
            _visibility: cx.observe_window_visibility(window, |this, visibility, _, cx| {
                if visibility.is_visible() {
                    cx.notify();
                } else {
                    this.view.hide();
                }
            }),
        }
    }
}

#[derive(IntoElement)]
pub(super) struct Element {
    pub(super) surface: Surface,
    pub(super) theme: Theme,
}

impl RenderOnce for Element {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = self.theme;
        let id = Arc::as_ptr(&self.surface.0) as usize;
        let mount = window.use_keyed_state(("servo-mount", id), cx, |window, cx| {
            Mount::new(self.surface, window, cx)
        });
        let view = mount.read(cx).view.clone();
        let Snapshot {
            failed,
            enabled,
            image,
            cursor,
            ime,
            picker,
            focus,
            copied,
        } = view.snapshot();
        if let Some(text) = copied
            && view.has_focus(window)
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
        let generation = view.generation.get();
        view.dark.set(t.dark);
        // A cached transcript reuses its paint, hitboxes and keyed state. A
        // fresh layout must paint again before the page can remain visible.
        view.painted.set(None);
        view.ime.set_bounds(ime, &view);
        let popup = picker::sync(&view, picker, t);
        let up = view.clone();
        let mods = view.clone();
        let paint = view.clone();
        let message = match view.paint_error.get() {
            Some(PaintError::Oversize) => Some(t.tr(
                "This view is too large. Reduce the window size.",
                "视图过大，请缩小窗口。",
            )),
            Some(PaintError::Upload) => Some(t.tr("Could not display the frame", "无法显示画面")),
            None if failed => Some(t.tr("View unavailable", "视图不可用")),
            None if image.is_none() => Some(t.tr("Loading…", "加载中…")),
            None => None,
        };
        div()
            .id(("inline-servo", id))
            .relative()
            .size_full()
            .overflow_hidden()
            .role(gpui::Role::Group)
            .aria_label(t.tr(
                "Press Enter to focus this view and F6 to return",
                "按回车进入此视图，按 F6 返回",
            ))
            .when(enabled, |d| d.track_focus(&view.focus).tab_stop(true))
            .border_1()
            .border_color(t.c("border-subtle"))
            .focus_visible(move |s| s.border_color(t.c("focus")))
            .on_key_up(move |event, window, cx| up.key_up(event, window, cx))
            .on_modifiers_changed(move |event, window, cx| {
                mods.modifiers_changed(event.modifiers, window, cx)
            })
            .when_some(message, |d, message| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(t.ui))
                        .text_color(t.c("text-secondary"))
                        .child(message),
                )
            })
            .child(
                canvas(
                    move |bounds, window, cx| {
                        // Keep Ctrl+wheel in the document, including when the
                        // workbench has a capture listener for UI zoom.
                        let behavior = if enabled && !cx.has_active_drag() {
                            HitboxBehavior::BlockMouse
                        } else {
                            HitboxBehavior::Normal
                        };
                        window.insert_hitbox(bounds, behavior)
                    },
                    move |bounds, hitbox, window, cx| {
                        paint.paint(bounds, image, window);
                        if paint.painted.get().is_none() || !enabled {
                            return;
                        }
                        if focus {
                            let target = paint.clone();
                            window.defer(cx, move |window, cx| {
                                if target.generation.get() == generation
                                    && target.focus.is_rendered(window)
                                {
                                    target.enter(window, cx);
                                }
                            });
                        }
                        if !paint.covered(window.mouse_position()) {
                            window.set_cursor_style(cursor, &hitbox);
                        }
                        paint.listen(hitbox, window);
                        if paint.focus.is_focused(window)
                            && ime.is_some()
                            && paint.picker.borrow().is_none()
                        {
                            window.handle_input(
                                &paint.focus,
                                ime::Handler::new(paint.clone(), bounds.origin),
                                cx,
                            );
                        }
                    },
                )
                .size_full(),
            )
            .children(popup)
    }
}

impl View {
    fn snapshot(&self) -> Snapshot {
        let mut state = self.surface.0.lock().unwrap();
        let moved = state
            .owner
            .replace(self.owner)
            .is_some_and(|id| id != self.owner);
        state.redraw = Some(self.wake.clone());
        let connected = state.send.is_some();
        let generation = if connected { state.generation } else { 0 };
        let blur = moved && state.focused;
        let snapshot = Snapshot {
            failed: !connected && state.generation != 0,
            enabled: state.enabled,
            image: state.image.clone(),
            cursor: state.cursor,
            ime: state.ime,
            picker: if moved { None } else { state.picker.clone() },
            focus: connected && std::mem::take(&mut state.focus_requested),
            copied: state.copied.take(),
        };
        drop(state);
        if self.generation.replace(generation) != generation || moved {
            self.visible.set(None);
            self.paint_error.set(None);
            self.entered.set(false);
            self.focused.set(false);
            self.reset_input();
        }
        if blur {
            self.send(Command::Focus(false));
            self.surface.cancel_picker(generation);
        }
        snapshot
    }

    // Notifications are outside the cached transcript. Collect their current
    // bounds even in a frame where GPUI replays the image without painting it.
    fn begin_frame(&self) {
        if !self.collecting.replace(true) {
            self.overlays.borrow_mut().clear();
            self.modal.set(false);
        }
    }

    fn paint(&self, bounds: Bounds<Pixels>, image: Option<Arc<RenderImage>>, window: &mut Window) {
        self.begin_frame();
        let mask = window.content_mask().bounds;
        let snapped = Bounds::from_corners(
            window.pixel_snap_point(bounds.origin),
            window.pixel_snap_point(bounds.bottom_right()),
        );
        let viewport = Viewport::new(snapped, mask, window.scale_factor());
        // The renderer treats an invalid resize as a protocol failure. Keep
        // the document alive so shrinking an oversized window can recover.
        let oversize =
            viewport.is_some_and(|v| crate::servo_protocol::frame_len(v.width, v.height).is_err());
        let viewport = viewport.filter(|_| !oversize);
        self.painted.set(viewport);
        let clip = bounds.intersect(&mask);
        let local = Bounds::new(clip.origin - bounds.origin, clip.size);
        if self.clip.replace(local) != local && self.picker.borrow().is_some() {
            self.surface.0.lock().unwrap().wake();
        }
        let image = image.filter(|_| viewport.is_some());
        let changed = *self.uploaded.borrow() != image;
        if changed
            && let Some(old) = self.uploaded.replace(image.clone())
            && let Err(error) = window.drop_image(old)
        {
            eprintln!("Cannot release Servo frame: {error}");
        }
        let error = if oversize {
            Some(PaintError::Oversize)
        } else if let Some(image) = image {
            if !changed && self.paint_error.get() == Some(PaintError::Upload) {
                return;
            }
            window
                .paint_image(bounds, bounds, px(0.).into(), image, 0, false)
                .err()
                .map(|error| {
                    eprintln!("Cannot paint Servo frame: {error}");
                    PaintError::Upload
                })
        } else {
            None
        };
        if self.paint_error.replace(error) != error {
            self.surface.0.lock().unwrap().wake();
        }
    }

    pub(super) fn clip(&self) -> Bounds<Pixels> {
        self.clip.get()
    }

    pub(super) fn covered(&self, p: Point<Pixels>) -> bool {
        self.modal.get() || self.overlays.borrow().iter().any(|cover| cover.contains(p))
    }

    fn owns(&self, state: &super::State) -> bool {
        state.owner == Some(self.owner) && state.generation == self.generation.get()
    }

    pub(super) fn interactive(&self) -> bool {
        if self.visible.get().is_none() || self.modal.get() || self.paint_error.get().is_some() {
            return false;
        }
        let state = self.surface.0.lock().unwrap();
        self.owns(&state) && state.enabled && !state.hidden
    }

    pub(super) fn has_focus(&self, window: &Window) -> bool {
        self.focused.get()
            && self.focus.is_focused(window)
            && window.is_window_active()
            && self.interactive()
    }

    pub(super) fn send(&self, command: Command) {
        let send = {
            let mut state = self.surface.0.lock().unwrap();
            if !self.owns(&state) {
                return;
            }
            state.target(&command)
        };
        if let Some(send) = send {
            self.surface
                .dispatch(self.generation.get(), &*send, command);
        }
    }

    pub(super) fn enter(&self, window: &mut Window, cx: &mut App) {
        if self.interactive() {
            self.focus.focus(window, cx);
            self.entered.set(true);
            self.sync_focus(window);
            window.refresh();
        }
    }

    pub(super) fn exit(&self) {
        self.entered.set(false);
        self.blur();
    }

    fn reset_input(&self) {
        self.pointer.reset();
        self.keyboard.reset();
        self.ime.clear();
        self.picker.take();
    }

    fn blur(&self) {
        if self.focused.replace(false) {
            self.ime.cancel(self);
            self.pointer.leave(self);
            self.send(Command::Focus(false));
            let owner = self.owns(&self.surface.0.lock().unwrap());
            if owner {
                self.surface.cancel_picker(self.generation.get());
            }
            self.reset_input();
        }
    }

    fn sync_focus(&self, window: &Window) {
        if !self.interactive() {
            self.pointer.leave(self);
            self.exit();
        } else if !self.focus.is_focused(window) {
            self.exit();
        } else if !window.is_window_active() {
            self.blur();
        } else if self.entered.get() && !self.focused.replace(true) {
            self.send(Command::Focus(true));
        }
    }

    fn hide(&self) {
        self.pointer.leave(self);
        self.exit();
        if self.visible.take().is_some() {
            self.send(Command::Visible(false));
        }
    }

    fn publish(&self, window: &Window, blocked: bool) {
        self.begin_frame();
        self.collecting.set(false);
        let Some(next) = self
            .painted
            .get()
            .filter(|_| !blocked && self.generation.get() != 0)
        else {
            self.hide();
            return;
        };
        let last = self.visible.replace(Some(next));
        if last != Some(next) {
            self.send(next.resize());
        }
        if last.is_none() {
            self.send(Command::Visible(true));
        }
        self.send(Command::Theme(self.dark.get()));
        self.sync_focus(window);
    }
}

pub(super) fn overlay(surface: Option<Surface>, radius: f32, modal: bool) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let mask = window.content_mask().bounds;
            visit(window, |view| {
                if surface
                    .as_ref()
                    .is_none_or(|s| Arc::ptr_eq(&s.0, &view.surface.0))
                {
                    view.begin_frame();
                    if modal {
                        view.modal.set(true);
                    }
                    view.overlays.borrow_mut().push(Overlay {
                        bounds,
                        mask,
                        radius,
                    });
                }
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

pub(crate) fn notification_overlay(radius: f32) -> impl IntoElement {
    overlay(None, radius, false)
}

// Workbench mouse navigation is a capture listener, ahead of the web view.
pub(crate) fn owns_navigation(event: &MouseUpEvent, window: &Window) -> bool {
    if !matches!(event.button, MouseButton::Navigate(_)) {
        return false;
    }
    let mut claimed = false;
    visit(window, |view| claimed |= view.pointer.pressed(event.button));
    claimed
}

// Reconcile after every canvas and overlay has painted. Virtualized rows
// are hidden on release of the keyed state, even when the window closes.
pub(crate) fn finish_frame(blocked: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| publish(window, blocked),
    )
    .absolute()
    .inset_0()
}

pub(crate) fn publish(window: &Window, blocked: bool) {
    visit(window, |view| {
        view.publish(window, blocked || !window.is_visible())
    });
}
