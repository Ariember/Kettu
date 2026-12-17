use super::model::{CommandRunKind, RunState};
use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};
use gpui::{
    ClipboardItem, Context, Div, ElementId, FontWeight, Hsla, SharedString, Stateful, div,
    prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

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
        .font_weight(FontWeight::MEDIUM)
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
    row()
        .flex_none()
        .justify_center()
        .h(px(t.ui + 5.))
        .px(px(7.))
        .rounded(px(5.))
        .bg(bg)
        .text_size(px(t.ui - 2.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label.into())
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
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(t.ui - 0.5))
        .line_height(px(t.ui + 5.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-primary"))
        .child(text.into())
}

/// Compact 3x3 working grid matching `TurnDots` in Electron; honors `t.reduce_motion`.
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
