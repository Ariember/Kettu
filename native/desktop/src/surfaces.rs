//! The empty side panel and its + menu share the same available actions.
//! A disabled row is still visible, but is not a keyboard destination.

use crate::{
    Page, Pane, Workbench,
    session::ExampleArtifact,
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    Anchor, AnyElement, App, BoxShadow, Context, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, Role, ScrollHandle, Window, anchored, deferred, div, point, prelude::*, px,
    relative,
};
use gpui_component::tooltip::Tooltip;

#[derive(Default)]
pub(crate) struct Surfaces {
    focus: Option<FocusHandle>,
    selected: Option<Pane>,
    scroll: ScrollHandle,
}

#[derive(Clone, Copy)]
struct Availability {
    project: bool,
    started: bool,
    live: bool,
    requests: bool,
    swarm: bool,
    swarm_present: bool,
    deck: bool,
}

impl Pane {
    pub(crate) fn available_in_live(self) -> bool {
        !matches!(self, Self::Diff | Self::Deck)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unavailable {
    Project,
    FirstMessage,
    Unsupported,
    Requests,
}

impl Unavailable {
    fn notice(self, t: Theme) -> &'static str {
        match self {
            Self::Project => t.tr("Choose a project first", "请先选择项目"),
            Self::FirstMessage => t.tr("After the first message", "发出第一条消息后"),
            Self::Unsupported => t.tr("Currently unavailable", "当前不可用"),
            Self::Requests => t.tr("Not given by this agent", "此智能体不提供"),
        }
    }
}

#[derive(Clone, Copy)]
struct Item {
    id: &'static str,
    tab: Option<Pane>,
    key: Option<&'static str>,
    off: Option<Unavailable>,
}

impl Item {
    fn available(self) -> Option<Pane> {
        self.tab.filter(|_| self.off.is_none())
    }

    fn label(self, t: Theme) -> &'static str {
        if self.id == "surface-open-project" {
            return t.tr("Open project…", "打开项目…");
        }
        match self.tab {
            Some(tab) => tab.label(t),
            None => match self.id {
                "surface-browser" => t.tr("Page", "网页"),
                "surface-devices" => t.tr("Mobile device", "移动设备"),
                _ => t.tr("Computer", "电脑"),
            },
        }
    }

    fn icon(self) -> &'static str {
        match self.tab {
            Some(tab) => tab.icon(),
            None => match self.id {
                "surface-browser" => "BrowserIcon",
                "surface-devices" => "ComputerPhoneSyncIcon",
                _ => "ComputerIcon",
            },
        }
    }

    fn position(self, index: usize) -> usize {
        // The scroll handle addresses direct children, including group dividers
        // and the heading above the example deck.
        index + usize::from(index >= 3) + 2 * usize::from(self.tab == Some(Pane::Deck))
    }
}

impl Availability {
    fn items(self) -> Vec<Item> {
        use Unavailable::*;
        let project = (!self.project).then_some(Project);
        let first = (!self.started).then_some(FirstMessage);
        let mut items = Vec::with_capacity(12);
        let mut push = |id, tab, key, off| items.push(Item { id, tab, key, off });
        push("surface-terminal", Some(Pane::Terminal), Some("T"), project);
        push("surface-browser", None, None, Some(Unsupported));
        push("surface-devices", None, None, first.or(Some(Unsupported)));
        if self.live && !self.project {
            push("surface-open-project", Some(Pane::Files), Some("F"), None);
        } else {
            push("surface-files", Some(Pane::Files), Some("F"), project);
        }
        push("surface-git", Some(Pane::Git), Some("G"), project);
        push(
            "surface-board",
            Some(Pane::Board),
            Some("B"),
            (!self.started && !self.project).then_some(Project),
        );
        if self.swarm_present || (self.swarm && self.started) {
            push("surface-swarm", Some(Pane::Swarm), None, None);
        }
        push("surface-artifacts", Some(Pane::Artifacts), Some("A"), None);
        push("surface-side-chat", Some(Pane::SideChat), None, first);
        push(
            "surface-requests",
            Some(Pane::Requests),
            Some("R"),
            first.or((!self.requests).then_some(Requests)),
        );
        push("surface-computer", None, None, Some(Unsupported));
        if self.deck {
            push("surface-deck", Some(Pane::Deck), None, None);
        }
        if self.live {
            // Keep the native picker limited to working tools. The preview's
            // disabled page and device rows have no live panel behind them.
            items.retain(|item| item.tab.is_some_and(Pane::available_in_live));
        }
        items
    }
}

fn selection(items: &[Item], selected: Option<Pane>, key: &str) -> Option<Pane> {
    let entries = || items.iter().copied().filter_map(Item::available);
    match key {
        "home" => entries().next(),
        "end" => entries().next_back(),
        "down" => entries()
            .skip_while(|tab| Some(*tab) != selected)
            .nth(1)
            .or_else(|| entries().next()),
        "up" => entries()
            .rev()
            .skip_while(|tab| Some(*tab) != selected)
            .nth(1)
            .or_else(|| entries().next_back()),
        "enter" | "space" => selected.filter(|tab| entries().any(|item| item == *tab)),
        _ => items
            .iter()
            .find(|item| {
                item.key
                    .is_some_and(|letter| letter.eq_ignore_ascii_case(key))
            })
            .and_then(|item| item.available()),
    }
}

impl Surfaces {
    fn focused(&self, window: &Window) -> bool {
        self.focus.as_ref().is_some_and(|f| f.is_focused(window))
    }

    fn handle(&mut self, cx: &mut App) -> FocusHandle {
        self.focus.get_or_insert_with(|| cx.focus_handle()).clone()
    }

    fn select(&mut self, tab: Pane, items: &[Item]) {
        self.selected = Some(tab);
        if let Some((index, item)) = items
            .iter()
            .enumerate()
            .find(|(_, item)| item.available() == Some(tab))
        {
            self.scroll.scroll_to_item(item.position(index));
        }
    }
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn surface_selected(&self) -> Option<Pane> {
        if self.page == Page::Chat && (self.layout.tabs_menu || self.pane == Some(Pane::Surfaces)) {
            self.surfaces.selected
        } else {
            None
        }
    }

    fn surface_items(&self) -> Vec<Item> {
        let session = &self.sessions[self.active];
        let swarm_present = session.has_swarm();
        let swarm = self.demo || swarm_present || (self.live.is_some() && session.supports_swarm());
        Availability {
            project: !session.project.trim().is_empty(),
            started: !session.messages.is_empty(),
            live: self.live.is_some(),
            requests: self.host.is_some(),
            swarm,
            swarm_present,
            deck: self.demo && session.example_artifact() == Some(ExampleArtifact::RetentionDeck),
        }
        .items()
    }

    pub(crate) fn focus_surfaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.surface_items();
        self.surfaces.selected = items.iter().copied().find_map(Item::available);
        self.surfaces.scroll.set_offset(point(px(0.), px(0.)));
        self.surfaces.handle(cx).focus(window, cx);
        cx.notify();
    }

    fn choose_surface(&mut self, tab: Pane, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Chat
            || !self
                .surface_items()
                .iter()
                .any(|item| item.available() == Some(tab))
        {
            return;
        }
        self.focus.focus(window, cx);
        match tab {
            Pane::Board => {
                self.layout.tabs_menu = false;
                self.toggle_board(Some(true), window, cx);
            }
            Pane::Files if self.live.is_some() && self.sessions[self.active].project.is_empty() => {
                self.layout.tabs_menu = false;
                self.prompt_open_project(window, cx);
            }
            Pane::Requests => self.open_request_panel(window, cx),
            Pane::Terminal => {
                self.new_terminal_tab(cx);
                self.focus_terminal_pane(window, cx);
            }
            _ => self.activate_tab(tab, window, cx),
        }
    }

    pub(crate) fn surface_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let menu = self.layout.tabs_menu;
        let modifiers = event.keystroke.modifiers;
        if self.page != Page::Chat
            || self.overlay.is_some()
            || self.layout.drawer
            || (!menu && self.pane != Some(Pane::Surfaces))
            || !self.surfaces.focused(window)
            || modifiers.control
            || modifiers.platform
            || modifiers.alt
            || self.composer.is_composing(cx)
        {
            return false;
        }
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if menu {
                self.layout.tabs_menu = false;
                self.focus.focus(window, cx);
            } else {
                self.show_pane(None, cx);
                self.composer.focus(window, cx);
            }
        } else {
            let items = self.surface_items();
            let key = match key {
                "tab" if menu && modifiers.shift => "up",
                "tab" if menu => "down",
                other => other,
            };
            let Some(tab) = selection(&items, self.surfaces.selected, key) else {
                return false;
            };
            if matches!(key, "up" | "down" | "home" | "end") {
                self.surfaces.select(tab, &items);
            } else {
                self.choose_surface(tab, window, cx);
            }
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }

    pub(crate) fn render_surfaces(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let card_width = (width - 24.).clamp(1., 300.);
        let description = if t.zh {
            "会话旁边打开的东西都排在一排\n标签里，智能体打开的也在这里。"
        } else {
            "Everything open beside the session\nsits in one row of tabs. What the agent\nopens shows here too."
        };
        // Preserve access to every action on a short or zoomed-in window.
        let show_title = height >= 265.;
        let show_copy = height >= 370. && card_width >= 250.;
        let heading_height = if show_title { 76. } else { 0. }
            + if show_copy {
                if t.zh { 42. } else { 61. }
            } else {
                0.
            };
        let mut body = col()
            .size_full()
            .items_center()
            .justify_center()
            .overflow_hidden();
        if show_title {
            body = body
                .child(
                    row()
                        .justify_center()
                        .h(px(24.))
                        .mb(px(12.))
                        .flex_shrink_0()
                        .child(icon("SidebarRightIcon", 20., t.c("text-disabled"))),
                )
                .child(
                    div()
                        .text_size(px(t.ui))
                        .line_height(px(20.))
                        .text_color(t.c("text-primary"))
                        .font_weight(FontWeight::MEDIUM)
                        .child(t.tr("Open in the side panel", "在侧边面板里打开")),
                );
            if show_copy {
                body = body.child(
                    div()
                        .mt(px(4.))
                        .max_w(px(280.))
                        .text_center()
                        .text_color(t.c("text-tertiary"))
                        .text_size(px(12.5))
                        .line_height(px(19.))
                        .child(description),
                );
            }
            body = body.child(div().h(px(20.)).flex_shrink_0());
        }
        body.child(self.surface_list(
            false,
            card_width,
            (height - heading_height - 32.).max(1.),
            window,
            cx,
        ))
        .into_any_element()
    }

    pub(crate) fn surface_menu(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let width = width.min(viewport.width.as_f32() - 16.).clamp(1., 272.);
        let height = height.min(viewport.height.as_f32() - 96.).max(1.);
        let menu = self.surface_list(true, width, height, window, cx);
        div()
            .absolute()
            .left_0()
            .top(relative(1.))
            .child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopLeft)
                        .offset(point(px(0.), px(4.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(menu),
                )
                .with_priority(100),
            )
            .into_any_element()
    }

    fn surface_list(
        &mut self,
        menu: bool,
        width: f32,
        height: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let focus = self.surfaces.handle(cx);
        let focused = focus.is_focused(window);
        let items = self.surface_items();
        if !items
            .iter()
            .any(|item| item.available().is_some() && item.tab == self.surfaces.selected)
        {
            self.surfaces.selected = items.iter().copied().find_map(Item::available);
        }
        let id = if menu { "surface-menu" } else { "surface-list" };
        let ink = t.c("canvas-ink");
        let mut picker = col()
            .id(id)
            .role(Role::Menu)
            .aria_label(t.tr("Open in the side panel", "在侧边面板里打开"))
            .key_context("SurfacePicker")
            .track_focus(&focus)
            .tab_stop(true)
            .flex_shrink_0()
            .w(px(width))
            .max_h(px(height))
            .p(px(5.))
            .rounded(px(12.))
            .bg(t.c("popover"))
            .text_color(t.c("popover-foreground"))
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("border-subtle")).spread_radius(px(0.75)),
                BoxShadow::new(
                    px(0.),
                    px(12.),
                    ink.opacity(if t.dark { 0.50 } else { 0.16 }),
                )
                .blur_radius(px(14.))
                .spread_radius(px(-10.)),
                BoxShadow::new(
                    px(0.),
                    px(1.),
                    ink.opacity(if t.dark { 0.40 } else { 0.05 }),
                )
                .blur_radius(px(1.)),
            ])
            .text_size(px(t.ui))
            .line_height(px(18.))
            .track_scroll(&self.surfaces.scroll)
            .overflow_y_scroll()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.surfaces.handle(cx).focus(window, cx);
                    cx.stop_propagation();
                }),
            )
            .when(menu, |d| {
                d.occlude()
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                        if this.layout.tabs_menu {
                            this.layout.tabs_menu = false;
                            if this.surfaces.focused(window) {
                                this.focus.focus(window, cx);
                            }
                            // Consume the outside press during capture, before
                            // the + button can arm a click and reopen the menu.
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
            });
        for (index, item) in items.into_iter().enumerate() {
            let artifact = item.tab == Some(Pane::Deck);
            if index == 3 || artifact {
                picker = picker.child(
                    div()
                        .flex_shrink_0()
                        .my(px(5.))
                        .h(px(1.))
                        .when(menu, |d| d.mx(px(3.)))
                        .bg(t.c(if menu {
                            "border-subtle"
                        } else {
                            "border-default"
                        })),
                );
            }
            if artifact {
                picker = picker.child(
                    div()
                        .px(px(9.))
                        .pt(px(2.))
                        .pb(px(4.))
                        .flex_shrink_0()
                        .text_color(t.c("text-tertiary"))
                        .text_size(px(11.5))
                        .child(t.tr("Artifacts", "产物")),
                );
            }
            picker = picker.child(self.surface_row(item, menu, focused, cx));
        }
        picker.into_any_element()
    }

    fn surface_row(
        &self,
        item: Item,
        menu: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let tab = item.available();
        let off = item.off.map(|reason| reason.notice(t));
        let label = item.label(t);
        let selected = focused && tab.is_some() && self.surfaces.selected == tab;
        let opened = tab.is_some_and(|tab| {
            !matches!(tab, Pane::Terminal | Pane::Deck)
                && self.sessions[self.active].panel.tabs.contains(&tab)
        });
        let caption = off.or_else(|| opened.then_some(t.tr("Opened", "已打开")));
        let key = match tab {
            Some(Pane::SideChat) => self.settings.shortcuts.label("sideChat"),
            Some(Pane::Swarm) => self.settings.shortcuts.label("toggleSwarm"),
            _ => item.key.unwrap_or_default().to_owned(),
        };
        let swarm_live = if tab == Some(Pane::Swarm) {
            self.sessions[self.active]
                .host_info
                .swarm
                .as_ref()
                .map(|swarm| {
                    let active = swarm.active_count();
                    let badge = if active > 0 {
                        if t.zh {
                            Some(format!("{active} 活跃中"))
                        } else {
                            Some(format!("{active} active"))
                        }
                    } else if swarm.status == crate::session::SwarmStatus::Done {
                        Some(t.tr("Done", "已完成").to_owned())
                    } else {
                        None
                    };
                    (swarm.is_active(), badge)
                })
        } else {
            None
        };
        let accessible = caption.map_or_else(|| label.to_owned(), |s| format!("{label} · {s}"));
        let dim = off.is_some() && !menu;
        let mut button = test_target(row(), item.id)
            .id(item.id)
            .role(Role::MenuItem)
            .aria_label(accessible)
            .w_full()
            .flex_shrink_0()
            .h(px(if menu { 32. } else { 34. }))
            .px(px(if menu { 8. } else { 9. }))
            .gap(px(10.))
            .rounded(px(8.))
            .when(menu && off.is_some(), |d| d.opacity(0.4))
            .when(selected, |d| {
                let d = d.aria_active_descendant().bg(t.c(if menu {
                    "bg-selected"
                } else {
                    "bg-hover"
                }));
                if menu {
                    d
                } else {
                    d.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), t.c("focus-ring-color"))
                            .spread_radius(px(1.))
                            .inset(),
                    ])
                }
            })
            .child(icon(
                item.icon(),
                if menu { 15. } else { 16. },
                t.c("icon-default").opacity(if dim { 0.45 } else { 1. }),
            ))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(off.is_some(), |d| d.flex_shrink_0())
                    .when(dim, |d| d.opacity(0.45))
                    .child(label),
            )
            .when_some(swarm_live, |r, (is_live, badge)| {
                r.when(is_live, |r| {
                    r.child(
                        div()
                            .size(px(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(t.c("control-on")),
                    )
                })
                .when_some(badge, |r, text| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .text_color(if is_live {
                                t.c("control-on")
                            } else {
                                t.c("text-tertiary")
                            })
                            .child(text),
                    )
                })
            });
        if let Some(caption) = caption {
            button = button.child(
                div()
                    .ml_auto()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_size(px(12.))
                    .text_color(t.c("text-disabled"))
                    .child(caption),
            );
            if let Some(reason) = off {
                button = button.tooltip(move |window, cx| Tooltip::new(reason).build(window, cx));
            }
        } else if !key.is_empty() {
            button = button.aria_keyshortcuts(key.clone()).child(
                row()
                    .ml_auto()
                    .justify_center()
                    .flex_shrink_0()
                    .text_color(t.c("text-secondary"))
                    .text_size(px(if menu { 12. } else { 11.5 }))
                    .when(!menu, |d| {
                        d.min_w(px(19.))
                            .h(px(19.))
                            .rounded(px(5.))
                            .px(px(5.))
                            .bg(t.c("bg-selected"))
                    })
                    .child(key),
            );
        }
        if let Some(tab) = tab {
            button = button
                .cursor_pointer()
                .hover(|s| s.bg(t.c(if menu { "bg-selected" } else { "bg-hover" })))
                .on_mouse_move(cx.listener(move |this, _, window, cx| {
                    if this.surfaces.focused(window) && this.surfaces.selected != Some(tab) {
                        this.surfaces.selected = Some(tab);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.choose_surface(tab, window, cx);
                }));
        }
        button.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: Availability = Availability {
        project: false,
        started: false,
        live: false,
        requests: false,
        swarm: false,
        swarm_present: false,
        deck: false,
    };

    #[test]
    fn live_picker_supports_session_tools_after_the_first_message() {
        let items = Availability {
            live: true,
            project: true,
            started: true,
            requests: true,
            ..EMPTY
        }
        .items();
        for tab in [Pane::SideChat, Pane::Requests] {
            let item = items.iter().find(|i| i.tab == Some(tab)).unwrap();
            assert_eq!(item.off, None);
            assert_eq!(selection(&items, Some(tab), "enter"), Some(tab));
        }
        assert_eq!(selection(&items, None, "r"), Some(Pane::Requests));
        assert!(items.iter().all(|item| item.tab.is_some()));
        assert_eq!(selection(&items, None, "a"), Some(Pane::Artifacts));
        assert_eq!(selection(&items, None, "A"), Some(Pane::Artifacts));
        assert!(Pane::Artifacts.available_in_live());
        assert!(Pane::Swarm.available_in_live());
        assert!(!Pane::Diff.available_in_live());
        assert!(!Pane::Deck.available_in_live());
        let draft = Availability {
            live: true,
            requests: true,
            ..EMPTY
        }
        .items();
        for tab in [Pane::SideChat, Pane::Requests] {
            assert_eq!(selection(&draft, Some(tab), "enter"), None);
        }
        assert_eq!(selection(&draft, None, "home"), Some(Pane::Files));
        assert_eq!(selection(&draft, None, "a"), Some(Pane::Artifacts));
        assert_eq!(selection(&draft, None, "end"), Some(Pane::Artifacts));
        assert!(draft.iter().any(|item| item.id == "surface-open-project"));
        assert!(!items.iter().any(|item| item.id == "surface-open-project"));
        assert_eq!(selection(&items, None, "f"), Some(Pane::Files));
    }

    #[test]
    fn an_empty_session_always_has_one_keyboard_destination() {
        let items = EMPTY.items();
        let only = Some(Pane::Artifacts);
        assert_eq!(selection(&items, None, "home"), only);
        for key in ["a", "A", "up", "down", "enter", "end"] {
            assert_eq!(selection(&items, only, key), only);
        }
        for key in ["t", "p", "d", "f", "g", "b", "r", "c"] {
            assert_eq!(selection(&items, only, key), None);
        }
        assert_eq!(selection(&items, Some(Pane::Terminal), "enter"), None);
    }

    #[test]
    fn selecting_a_project_enables_project_tools_before_the_first_message() {
        let items = Availability {
            project: true,
            requests: true,
            ..EMPTY
        }
        .items();
        assert_eq!(selection(&items, None, "home"), Some(Pane::Terminal));
        for (key, tab) in [
            ("T", Pane::Terminal),
            ("f", Pane::Files),
            ("G", Pane::Git),
            ("b", Pane::Board),
        ] {
            assert_eq!(selection(&items, None, key), Some(tab));
        }
        assert_eq!(selection(&items, None, "r"), None);
        assert_eq!(
            selection(&items, Some(Pane::Terminal), "down"),
            Some(Pane::Files)
        );
        assert_eq!(
            selection(&items, Some(Pane::Terminal), "up"),
            Some(Pane::Artifacts)
        );
        assert_eq!(
            selection(&items, Some(Pane::Artifacts), "down"),
            Some(Pane::Terminal)
        );
    }

    #[test]
    fn only_the_host_offers_requests_and_only_the_demo_offers_extra_rows() {
        let live = Availability {
            started: true,
            requests: true,
            ..EMPTY
        }
        .items();
        let tabs = |items: &[Item]| {
            items
                .iter()
                .copied()
                .filter_map(Item::available)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            tabs(&live),
            [Pane::Board, Pane::Artifacts, Pane::SideChat, Pane::Requests]
        );
        assert_eq!(selection(&live, None, "r"), Some(Pane::Requests));
        let demo = Availability {
            started: true,
            swarm: true,
            deck: true,
            ..EMPTY
        }
        .items();
        assert_eq!(
            tabs(&demo),
            [
                Pane::Board,
                Pane::Swarm,
                Pane::Artifacts,
                Pane::SideChat,
                Pane::Deck
            ]
        );
        assert_eq!(selection(&demo, None, "r"), None);
        assert_eq!(selection(&demo, None, "end"), Some(Pane::Deck));
        assert_eq!(
            demo.last().unwrap().position(demo.len() - 1),
            demo.len() + 2
        );
    }

    #[test]
    fn live_picker_shows_swarm_only_when_active_or_supported() {
        let unsupported = Availability {
            live: true,
            project: true,
            started: true,
            requests: true,
            ..EMPTY
        }
        .items();
        assert!(!unsupported.iter().any(|i| i.tab == Some(Pane::Swarm)));

        let supported_draft = Availability {
            live: true,
            swarm: true,
            ..EMPTY
        }
        .items();
        assert!(!supported_draft.iter().any(|i| i.tab == Some(Pane::Swarm)));

        let supported_started = Availability {
            live: true,
            started: true,
            swarm: true,
            ..EMPTY
        }
        .items();
        let item = supported_started
            .iter()
            .find(|i| i.tab == Some(Pane::Swarm))
            .unwrap();
        assert_eq!(item.off, None);
        assert_eq!(
            selection(&supported_started, Some(Pane::Swarm), "enter"),
            Some(Pane::Swarm)
        );

        let present_before_messages = Availability {
            live: true,
            swarm: true,
            swarm_present: true,
            ..EMPTY
        }
        .items();
        assert!(
            present_before_messages
                .iter()
                .any(|i| i.tab == Some(Pane::Swarm) && i.off.is_none())
        );
    }
}
