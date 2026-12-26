//! Floating session board container reusing `Workbench::render_board`.
//! Mounts beside the thread on wide stages (`>= 720px`) or as a bounded overlay
//! inside the thread area on narrower stages so header, composer, and popovers
//! remain unobstructed.
use crate::{
    Workbench,
    layout::MIN_FLOATING_BOARD_STAGE_PX,
    ui::{self, Theme, col, icon, row},
};
use gpui::{AnyElement, Context, MouseButton, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

const DEFAULT_RAIL_WIDTH: f32 = 296.;
const MIN_RAIL_WIDTH: f32 = 260.;
const MIN_THREAD_ROOM: f32 = 320.;
const OVERLAY_MARGIN: f32 = 24.;
const MIN_OVERLAY_WIDTH: f32 = 200.;
const MIN_STAGE_FOR_OVERLAY: f32 = 224.;
const BESIDE_GAP: f32 = 12.;
const RAIL_INSET: f32 = 12.;
const CARD_HEADER_HEIGHT: f32 = 28.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FloatingBoardLayout {
    pub overlay: bool,
    pub rail_width: f32,
    pub thread_width: f32,
    max_width: f32,
}

pub(crate) fn compute_layout(stage: f32, custom: Option<u16>) -> Option<FloatingBoardLayout> {
    if !stage.is_finite() || stage < MIN_STAGE_FOR_OVERLAY {
        return None;
    }
    let overlay = stage < MIN_FLOATING_BOARD_STAGE_PX;
    let max_width = if overlay {
        (stage - OVERLAY_MARGIN).max(MIN_OVERLAY_WIDTH)
    } else {
        (stage - MIN_THREAD_ROOM - BESIDE_GAP - RAIL_INSET).max(MIN_RAIL_WIDTH)
    }
    .min(560.)
    .round();
    let preferred = custom
        .map(f32::from)
        .unwrap_or_else(|| (stage * 0.3).clamp(DEFAULT_RAIL_WIDTH, 352.));
    let rail_width = preferred
        .clamp(MIN_RAIL_WIDTH.min(max_width), max_width)
        .round();
    let thread_width = if overlay {
        stage
    } else {
        stage - rail_width - BESIDE_GAP - RAIL_INSET
    };
    Some(FloatingBoardLayout {
        overlay,
        rail_width,
        thread_width,
        max_width,
    })
}

impl FloatingBoardLayout {
    // Translate the clip and counter-translate its contents. Both layout widths
    // stay fixed for the whole transition, including when it reverses.
    pub(super) fn offsets(
        self,
        width: f32,
        delta: f32,
        surface: super::glide::RevealSurface,
    ) -> (f32, f32, f32) {
        let travel = width - self.thread_width;
        let covered = travel * surface.progress;
        let start = if surface.closing { 0. } else { 1. };
        let shift = delta * (start - surface.progress);
        (-covered, covered + shift, travel - covered)
    }

    // The project leads the list. Derive both from one position so reversing
    // or snapping to reduced motion never leaves a delayed animation behind.
    pub(super) fn list_offset(self, progress: f32) -> f32 {
        let travel = if self.overlay { 18. } else { self.rail_width };
        travel * 0.8 * progress * (1. - progress)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BoardEdge {
    max: f32,
}

impl BoardEdge {
    fn limit(self, width: f32) -> u16 {
        width.round().clamp(MIN_RAIL_WIDTH.min(self.max), self.max) as u16
    }
}

pub(crate) struct Resize {
    x: f32,
    start: f32,
    preview: Option<u16>,
    session: usize,
}

impl Workbench {
    pub(super) fn floating_board_width(&self) -> Option<u16> {
        self.layout
            .board_drag
            .as_ref()
            .filter(|drag| drag.session == self.active)
            .and_then(|drag| drag.preview)
            .or(self.layout.board_width)
    }

    fn set_board_width(&mut self, width: Option<u16>, cx: &mut Context<Self>) {
        if width != self.layout.board_width && width.is_none_or(|w| w >= MIN_RAIL_WIDTH as u16) {
            self.layout.board_width = width;
            self.remember_live_board_view(cx);
            cx.notify();
        }
    }

    pub(super) fn drag_board(
        &mut self,
        event: &gpui::DragMoveEvent<BoardEdge>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = &mut self.layout.board_drag
            && self.active == drag.session
        {
            cx.set_active_drag_cursor_style(gpui::CursorStyle::ResizeColumn, window);
            let next = event
                .drag(cx)
                .limit(drag.start - (event.event.position.x.as_f32() - drag.x));
            if drag.preview != Some(next) {
                drag.preview = Some(next);
                cx.notify();
            }
        }
    }

    pub(super) fn finish_board_resize(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.layout.board_drag.take() {
            if drag.session == self.active
                && let Some(width) = drag.preview
            {
                self.set_board_width(Some(width), cx);
            }
            cx.notify();
        }
    }

    pub(super) fn board_grip(
        &mut self,
        fl: FloatingBoardLayout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = self.theme;
        let edge = BoardEdge { max: fl.max_width };
        let width = fl.rail_width;
        let dragging = self
            .layout
            .board_drag
            .as_ref()
            .is_some_and(|drag| drag.session == self.active);
        let hint = t.tr(
            "Drag to resize the board. Double-click to reset.",
            "拖动调整看板宽度，双击恢复默认宽度",
        );
        let target = ui::test_target(div(), "board-grip")
            .id("board-grip")
            .role(gpui::Role::Splitter)
            .aria_orientation(gpui::Orientation::Vertical)
            .aria_label(t.tr("Resize board", "调整看板宽度"))
            .aria_numeric_value(width.into())
            .aria_min_numeric_value(MIN_RAIL_WIDTH.min(fl.max_width).into())
            .aria_max_numeric_value(fl.max_width.into())
            .aria_numeric_value_step(24.)
            .absolute()
            .top(px(if fl.overlay { 4. } else { 0. }))
            .left(px(-14.))
            .w(px(14.))
            .h(px(84. * t.ui_scale()))
            .max_h_full()
            .cursor(gpui::CursorStyle::ResizeColumn)
            .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    this.layout.board_drag = Some(Resize {
                        x: event.position.x.as_f32(),
                        start: width,
                        preview: None,
                        session: this.active,
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_drag(edge, |_, _, _, cx| cx.new(|_| gpui::Empty))
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.set_board_width(None, cx);
                }
            }))
            .on_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    let m = ev.keystroke.modifiers;
                    if m.alt || m.control || m.platform || this.composer.is_composing(cx) {
                        return;
                    }
                    let step = if m.shift { 96. } else { 24. };
                    let next = match ev.keystroke.key.as_str() {
                        "home" => None,
                        "left" => Some(edge.limit(width + step)),
                        "right" => Some(edge.limit(width - step)),
                        _ => return,
                    };
                    this.set_board_width(next, cx);
                    cx.stop_propagation();
                    window.prevent_default();
                }),
            );
        self.attach_board_grip(target, dragging, cx)
    }
}

fn card_action(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    ui::test_target(row(), id)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .size(px(24.))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.bg(t.c("control-on-tint")))
        .hover(|s| s.bg(t.c("shell-hover")))
        .active(|s| s.bg(t.c("shell-select")))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .child(icon(glyph, 14., t.c("shell-muted")))
}

impl Workbench {
    // The containing thread (or draft heading) ends above the composer. Let
    // layout constrain the card even while the editor grows or shrinks.
    pub(super) fn board_overlay(
        &mut self,
        fl: FloatingBoardLayout,
        surface: super::glide::RevealSurface,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let card = self.render_floating_board_card(fl, height, surface.progress, window, cx);
        div()
            .absolute()
            .top(px(8.))
            .bottom(px(8.))
            .right(px(12.))
            .w(px(fl.rail_width))
            .child(ui::motion::Translate {
                offset: gpui::point(px(18. * (1. - surface.progress)), px(0.)),
                child: div()
                    .relative()
                    .size_full()
                    .opacity(surface.opacity)
                    .child(card)
                    .when(!surface.moving, |d| d.child(self.board_grip(fl, cx)))
                    .when(surface.closing, |d| {
                        d.child(div().absolute().inset_0().occlude())
                    })
                    .into_any_element(),
            })
    }

    pub(super) fn render_floating_board_card(
        &mut self,
        fl: FloatingBoardLayout,
        height: f32,
        progress: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let width = fl.rail_width;
        let overlay = fl.overlay;
        let inner_h = (height - CARD_HEADER_HEIGHT).max(84.);
        let body = self.render_board(
            width,
            inner_h,
            Some((overlay, fl.list_offset(progress))),
            window,
            cx,
        );
        let label = t.tr("Board", "看板");

        let header = row()
            .h(px(CARD_HEADER_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .px(px(7.))
            .gap(px(6.))
            .when(overlay, |d| {
                d.mx(px(4.))
                    .w_auto()
                    .rounded(px(9.))
                    .bg(t.c("shell-card"))
                    .shadow(ui::elevated_card_shadow(t, t.c("border-subtle")))
                    .occlude()
            })
            .child(icon("DashboardSquare02Icon", 14., t.c("shell-muted")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .font_weight(ui::text_medium(label))
                    .text_color(t.c("shell-muted"))
                    .child(label),
            )
            .child(
                card_action(
                    "floating-board-dock",
                    "SidebarRightIcon",
                    t.tr("Dock in side panel", "停靠到右侧面板"),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_board_placement(false, cx);
                })),
            )
            .child(
                card_action(
                    "floating-board-close",
                    "Cancel01Icon",
                    t.tr("Close board", "关闭看板"),
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_board(Some(false), window, cx);
                })),
            );

        let card = col()
            .id("floating-board-card")
            .w(px(width))
            .h(px(height))
            .max_h_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(header.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(body),
            );
        #[cfg(feature = "visual-tests")]
        let card = card.child(
            gpui::canvas(
                |bounds, _, _| crate::visual_tests::record_target("floating-board-region", bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_and_thread_share_one_continuous_position_in_both_directions() {
        let fl = compute_layout(1200., None).unwrap();
        let travel = 1200. - fl.thread_width;
        let mut last = f32::MAX;
        for frame in 0..=60 {
            let progress = frame as f32 / 60.;
            let pose = crate::shell::glide::RevealSurface {
                progress,
                ..Default::default()
            };
            let (clip, child, rail) = fl.offsets(1200., travel * 0.5, pose);
            let (back, content, closing) = fl.offsets(
                1200.,
                travel * 0.5,
                crate::shell::glide::RevealSurface {
                    closing: true,
                    ..pose
                },
            );
            assert_eq!((clip, rail), (back, closing));
            assert!((clip + child - (back + content + travel * 0.5)).abs() < 0.001);
            assert!((1200. + clip - (fl.thread_width + rail)).abs() < 0.001);
            let list = rail + fl.list_offset(progress);
            assert!(list < last && list >= rail);
            last = list;
        }
        assert_eq!(fl.list_offset(0.), 0.);
        assert!(fl.list_offset(0.5) > 0.);
        assert_eq!(last, 0.);
    }

    #[test]
    fn floating_board_geometry_switches_between_beside_and_overlay() {
        let wide = compute_layout(1000., None).expect("wide stage fits beside rail");
        assert!(!wide.overlay);
        assert_eq!(wide.rail_width, 300.);
        assert_eq!(compute_layout(1560., None).unwrap().rail_width, 352.);
        assert_eq!(compute_layout(1560., Some(500)).unwrap().rail_width, 500.);
        assert_eq!(
            compute_layout(720., Some(560)).unwrap().thread_width,
            MIN_THREAD_ROOM
        );
        assert!(wide.thread_width >= MIN_THREAD_ROOM);
        assert!(wide.rail_width + wide.thread_width <= 1000.);

        let threshold = compute_layout(720., None).expect("720px threshold fits beside rail");
        assert!(!threshold.overlay);
        assert!(threshold.thread_width >= MIN_THREAD_ROOM);

        let narrow = compute_layout(719., None).expect("below 720px switches to overlay");
        assert!(narrow.overlay);
        assert_eq!(narrow.thread_width, 719.);
        assert_eq!(narrow.rail_width, DEFAULT_RAIL_WIDTH);

        let compact = compute_layout(280., Some(560)).expect("280px stage clamps overlay width");
        assert!(compact.overlay);
        assert_eq!(compact.rail_width, 256.);
        assert!(compact.rail_width <= 280. - 12.);

        assert_eq!(compute_layout(200., None), None);
    }
}
