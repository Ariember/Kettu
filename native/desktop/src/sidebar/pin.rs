//! A session's pushpin opens the choice of places; it never changes a pin on its own.
use super::{
    Metrics, SidebarPopup, Workbench, menu_divider, popup_card,
    selection::{PinScope, session_pin_scope, supports_project_pin},
};
use crate::{
    keys::{is_ime_preedit, matches_binding},
    ui::{
        icon,
        motion::{HoverPair, HoverPart},
        row, test_target,
    },
};
use gpui::{
    Anchor, Anchored, Bounds, ClickEvent, Context, Div, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Role, SharedString, Window, anchored, div, point, prelude::*, px,
};
use std::{cell::Cell, rc::Rc, time::Duration};

type Row = (usize, &'static str);

#[derive(Default)]
pub(super) struct State {
    row: Option<Row>,
    hover: HoverPair,
    focus: Option<MenuFocus>,
}

struct MenuFocus {
    window: gpui::AnyWindowHandle,
    menu: gpui::FocusHandle,
    previous: Option<gpui::FocusHandle>,
}

impl State {
    pub(super) fn release_focus(&mut self, cx: &mut Context<Workbench>) {
        let Some(focus) = self.focus.take() else {
            return;
        };
        // A click outside can focus another control before the menu disappears.
        cx.defer(move |cx| {
            let _ = focus.window.update(cx, |_, window, cx| {
                if focus.menu.is_focused(window)
                    && let Some(previous) = focus.previous.filter(|p| p.is_rendered(window))
                {
                    previous.focus(window, cx);
                }
            });
        });
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Menu {
    row: Row,
    key: Option<String>,
    anchor: Bounds<Pixels>,
    scroll: Pixels,
    current: Option<PinScope>,
    project: bool,
    viewport_height: Pixels,
    cursor: Option<usize>,
}

impl Menu {
    fn choices(&self) -> &'static [Option<PinScope>] {
        use PinScope::{Global, Project};
        match (self.project, self.current.is_some()) {
            (true, true) => &[Some(Project), Some(Global), None],
            (true, false) => &[Some(Project), Some(Global)],
            (false, true) => &[Some(Global), None],
            (false, false) => &[Some(Global)],
        }
    }
}

impl Workbench {
    pub(super) fn pin_open(&self, id: Row) -> bool {
        matches!(&self.sidebar.popup, Some(SidebarPopup::Pin(menu)) if menu.row == id)
    }

    fn pin_available(&self, menu: &Menu) -> bool {
        let index = menu.row.0;
        self.overlay.is_none()
            && self.sidebar.scroll_handle.offset().y == menu.scroll
            && self.sessions.get(index).is_some_and(|s| {
                s.session_available()
                    && s.live.source.listed()
                    && s.live.session_key() == menu.key.as_deref()
                    && s.live.can_pin()
                    && session_pin_scope(s) == menu.current
                    && supports_project_pin(s) == menu.project
                    && self.session_change_blocker(index).is_none()
            })
    }

    pub(super) fn dismiss_stale_pin(&mut self, cx: &mut Context<Self>) {
        if let Some(SidebarPopup::Pin(menu)) = &self.sidebar.popup
            && !self.pin_available(menu)
        {
            self.close_sidebar_popups(cx);
        }
    }

    fn pin_target(&self, id: Row, anchor: Bounds<Pixels>, window: &Window) -> Option<Menu> {
        let session = self.sessions.get(id.0)?;
        Some(Menu {
            row: id,
            key: session.live.session_key().map(str::to_owned),
            anchor,
            scroll: self.sidebar.scroll_handle.offset().y,
            current: session_pin_scope(session),
            project: supports_project_pin(session),
            viewport_height: window.viewport_size().height,
            cursor: None,
        })
    }

    fn choose_pin(&mut self, choice: Option<PinScope>, cx: &mut Context<Self>) {
        let Some(SidebarPopup::Pin(menu)) = &self.sidebar.popup else {
            return;
        };
        let index = menu.row.0;
        let change =
            choice != menu.current && menu.choices().contains(&choice) && self.pin_available(menu);
        self.close_sidebar_popups(cx);
        if change {
            self.pin_session_with_scope(index, choice.is_some(), choice, cx);
        }
        cx.notify();
    }

    fn hover_pin(
        &mut self,
        id: Row,
        trigger: Option<Bounds<Pixels>>,
        over: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if over && trigger.is_some() && self.sidebar.pin.row != Some(id) {
            if matches!(self.sidebar.popup, Some(SidebarPopup::Pin(_))) {
                self.close_sidebar_popups(cx);
                cx.notify();
            }
            self.sidebar.pin = State {
                row: Some(id),
                ..Default::default()
            };
        }
        if self.sidebar.pin.row != Some(id) {
            return;
        }
        let part = if trigger.is_some() {
            HoverPart::Trigger
        } else {
            HoverPart::Popup
        };
        let show = self.sidebar.pin.hover.update(part, over);
        if show == self.pin_open(id) {
            return;
        }
        let target = trigger
            .filter(|_| show)
            .and_then(|anchor| self.pin_target(id, anchor, window));
        let delay = Duration::from_millis(if show { 140 } else { 200 });
        self.sidebar.pin.hover.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                if this.sidebar.pin.row != Some(id) {
                    return;
                }
                if let Some(menu) = target {
                    if this.sidebar.has_popup()
                        || cx.has_active_drag()
                        || !this.pin_available(&menu)
                    {
                        return;
                    }
                    this.sidebar.session_card.dismiss();
                    this.sidebar.popup = Some(SidebarPopup::Pin(menu));
                } else if this.pin_open(id) {
                    this.close_sidebar_popups(cx);
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn session_pin_button(&self, id: Row, m: Metrics, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let open = self.pin_open(id);
        let anchor = Rc::new(Cell::new(Bounds::default()));
        let painted = anchor.clone();
        let trigger = anchor.clone();
        div()
            .flex_none()
            .on_children_prepainted(move |bounds, _, _| {
                painted.set(bounds[0]);
                #[cfg(feature = "visual-tests")]
                crate::visual_tests::record_target(&format!("sidebar-pin-{}", id.0), bounds[0]);
            })
            .child(
                row()
                    .id(SharedString::from(format!("sess-pin:{}:{}", id.1, id.0)))
                    .role(Role::Button)
                    .aria_label(t.tr("Pin", "置顶"))
                    .aria_expanded(open)
                    .size(m.sec_h)
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(false)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .hover(|s| s.bg(t.c("shell-chip")))
                    .when(open, |el| el.bg(t.c("shell-select")))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_hover(cx.listener(move |this, &over, window, cx| {
                        this.hover_pin(id, Some(trigger.get()), over, window, cx);
                    }))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        let was_open = this.pin_open(id) && this.sidebar.pin.focus.is_some();
                        this.close_sidebar_popups(cx);
                        if (!was_open || ev.is_keyboard())
                            && let Some(mut menu) = this.pin_target(id, anchor.get(), window)
                            && this.pin_available(&menu)
                        {
                            // GPUI resolves editor key bindings before capture_key_down.
                            // Only an explicit activation transfers focus to the menu.
                            let focus = MenuFocus {
                                window: window.window_handle(),
                                menu: cx.focus_handle(),
                                previous: window.focused(cx),
                            };
                            focus.menu.focus(window, cx);
                            this.sidebar.pin.focus = Some(focus);
                            menu.cursor = ev.is_keyboard().then_some(0);
                            this.sidebar.pin.row = Some(id);
                            this.sidebar
                                .pin
                                .hover
                                .update(HoverPart::Trigger, !ev.is_keyboard());
                            this.sidebar.popup = Some(SidebarPopup::Pin(menu));
                        }
                        cx.notify();
                    }))
                    .child(icon(
                        "PinIcon",
                        14.,
                        t.c(if open { "shell-ink" } else { "shell-muted" }),
                    )),
            )
    }

    pub(crate) fn sidebar_pin_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(SidebarPopup::Pin(menu)) = &mut self.sidebar.popup else {
            return false;
        };
        let key = &event.keystroke;
        // Hover must leave typing and caret movement with the focused editor.
        if !self
            .sidebar
            .pin
            .focus
            .as_ref()
            .is_some_and(|focus| focus.menu.is_focused(window))
            || self.overlay.is_some()
            || self.composer.is_composing(cx)
            || is_ime_preedit(key)
        {
            return false;
        }
        let options = menu.choices();
        let choice = if matches_binding(key, "Shift+P") {
            Some(Some(PinScope::Global))
        } else if matches_binding(key, "P") {
            if menu.current.is_some() {
                Some(None)
            } else {
                menu.project.then_some(Some(PinScope::Project))
            }
        } else if matches_binding(key, "Enter") || matches_binding(key, "Space") {
            let Some(index) = menu.cursor else {
                return false;
            };
            Some(options[index])
        } else {
            let len = options.len();
            menu.cursor = Some(if matches_binding(key, "Home") {
                0
            } else if matches_binding(key, "End") {
                len - 1
            } else if matches_binding(key, "Down") {
                menu.cursor.map_or(0, |i| (i + 1) % len)
            } else if matches_binding(key, "Up") {
                menu.cursor.map_or(len - 1, |i| (i + len - 1) % len)
            } else {
                return false;
            });
            None
        };
        window.prevent_default();
        cx.stop_propagation();
        if let Some(choice) = choice
            && !event.is_held
        {
            self.choose_pin(choice, cx);
        } else {
            cx.notify();
        }
        true
    }

    pub(super) fn render_pin_menu(&self, menu: Menu, cx: &mut Context<Self>) -> Anchored {
        let t = self.theme;
        let id = menu.row;
        let anchor = menu.anchor;
        let options = menu.choices();
        let height = px((30. * t.ui_scale()).round().max(24.));
        let extent =
            height * options.len() as f32 + px(if menu.current.is_some() { 21. } else { 12. });
        let gap = px(7.);
        let above = anchor.bottom() + gap + extent + px(8.) > menu.viewport_height;
        let mut body = popup_card("sidebar-pin-menu", 180. * t.ui_scale(), t)
            .bg(t.c("popover"))
            .role(Role::Menu)
            .aria_label(t.tr("Pin", "置顶"))
            .when_some(self.sidebar.pin.focus.as_ref(), |body, focus| {
                body.track_focus(&focus.menu)
            })
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_hover(cx.listener(move |this, &over, window, cx| {
                this.hover_pin(id, None, over, window, cx);
            }))
            .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if !anchor.contains(&ev.position) && this.pin_open(id) {
                    this.close_sidebar_popups(cx);
                    cx.notify();
                }
            }));
        for (i, &choice) in options.iter().enumerate() {
            let (target, label, key) = match choice {
                Some(PinScope::Project) => (
                    "sidebar-pin-project",
                    t.tr("Pin in project", "项目内置顶"),
                    menu.current.is_none().then_some("P"),
                ),
                Some(PinScope::Global) => (
                    "sidebar-pin-global",
                    t.tr("Pin globally", "全局置顶"),
                    Some("Shift+P"),
                ),
                None => {
                    body = body.child(menu_divider(t));
                    ("sidebar-unpin", t.tr("Unpin", "取消置顶"), Some("P"))
                }
            };
            let checked = menu.current == choice;
            body = body.child(
                test_target(div(), target).w_full().child(
                    row()
                        .id(target)
                        .role(Role::MenuItem)
                        .aria_label(label)
                        .aria_selected(checked)
                        .w_full()
                        .h(height)
                        .px(px(8.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-selected")))
                        .when(menu.cursor == Some(i), |r| r.bg(t.c("bg-selected")))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .when(checked, |r| {
                            r.child(icon("Tick02Icon", 14., t.c("text-primary")))
                        })
                        .when_some(key.filter(|_| !checked), |r, key| {
                            r.child(
                                div()
                                    .text_size(px(11. * t.ui_scale()))
                                    .text_color(t.c("text-tertiary"))
                                    .child(key),
                            )
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if this.pin_open(id) {
                                this.choose_pin(choice, cx);
                            }
                        })),
                ),
            );
        }
        anchored()
            .position(point(
                anchor.left() - px(8.),
                if above {
                    anchor.top() - gap
                } else {
                    anchor.bottom() + gap
                },
            ))
            .anchor(if above {
                Anchor::BottomLeft
            } else {
                Anchor::TopLeft
            })
            .snap_to_window_with_margin(px(8.))
            .child(body)
    }
}
