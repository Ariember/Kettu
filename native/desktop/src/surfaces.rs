//! The empty side panel and its + menu share the same available actions.
//! A disabled row is still visible, but is not a keyboard destination.

use crate::{
    Page, Pane, Workbench,
    session::ExampleArtifact,
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    Anchor, AnyElement, App, BoxShadow, Context, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, Role, ScrollHandle, SharedString, Window, anchored, deferred, div, point,
    prelude::*, px, relative,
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
    remote: bool,
    browser: bool,
    board_floating: bool,
    computer: bool,
    requests: bool,
    swarm: bool,
    swarm_present: bool,
    deck: bool,
}

impl Pane {
    pub(crate) fn available_in_remote(self) -> bool {
        matches!(
            self,
            Self::Surfaces
                | Self::Terminal
                | Self::Files
                | Self::Git
                | Self::Diff
                | Self::SideChat
                | Self::Requests
                | Self::Plugin
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unavailable {
    Project,
    FirstMessage,
    Unsupported,
    Requests,
    Computer,
}

impl Unavailable {
    fn notice(self, t: Theme) -> &'static str {
        match self {
            Self::Project => t.tr("Choose a project first", "请先选择项目"),
            Self::FirstMessage => t.tr("After the first message", "发出第一条消息后"),
            Self::Unsupported => t.tr("Currently unavailable", "当前不可用"),
            Self::Requests => t.tr("Not given by this agent", "此智能体不提供"),
            Self::Computer => t.tr("While an agent uses it", "智能体用电脑时"),
        }
    }
}

#[derive(Clone, Copy)]
struct Item {
    id: &'static str,
    tab: Pane,
    key: Option<&'static str>,
    off: Option<Unavailable>,
}

impl Item {
    fn available(self) -> Option<Pane> {
        self.off.is_none().then_some(self.tab)
    }

    fn label(self, t: Theme) -> &'static str {
        if self.id == "surface-open-project" {
            return t.tr("Open project…", "打开项目…");
        }
        match self.tab {
            Pane::Browser => t.tr("Page", "网页"),
            tab => tab.label(t),
        }
    }
}

fn has_divider_before(items: &[Item], index: usize) -> bool {
    items
        .get(index)
        .is_some_and(|item| matches!(item.tab, Pane::Files | Pane::Deck))
}

// The scroll handle addresses direct children, including group dividers
// and the heading above the deck entry.
fn child_index(items: &[Item], target: usize) -> usize {
    let mut pos = 0;
    for i in 0..=target {
        if has_divider_before(items, i) {
            pos += 1;
        }
        if items[i].tab == Pane::Deck {
            pos += 1;
        }
        if i < target {
            pos += 1;
        }
    }
    pos
}

impl Availability {
    fn items(self) -> Vec<Item> {
        use Unavailable::*;
        let project = (!self.project).then_some(Project);
        let first = (!self.started).then_some(FirstMessage);
        let mut items = Vec::with_capacity(12);
        let mut push = |id, tab, key, off| items.push(Item { id, tab, key, off });
        push("surface-terminal", Pane::Terminal, Some("T"), project);
        if self.browser {
            push("surface-browser", Pane::Browser, Some("P"), None);
        }
        let devices_off = if self.live && !self.remote {
            first
        } else {
            first.or(Some(Unsupported))
        };
        push("surface-devices", Pane::Devices, Some("D"), devices_off);
        if self.live && !self.remote && !self.project {
            push("surface-open-project", Pane::Files, Some("F"), None);
        } else {
            push("surface-files", Pane::Files, Some("F"), project);
        }
        push("surface-git", Pane::Git, Some("G"), project);
        if !self.board_floating {
            push(
                "surface-board",
                Pane::Board,
                Some("B"),
                (!self.started && !self.project).then_some(Project),
            );
        }
        if self.swarm_present || (self.swarm && self.started) {
            push("surface-swarm", Pane::Swarm, None, None);
        }
        push("surface-artifacts", Pane::Artifacts, Some("A"), None);
        push("surface-side-chat", Pane::SideChat, None, first);
        push(
            "surface-requests",
            Pane::Requests,
            Some("R"),
            first.or((!self.requests).then_some(Requests)),
        );
        push(
            "surface-computer",
            Pane::Computer,
            Some("C"),
            (!self.computer).then_some(Computer),
        );
        if self.deck {
            push("surface-deck", Pane::Deck, None, None);
        }
        if self.remote {
            items.retain(|item| item.tab.available_in_remote());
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
        if let Some(index) = items.iter().position(|item| item.available() == Some(tab)) {
            self.scroll.scroll_to_item(child_index(items, index));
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
        let live = self.live.is_some();
        let remote = live && self.is_remote_workspace();
        let swarm_present = !remote && session.has_swarm();
        let swarm = self.demo || swarm_present || (live && !remote && session.supports_swarm());
        let deck = if live {
            !remote && self.live_deck_available()
        } else {
            self.demo && session.example_artifact() == Some(ExampleArtifact::RetentionDeck)
        };
        Availability {
            project: !session.project.trim().is_empty(),
            started: !session.messages.is_empty(),
            live,
            remote,
            #[cfg(windows)]
            browser: self.builtin_browser_available(self.active),
            #[cfg(not(windows))]
            browser: false,
            board_floating: self.board_uses_floating(self.active)
                || (session.is_draft()
                    && !session.project.trim().is_empty()
                    && self.settings.board_placement_floating),
            computer: self.computer_hold_shown_inline(),
            requests: self.host.is_some(),
            swarm,
            swarm_present,
            deck,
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
            Pane::Files
                if self.live.is_some()
                    && !self.is_remote_workspace()
                    && self.sessions[self.active].project.is_empty() =>
            {
                self.layout.tabs_menu = false;
                self.prompt_open_project(window, cx);
            }
            Pane::Requests => self.open_request_panel(window, cx),
            #[cfg(windows)]
            Pane::Browser => {
                self.activate_tab(tab, window, cx);
                self.open_builtin_page(cx);
            }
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
            || crate::keys::is_ime_preedit(&event.keystroke)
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
                        .when(!t.zh, |d| d.font_weight(FontWeight::MEDIUM))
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
        if self.live.is_some() && !self.is_remote_workspace() {
            self.ensure_live_artifacts_loaded(cx);
        }
        if self.live.is_some() {
            self.ensure_market_views_surfaces_loaded(cx);
        }
        let focus = self.surfaces.handle(cx);
        let focused = focus.is_focused(window) && (menu || window.last_input_was_keyboard());
        let items = self.surface_items();
        if !items
            .iter()
            .any(|item| item.available().is_some() && Some(item.tab) == self.surfaces.selected)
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
            .text_color(t.c(if menu {
                "popover-foreground"
            } else {
                "text-tertiary"
            }))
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
        for (index, &item) in items.iter().enumerate() {
            let artifact = item.tab == Pane::Deck;
            if has_divider_before(&items, index) {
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
        if self.live.is_some() {
            let plugin_panes = self.plugin_pane_candidates();
            if !plugin_panes.is_empty() {
                picker = picker
                    .child(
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
                    )
                    .child(
                        div()
                            .px(px(9.))
                            .pt(px(2.))
                            .pb(px(4.))
                            .flex_shrink_0()
                            .text_color(t.c("text-tertiary"))
                            .text_size(px(11.5))
                            .child(t.tr("Plugin panels", "插件面板")),
                    );
                for (p_idx, cand) in plugin_panes.into_iter().enumerate() {
                    let opened = self.sessions[self.active]
                        .panel
                        .has_plugin_pane(&cand.plugin_id, &cand.view_id);
                    let pid = cand.plugin_id.clone();
                    let vid = cand.view_id.clone();
                    let caption: SharedString = if opened {
                        t.tr("Opened", "已打开").into()
                    } else {
                        cand.plugin_title.clone().into()
                    };
                    let row_id = SharedString::from(format!(
                        "surface-plugin-{}-{}-{}",
                        if menu { "m" } else { "p" },
                        p_idx,
                        cand.view_id
                    ));
                    picker = picker.child(
                        row()
                            .id(row_id)
                            .role(Role::MenuItem)
                            .aria_label(format!("{} · {}", cand.view_title, caption))
                            .w_full()
                            .flex_shrink_0()
                            .h(px(if menu { 32. } else { 34. }))
                            .px(px(if menu { 8. } else { 9. }))
                            .gap(px(10.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.layout.tabs_menu = false;
                                this.open_plugin_side_pane(
                                    pid.clone(),
                                    vid.clone(),
                                    std::collections::BTreeMap::new(),
                                    window,
                                    cx,
                                );
                            }))
                            .child(icon(
                                cand.icon_glyph,
                                if menu { 15. } else { 16. },
                                t.c("icon-default"),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.c("text-primary"))
                                    .child(cand.view_title),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(92.))
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(caption),
                            ),
                    );
                }
            }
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
        let label: SharedString = if item.tab == Pane::Deck && self.live.is_some() {
            self.live_deck_label()
        } else {
            item.label(t).into()
        };
        let selected = focused && tab.is_some() && self.surfaces.selected == tab;
        let opened = tab.is_some_and(|tab| {
            !matches!(tab, Pane::Terminal | Pane::Browser | Pane::Deck)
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
        let accessible = caption.map_or_else(|| label.to_string(), |s| format!("{label} · {s}"));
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
                item.tab.icon(),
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
                    .text_color(t.c(if menu || t.dark {
                        "text-secondary"
                    } else {
                        "text-disabled"
                    }))
                    .text_size(px(12.))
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
        remote: false,
        browser: false,
        board_floating: false,
        computer: false,
        requests: false,
        swarm: false,
        swarm_present: false,
        deck: false,
    };

    #[test]
    fn local_draft_groups_project_tools_and_skips_inactive_rows() {
        let items = Availability {
            live: true,
            project: true,
            browser: true,
            board_floating: true,
            ..EMPTY
        }
        .items();
        assert_eq!(
            items.iter().map(|item| item.tab).collect::<Vec<_>>(),
            [
                Pane::Terminal,
                Pane::Browser,
                Pane::Devices,
                Pane::Files,
                Pane::Git,
                Pane::Artifacts,
                Pane::SideChat,
                Pane::Requests,
                Pane::Computer,
            ]
        );
        assert_eq!(items[2].off, Some(Unavailable::FirstMessage));
        assert_eq!(items[6].off, Some(Unavailable::FirstMessage));
        assert_eq!(items[7].off, Some(Unavailable::FirstMessage));
        assert_eq!(items[8].off, Some(Unavailable::Computer));
        assert_eq!(child_index(&items, 2), 2);
        assert_eq!(child_index(&items, 3), 4);
        for key in ["p", "P"] {
            assert_eq!(selection(&items, None, key), Some(Pane::Browser));
        }
        assert_eq!(
            selection(&items, Some(Pane::Browser), "down"),
            Some(Pane::Files)
        );
        for key in ["d", "b", "r", "c"] {
            assert_eq!(selection(&items, None, key), None);
        }
    }

    #[test]
    fn live_picker_supports_session_tools_after_the_first_message() {
        let items = Availability {
            live: true,
            browser: true,
            computer: true,
            project: true,
            started: true,
            requests: true,
            ..EMPTY
        }
        .items();
        for tab in [Pane::Browser, Pane::Devices, Pane::SideChat, Pane::Requests] {
            let item = items.iter().find(|i| i.tab == tab).unwrap();
            assert_eq!(item.off, None);
            assert_eq!(selection(&items, Some(tab), "enter"), Some(tab));
        }
        assert_eq!(selection(&items, None, "d"), Some(Pane::Devices));
        assert_eq!(selection(&items, None, "r"), Some(Pane::Requests));
        assert_eq!(selection(&items, None, "c"), Some(Pane::Computer));
        assert_eq!(selection(&items, None, "a"), Some(Pane::Artifacts));
        assert_eq!(selection(&items, None, "A"), Some(Pane::Artifacts));
        assert!(!items.iter().any(|item| item.tab == Pane::Diff));
        assert!(!items.iter().any(|item| item.tab == Pane::Deck));
        let with_deck = Availability {
            live: true,
            project: true,
            started: true,
            requests: true,
            deck: true,
            ..EMPTY
        }
        .items();
        assert!(
            with_deck
                .iter()
                .any(|item| item.id == "surface-deck" && item.available() == Some(Pane::Deck))
        );
        assert_eq!(selection(&with_deck, None, "end"), Some(Pane::Deck));
        assert_eq!(
            selection(&with_deck, Some(Pane::Deck), "enter"),
            Some(Pane::Deck)
        );
        assert!(!with_deck.iter().any(|item| item.tab == Pane::Diff));
        let draft = Availability {
            live: true,
            browser: true,
            requests: true,
            ..EMPTY
        }
        .items();
        for tab in [
            Pane::Devices,
            Pane::SideChat,
            Pane::Requests,
            Pane::Computer,
        ] {
            assert_eq!(selection(&draft, Some(tab), "enter"), None);
        }
        assert_eq!(selection(&draft, None, "d"), None);
        assert!(
            draft.iter().any(
                |item| item.tab == Pane::Devices && item.off == Some(Unavailable::FirstMessage)
            )
        );
        assert_eq!(selection(&draft, None, "home"), Some(Pane::Browser));
        assert_eq!(selection(&draft, None, "f"), Some(Pane::Files));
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
        assert_eq!(selection(&demo, None, "d"), None);
        assert_eq!(selection(&demo, None, "r"), None);
        assert_eq!(selection(&demo, None, "end"), Some(Pane::Deck));
        assert!(demo.iter().all(|item| item.id != "surface-browser"));
        assert_eq!(demo[2].tab, Pane::Files);
        assert_eq!(child_index(&demo, 2), 3);
        assert_eq!(child_index(&demo, demo.len() - 1), demo.len() + 2);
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
        assert!(!unsupported.iter().any(|i| i.tab == Pane::Swarm));

        let supported_draft = Availability {
            live: true,
            swarm: true,
            ..EMPTY
        }
        .items();
        assert!(!supported_draft.iter().any(|i| i.tab == Pane::Swarm));

        let supported_started = Availability {
            live: true,
            started: true,
            swarm: true,
            ..EMPTY
        }
        .items();
        let item = supported_started
            .iter()
            .find(|i| i.tab == Pane::Swarm)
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
                .any(|i| i.tab == Pane::Swarm && i.off.is_none())
        );
    }

    #[test]
    fn remote_live_picker_keeps_remote_port_tools_and_disables_local_resources() {
        for pane in [
            Pane::Surfaces,
            Pane::Terminal,
            Pane::Files,
            Pane::Git,
            Pane::Diff,
            Pane::SideChat,
            Pane::Requests,
        ] {
            assert!(pane.available_in_remote(), "{pane:?} should work in remote");
        }
        for pane in [
            Pane::Board,
            Pane::Browser,
            Pane::Computer,
            Pane::Swarm,
            Pane::Artifacts,
            Pane::Deck,
            Pane::Devices,
        ] {
            assert!(
                !pane.available_in_remote(),
                "{pane:?} must be disabled in remote"
            );
        }

        let remote_ready = Availability {
            live: true,
            remote: true,
            browser: true,
            board_floating: false,
            computer: true,
            project: true,
            started: true,
            requests: true,
            swarm: true,
            swarm_present: true,
            deck: true,
        }
        .items();
        let tabs: Vec<_> = remote_ready.iter().map(|i| i.tab).collect();
        assert_eq!(
            tabs,
            vec![
                Pane::Terminal,
                Pane::Files,
                Pane::Git,
                Pane::SideChat,
                Pane::Requests
            ]
        );
        assert_eq!(selection(&remote_ready, None, "t"), Some(Pane::Terminal));
        assert_eq!(selection(&remote_ready, None, "f"), Some(Pane::Files));
        assert_eq!(selection(&remote_ready, None, "g"), Some(Pane::Git));
        assert_eq!(selection(&remote_ready, None, "r"), Some(Pane::Requests));
        assert_eq!(selection(&remote_ready, None, "d"), None);
        assert_eq!(selection(&remote_ready, None, "b"), None);
        assert_eq!(selection(&remote_ready, None, "a"), None);
        assert!(!remote_ready.iter().any(|i| i.tab == Pane::Devices));
        assert!(!remote_ready.iter().any(|i| i.tab == Pane::Deck));
        assert!(!remote_ready.iter().any(|i| i.tab == Pane::Diff));
        assert_eq!(selection(&remote_ready, None, "home"), Some(Pane::Terminal));
        assert_eq!(selection(&remote_ready, None, "end"), Some(Pane::Requests));
        assert_eq!(child_index(&remote_ready, 0), 0);
        assert_eq!(remote_ready[1].tab, Pane::Files);
        assert_eq!(child_index(&remote_ready, 1), 2);
        assert_eq!(child_index(&remote_ready, 2), 3);
        assert_eq!(child_index(&remote_ready, 3), 4);
        assert_eq!(child_index(&remote_ready, 4), 5);

        let remote_draft = Availability {
            live: true,
            remote: true,
            requests: true,
            ..EMPTY
        }
        .items();
        assert!(!remote_draft.iter().any(|i| i.id == "surface-open-project"));
        assert!(remote_draft.iter().all(|i| i.available().is_none()));
        assert_eq!(selection(&remote_draft, None, "t"), None);
        assert_eq!(selection(&remote_draft, None, "home"), None);
    }
}
