use std::{cell::Cell, rc::Rc};

use gpui::{
    Anchor, App, Bounds, Context, Div, FocusHandle, IntoElement, KeyDownEvent, MouseDownEvent,
    Pixels, RenderOnce, ScrollHandle, Stateful, WeakEntity, Window, anchored, canvas, deferred,
    div, point, prelude::*, px,
};

use crate::{
    Workbench,
    ui::{Theme, col},
};

#[derive(Default)]
pub(super) struct AnchorState {
    bounds: Bounds<Pixels>,
    pub(super) item: usize,
    focus: Option<FocusHandle>,
}

impl AnchorState {
    pub(super) fn restore_focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(handle) = &self.focus {
            handle.focus(window, cx);
        }
    }
}

fn show(
    this: &mut Workbench,
    id: &'static str,
    item: usize,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    this.settings.select_anchor = AnchorState {
        bounds,
        item,
        focus: window.focused(cx),
    };
    if id == HOST_PICKER {
        this.settings.open_menu = None;
        this.settings.host_picker_open = true;
        this.settings
            .nav_scroll
            .scroll_to_item(super::HOST_PICKER_INDEX);
        if this.live.is_some() && !this.is_remote_workspace() {
            this.load_live_hosts(cx);
        }
    } else {
        this.settings.host_picker_open = false;
        this.settings.open_menu = Some(id);
    }
    cx.notify();
}

fn dismiss(this: &mut Workbench, cx: &mut Context<Workbench>) {
    this.settings.open_menu = None;
    this.settings.host_picker_open = false;
    cx.notify();
}

pub(super) const HOST_PICKER: &str = "btn-settings-host-picker";

// Capture the button's actual box, including changes in zoom, text size or page padding.
// Positioning relative to the mouse would put the menu elsewhere for keyboard users.
pub(super) fn trigger(
    button: Stateful<Div>,
    id: &'static str,
    open: bool,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    trigger_keyed(button, id, 0, open, cx)
}

pub(super) fn trigger_keyed(
    button: Stateful<Div>,
    id: &'static str,
    item: usize,
    open: bool,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let bounds = Rc::new(Cell::new(Bounds::default()));
    let for_layout = bounds.clone();
    let for_key = bounds.clone();
    let view = cx.weak_entity();
    button
        .relative()
        .child(
            canvas(
                move |rect, window, cx| {
                    for_layout.set(rect);
                    #[cfg(feature = "visual-tests")]
                    crate::visual_tests::record_target(id, rect);
                    if open
                        && view
                            .upgrade()
                            .is_some_and(|v| v.read(cx).settings.select_anchor.bounds != rect)
                    {
                        window.on_next_frame(move |_, cx| {
                            if let Some(v) = view.upgrade() {
                                v.update(cx, |app, cx| {
                                    if (app.settings.open_menu == Some(id)
                                        && app.settings.select_anchor.item == item)
                                        || (id == HOST_PICKER && app.settings.host_picker_open)
                                    {
                                        app.settings.select_anchor.bounds = rect;
                                        cx.notify();
                                    }
                                });
                            }
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            if open {
                dismiss(this, cx);
            } else {
                show(this, id, item, bounds.get(), window, cx);
            }
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if !open && matches!(event.keystroke.key.as_str(), "up" | "down") {
                show(this, id, item, for_key.get(), window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
}

pub(super) fn menu(
    t: Theme,
    id: &'static str,
    items: Vec<Stateful<Div>>,
    selected: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    menu_with_panel(t, id, items, selected, None, cx)
}

pub(super) fn menu_with_panel(
    t: Theme,
    id: &'static str,
    items: Vec<Stateful<Div>>,
    selected: usize,
    panel: Option<Div>,
    cx: &mut Context<Workbench>,
) -> Div {
    div().absolute().child(SelectOverlay {
        panel,
        t,
        id,
        items,
        selected,
        view: cx.weak_entity(),
    })
}

#[derive(IntoElement)]
struct SelectOverlay {
    t: Theme,
    id: &'static str,
    items: Vec<Stateful<Div>>,
    selected: usize,
    panel: Option<Div>,
    view: WeakEntity<Workbench>,
}

fn step(key: &str, current: usize, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        "down" => Some((current + 1) % count),
        "up" => Some((current + count - 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

impl RenderOnce for SelectOverlay {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            t,
            id,
            items,
            selected,
            panel,
            view,
        } = self;
        let Some(owner) = view.upgrade() else {
            return div().into_any_element();
        };
        let bounds = owner.read(cx).settings.select_anchor.bounds;
        let count = items.len();
        let selected = selected.min(count.saturating_sub(1));
        let height = window.viewport_size().height;
        let available = (height - bounds.bottom()).max(bounds.top()) - px(16.);
        let state = window.use_keyed_state((id, count), cx, |window, cx| {
            let handles: Vec<_> = (0..count).map(|_| cx.focus_handle()).collect();
            let scroll = ScrollHandle::new();
            if let Some(handle) = handles.get(selected) {
                // Focus before this frame builds its key dispatch tree. A deferred
                // focus would steal the first arrow press on a freshly opened menu.
                handle.focus(window, cx);
                let first = scroll.clone();
                window.on_next_frame(move |window, _| {
                    first.scroll_to_item(selected);
                    window.refresh();
                });
            }
            (handles, scroll)
        });
        let (handles, scroll) = state.read(cx).clone();
        let focus = handles.clone();
        let view = owner.downgrade();
        let key_scroll = scroll.clone();
        let min_width = match id {
            HOST_PICKER => 224.,
            "wf-default-opt" => 272.,
            "agent-light-model-opt" | "agent-thinking-model-opt" => 256.,
            _ => 180.,
        };
        let width = window.viewport_size().width - px(16.);
        let replace = panel.is_some() && width < px(min_width + 308.);
        let items = items.into_iter();
        #[cfg(feature = "visual-tests")]
        let items = items.enumerate().map(|(index, el)| {
            el.relative().child(
                canvas(
                    move |rect, _, _| {
                        if index == selected {
                            crate::visual_tests::record_target(id, rect);
                        }
                        crate::visual_tests::record_target(&format!("{id}-{index}"), rect);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        });
        let list = col()
            .id(id)
            .role(gpui::Role::Menu)
            .occlude()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .w(bounds.size.width.max(px(min_width)).min(width))
            .max_h(available.clamp(px(80.), px(360.)))
            .p(px(4.))
            .gap(px(2.))
            .rounded(px(10.))
            .bg(t.c("popover"))
            .shadow(crate::ui::elevated_card_shadow(t, t.c("shell-line-strong")))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let current = focus
                    .iter()
                    .position(|h| h.is_focused(window))
                    .unwrap_or(selected);
                if let Some(next) = step(&event.keystroke.key, current, count) {
                    key_scroll.scroll_to_item(next);
                    focus[next].focus(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    window.refresh();
                }
            })
            .children(items.zip(handles).map(|(el, handle)| {
                el.flex_shrink_0()
                    .track_focus(&handle)
                    .tab_stop(false)
                    .focus_visible(|s| s.bg(t.c("shell-hover")))
            }));
        // Keep an attached submenu inside the same dismissal boundary. At
        // small widths its Back action leads to the original list.
        let list = crate::ui::row()
            .items_start()
            .gap(px(4.))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(move |event: &MouseDownEvent, _, cx| {
                if !bounds.contains(&event.position)
                    && let Some(view) = view.upgrade()
                {
                    view.update(cx, dismiss);
                }
            })
            .when_some(panel, |el, side| el.child(side.w(px(304.).min(width))))
            .when(!replace, |el| el.child(list));
        deferred(
            anchored()
                .attach(
                    bounds,
                    if id == HOST_PICKER {
                        Anchor::BottomLeft
                    } else {
                        Anchor::BottomRight
                    },
                )
                .anchor(if id == HOST_PICKER {
                    Anchor::TopLeft
                } else {
                    Anchor::TopRight
                })
                .offset(point(px(0.), px(5.)))
                .snap_to_window_with_margin(px(8.))
                .child(list),
        )
        .with_priority(110)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::step;
    #[test]
    fn arrow_keys_wrap_inside_the_open_menu() {
        assert_eq!(step("up", 0, 3), Some(2));
        assert_eq!(step("down", 2, 3), Some(0));
        assert_eq!(step("home", 1, 3), Some(0));
        assert_eq!(step("end", 0, 3), Some(2));
        assert_eq!(step("enter", 1, 3), None);
        assert_eq!(step("down", 0, 0), None);
    }
}
