//! Bottom terminal dock container and pure vertical split geometry matching
//! upstream `stores/terminal-dock.ts` and `terminal-bottom-dock.tsx`.
//! Reuses `Workbench::render_pane_content(Pane::Terminal, ...)` without spawning
//! or duplicating a PTY.
use crate::{
    Page, Pane, Workbench,
    layout::{GAP, TerminalPlacement},
    ui::{self, Theme, col, icon, row},
};
use gpui::{
    AnyElement, Context, CursorStyle, DragMoveEvent, Empty, HitboxBehavior, KeyDownEvent,
    MouseButton, MouseDownEvent, Rgba, Window, canvas, div, fill, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use std::{cell::Cell, time::Instant};

pub(crate) const DEFAULT_BOTTOM_HEIGHT: f32 = 260.;
pub(crate) const MIN_BOTTOM_HEIGHT: f32 = 140.;
pub(crate) const MIN_MAIN_HEIGHT: f32 = 200.;
pub(crate) const MAX_BOTTOM_HEIGHT_SHARE: f32 = 0.70;
pub(crate) const BOTTOM_HEIGHT_KEY_STEP: f32 = 32.;
pub(crate) const DOCK_GAP: f32 = GAP;
const MIN_USABLE_DEGRADED_DOCK: f32 = 80.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BottomTerminalEdge {
    pub(crate) available: f32,
}

#[derive(Clone, Copy, Debug)]
struct DragGrab {
    session_ix: usize,
    start_y: f32,
    start_height: f32,
    available: f32,
    moved: bool,
}

thread_local! {
    static DRAG_GRAB: Cell<Option<DragGrab>> = const { Cell::new(None) };
}

/// Drops any in-flight drag state when the bottom terminal is hidden, temporarily
/// migrated on narrow windows, or the active session changes.
pub(super) fn reconcile_drag_state(active: usize, bottom_visible: bool) {
    if let Some(grab) = DRAG_GRAB.get()
        && (!bottom_visible || grab.session_ix != active)
    {
        DRAG_GRAB.set(None);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BottomDockSplit {
    pub top_height: f32,
    pub dock_height: f32,
    pub available: f32,
}

/// Computes safe `(min, max)` pixel bounds for the bottom dock inside `available` px.
pub(crate) fn bottom_height_bounds(available: f32) -> (f32, f32) {
    if !available.is_finite() || available <= 0. {
        return (0., 0.);
    }
    let max = (available * MAX_BOTTOM_HEIGHT_SHARE)
        .round()
        .min((available - MIN_MAIN_HEIGHT).floor())
        .max(0.);
    let min = MIN_BOTTOM_HEIGHT.min(max);
    (min, max)
}

/// Clamps a desired bottom terminal height into safe bounds while preserving the main area.
pub(crate) fn clamp_height(wanted: f32, available: f32) -> f32 {
    let (min, max) = bottom_height_bounds(available);
    if max <= 0. {
        return 0.;
    }
    let target = if wanted.is_finite() {
        wanted
    } else {
        DEFAULT_BOTTOM_HEIGHT
    };
    target.clamp(min, max).round()
}

/// Resolves a vertical drag delta (negative moves the handle upward, growing the dock).
pub(crate) fn drag_height(start_height: f32, available: f32, delta_y: f32) -> f32 {
    clamp_height(start_height - delta_y, available)
}

/// Resolves a focused resizer key press:
/// - `Some(None)` resets to `DEFAULT_BOTTOM_HEIGHT`
/// - `Some(Some(next))` sets a new clamped height
/// - `None` ignores unrelated keys
pub(crate) fn step_height(
    current_height: f32,
    available: f32,
    key: &str,
    shift: bool,
) -> Option<Option<f32>> {
    match key {
        "home" => Some(None),
        "up" | "down" => {
            let step = if shift {
                BOTTOM_HEIGHT_KEY_STEP * 4.
            } else {
                BOTTOM_HEIGHT_KEY_STEP
            };
            let delta = if key == "up" { step } else { -step };
            Some(Some(clamp_height(current_height + delta, available)))
        }
        _ => None,
    }
}

/// Splits `total_height` into top session area + `DOCK_GAP` + bottom terminal sheet.
/// Returns `None` when the window is too short to preserve the 200px main area and a
/// usable bottom dock, allowing graceful degradation without mutating stored height.
pub(crate) fn compute_split(total_height: f32, preferred_height: f32) -> Option<BottomDockSplit> {
    if !total_height.is_finite() || total_height <= 0. {
        return None;
    }
    let available = (total_height - DOCK_GAP).max(0.);
    let (_, max_height) = bottom_height_bounds(available);
    if max_height < MIN_USABLE_DEGRADED_DOCK {
        return None;
    }
    let dock_height = clamp_height(preferred_height, available);
    if dock_height <= 0. {
        return None;
    }
    let top_height = (available - dock_height).max(0.);
    Some(BottomDockSplit {
        top_height,
        dock_height,
        available,
    })
}

fn dock_button(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    ui::test_target(row(), id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .size(px((28. * t.ui_scale()).round()))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(8.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.bg(t.c("control-on-tint")))
        .hover(|s| s.bg(t.c("pane-tab-tool-hover")))
        .active(|s| s.bg(t.c("shell-select")))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .child(icon(glyph, 16., t.c("pane-tab-icon")))
}

pub(crate) fn dock_actions(t: Theme, cx: &mut Context<Workbench>) -> gpui::Div {
    row()
        .gap(px(2.))
        .flex_none()
        .child(
            dock_button(
                "move-terminal-to-side",
                "SidebarRightIcon",
                t.tr("Move to side panel", "移回右侧面板"),
                t,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                DRAG_GRAB.set(None);
                this.move_terminal_placement(TerminalPlacement::Side, window, cx);
            })),
        )
        .child(
            dock_button(
                "hide-bottom-terminal",
                "Cancel01Icon",
                t.tr("Hide terminal", "隐藏终端"),
                t,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                DRAG_GRAB.set(None);
                this.hide_bottom_terminal(window, cx);
            })),
        )
}

fn dock_grip(t: Theme, keyboard: bool) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hit, window, cx| {
            let dragging = DRAG_GRAB.get().is_some_and(|drag| drag.moved);
            let color = if dragging {
                t.c("primary")
            } else {
                t.c("text-tertiary")
                    .opacity(if keyboard || hit.is_hovered(window) {
                        0.7
                    } else {
                        0.
                    })
            }
            .to_rgb();
            let now = Instant::now();
            let target = [color.r, color.g, color.b, color.a];
            let state = window.use_keyed_state("dock-grip-motion", cx, |_, _| {
                Cell::new(ui::motion::Tween::new(target, now))
            });
            let mut fade = state.read(cx).get();
            let ([r, g, b, a], moving) =
                fade.sample(target, now, 150., [0.25, 0.1, 0.25, 1.], t.reduce_motion);
            state.read(cx).set(fade);
            if moving {
                window.request_animation_frame();
            }
            if a > 0. {
                let grip = gpui::Bounds::centered_at(
                    bounds.center(),
                    gpui::size(px(48. * t.ui_scale()), px(4.)),
                );
                #[cfg(feature = "visual-tests")]
                crate::visual_tests::record_target("bottom-terminal-grip", grip);
                window.paint_quad(fill(grip, Rgba { r, g, b, a }).corner_radii(px(2.)));
            }
        },
    )
    .w_full()
    .h_full()
}

impl Workbench {
    pub(super) fn render_chat_with_bottom_terminal(
        &mut self,
        width: f32,
        height: f32,
        dock_surface: crate::shell::glide::RevealSurface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(split) = compute_split(height, self.layout.bottom_terminal_height) else {
            DRAG_GRAB.set(None);
            return self.session_area(width, height, window, cx);
        };
        let progress = dock_surface.progress.clamp(0., 1.);
        let visible_dock_h = (split.dock_height * progress).round();
        let visible_gap_h = (DOCK_GAP * progress).round();
        let visible_top_h = (height - visible_dock_h - visible_gap_h).max(0.);
        let top = self.session_area(width, visible_top_h, window, cx);
        let dock = self.render_bottom_terminal_sheet(width, split.dock_height, window, cx);

        if !dock_surface.moving {
            let divider = self.bottom_terminal_divider(split, window, cx);
            return col()
                .id("main-bottom-terminal-split")
                .w(px(width))
                .h(px(height))
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(width))
                        .h(px(split.top_height))
                        .min_h_0()
                        .overflow_hidden()
                        .child(top),
                )
                .child(divider)
                .child(dock)
                .into_any_element();
        }

        let slide_y = 12. * (1. - progress);
        col()
            .id("main-bottom-terminal-split")
            .w(px(width))
            .h(px(height))
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .w(px(width))
                    .h(px(visible_top_h))
                    .min_h_0()
                    .overflow_hidden()
                    .child(top),
            )
            .when(visible_gap_h > 0., |el| {
                el.child(div().w(px(width)).h(px(visible_gap_h)).flex_shrink_0())
            })
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .h(px(visible_dock_h))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .opacity(dock_surface.opacity)
                    .child(
                        div()
                            .w(px(width))
                            .h(px(split.dock_height))
                            .mt(px(slide_y))
                            .child(dock),
                    )
                    .when(dock_surface.closing, |d| {
                        d.child(div().absolute().inset_0().occlude())
                    }),
            )
            .into_any_element()
    }

    fn bottom_terminal_divider(
        &self,
        split: BottomDockSplit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let t = self.theme;
        let focus = window.use_keyed_state("bottom-terminal-resize-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        });
        let focus = focus.read(cx).clone();
        let keyboard = focus.is_focused(window) && window.last_input_was_keyboard();
        let label = t.tr(
            "Resize terminal height (Up/Down arrows, double-click or Home to reset)",
            "调整底部终端高度（上下方向键，双击或 Home 重置）",
        );
        let edge = BottomTerminalEdge {
            available: split.available,
        };
        let start_height = split.dock_height;
        let available = split.available;
        let (min, max) = bottom_height_bounds(available);
        ui::test_target(row(), "resize-bottom-terminal")
            .id("resize-bottom-terminal")
            .role(gpui::Role::Splitter)
            .aria_orientation(gpui::Orientation::Horizontal)
            .aria_numeric_value(start_height.into())
            .aria_min_numeric_value(min.into())
            .aria_max_numeric_value(max.into())
            .aria_numeric_value_step(BOTTOM_HEIGHT_KEY_STEP.into())
            .w_full()
            .h(px(DOCK_GAP))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeRow)
            .track_focus(&focus)
            .tab_stop(true)
            .aria_label(label)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .on_hover(cx.listener(|_, _, _, cx| cx.notify()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    focus.focus(window, cx);
                    DRAG_GRAB.set(Some(DragGrab {
                        session_ix: this.active,
                        start_y: event.position.y.as_f32(),
                        start_height,
                        available,
                        moved: false,
                    }));
                }),
            )
            .on_drag(edge, |_, _, _, cx| cx.new(|_| Empty))
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    DRAG_GRAB.set(None);
                    if (this.layout.bottom_terminal_height - DEFAULT_BOTTOM_HEIGHT).abs() >= 0.5 {
                        this.layout.bottom_terminal_height = DEFAULT_BOTTOM_HEIGHT;
                        this.remember_live_terminal_dock(cx);
                        cx.notify();
                    }
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if modifiers.alt
                    || modifiers.control
                    || modifiers.platform
                    || crate::keys::is_ime_preedit(&event.keystroke)
                {
                    return;
                }
                let Some(next) = step_height(
                    start_height,
                    available,
                    event.keystroke.key.as_str(),
                    event.keystroke.modifiers.shift,
                ) else {
                    return;
                };
                let target = next.unwrap_or(DEFAULT_BOTTOM_HEIGHT);
                if target > 0. && (this.layout.bottom_terminal_height - target).abs() >= 0.5 {
                    this.layout.bottom_terminal_height = target;
                    this.remember_live_terminal_dock(cx);
                    cx.notify();
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(dock_grip(t, keyboard))
    }

    fn render_bottom_terminal_sheet(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let inner_w = (width - 2.).max(1.);
        let inner_h = (height - 2.).max(1.);
        let content = self.render_pane_content(Pane::Terminal, inner_w, inner_h, window, cx);
        let focus = self
            .layout
            .bottom_terminal_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();

        div()
            .id("bottom-terminal-dock")
            .w(px(width))
            .h(px(height))
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                ui::sheet(t)
                    .relative()
                    .track_focus(&focus)
                    .capture_any_mouse_down(cx.listener(|this, _, _, _| {
                        this.layout.bottom_terminal_used = true;
                        this.tab_strip.used = false;
                    }))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .min_h_0()
                            .flex_1()
                            .overflow_hidden()
                            .child(content),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn drag_bottom_terminal(
        &mut self,
        event: &DragMoveEvent<BottomTerminalEdge>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut grab) = DRAG_GRAB.get() else {
            return;
        };
        if self.page != Page::Chat
            || self.layout.narrow
            || !self.terminal_bottom_open()
            || self.pane == Some(Pane::Terminal)
            || grab.session_ix != self.active
        {
            DRAG_GRAB.set(None);
            return;
        }
        let available = event.drag(cx).available.max(grab.available);
        let next = drag_height(
            grab.start_height,
            available,
            event.event.position.y.as_f32() - grab.start_y,
        );
        if next > 0. && (self.layout.bottom_terminal_height - next).abs() >= 0.5 {
            self.layout.bottom_terminal_height = next;
            grab.moved = true;
            DRAG_GRAB.set(Some(grab));
            cx.notify();
        }
    }

    pub(super) fn finish_bottom_terminal_drag(
        &mut self,
        _: &BottomTerminalEdge,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_bottom_terminal_mouse_up(cx);
    }

    pub(super) fn finish_bottom_terminal_mouse_up(&mut self, cx: &mut Context<Self>) {
        let Some(grab) = DRAG_GRAB.take() else {
            return;
        };
        if grab.moved {
            cx.notify();
        }
        if grab.moved
            && grab.session_ix == self.active
            && self.page == Page::Chat
            && !self.layout.narrow
            && self.terminal_bottom_open()
            && self.pane != Some(Pane::Terminal)
        {
            self.remember_live_terminal_dock(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bottom_height_bounds_enforces_min_max_and_70_percent_share() {
        // 70% share cap beats (available - 200) on tall viewports.
        assert_eq!(bottom_height_bounds(756.), (140., 529.));
        // 200px main area reserve beats 70% on medium viewports.
        assert_eq!(bottom_height_bounds(600.), (140., 400.));
        // Exact min_main + min_bottom room.
        assert_eq!(bottom_height_bounds(340.), (140., 140.));
        // Below 340px shrinks min down to max while protecting 200px main area.
        assert_eq!(bottom_height_bounds(300.), (100., 100.));
        // Degenerate or non-finite inputs stay 0.
        assert_eq!(bottom_height_bounds(200.), (0., 0.));
        assert_eq!(bottom_height_bounds(0.), (0., 0.));
        assert_eq!(bottom_height_bounds(-10.), (0., 0.));
        assert_eq!(bottom_height_bounds(f32::NAN), (0., 0.));
    }

    #[test]
    fn compute_split_preserves_main_area_and_degrades_gracefully_when_too_short() {
        let regular = compute_split(764., DEFAULT_BOTTOM_HEIGHT).expect("tall stage splits");
        assert_eq!(regular.dock_height, 260.);
        assert_eq!(regular.top_height, 496.);
        assert_eq!(regular.top_height + DOCK_GAP + regular.dock_height, 764.);

        let clamped_tall = compute_split(764., 999.).expect("clamped to 70%");
        assert_eq!(clamped_tall.dock_height, 529.);
        assert!(clamped_tall.top_height >= MIN_MAIN_HEIGHT);

        let tight = compute_split(348., 260.).expect("348px preserves 200 + 8 + 140");
        assert_eq!(tight.dock_height, 140.);
        assert_eq!(tight.top_height, 200.);

        // Below 200 + 8 + 80 = 288px degrades cleanly without crushing main area.
        assert_eq!(compute_split(260., 260.), None);

        let sanitized = compute_split(764., f32::NAN).expect("NaN falls back to default");
        assert_eq!(sanitized.dock_height, DEFAULT_BOTTOM_HEIGHT);
    }

    #[test]
    fn drag_and_keyboard_stepping_clamp_and_reset_cleanly() {
        assert_eq!(drag_height(260., 756., -40.), 300.);
        assert_eq!(drag_height(260., 756., 200.), 140.);
        assert_eq!(drag_height(260., 756., -500.), 529.);

        assert_eq!(step_height(260., 756., "up", false), Some(Some(292.)));
        assert_eq!(step_height(260., 756., "down", false), Some(Some(228.)));
        assert_eq!(step_height(260., 756., "up", true), Some(Some(388.)));
        assert_eq!(step_height(260., 756., "down", true), Some(Some(140.)));
        assert_eq!(step_height(350., 756., "home", false), Some(None));
        assert_eq!(step_height(260., 756., "left", false), None);
    }

    #[test]
    fn reconcile_drag_state_clears_stale_drag_on_narrow_or_session_change() {
        let sample = DragGrab {
            session_ix: 2,
            start_y: 420.,
            start_height: 260.,
            available: 756.,
            moved: true,
        };
        DRAG_GRAB.set(Some(sample));
        reconcile_drag_state(2, true);
        assert!(DRAG_GRAB.get().is_some());

        // Switching active session drops any in-flight drag immediately.
        reconcile_drag_state(3, true);
        assert!(DRAG_GRAB.get().is_none());

        // Narrow migration or hiding bottom terminal drops any in-flight drag immediately.
        DRAG_GRAB.set(Some(sample));
        reconcile_drag_state(2, false);
        assert!(DRAG_GRAB.get().is_none());
    }
}
