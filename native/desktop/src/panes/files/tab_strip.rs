use super::*;
use crate::ui::motion::Tween;
use gpui::{ElementId, Role, ScrollHandle};
use std::{cell::Cell, rc::Rc};

pub(super) fn scroll_handle(
    project: usize,
    ui: &ProjectFilesUi,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> ScrollHandle {
    let state = window.use_keyed_state(("files-tab-scroll", project), cx, |_, _| {
        ScrollHandle::new()
    });
    let scroll = state.read(cx).clone();
    if let Some(i) = ui.active_tab
        && let Some(tab) = ui.tabs.get(i)
    {
        // Reveal on selection, reorder or preview replacement, never on an unrelated redraw.
        let key = ElementId::from(("files-tab-reveal", project));
        window.use_keyed_state((key, format!("{i}:{}", tab.path)), cx, |_, _| {
            scroll.scroll_to_item(i);
        });
    }
    scroll
}

pub(super) struct Tab {
    pub focus: FocusHandle,
    pub hovered: Cell<bool>,
    close: FocusHandle,
    fade: Cell<Tween<1>>,
}

impl Tab {
    pub(super) fn state(
        project: usize,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Rc<Self> {
        let key = ElementId::from(("files-tab-state", project));
        let state = window.use_keyed_state((key, path.to_owned()), cx, |_, cx| {
            Rc::new(Self {
                focus: cx.focus_handle().tab_stop(true),
                hovered: Cell::new(false),
                close: cx.focus_handle().tab_stop(true),
                fade: Cell::new(Tween::new([0.], cx.background_executor().now())),
            })
        });
        state.read(cx).clone()
    }

    pub(super) fn close_slot(
        &self,
        project: usize,
        tab: &FileTabSnapshot,
        scroll: &ScrollHandle,
        t: Theme,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> gpui::Div {
        let i = tab.idx;
        let focused = window.last_input_was_keyboard()
            && (self.focus.is_focused(window) || self.close.is_focused(window));
        if focused {
            window.use_keyed_state(("file-tab-focus", i), cx, |_, _| scroll.scroll_to_item(i));
        }
        let show = !cx.has_active_drag() && (self.hovered.get() || focused);
        let now = cx.background_executor().now();
        let mut tween = self.fade.get();
        let ([alpha], moving) = tween.sample(
            [if show { 1. } else { 0. }],
            now,
            150.,
            [0.22, 1., 0.36, 1.],
            t.reduce_motion,
        );
        self.fade.set(tween);
        if moving {
            window.request_animation_frame();
        }
        let slot = row()
            .relative()
            .flex_none()
            .justify_center()
            .size(px(18.))
            .when(tab.dirty && alpha < 1., |d| {
                d.child(
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .bg(t.c("text-tertiary"))
                        .opacity(1. - alpha),
                )
            });
        if !show && !moving {
            return slot;
        }
        let close = div();
        #[cfg(feature = "visual-tests")]
        let close = crate::ui::test_target(close, &format!("files-close-tab-{i}"));
        let label = if t.zh {
            format!("关闭 {}", tab.name)
        } else {
            format!("Close {}", tab.name)
        };
        slot.child(
            close
                .id(("files-close-tab", i))
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .opacity(alpha)
                .when(show, |d| {
                    d.role(Role::Button)
                        .aria_label(label.clone())
                        .track_focus(&self.close)
                        .focus_visible(|s| s.bg(t.c("bg-selected")))
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(label.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_file_tab(project, i, window, cx);
                        }))
                })
                .child(icon("Cancel01Icon", 12., t.c("text-tertiary"))),
        )
    }
}
