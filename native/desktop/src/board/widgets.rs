use super::model::{CommandRunKind, RunState};
use super::state::CardEdges;
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, Bounds, BoxShadow, ClipboardItem, Context, Div, ElementId, Hsla, Pixels,
    SharedString, Stateful, canvas, div, fill, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::{cell::Cell, rc::Rc};

pub(super) const CARD_INSET: f32 = 5.;

fn card_radius() -> Pixels {
    px(crate::settings::themes::radius("radius-card", 12.))
}

fn card_shadows(t: Theme, overlay: bool, hover: f32) -> Vec<BoxShadow> {
    let ink = gpui::black();
    if overlay {
        let dark = if t.dark { 0.52 } else { 0.16 };
        return vec![
            BoxShadow::new(px(0.), px(6.), ink.opacity(dark + 0.04 * hover))
                .blur_radius(px(16.))
                .spread_radius(px(-4.)),
        ];
    }
    let mut shadows = crate::ui::elevated_card_shadow(t, gpui::transparent_black());
    shadows.retain(|s| s.color.a > 0.);
    if let Some(shadow) = shadows.first_mut() {
        shadow.offset.y += px(hover);
        shadow.blur_radius += px(hover * 2.);
        shadow.color.a += hover * if t.dark { 0.06 } else { 0.03 };
    }
    shadows
}

pub(super) fn surface(child: impl IntoElement, floating: Option<bool>, t: Theme) -> AnyElement {
    let Some(overlay) = floating else {
        return child.into_any_element();
    };
    floating_surface(overlay, t)
        .flex_none()
        .child(child)
        .into_any_element()
}

pub(super) fn floating_surface(overlay: bool, t: Theme) -> Div {
    div()
        .min_w_0()
        .m(px(CARD_INSET))
        .rounded(card_radius())
        .bg(t.c("shell-card"))
        .shadow(card_shadows(t, overlay, 0.))
        .hover(move |s| s.shadow(card_shadows(t, overlay, 1.)))
        .overflow_hidden()
        .occlude()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
}

#[derive(Clone, Copy, Default)]
struct CardBounds {
    rect: Option<Bounds<Pixels>>,
    first: bool,
    last: bool,
}

impl CardBounds {
    fn include(&mut self, row: Bounds<Pixels>, edges: CardEdges) {
        self.rect = Some(self.rect.map_or(row, |prior| prior.union(&row)));
        self.first |= edges.first;
        self.last |= edges.last;
    }

    fn paint_bounds(self, radius: Pixels) -> Option<Bounds<Pixels>> {
        let mut rect = self.rect?;
        // Keep the rounded cap outside the clip if the list has recycled it.
        if !self.first {
            rect.origin.y -= radius;
            rect.size.height += radius;
        }
        if !self.last {
            rect.size.height += radius;
        }
        Some(rect)
    }
}

#[derive(Clone)]
pub(super) struct CardLayer {
    overlay: bool,
    slots: Rc<[Cell<CardBounds>; CardEdges::COUNT]>,
}

impl CardLayer {
    pub(super) fn new(overlay: bool) -> Self {
        Self {
            overlay,
            slots: Default::default(),
        }
    }

    pub(super) fn row(&self, body: Div, edges: CardEdges) -> Div {
        let slots = self.slots.clone();
        let padding = if edges.first && edges.last { 6. } else { 8. };
        div()
            .w_full()
            .min_w_0()
            .px(px(CARD_INSET))
            .when(edges.first, |d| d.pt(px(CARD_INSET)))
            .when(edges.last, |d| d.pb(px(CARD_INSET)))
            .on_children_prepainted(move |rows, _, _| {
                if let Some(&rect) = rows.first() {
                    let slot = &slots[edges.slot];
                    let mut card = slot.get();
                    card.include(rect, edges);
                    slot.set(card);
                }
            })
            .child(
                body.when(edges.first, |d| d.pt(px(padding)))
                    .when(edges.last, |d| d.pb(px(padding)))
                    .block_mouse_except_scroll()
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation()),
            )
    }

    pub(super) fn attach(self, viewport: Div, t: Theme) -> Div {
        // The list inserts its hitbox before prepainting the rows.
        // Let it scroll first, then stop the wheel before it reaches the thread.
        let slots = self.slots.clone();
        viewport
            .on_scroll(move |event, _, cx| {
                if slots.iter().any(|slot| {
                    slot.get()
                        .rect
                        .is_some_and(|rect| rect.contains(&event.position))
                }) {
                    cx.stop_propagation();
                }
            })
            .child(self.background(t))
    }

    // Prepaint records only realized rows. Paint one continuous surface behind
    // them, including when a scaled device pixel falls between two list rows.
    fn background(self, t: Theme) -> AnyElement {
        canvas(
            |_, _, _| (),
            move |clip, _, window, cx| {
                let radius = card_radius();
                let pointer = window.mouse_position();
                let now = cx.background_executor().now();
                for (i, slot) in self.slots.iter().enumerate() {
                    let Some(rect) = slot.get().paint_bounds(radius) else {
                        continue;
                    };
                    if !rect.intersects(&clip) {
                        continue;
                    }
                    let hover = clip.contains(&pointer)
                        && rect.contains(&pointer)
                        && !window.last_input_was_touch();
                    let target = [if hover { 1. } else { 0. }];
                    let state = window.use_keyed_state(("floating-board-lift", i), cx, |_, _| {
                        Cell::new(crate::ui::motion::Tween::new([0.], now))
                    });
                    let mut tween = state.read(cx).get();
                    let ([lift], animating) =
                        tween.sample(target, now, 140., [0.25, 0.1, 0.25, 1.], t.reduce_motion);
                    state.read(cx).set(tween);
                    if animating {
                        window.request_animation_frame();
                    }
                    window.paint_drop_shadows(
                        rect,
                        radius.into(),
                        &card_shadows(t, self.overlay, lift),
                    );
                    window.paint_quad(fill(rect, t.c("shell-card")).corner_radii(radius));
                    #[cfg(feature = "visual-tests")]
                    crate::visual_tests::record_target(&format!("floating-board-card-{i}"), rect);
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}

pub(super) fn trigger(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.into())
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .rounded(px(6.))
        .hover(|s| s.bg(t.c("bg-hover")))
        .focus_visible(|s| {
            s.bg(t.c("control-on-tint"))
                .border_1()
                .border_color(t.c("focus-ring-color"))
        })
}

pub(super) fn action(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    label: impl Into<SharedString>,
    t: Theme,
) -> Stateful<Div> {
    let text = label.into();
    trigger(id, text.clone(), t)
        .flex_none()
        .h(px(t.ui + 11.))
        .px(px(8.))
        .gap(px(4.5))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .text_size(px(t.ui - 1.5))
        .font_weight(crate::ui::text_medium(&text))
        .text_color(t.c("text-primary"))
        .when_some(glyph, |d, ic| d.child(icon(ic, 12., t.c("text-secondary"))))
        .child(text)
}

pub(super) fn icon_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: &'static str,
    t: Theme,
) -> Stateful<Div> {
    trigger(id, label, t)
        .flex_none()
        .size(px(t.ui + 11.))
        .justify_center()
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .child(icon(glyph, 13., t.c("text-secondary")))
}

pub(super) fn copy_button(
    id: impl Into<ElementId>,
    label: &'static str,
    text: String,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    action(id, Some("Copy01Icon"), label, t)
        .bg(gpui::transparent_black())
        .border_color(gpui::transparent_black())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            this.notice(this.theme.tr("Copied", "已复制"), cx);
        }))
}

pub(super) fn mark(glyph: &'static str, bg: Hsla, color: Hsla) -> Div {
    row()
        .size(px(22.))
        .flex_none()
        .justify_center()
        .rounded(px(7.))
        .bg(bg)
        .child(icon(glyph, 14., color))
}

pub(super) fn pill(label: impl Into<SharedString>, bg: Hsla, fg: Hsla, t: Theme) -> Div {
    let label = label.into();
    row()
        .flex_none()
        .justify_center()
        .h(px(t.ui + 5.))
        .px(px(7.))
        .rounded(px(5.))
        .bg(bg)
        .text_size(px(t.ui - 2.5))
        .font_weight(crate::ui::text_medium(&label))
        .text_color(fg)
        .child(label)
}

pub(super) fn state_pill(state: RunState, t: Theme) -> Div {
    let (bg, fg) = match state {
        RunState::Running | RunState::Allowed | RunState::Exit(0) => {
            (t.c("success-tint"), t.c("success"))
        }
        RunState::Waiting => (t.c("attention-dot").opacity(0.13), t.c("attention")),
        RunState::Failed | RunState::Exit(_) => (t.c("danger-tint"), t.c("danger")),
        _ => (t.c("bg-selected"), t.c("text-secondary")),
    };
    pill(state.label(t), bg, fg, t)
}

pub(super) fn command_icon(kind: CommandRunKind) -> &'static str {
    match kind {
        CommandRunKind::Shell => "ComputerTerminal01Icon",
        CommandRunKind::Monitor => "ViewIcon",
        CommandRunKind::Timer => "Timer02Icon",
        CommandRunKind::Cron => "Clock01Icon",
    }
}

pub(super) fn detail(t: Theme) -> Div {
    col()
        .w_full()
        .min_w_0()
        .p(px(9.))
        .gap(px(7.))
        .bg(t.c("bg-subtle"))
        .rounded(px(8.))
        .text_size(px(t.ui - 1.))
        .text_color(t.c("text-secondary"))
}

pub(super) fn detail_actions() -> Div {
    row().w_full().flex_wrap().gap(px(5.))
}

pub(super) fn hint(text: impl Into<SharedString>, t: Theme) -> Div {
    div()
        .min_w_0()
        .text_size(px(t.ui - 1.5))
        .line_height(px(t.ui + 4.))
        .text_color(t.c("text-tertiary"))
        .child(text.into())
}

pub(super) fn title(text: impl Into<SharedString>, t: Theme) -> Div {
    let text = text.into();
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(t.ui - 0.5))
        .line_height(px(t.ui + 5.))
        .font_weight(crate::ui::text_medium(&text))
        .text_color(t.c("text-primary"))
        .child(text)
}

/// Compact 3x3 working grid (`TurnDots`); honors `t.reduce_motion`.
pub(super) fn working_dots(color: Hsla, t: Theme) -> Div {
    let mut grid = col().flex_none().gap(px(1.5)).justify_center();
    for r in 0..3 {
        let mut line = row().gap(px(1.5));
        for c in 0..3 {
            let alpha = if t.reduce_motion {
                0.78
            } else {
                match (r + c) % 3 {
                    0 => 0.95,
                    1 => 0.58,
                    _ => 0.30,
                }
            };
            line = line.child(
                div()
                    .w(px(2.0))
                    .h(px(2.0))
                    .rounded(px(999.0))
                    .bg(color.opacity(alpha)),
            );
        }
        grid = grid.child(line);
    }
    grid
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn floating_cards_join_fractional_rows_and_extend_recycled_caps_outside_the_clip() {
        let mut card = CardBounds::default();
        let row = |y: f32, h: f32| Bounds::new(point(px(5.), px(y)), size(px(250.), px(h)));
        let edges = |first, last| CardEdges {
            slot: 0,
            first,
            last,
        };
        card.include(row(40.25, 20.), edges(false, false));
        assert_eq!(card.paint_bounds(px(12.)), Some(row(28.25, 44.)));
        card.include(row(20., 20.), edges(true, false));
        assert_eq!(card.paint_bounds(px(12.)), Some(row(20., 52.25)));
        card.include(row(60.25, 20.), edges(false, true));
        assert_eq!(card.paint_bounds(px(12.)), Some(row(20., 60.25)));
    }
}
