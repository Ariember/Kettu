use super::*;
use gpui::{
    Anchor, Context, KeyDownEvent, MouseButton, Role, SharedString, Window, anchored, deferred,
};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Layout {
    cols: usize,
    enabled: usize,
    count: usize,
}

impl Layout {
    fn row(self, index: usize) -> usize {
        // The first list item owns the heading, filters and examples.
        if index < self.enabled {
            1 + index / self.cols
        } else {
            1 + self.enabled.div_ceil(self.cols) + (index - self.enabled) / self.cols
        }
    }

    fn len(self) -> usize {
        2 + self.enabled.div_ceil(self.cols) + (self.count - self.enabled).div_ceil(self.cols)
    }

    fn range(self, row: usize) -> std::ops::Range<usize> {
        let enabled_rows = self.enabled.div_ceil(self.cols);
        if row <= enabled_rows {
            let start = (row - 1) * self.cols;
            start..(start + self.cols).min(self.enabled)
        } else {
            let start = self.enabled + (row - 1 - enabled_rows) * self.cols;
            start..(start + self.cols).min(self.count)
        }
    }
}

struct GridState {
    list: gpui::ListState,
    layout: Cell<Layout>,
    cursor: Cell<usize>,
    pending: Cell<Option<usize>>,
    confirming: Cell<bool>,
}

#[derive(Clone)]
pub(super) struct Navigation {
    state: Rc<GridState>,
    index: usize,
}

fn next_row(key: &str, current: usize, count: usize) -> Option<usize> {
    let end = count.checked_sub(1)?;
    match key {
        "up" | "left" => Some(current.saturating_sub(1)),
        "down" | "right" => Some((current + 1).min(end)),
        "home" => Some(0),
        "end" => Some(end),
        _ => None,
    }
}

impl Navigation {
    fn step(&self, key: &str) -> bool {
        let layout = self.state.layout.get();
        let Some(next) = next_row(key, self.index, layout.count) else {
            return false;
        };
        let row = layout.row(next);
        self.state.cursor.set(next);
        self.state.pending.set(Some(next));
        let list = &self.state.list;
        // A distant row may not have a measured height yet. Anchor directly
        // there so the list creates the card before focus is handed over.
        if list.bounds_for_item(row).is_some() {
            list.scroll_to_reveal_item(row);
        } else {
            list.scroll_to(gpui::ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
        true
    }
}

fn columns(width: f32, ui_scale: f32) -> usize {
    if width <= 620. * ui_scale.max(1.) {
        1
    } else if width <= 940. * ui_scale.max(1.) {
        2
    } else {
        3
    }
}

pub(super) struct Grid {
    pub width: f32,
    pub height: f32,
    pub pad_x: f32,
    pub pad_top: gpui::Pixels,
    pub pad_bottom: f32,
    pub enabled: Vec<usize>,
    pub disabled: Vec<usize>,
    pub confirming: bool,
}

impl Grid {
    pub(super) fn render(
        self,
        t: Theme,
        window: &mut Window,
        cx: &mut Context<Workbench>,
        header: impl Fn(&Workbench, &mut Window, &mut Context<Workbench>) -> Div + 'static,
        render: impl Fn(
            &Workbench,
            usize,
            &Navigation,
            &mut Window,
            &mut Context<Workbench>,
        ) -> Stateful<Div>
        + 'static,
    ) -> AnyElement {
        let layout = Layout {
            cols: columns((self.width - SCROLLBAR_WIDTH).max(1.), t.ui_scale()),
            enabled: self.enabled.len(),
            count: self.enabled.len() + self.disabled.len(),
        };
        let state = window
            .use_keyed_state("routine-grid", cx, |_, _| {
                Rc::new(GridState {
                    list: gpui::ListState::new(layout.len(), gpui::ListAlignment::Top, px(80.)),
                    layout: Cell::new(layout),
                    cursor: Cell::new(0),
                    pending: Cell::new(None),
                    confirming: Cell::new(false),
                })
            })
            .read(cx)
            .clone();
        let list = state.list.clone();
        // Reserve the card's fixed insets and gaps plus the scaled text lines
        // until GPUI can replace the estimate with each row's measured height.
        let row_height = px(70. + 130. * t.ui_scale());
        let previous = state.layout.replace(layout);
        if previous != layout {
            let anchor = list.logical_scroll_top();
            list.reset_with_uniform_height(layout.len(), row_height);
            state.pending.set(None);
            if layout.count != previous.count {
                state.cursor.set(0);
            } else if anchor.item_ix > 0 && anchor.item_ix + 1 < previous.len() {
                let index = previous.range(anchor.item_ix).start;
                list.scroll_to(gpui::ListOffset {
                    item_ix: layout.row(index),
                    offset_in_item: anchor.offset_in_item,
                });
            }
        }
        if !state.confirming.replace(self.confirming) && self.confirming {
            list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
        // Keep a tab stop in the viewport when scrolling recycles the active row.
        if layout.count > 0
            && state.pending.get().is_none()
            && list
                .bounds_for_item(layout.row(state.cursor.get()))
                .is_none_or(|bounds| !bounds.intersects(&list.viewport_bounds()))
        {
            let first = list.logical_scroll_top().item_ix.clamp(1, layout.len() - 2);
            state.cursor.set(layout.range(first).start);
        }
        let mut indices = self.enabled;
        indices.extend(self.disabled);
        // List items are root layouts, so auto margins have no parent to center in.
        let inset = self.pad_x + ((self.width - SCROLLBAR_WIDTH - 960.) / 2.).max(0.);
        let rows = gpui::list(list.clone(), cx.processor(move |app, row_ix: usize, window, cx| {
            let section = col().w_full().px(px(inset));
            if row_ix == 0 {
                return section.pt(self.pad_top).child(header(app, window, cx)).into_any_element();
            }
            if row_ix + 1 == layout.len() {
                return section
                    .pt(px(18.))
                    .pb(px(self.pad_bottom))
                    .child(div().text_size(px(12.)).text_color(t.c("text-tertiary")).child(t.tr(
                        "Routines run only while Oinas is open. They pause when an agent has less than 10% of a plan limit left.",
                        "定时任务只在 Oinas 打开时运行。智能体距离套餐限额不到 10% 时，定时任务会暂停。",
                    )))
                    .into_any_element();
            }
            let range = layout.range(row_ix);
            let enabled = range.start < layout.enabled;
            let first = range.start == 0 || range.start == layout.enabled;
            let count = if enabled { layout.enabled } else { layout.count - layout.enabled };
            let mut cards = row().items_stretch().gap(px(12.));
            let n = range.len();
            for index in range {
                let navigation = Navigation { state: state.clone(), index };
                cards = cards.child(render(app, indices[index], &navigation, window, cx));
            }
            for _ in n..layout.cols {
                cards = cards.child(div().flex_1().min_w_0().px(px(14.)));
            }
            section
                .pt(px(if first { 18. } else { 12. }))
                .gap(px(12.))
                .when(first, |el| el.child(group_heading(enabled, count, t)))
                .child(cards)
                .into_any_element()
        }));
        let old_width = list.viewport_bounds().size.width;
        let extent = list.clone();
        div()
            .relative()
            .w(px(self.width))
            .h(px(self.height))
            .bg(t.c("bg-app"))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(40.))
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                div()
                    .size_full()
                    .pr(px(SCROLLBAR_WIDTH))
                    .on_children_prepainted(move |_, _, _| {
                        // List drops all height hints during initial layout and
                        // width changes. Restore only the missing estimates.
                        if extent.viewport_bounds().size.width != old_width {
                            extent.clone().with_uniform_item_height(row_height);
                        }
                    })
                    .child(rows.size_full()),
            )
            .child(scrollbar("routines-grid-scrollbar", &list, t))
            .into_any_element()
    }
}

fn group_heading(enabled: bool, count: usize, t: Theme) -> Div {
    let title = if enabled {
        t.tr("On", "开启")
    } else {
        t.tr("Off", "关闭")
    };
    row()
        .gap(px(6.))
        .text_size(px(11. * t.ui_scale()))
        .line_height(px(16. * t.ui_scale()))
        .font_weight(ui_medium(t))
        .text_color(t.c("shell-muted"))
        .child(title.to_uppercase())
        .child(
            div()
                .text_color(t.c("shell-faint"))
                .child(count.to_string()),
        )
}

type Handler = Rc<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

#[derive(Clone)]
pub(super) struct Action {
    label: &'static str,
    glyph: &'static str,
    invoke: Handler,
    disabled: bool,
}

impl Action {
    pub(super) fn new(
        label: &'static str,
        glyph: &'static str,
        invoke: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
    ) -> Self {
        Self {
            label,
            glyph,
            invoke: Rc::new(invoke),
            disabled: false,
        }
    }

    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

pub(super) struct Card {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub mark: &'static str,
    pub owner: AnyElement,
    pub project: Option<String>,
    pub enabled: bool,
    pub schedule: String,
    pub next: String,
    pub last: Option<(String, String)>,
    pub badge: Option<Div>,
    pub toggle: Stateful<Div>,
    pub open: Action,
    pub main: Action,
    pub actions: Vec<Action>,
}

struct State {
    focus: gpui::FocusHandle,

    hover: Cell<bool>,
    menu: Cell<bool>,
    alpha: Cell<Tween<1>>,
    shadow: Cell<Tween<1>>,
}

impl State {
    fn animate(&self, window: &mut Window, t: Theme, cx: &gpui::App) -> (f32, f32) {
        let visible =
            self.hover.get() || self.focus.contains_focused(window, cx) || self.menu.get();
        let now = Instant::now();
        let sample = |cell: &Cell<Tween<1>>, duration| {
            let mut tween = cell.get();
            let ([value], active) = tween.sample(
                [if visible { 1. } else { 0. }],
                now,
                duration,
                [0.25, 0.1, 0.25, 1.],
                t.reduce_motion,
            );
            cell.set(tween);
            (value, active)
        };
        let (alpha, fading) = sample(&self.alpha, 100.);
        let (shadow, lifting) = sample(&self.shadow, 160.);
        if fading || lifting {
            window.request_animation_frame();
        }
        (alpha, shadow)
    }
}

impl Card {
    pub(super) fn render(
        self,
        t: Theme,
        navigation: &Navigation,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Stateful<Div> {
        let state = window.use_keyed_state(
            SharedString::from(format!("{}-state", self.id)),
            cx,
            |_, cx| {
                let now = Instant::now();
                State {
                    focus: cx.focus_handle(),
                    menu: Cell::new(false),
                    hover: Cell::new(false),
                    alpha: Cell::new(Tween::new([0.], now)),
                    shadow: Cell::new(Tween::new([0.], now)),
                }
            },
        );
        let tabbable = navigation.state.cursor.get() == navigation.index;
        if navigation.state.pending.get() == Some(navigation.index) {
            navigation.state.pending.set(None);
            let focus = state.read(cx).focus.clone();
            focus.focus(window, cx);
        }
        let motion = state.read(cx);
        let keys = navigation.clone();
        let shown = motion.menu.get();
        let (alpha, lift) = motion.animate(window, t, cx);
        let more_id = format!("{}-more", self.id);
        let more_state = state.clone();
        let more_cursor = navigation.clone();
        let more = test_target(row(), &more_id)
            .id(SharedString::from(more_id))
            .role(Role::Button)
            .aria_label(t.tr("More actions", "更多操作"))
            .focusable()
            .tab_stop(false)
            .flex_none()
            .size(px(24.))
            .justify_center()
            .rounded(px(6.))
            .opacity(if shown { 1. } else { alpha })
            .cursor_pointer()
            .hover(|s| s.bg(t.c("shell-hover")))
            .focus_visible(|s| s.shadow(focus_shadow(t)))
            .when(shown, |el| el.bg(t.c("shell-hover")))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                more_cursor.state.cursor.set(more_cursor.index);
                more_state.read(cx).menu.set(!shown);
                cx.notify();
            }))
            .child(icon("MoreHorizontalIcon", 15., t.c("shell-muted")));
        let mut trigger = div().relative().flex_none().child(more);
        if shown {
            let mut actions = vec![self.open.clone(), self.main.clone()];
            actions.extend(self.actions);
            trigger = trigger.child(
                div().absolute().top_full().right_0().child(
                    deferred(
                        anchored()
                            .anchor(Anchor::TopRight)
                            .offset(point(px(0.), px(6.)))
                            .snap_to_window_with_margin(px(8.))
                            .child(action_menu(&self.id, actions, state.clone(), t, window, cx)),
                    )
                    .with_priority(110),
                ),
            );
        }
        let s = t.ui_scale();
        let top = row()
            .h(px(22. * s))
            .gap(px(7.))
            .child(
                row()
                    .flex_none()
                    .size(px(22.))
                    .justify_center()
                    .rounded(px(6.))
                    .bg(t.c("bg-hover"))
                    .child(icon(self.mark, 14., t.c("shell-ink"))),
            )
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap(px(4.))
                    .text_size(px(12. * s))
                    .line_height(px(16. * s))
                    .text_color(t.c("shell-text"))
                    .child(self.owner)
                    .when_some(self.project, |el, project| {
                        el.child(div().text_color(t.c("shell-faint")).child("·"))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.c("shell-muted"))
                                    .child(project),
                            )
                    }),
            )
            .child(trigger)
            .child(
                self.toggle
                    .when(!tabbable, |el| el.tab_stop(false))
                    .aria_label(if self.enabled {
                        format!("{} {}", t.tr("Turn off", "关闭"), self.name)
                    } else {
                        format!("{} {}", t.tr("Turn on", "开启"), self.name)
                    }),
            );
        let main = self.main;
        let next = row()
            .w_full()
            .gap(px(6.))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5 * s))
                            .font_weight(text_medium(&self.next))
                            .text_color(t.c("shell-text"))
                            .child(self.next),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12. * s))
                            .text_color(t.c("shell-muted"))
                            .child(self.schedule),
                    ),
            )
            .child(
                button_base(
                    SharedString::from(format!("{}-run", self.id)),
                    main.label,
                    Some(main.glyph),
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .when(!tabbable, |el| el.tab_stop(false))
                .when(main.disabled, |el| {
                    el.opacity(0.45).tab_stop(false).cursor_default()
                })
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    if !main.disabled {
                        (main.invoke)(app, window, cx);
                    }
                })),
            );
        let (last, summary) = self.last.unwrap_or_else(|| {
            (
                t.tr("No runs yet", "尚未运行").to_string(),
                self.prompt.clone(),
            )
        });
        let context_state = state.clone();
        let context_cursor = navigation.clone();
        let key_state = state.clone();
        let open = self.open;
        col()
            .id(SharedString::from(self.id))
            .role(Role::Button)
            .aria_label(self.name.clone())
            .aria_description(self.prompt)
            .flex_1()
            .min_w_0()
            .px(px(14.))
            .pt(px(13.))
            .pb(px(12.))
            .gap(px(8.))
            .rounded(px(12.))
            .bg(t.c("shell-card"))
            .shadow(super::super::widgets::card_hover_shadow(t, lift))
            .track_focus(&state.read(cx).focus)
            .tab_stop(tabbable)
            .cursor_pointer()
            .focus_visible(move |s| s.shadow(focus_shadow(t)))
            .on_hover(cx.listener(move |_, &hover: &bool, _, cx| {
                state.read(cx).hover.set(hover);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    context_cursor.state.cursor.set(context_cursor.index);
                    context_state.read(cx).menu.set(true);
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if !key_state.read(cx).focus.is_focused(window) || crate::keys::is_ime_preedit(key)
                {
                    return;
                }
                if key.key == "menu" || (key.key == "f10" && key.modifiers.shift) {
                    key_state.read(cx).menu.set(true);
                } else if key.modifiers.modified() || !keys.step(&key.key) {
                    return;
                }
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }))
            .on_click(cx.listener(move |app, _, window, cx| (open.invoke)(app, window, cx)))
            .child(top)
            .child(
                div()
                    .overflow_hidden()
                    .text_ellipsis()
                    .line_clamp(2)
                    .text_size(px(14. * s))
                    .line_height(px(20. * s))
                    .font_weight(text_medium(&self.name))
                    .text_color(t.c(if self.enabled {
                        "shell-strong"
                    } else {
                        "shell-muted"
                    }))
                    .child(self.name),
            )
            .child(next)
            .child(
                col()
                    .mt_auto()
                    .pt(px(8.))
                    .gap(px(4.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(12. * s))
                                    .font_weight(text_medium(&last))
                                    .text_color(t.c("shell-text"))
                                    .child(last),
                            )
                            .when_some(self.badge, |el, badge| el.child(badge)),
                    )
                    .child(
                        div()
                            .text_size(px(12. * s))
                            .line_height(px(17. * s))
                            .text_color(t.c("shell-muted"))
                            .overflow_hidden()
                            .text_ellipsis()
                            .line_clamp(2)
                            .child(summary),
                    ),
            )
    }
}

fn action_menu(
    id: &str,
    actions: Vec<Action>,
    state: gpui::Entity<State>,
    t: Theme,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let menu_id = format!("{id}-menu");
    let handles = window.use_keyed_state(
        SharedString::from(format!("{menu_id}-focus-{}", actions.len())),
        cx,
        |window, cx| {
            let handles: Vec<_> = actions.iter().map(|_| cx.focus_handle()).collect();
            handles[0].focus(window, cx);
            handles
        },
    );
    let focus = handles.read(cx).clone();
    let enabled: Vec<_> = actions
        .iter()
        .enumerate()
        .filter_map(|(i, a)| (!a.disabled).then_some(focus[i].clone()))
        .collect();
    let outside = state.clone();
    let keyboard = state.clone();
    let mut menu = test_target(col(), &menu_id)
        .id(SharedString::from(menu_id))
        .role(Role::Menu)
        .occlude()
        .p(px(4.))
        .gap(px(1.))
        .rounded(px(12.))
        .w(px(204. * t.ui_scale()).min(window.viewport_size().width - px(16.)))
        .max_h((window.viewport_size().height - px(16.)).min(px(320. * t.ui_scale())))
        .overflow_y_scroll()
        .bg(t.c("popover"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("shell-line-strong")))
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(cx.listener(move |_, _, _, cx| {
            outside.read(cx).menu.set(false);
            cx.notify();
        }))
        .on_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
            let key = &event.keystroke;
            if crate::keys::is_ime_preedit(key) {
                return;
            }
            let n = enabled.len();
            let current = enabled
                .iter()
                .position(|h| h.is_focused(window))
                .unwrap_or_default();
            match key.key.as_str() {
                "escape" | "tab" => {
                    keyboard.read(cx).menu.set(false);
                    let card = keyboard.read(cx).focus.clone();
                    card.focus(window, cx);
                    cx.notify();
                }
                "up" => enabled[(current + n - 1) % n].focus(window, cx),
                "down" => enabled[(current + 1) % n].focus(window, cx),
                "home" => enabled[0].focus(window, cx),
                "end" => enabled[n - 1].focus(window, cx),
                _ => return,
            }
            if key.key != "tab" {
                window.prevent_default();
                cx.stop_propagation();
            }
        }));
    for (i, action) in actions.into_iter().enumerate() {
        let state = state.clone();
        let action_id = format!("{id}-action-{i}");
        let color = t.c(if action.glyph == "Delete02Icon" {
            "tone-red"
        } else {
            "shell-ink"
        });
        menu = menu.child(
            test_target(row(), &action_id)
                .id(SharedString::from(action_id))
                .role(Role::MenuItem)
                .aria_label(action.label)
                .flex_none()
                .gap(px(8.))
                .h(px(30. * t.ui_scale()))
                .px(px(8.))
                .rounded(px(7.))
                .text_color(color)
                .text_size(px(t.ui))
                .child(icon(action.glyph, 15., color))
                .child(action.label)
                .when(action.disabled, |el| el.opacity(0.45).cursor_default())
                .when(!action.disabled, |el| {
                    el.track_focus(&focus[i])
                        .tab_stop(false)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .focus_visible(|s| s.bg(t.c("shell-hover")))
                })
                .on_click(cx.listener(move |app, _, window, cx| {
                    cx.stop_propagation();
                    if action.disabled {
                        return;
                    }
                    state.read(cx).menu.set(false);
                    let card = state.read(cx).focus.clone();
                    card.focus(window, cx);
                    (action.invoke)(app, window, cx);
                    cx.notify();
                })),
        );
    }
    crate::ui::motion::enter(
        menu,
        SharedString::from(format!("{id}-enter")),
        (0., -4.),
        220,
        t,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routine_grid_follows_page_width_and_preserves_room_for_larger_type() {
        for (width, expected) in [(320., 1), (620., 1), (621., 2), (940., 2), (941., 3)] {
            assert_eq!(columns(width, 1.), expected);
        }
        assert_eq!(columns(1000., 1.25), 2);
        assert_eq!(columns(700., 1.25), 1);
    }

    #[test]
    fn on_and_off_cards_keep_distinct_rows_even_when_a_group_is_incomplete() {
        for cols in 1..=3 {
            for enabled in 0..=13 {
                let layout = Layout {
                    cols,
                    enabled,
                    count: 13,
                };
                let mut rendered = Vec::new();
                for row in 1..layout.len() - 1 {
                    let range = layout.range(row);
                    assert!(range.len() <= cols && !range.is_empty());
                    assert!(range.start >= enabled || range.end <= enabled);
                    for i in range {
                        assert_eq!(layout.row(i), row);
                        rendered.push(i);
                    }
                }
                assert_eq!(rendered, (0..13).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn arrows_follow_reading_order_and_stop_at_the_first_and_last_card() {
        assert_eq!(next_row("left", 0, 3), Some(0));
        assert_eq!(next_row("right", 1, 3), Some(2));
        assert_eq!(next_row("down", 2, 3), Some(2));
        assert_eq!(next_row("up", 2, 3), Some(1));
        assert_eq!(next_row("home", 2, 3), Some(0));
        assert_eq!(next_row("end", 0, 3), Some(2));
        assert_eq!(next_row("end", 0, 0), None);
        assert_eq!(next_row("enter", 0, 3), None);
    }
}
