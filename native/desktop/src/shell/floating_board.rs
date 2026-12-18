//! Floating session board container reusing `Workbench::render_board`.
//! Mounts beside the thread on wide stages (`>= 720px`) or as a bounded overlay
//! inside the thread area on narrower stages so header, composer, and popovers
//! remain unobstructed.
use crate::{
    Workbench,
    layout::MIN_FLOATING_BOARD_STAGE_PX,
    ui::{self, Theme, col, icon, row},
};
use gpui::{AnyElement, Context, FontWeight, MouseButton, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

const DEFAULT_RAIL_WIDTH: f32 = 296.;
const MIN_RAIL_WIDTH: f32 = 260.;
const MIN_THREAD_ROOM: f32 = 320.;
const OVERLAY_MARGIN: f32 = 24.;
const MIN_OVERLAY_WIDTH: f32 = 200.;
const MIN_STAGE_FOR_OVERLAY: f32 = 224.;
const BESIDE_GAP: f32 = 12.;
const RAIL_INSET: f32 = 12.;
const CARD_HEADER_HEIGHT: f32 = 34.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FloatingBoardLayout {
    pub overlay: bool,
    pub rail_width: f32,
    pub thread_width: f32,
}

/// Computes floating board rail dimensions from the focused chat stage width.
/// Returns `None` only when the stage is too narrow to host even a 200px overlay.
pub(crate) fn compute_layout(stage_width: f32) -> Option<FloatingBoardLayout> {
    if !stage_width.is_finite() || stage_width < MIN_STAGE_FOR_OVERLAY {
        return None;
    }
    if stage_width >= MIN_FLOATING_BOARD_STAGE_PX {
        let max_rail =
            (stage_width - MIN_THREAD_ROOM - BESIDE_GAP - RAIL_INSET).max(MIN_RAIL_WIDTH);
        let rail_width = DEFAULT_RAIL_WIDTH.min(max_rail).round();
        let thread_width = (stage_width - rail_width - BESIDE_GAP - RAIL_INSET)
            .max(MIN_THREAD_ROOM)
            .round();
        Some(FloatingBoardLayout {
            overlay: false,
            rail_width,
            thread_width,
        })
    } else {
        let max_rail = (stage_width - OVERLAY_MARGIN)
            .max(MIN_OVERLAY_WIDTH)
            .min(stage_width - 12.);
        let rail_width = DEFAULT_RAIL_WIDTH.min(max_rail).round();
        Some(FloatingBoardLayout {
            overlay: true,
            rail_width,
            thread_width: stage_width,
        })
    }
}

/// Keeps the narrow-stage overlay card inside the visible thread area above the composer.
pub(crate) fn overlay_card_height(stage_height: f32) -> f32 {
    if !stage_height.is_finite() || stage_height <= 0. {
        return 160.;
    }
    let budget = (stage_height - 188.).max(120.);
    budget.clamp(120., 460.).round()
}

fn card_action(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    row()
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
    pub(super) fn render_floating_board_card(
        &mut self,
        width: f32,
        height: f32,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let inner_w = (width - 2.).max(120.);
        let inner_h = (height - CARD_HEADER_HEIGHT - 2.).max(84.);
        let body = self.render_board(inner_w, inner_h, window, cx);

        let header = row()
            .h(px(CARD_HEADER_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .gap(px(6.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(icon("DashboardSquare02Icon", 14., t.c("shell-muted")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(t.ui - 1.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Board", "看板")),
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

        col()
            .id("floating-board-card")
            .w(px(width))
            .h(px(height))
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .rounded(px(11.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .when(overlay, |d| d.shadow(ui::dialog_shadow(t)))
            .when(!overlay, |d| {
                d.shadow(ui::elevated_card_shadow(t, t.c("border-subtle")))
            })
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(body),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_board_geometry_switches_between_beside_and_overlay() {
        let wide = compute_layout(1000.).expect("wide stage fits beside rail");
        assert!(!wide.overlay);
        assert_eq!(wide.rail_width, DEFAULT_RAIL_WIDTH);
        assert!(wide.thread_width >= MIN_THREAD_ROOM);
        assert!(wide.rail_width + wide.thread_width <= 1000.);

        let threshold = compute_layout(720.).expect("720px threshold fits beside rail");
        assert!(!threshold.overlay);
        assert!(threshold.thread_width >= MIN_THREAD_ROOM);

        let narrow = compute_layout(719.).expect("below 720px switches to overlay");
        assert!(narrow.overlay);
        assert_eq!(narrow.thread_width, 719.);
        assert_eq!(narrow.rail_width, DEFAULT_RAIL_WIDTH);

        let compact = compute_layout(280.).expect("280px stage clamps overlay width");
        assert!(compact.overlay);
        assert_eq!(compact.rail_width, 256.);
        assert!(compact.rail_width <= 280. - 12.);

        assert_eq!(compute_layout(200.), None);

        assert_eq!(overlay_card_height(602.), 414.);
        assert_eq!(overlay_card_height(900.), 460.);
        assert_eq!(overlay_card_height(260.), 120.);
    }
}
