use super::{Editor, Popup, Theme};
use crate::ui::{col, row};
use gpui::{
    Bounds, DispatchPhase, HitboxBehavior, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Role, Window, canvas, div, linear_color_stop, linear_gradient,
    prelude::*, px, relative, rgb,
};
use std::{cell::Cell, rc::Rc};

pub(super) struct Color {
    pub(super) rgb: Cell<[u8; 3]>,
    channel: Cell<usize>,
    dragging: Cell<Option<usize>>,
}

fn swatch([r, g, b]: [u8; 3]) -> gpui::Rgba {
    rgb(u32::from_be_bytes([0, r, g, b]))
}

impl Color {
    pub(super) fn new(rgb: [u8; 3]) -> Self {
        Self {
            rgb: Cell::new(rgb),
            channel: Cell::new(0),
            dragging: Cell::new(None),
        }
    }

    pub(super) fn key(&self, stroke: &Keystroke) {
        let mut rgb = self.rgb.get();
        let index = self.channel.get();
        let increment = if stroke.modifiers.shift { 10 } else { 1 };
        match stroke.key.as_str() {
            "up" => self.channel.set((index + 2) % 3),
            "down" => self.channel.set((index + 1) % 3),
            "tab" => self
                .channel
                .set((index + if stroke.modifiers.shift { 2 } else { 1 }) % 3),
            "left" => rgb[index] = rgb[index].saturating_sub(increment),
            "right" => rgb[index] = rgb[index].saturating_add(increment),
            "pageup" => rgb[index] = rgb[index].saturating_add(16),
            "pagedown" => rgb[index] = rgb[index].saturating_sub(16),
            "home" => rgb[index] = 0,
            "end" => rgb[index] = 255,
            _ => return,
        }
        self.rgb.set(rgb);
    }

    fn move_to(&self, index: usize, x: Pixels, bounds: Bounds<Pixels>, window: &mut Window) {
        let mut rgb = self.rgb.get();
        let fraction = ((x - bounds.left()) / bounds.size.width.max(px(1.))).clamp(0., 1.);
        rgb[index] = (fraction * 255.).round() as u8;
        self.rgb.set(rgb);
        self.channel.set(index);
        window.refresh();
    }

    pub(super) fn controls(&self, popup: &Rc<Popup>, t: Theme) -> impl IntoElement {
        let color = self.rgb.get();
        let [red, green, blue] = color;
        let scale = t.ui_scale();
        let names = [t.tr("Red", "红"), t.tr("Green", "绿"), t.tr("Blue", "蓝")];
        let mut panel = col()
            .id("servo-rgb")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .child(
                row()
                    .flex_none()
                    .h(px(34. * scale))
                    .px(px(6.))
                    .gap(px(9.))
                    .child(
                        div()
                            .flex_1()
                            .h(px(22.))
                            .rounded(px(5.))
                            .bg(swatch(color))
                            .border_1()
                            .border_color(t.c("border-default")),
                    )
                    .child(format!("#{red:02X}{green:02X}{blue:02X}")),
            );
        for (index, name) in names.into_iter().enumerate() {
            let active = self.channel.get() == index;
            let mut lo = color;
            let mut hi = color;
            lo[index] = 0;
            hi[index] = 255;
            let bar = div()
                .relative()
                .h(px(10.))
                .flex_1()
                .cursor_pointer()
                .rounded(px(4.))
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(swatch(lo), 0.),
                    linear_color_stop(swatch(hi), 1.),
                ))
                .child(
                    div()
                        .absolute()
                        .left(relative(f32::from(color[index]) / 255.))
                        .ml(px(-5.))
                        .top(px(-3.))
                        .w(px(10.))
                        .h(px(16.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(t.c("text-primary"))
                        .bg(t.c("bg-surface")),
                )
                .child(slider(popup.clone(), index));
            panel = panel.child(
                row()
                    .id(("servo-channel", index))
                    .role(Role::Slider)
                    .aria_label(name)
                    .aria_numeric_value(f64::from(color[index]))
                    .aria_min_numeric_value(0.)
                    .aria_max_numeric_value(255.)
                    .aria_numeric_value_step(1.)
                    .when(active, |r| {
                        r.aria_active_descendant().bg(t.c("bg-selected"))
                    })
                    .h(px(31. * scale))
                    .flex_none()
                    .gap(px(10.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .child(div().w(px(16.)).child(["R", "G", "B"][index]))
                    .child(bar)
                    .child(
                        div()
                            .w(px(28. * scale))
                            .text_right()
                            .child(color[index].to_string()),
                    ),
            );
        }
        panel
    }
}

fn slider(popup: Rc<Popup>, index: usize) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hit, window, _| {
            let down = popup.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && hit.is_hovered(window)
                    && down.accepts_pointer(window)
                    && let Editor::Color(color) = &down.editor
                {
                    color.dragging.set(Some(index));
                    color.move_to(index, event.position.x, bounds, window);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
            let moved = popup.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && let Editor::Color(color) = &moved.editor
                    && color.dragging.get() == Some(index)
                {
                    if event.dragging() && moved.accepts_pointer(window) {
                        color.move_to(index, event.position.x, bounds, window);
                        cx.stop_propagation();
                    } else {
                        color.dragging.set(None);
                    }
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Left
                    && let Editor::Color(color) = &popup.editor
                    && color.dragging.get() == Some(index)
                {
                    color.dragging.set(None);
                    if popup.accepts_pointer(window) {
                        color.move_to(index, event.position.x, bounds, window);
                    }
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .left_0()
    .right_0()
    .top(px(-7.))
    .bottom(px(-7.))
}
