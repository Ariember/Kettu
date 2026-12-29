use super::*;
use crate::ui::test_target;
use gpui::{CursorStyle, DragMoveEvent, Empty, Orientation, Role};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
};

const DEFAULT: f32 = 236.;
const MIN: f32 = 180.;
const STEP: f32 = 16.;

#[derive(Default)]
pub(super) struct Width {
    preferred: Option<f32>,
    constrained: Option<f32>,
}

impl Width {
    fn limit(room: f32) -> f32 {
        let reserve = if room >= WIDE_FILES_PX { 240. } else { 48. };
        (room - reserve).floor().max(0.)
    }

    pub(super) fn resolve(&mut self, room: f32) -> f32 {
        let limit = Self::limit(room);
        let preferred = self.preferred.unwrap_or(DEFAULT);
        if preferred <= limit {
            self.constrained = None;
            preferred
        } else {
            self.constrained.unwrap_or(preferred).min(limit)
        }
    }

    fn resize(&mut self, next: f32, room: f32) {
        let limit = Self::limit(room);
        let width = next.round().max(MIN).min(limit);
        if width == self.resolve(room) {
            return;
        }
        // Resizing while clamped must preserve the wider layout's preference.
        if self.preferred.unwrap_or(DEFAULT) > limit {
            self.constrained = Some(width);
        } else {
            self.preferred = Some(width);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Grip;

pub(super) fn drag(
    this: &mut Workbench,
    event: &DragMoveEvent<Grip>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    cx.set_active_drag_cursor_style(CursorStyle::ResizeColumn, window);
    let next = event.bounds.right() - event.event.position.x;
    this.panes
        .files
        .width
        .resize(next.as_f32(), event.bounds.size.width.as_f32());
    cx.notify();
}

pub(super) fn grip(
    width: f32,
    room: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> impl IntoElement + use<> {
    let limit = Width::limit(room);
    let hint = t.tr(
        "Drag to resize. Double-click to reset.",
        "拖动调整宽度，双击恢复默认宽度",
    );
    let highlight = |s: gpui::StyleRefinement| s.bg(t.c("focus"));
    test_target(div(), "files-rail-resizer")
        .id("files-rail-resizer")
        .role(Role::Splitter)
        .aria_label(t.tr("Resize file list", "调整文件列表宽度"))
        .aria_orientation(Orientation::Vertical)
        .aria_numeric_value(width.into())
        .aria_min_numeric_value(MIN.min(limit).into())
        .aria_max_numeric_value(limit.into())
        .aria_numeric_value_step(STEP.into())
        .focusable()
        .tab_stop(true)
        .absolute()
        .top_0()
        .bottom_0()
        .right(px(width - 5.))
        .w(px(9.))
        .cursor(CursorStyle::ResizeColumn)
        .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
        .on_drag(Grip, |_, _, _, cx| cx.new(|_| Empty))
        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
            if is_double_click(event) {
                this.panes.files.width = Width::default();
                cx.notify();
            }
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let modifiers = event.keystroke.modifiers;
            if modifiers.alt || modifiers.control || modifiers.platform {
                return;
            }
            let step = if modifiers.shift { 4. * STEP } else { STEP };
            let state = &mut this.panes.files.width;
            match event.keystroke.key.as_str() {
                "left" => state.resize(width + step, room),
                "right" => state.resize(width - step, room),
                "home" => *state = Width::default(),
                _ => return,
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }))
        .focus_visible(|s| s.bg(t.c("focus").opacity(0.25)))
        .group("files-rail-resizer")
        .child(
            div()
                .ml(px(4.))
                .h_full()
                .w(px(1.))
                .group_hover("files-rail-resizer", highlight),
        )
}

pub(super) fn more(
    t: Theme,
    build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> impl IntoElement {
    let label = t.tr("More", "更多");
    test_target(div(), "files-rail-more").flex_none().child(
        Button::new("files-rail-more")
            .ghost()
            .with_size(Size::XSmall)
            .size(px(24. * t.ui_scale()))
            .p_0()
            .accessibility_label(label)
            .tooltip(label)
            .child(icon("MoreHorizontalIcon", 14., t.c("pane-muted")))
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, window, cx| {
                build(menu.min_w(px(224.)), window, cx)
            }),
    )
}

pub(super) fn item(t: Theme, glyph: &'static str, label: &'static str) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| {
        let content = row();
        #[cfg(feature = "visual-tests")]
        let content = test_target(content, &format!("files-rail-menu-{glyph}"));
        content
            .gap(px(8.))
            .text_size(px(12.5 * t.ui_scale()))
            .text_color(t.c("text-primary"))
            .child(icon(glyph, 16., t.c("text-tertiary")))
            .child(label)
    })
    .accessibility_label(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_rail_reserves_a_dismiss_target_or_a_readable_stage() {
        let mut width = Width::default();
        assert_eq!(width.resolve(580.), 236.);
        width.resize(900., 580.);
        assert_eq!(width.resolve(580.), 532.);
        assert_eq!(width.resolve(600.), 360.);
        width.resize(259., 600.);
        assert_eq!(width.resolve(600.), 259.);
        assert_eq!(width.resolve(900.), 532.);
        width.resize(100., 900.);
        assert_eq!(width.resolve(900.), 180.);
        assert_eq!(width.resolve(208.), 160.);
    }
}
