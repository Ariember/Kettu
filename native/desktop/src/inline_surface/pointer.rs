use super::{Command, keyboard::modifiers, view::View};
use gpui::{
    CursorStyle, DispatchPhase, Hitbox, Modifiers, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels, Point, ScrollEvent, Window,
};
use std::{cell::Cell, rc::Rc};

pub(super) fn cursor(name: &str) -> CursorStyle {
    use CursorStyle::*;
    match name {
        "pointer" => PointingHand,
        "text" => IBeam,
        "vertical-text" => IBeamCursorForVerticalLayout,
        "crosshair" | "cell" => Crosshair,
        "grab" | "move" | "all-scroll" => OpenHand,
        "grabbing" => ClosedHand,
        "e-resize" => ResizeRight,
        "w-resize" => ResizeLeft,
        "n-resize" => ResizeUp,
        "s-resize" => ResizeDown,
        "ew-resize" => ResizeLeftRight,
        "ns-resize" => ResizeUpDown,
        "nw-resize" | "se-resize" | "nwse-resize" => ResizeUpLeftDownRight,
        "ne-resize" | "sw-resize" | "nesw-resize" => ResizeUpRightDownLeft,
        "col-resize" => ResizeColumn,
        "row-resize" => ResizeRow,
        "no-drop" | "not-allowed" => OperationNotAllowed,
        "alias" => DragLink,
        "copy" => DragCopy,
        "context-menu" => ContextualMenu,
        _ => Arrow,
    }
}

// DOM button numbers and the buttons bitfield order middle/right differently.
pub(super) fn button(button: MouseButton) -> (u8, u16) {
    match button {
        MouseButton::Left => (0, 1),
        MouseButton::Middle => (1, 4),
        MouseButton::Right => (2, 2),
        MouseButton::Navigate(NavigationDirection::Back) => (3, 8),
        MouseButton::Navigate(NavigationDirection::Forward) => (4, 16),
    }
}

#[derive(Default)]
pub(super) struct Pointer {
    buttons: Cell<u16>,
    last: Cell<Option<(Point<Pixels>, u8)>>,
}

impl Pointer {
    pub(super) fn pressed(&self, key: MouseButton) -> bool {
        self.buttons.get() & button(key).1 != 0
    }

    pub(super) fn reset(&self) {
        self.buttons.set(0);
        self.last.set(None);
    }

    pub(super) fn leave(&self, view: &View) {
        self.buttons.set(0);
        if let Some((p, modifiers)) = self.last.take() {
            view.send(Command::Pointer {
                kind: "leave".into(),
                x: p.x.as_f32(),
                y: p.y.as_f32(),
                button: 0,
                buttons: 0,
                modifiers,
            });
        }
    }
}

impl View {
    fn pointer_event(&self, kind: &str, p: Point<Pixels>, key: MouseButton, mods: Modifiers) {
        let (button, mask) = button(key);
        let held = self.pointer.buttons.get();
        let buttons = match kind {
            "down" => held | mask,
            "up" => held & !mask,
            _ => held,
        };
        let modifiers = modifiers(mods);
        self.pointer.buttons.set(buttons);
        self.pointer.last.set(Some((p, modifiers)));
        self.send(Command::Pointer {
            kind: kind.into(),
            x: p.x.as_f32(),
            y: p.y.as_f32(),
            button,
            buttons,
            modifiers,
        });
    }

    fn accepts_pointer(&self) -> bool {
        self.picker.borrow().is_none() && self.interactive()
    }

    pub(super) fn listen(self: &Rc<Self>, hit: Hitbox, window: &mut Window) {
        let id = hit.id;
        let origin = hit.bounds.origin;
        let clip = hit.bounds.intersect(&hit.content_mask.bounds);
        if self.pointer.buttons.get() == 0
            && (!window.is_window_hovered()
                || !id.should_handle_scroll(window)
                || self.covered(window.mouse_position()))
        {
            self.pointer.leave(self);
        }
        let view = self.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            let inside = id.is_hovered(window) && !view.covered(event.position);
            if phase == DispatchPhase::Capture {
                let in_picker = view.picker.borrow().is_some()
                    && clip.contains(&event.position)
                    && !view.covered(event.position);
                if !inside && !in_picker && view.has_focus(window) {
                    view.exit();
                    window.refresh();
                }
                return;
            }
            if inside && view.accepts_pointer() {
                view.enter(window, cx);
                view.pointer_event(
                    "down",
                    event.position - origin,
                    event.button,
                    event.modifiers,
                );
                window.prevent_default();
                cx.stop_propagation();
            }
        });

        // A hitbox ID changes on every prepaint. Keep drag ownership until
        // release across those frames, even outside the current content mask.
        let view = self.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !view.pointer.pressed(event.button) {
                return;
            }
            if view.accepts_pointer() {
                view.pointer_event("up", event.position - origin, event.button, event.modifiers);
                if view.pointer.buttons.get() == 0
                    && (!id.should_handle_scroll(window) || view.covered(event.position))
                {
                    view.pointer.leave(&view);
                }
                window.prevent_default();
                cx.stop_propagation();
            } else {
                view.pointer.reset();
            }
        });

        let view = self.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            let inside = id.is_hovered(window) && !view.covered(event.position);
            let dragging = view.pointer.buttons.get() != 0;
            if phase == DispatchPhase::Capture {
                if dragging && event.pressed_button.is_none() {
                    view.pointer.leave(&view);
                    return;
                }
                if !dragging && !inside {
                    view.pointer.leave(&view);
                }
                if !dragging {
                    return;
                }
            } else if dragging || !inside || event.pressed_button.is_some() {
                return;
            }
            if view.accepts_pointer() {
                view.pointer_event(
                    "move",
                    event.position - origin,
                    event.pressed_button.unwrap_or(MouseButton::Left),
                    event.modifiers,
                );
                cx.stop_propagation();
            }
        });

        let view = self.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, phase, _, _| {
            if phase == DispatchPhase::Capture && view.pointer.buttons.get() == 0 {
                view.pointer.leave(&view);
            }
        });

        let view = self.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && id.should_handle_scroll(window)
                && !view.covered(event.position)
                && view.accepts_pointer()
            {
                let p = event.position - origin;
                let delta = event.delta.pixel_delta(window.line_height());
                view.send(Command::Wheel {
                    x: p.x.as_f32(),
                    y: p.y.as_f32(),
                    dx: -delta.x.as_f32(),
                    dy: -delta.y.as_f32(),
                    modifiers: modifiers(event.modifiers),
                });
                window.prevent_default();
                cx.stop_propagation();
            }
        });
    }
}
