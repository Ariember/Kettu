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
    trigger: Option<&'static str>,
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
        trigger: Some(id),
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

// Continue Tab traversal from the trigger, never from the deferred popup.
pub(super) fn dismiss_for_tab(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let trigger = this.settings.select_anchor.trigger;
    if (this.settings.host_picker_open && trigger == Some(HOST_PICKER))
        || (this.settings.open_menu.is_some() && trigger == this.settings.open_menu)
    {
        this.settings.select_anchor.restore_focus(window, cx);
        dismiss(this, cx);
    }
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
            if !open
                && menu_navigation(event)
                && matches!(event.keystroke.key.as_str(), "up" | "down")
            {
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
    let enabled = vec![true; items.len()];
    choices(t, id, items, selected, enabled, cx)
}

pub(super) fn menu_with_panel(
    t: Theme,
    id: &'static str,
    items: Vec<Stateful<Div>>,
    selected: usize,
    enabled: Vec<bool>,
    panel: Option<Div>,
    cx: &mut Context<Workbench>,
) -> Div {
    debug_assert_eq!(items.len(), enabled.len());
    div().absolute().child(SelectOverlay {
        panel,
        t,
        id,
        enabled,
        items,
        selected,
        view: cx.weak_entity(),
    })
}

pub(super) fn choices(
    t: Theme,
    id: &'static str,
    items: Vec<Stateful<Div>>,
    selected: usize,
    enabled: Vec<bool>,
    cx: &mut Context<Workbench>,
) -> Div {
    menu_with_panel(t, id, items, selected, enabled, None, cx)
}

const PANEL_WIDTH: f32 = 304.;
const PANEL_GAP: f32 = 4.;
const MODEL_MENU_WIDTH: f32 = 256.;

fn replaces_list(viewport: Pixels, anchor: Pixels, minimum: f32) -> bool {
    viewport - px(16.) < anchor.max(px(minimum)) + px(PANEL_WIDTH + PANEL_GAP)
}

pub(super) fn narrow_model_picker(this: &Workbench, window: &Window) -> bool {
    replaces_list(
        window.viewport_size().width,
        this.settings.select_anchor.bounds.size.width,
        MODEL_MENU_WIDTH * this.theme.ui_scale(),
    )
}

#[derive(IntoElement)]
struct SelectOverlay {
    t: Theme,
    id: &'static str,
    items: Vec<Stateful<Div>>,
    selected: usize,
    enabled: Vec<bool>,
    panel: Option<Div>,
    view: WeakEntity<Workbench>,
}

fn menu_navigation(event: &KeyDownEvent) -> bool {
    let modifiers = event.keystroke.modifiers;
    !modifiers.control
        && !modifiers.alt
        && !modifiers.platform
        && !modifiers.shift
        && !crate::keys::is_ime_preedit(&event.keystroke)
}

fn step_enabled(key: &str, current: usize, enabled: &[bool]) -> Option<usize> {
    let mut index = current;
    for _ in 0..enabled.len() {
        index = step(key, index, enabled.len())?;
        if enabled[index] {
            return Some(index);
        }
        if key == "home" {
            return enabled.iter().position(|&item| item);
        }
        if key == "end" {
            return enabled.iter().rposition(|&item| item);
        }
    }
    None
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
            enabled,
            panel,
            view,
        } = self;
        let Some(owner) = view.upgrade() else {
            return div().into_any_element();
        };
        let bounds = owner.read(cx).settings.select_anchor.bounds;
        let count = items.len();
        let selected = selected.min(count.saturating_sub(1));
        let initial = enabled
            .get(selected)
            .copied()
            .filter(|v| *v)
            .map(|_| selected)
            .or_else(|| enabled.iter().position(|&v| v));
        let height = window.viewport_size().height;
        let available = (height - bounds.bottom()).max(bounds.top()) - px(16.);
        let state = window.use_keyed_state((id, count), cx, |window, cx| {
            let handles: Vec<_> = (0..count).map(|_| cx.focus_handle()).collect();
            let scroll = ScrollHandle::new();
            if let Some(selected) = initial
                && let Some(handle) = handles.get(selected)
            {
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
        // A host can go offline without changing the length of the open menu.
        if let Some(next) = initial
            && handles
                .iter()
                .zip(&enabled)
                .any(|(handle, &enabled)| !enabled && handle.is_focused(window))
        {
            handles[next].focus(window, cx);
            scroll.scroll_to_item(next);
        }
        let focus = handles.clone();
        let view = owner.downgrade();
        let key_scroll = scroll.clone();
        let min_width = match id {
            "settings-host-options" => 168.,
            "wf-default-opt" => 272.,
            "agent-light-model-opt" | "agent-thinking-model-opt" => MODEL_MENU_WIDTH,
            _ => 210.,
        } * t.ui_scale();
        let width = window.viewport_size().width - px(16.);
        let replace = panel.is_some()
            && replaces_list(window.viewport_size().width, bounds.size.width, min_width);
        let items = items.into_iter().zip(&handles);
        #[cfg(feature = "visual-tests")]
        let items = items.enumerate().map(|(index, (el, handle))| {
            let observed = handle.clone();
            let el = el.relative().child(
                canvas(
                    move |rect, window, _| {
                        if index == selected {
                            crate::visual_tests::record_target(id, rect);
                        }
                        if observed.is_focused(window) {
                            crate::visual_tests::record_target(&format!("{id}-focus"), rect);
                        }
                        crate::visual_tests::record_target(&format!("{id}-{index}"), rect);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
            (el, handle)
        });
        let keyboard = enabled.clone();
        let list = col()
            .id(id)
            .role(gpui::Role::Menu)
            .occlude()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .w(bounds.size.width.max(px(min_width)).min(width))
            .max_h(available.max(px(80.)))
            .p(px(4.))
            .gap(px(1.))
            .rounded(px(12.))
            .bg(t.c("shell-card"))
            .shadow(super::controls::menu_shadows(t))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if !menu_navigation(event) {
                    return;
                }
                let current = focus
                    .iter()
                    .position(|h| h.is_focused(window))
                    .unwrap_or(selected);
                if let Some(next) = step_enabled(&event.keystroke.key, current, &keyboard) {
                    key_scroll.scroll_to_item(next);
                    focus[next].focus(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    window.refresh();
                }
            })
            .children(items.zip(enabled).map(|((el, handle), enabled)| {
                el.flex_shrink_0().when(enabled, |el| {
                    el.track_focus(handle)
                        .tab_stop(false)
                        .focus_visible(|s| s.bg(t.c("shell-hover")).text_color(t.c("shell-ink")))
                })
            }));
        let list = div().relative().child(list).child(crate::ui::scrollbar(
            (gpui::ElementId::from(id), "scrollbar"),
            &scroll,
            t,
        ));
        // Keep an attached submenu inside the same dismissal boundary. At
        // small widths its Back action leads to the original list.
        let list = crate::ui::row()
            .items_start()
            .gap(px(PANEL_GAP))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(move |event: &MouseDownEvent, _, cx| {
                if !bounds.contains(&event.position)
                    && let Some(view) = view.upgrade()
                {
                    view.update(cx, dismiss);
                }
            })
            .when_some(panel, |el, side| {
                el.child(side.w(px(PANEL_WIDTH).min(width)))
            })
            .when(!replace, |el| el.child(list));
        let host = id == "settings-host-options";
        let estimate = px(count as f32 * (32. * t.ui_scale() + 1.) + 8.).min(available);
        let rise = if height - bounds.bottom() < estimate + px(14.) {
            4.
        } else {
            -4.
        };
        deferred(
            anchored()
                .attach(
                    bounds,
                    if host {
                        Anchor::BottomLeft
                    } else {
                        Anchor::BottomRight
                    },
                )
                .anchor(if host {
                    Anchor::TopLeft
                } else {
                    Anchor::TopRight
                })
                .offset(point(px(0.), px(6.)))
                .snap_to_window_with_margin(px(8.))
                .child(crate::ui::motion::enter(
                    list,
                    (gpui::ElementId::from(id), "enter"),
                    (0., rise),
                    220,
                    t,
                )),
        )
        .with_priority(110)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{step, step_enabled};

    #[test]
    fn keyboard_navigation_ignores_disabled_choices() {
        let enabled = [false, true, false, true, false];
        assert_eq!(step_enabled("home", 3, &enabled), Some(1));
        assert_eq!(step_enabled("end", 1, &enabled), Some(3));
        assert_eq!(step_enabled("down", 3, &enabled), Some(1));
        assert_eq!(step_enabled("up", 3, &enabled), Some(1));
        assert_eq!(step_enabled("down", 0, &[false, false]), None);
        assert_eq!(step_enabled("down", 0, &[]), None);
    }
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
