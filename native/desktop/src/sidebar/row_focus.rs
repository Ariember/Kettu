//! Roving focus follows the buttons built for this frame, including nested rows.
use super::{SidebarPopup, Workbench};
use crate::{keys::matches_binding, ui::Theme};
use gpui::{
    AnyElement, App, Bounds, Context, Div, Element, ElementId, FocusHandle, IntoElement,
    KeyDownEvent, Pixels, RenderOnce, ScrollHandle, Stateful, Window, canvas, point, prelude::*,
    px,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

pub(super) enum Kind {
    Item,
    Fixed,
    Pinned,
    Project(String),
    Group(String),
    Bots,
    BotGroup(String),
    Bot(String),
    BotChat(String, String),
}

struct Entry {
    id: ElementId,
    kind: Kind,
    focus: FocusHandle,
    tab: Cell<bool>,
    bounds: Cell<Bounds<Pixels>>,
}

#[derive(Default)]
struct List {
    order: Vec<Rc<Entry>>,
    previous: HashMap<ElementId, Rc<Entry>>,
    focused: Option<ElementId>,
    stop: Option<(usize, u8)>,
}

#[derive(Default)]
pub(super) struct RowFocus {
    list: RefCell<List>,
    inert: Cell<bool>,
}

impl RowFocus {
    pub(super) fn begin(
        &self,
        window: &Window,
        scroll: &ScrollHandle,
        bots: Option<&ScrollHandle>,
    ) {
        let mut list = self.list.borrow_mut();
        let focused = list.order.iter().find(|row| row.focus.is_focused(window));
        // Reveal a new keyboard target only once. A later manual scroll must stick.
        if let Some(row) = focused
            && window.last_input_was_keyboard()
            && list.focused.as_ref() != Some(&row.id)
        {
            match &row.kind {
                Kind::Fixed => {}
                Kind::Bots | Kind::BotGroup(_) | Kind::Bot(_) | Kind::BotChat(..) => {
                    row.reveal(bots.unwrap_or(scroll))
                }
                _ => row.reveal(scroll),
            }
        }
        list.focused = focused.map(|row| row.id.clone());
        list.stop = None;
        let List {
            order, previous, ..
        } = &mut *list;
        previous.clear();
        previous.extend(order.drain(..).map(|row| (row.id.clone(), row)));
    }

    // A closing disclosure still paints its children, but they are no longer reachable.
    pub(super) fn fold(
        &self,
        id: impl Into<ElementId>,
        open: bool,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Workbench>,
        build: impl FnOnce(&mut Window, &mut Context<Workbench>) -> AnyElement,
    ) -> Option<AnyElement> {
        crate::ui::sidebar_fold(id, open, theme, window, cx, |window, cx| {
            let previous = self.inert.replace(self.inert.get() || !open);
            let body = build(window, cx);
            self.inert.set(previous);
            body
        })
    }

    pub(super) fn row(&self, button: Stateful<Div>, kind: Kind, active: bool, cx: &App) -> Button {
        if self.inert.get() {
            return Button {
                button,
                entry: None,
            };
        }
        let id = Element::id(&button).expect("sidebar buttons have stable ids");
        let mut list = self.list.borrow_mut();
        let entry = list.previous.remove(&id).unwrap_or_else(|| {
            Rc::new(Entry {
                id,
                kind,
                focus: cx.focus_handle(),
                tab: Cell::default(),
                bounds: Cell::default(),
            })
        });
        let priority = if list.focused.as_ref() == Some(&entry.id) {
            2
        } else {
            u8::from(active)
        };
        let tab = list.stop.is_none_or(|(_, old)| priority > old);
        if tab {
            if let Some((old, _)) = list.stop {
                list.order[old].tab.set(false);
            }
            list.stop = Some((list.order.len(), priority));
        }
        entry.tab.set(tab);
        list.order.push(entry.clone());
        Button {
            button,
            entry: Some(entry),
        }
    }
}

// Resolve the Tab stop at layout, once the list has seen the active row or its absence.
#[derive(IntoElement)]
pub(super) struct Button {
    button: Stateful<Div>,
    entry: Option<Rc<Entry>>,
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.button.when_some(self.entry, |button, entry| {
            let focus = entry.focus.clone();
            let focus = if focus.tab_stop == entry.tab.get() {
                focus
            } else {
                focus.tab_stop(entry.tab.get())
            };
            button.track_focus(&focus).child(
                canvas(
                    move |bounds, _, _| entry.bounds.set(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        })
    }
}

impl Entry {
    fn reveal(&self, scroll: &ScrollHandle) {
        let viewport = scroll.bounds();
        let bounds = self.bounds.get();
        if viewport.size.height <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        let delta = if bounds.top() < viewport.top() {
            viewport.top() - bounds.top()
        } else if bounds.bottom() > viewport.bottom() {
            viewport.bottom() - bounds.bottom()
        } else {
            return;
        };
        let offset = scroll.offset();
        scroll.set_offset(point(
            offset.x,
            (offset.y + delta).clamp(-scroll.max_offset().y, px(0.)),
        ));
    }
}

impl Workbench {
    pub(super) fn sidebar_row_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.default_prevented()
            || self.overlay.is_some()
            || self.sidebar.popup.is_some()
            || cx.has_active_drag()
        {
            return;
        }
        let key = &event.keystroke;
        let list = self.sidebar.row_focus.list.borrow();
        let Some(at) = list
            .order
            .iter()
            .position(|row| row.focus.is_focused(window))
        else {
            return;
        };
        let last = list.order.len() - 1;
        let next = if matches_binding(key, "Up") {
            at.saturating_sub(1)
        } else if matches_binding(key, "Down") {
            (at + 1).min(last)
        } else if matches_binding(key, "Home") {
            0
        } else if matches_binding(key, "End") {
            last
        } else {
            let row = list.order[at].clone();
            drop(list);
            if !self.sidebar_heading_key(&row, event, cx) {
                return;
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            return;
        };
        let row = list.order[next].clone();
        drop(list);
        window.prevent_default();
        cx.stop_propagation();
        self.sidebar.session_card.dismiss();
        row.focus.focus(window, cx);
        cx.notify();
    }

    fn sidebar_heading_key(
        &mut self,
        row: &Entry,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        if event.is_held {
            return false;
        }
        if matches_binding(key, "Shift+F10")
            || matches!(key.key.as_str(), "contextmenu" | "menu" | "apps")
        {
            let pos = row.bounds.get().center();
            if matches!(row.kind, Kind::Item | Kind::Fixed) {
                return false;
            }
            self.close_sidebar_popups(cx);
            self.live_bots.bot_groups.close_menus();
            self.live_bots.sidebar_menu_bot = None;
            self.live_bots.sidebar_menu_chat = None;
            self.sidebar.popup = match &row.kind {
                Kind::Project(project) => Some(SidebarPopup::Project(
                    super::project_menu::Menu::from_point(project.clone(), pos),
                )),
                Kind::Group(group_id) => Some(SidebarPopup::ProjectGroup {
                    group_id: group_id.clone(),
                    pos,
                }),
                Kind::Pinned if self.live.is_some() => Some(SidebarPopup::PinnedSort { pos }),
                Kind::Bots => {
                    self.live_bots.sidebar_menu_bot =
                        Some(super::bots::BOT_HEAD_MENU_KEY.to_owned());
                    None
                }
                Kind::BotGroup(group) => {
                    self.live_bots.bot_groups.menu_group_id = Some(group.clone());
                    None
                }
                Kind::Bot(id) => {
                    self.live_bots.sidebar_menu_bot = Some(id.clone());
                    None
                }
                Kind::BotChat(bot, chat) => {
                    self.live_bots.sidebar_menu_chat = Some((bot.clone(), chat.clone()));
                    None
                }
                _ => return false,
            };
            return true;
        }
        let collapse = matches_binding(key, "Left");
        if !collapse && !matches_binding(key, "Right") {
            return false;
        }
        match &row.kind {
            Kind::Pinned => self.sidebar.pinned_collapsed = collapse,
            Kind::Project(project)
                if self.sidebar.collapsed_projects.contains(project) != collapse =>
            {
                self.sidebar.toggle_project_collapsed(project);
            }
            Kind::Group(group)
                if self.sidebar.projects.collapsed_groups.contains(group) != collapse =>
            {
                self.sidebar.projects.toggle_group_collapsed(group);
            }
            Kind::Bots => self.sidebar.bots_collapsed = collapse,
            Kind::BotGroup(group) if self.live_bots.bot_groups.is_collapsed(group) != collapse => {
                self.live_bots.bot_groups.toggle_collapsed(group);
            }
            Kind::Bot(id)
                if self
                    .live_bots
                    .bots
                    .iter()
                    .any(|bot| bot.id == *id && bot.active_chats().nth(1).is_some()) =>
            {
                if collapse {
                    self.live_bots.sidebar_expanded_bots.remove(id);
                } else {
                    self.live_bots.sidebar_expanded_bots.insert(id.clone());
                }
            }
            _ => return false,
        }
        true
    }
}
