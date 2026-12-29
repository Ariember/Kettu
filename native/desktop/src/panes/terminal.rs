mod input;
mod live;
mod selection;

use super::{
    SessionCtx,
    data::ProjectData,
    widgets::{MONO_FONT, file_name, icon_tool_btn, is_double_click, isolation_badge, pane_btn},
};
use crate::{
    Workbench,
    keys::matches_binding,
    shell::terminal_dock::dock_actions,
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, Entity, Focusable as _, FontWeight,
    KeyDownEvent, MouseButton, SharedString, Stateful, Subscription, Window, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _, Size,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum TermSide {
    Left,
    Right,
}

fn in_bottom_sheet(this: &Workbench) -> bool {
    // The closing sheet still draws its tab strip after the open flag clears.
    this.page == crate::Page::Chat
        && this.pane != Some(crate::Pane::Terminal)
        && this.terminal_in_bottom()
}

fn strip_height(t: Theme, docked: bool) -> f32 {
    let height = if docked { 38. } else { 34. };
    (height * t.ui_scale()).round().max(28.)
}

fn tab_strip(t: Theme, docked: bool) -> Div {
    test_target(row(), "terminal-strip")
        .flex_none()
        .w_full()
        .h(px(strip_height(t, docked)))
        .px(px(if docked { 10. } else { 6. }))
        .gap(px(if docked { 2. } else { 4. }))
        .bg(t.c("bg-app"))
        .when(!docked, |strip| {
            strip.border_b_1().border_color(t.c("border-subtle"))
        })
}

fn terminal_tab(
    id: impl Into<gpui::ElementId>,
    name: &str,
    visible: bool,
    focused: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Tab)
        .aria_label(name.to_owned())
        .aria_selected(visible)
        .focusable()
        .tab_stop(focused)
        .focus_visible(|s| s.bg(t.c("control-on-tint")))
        .group("terminal-tab")
        .relative()
        .flex_none()
        .h(px((28. * t.ui_scale()).round().max(22.)))
        .max_w(px(180. * t.ui_scale()))
        .gap(px(6.))
        .pl(px(9.))
        .pr(px(24.))
        .rounded(px(crate::settings::themes::radius("tab-radius", 8.)))
        .cursor_pointer()
        .text_size(px(t.ui))
        .line_height(px(20. * t.ui_scale()))
        .text_color(t.c(if visible {
            "pane-tab-ink-active"
        } else {
            "pane-tab-ink"
        }))
        .when(visible, |tab| {
            tab.bg(t.c("tab-active-bg"))
                .font_weight(crate::ui::text_medium(name))
        })
        .when(!visible, |tab| {
            tab.hover(|s| {
                s.bg(t.c("pane-tab-hover"))
                    .text_color(t.c("pane-tab-ink-active"))
            })
        })
}

fn terminal_close(
    id: impl Into<gpui::ElementId>,
    label: String,
    visible: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(visible)
        .absolute()
        .right(px(4.))
        .top(px(((28. * t.ui_scale()).round().max(22.) - 18.) * 0.5))
        .size(px(18.))
        .justify_center()
        .rounded(px(5.))
        .opacity(if visible { 0.54 } else { 0. })
        .group_hover("terminal-tab", |s| s.opacity(1.))
        .focus_visible(|s| s.opacity(1.).bg(t.c("control-on-tint")))
        .hover(|s| s.bg(t.c("pane-tab-x-hover")))
        .child(icon("Cancel01Icon", 11., t.c("text-tertiary")))
}

#[derive(Clone)]
struct TerminalTab {
    id: usize,
    name: String,
    cwd: String,
    linked_session: bool,
}

pub(super) struct ProjectTerminalUi {
    tabs: Vec<TerminalTab>,
    next_id: usize,
    active_id: Option<usize>,
    split_id: Option<usize>,
    focused_side: TermSide,
    renaming_id: Option<usize>,
    folder_menu_open: bool,
    search_open: bool,
    search_case_sensitive: bool,
    search_whole_word: bool,
    search_cursor: usize,
    rename_input: Option<Entity<InputState>>,
    search_input: Option<Entity<InputState>>,
    prompt_input: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
}

#[derive(Default)]
pub(super) struct TerminalPaneState {
    pub(super) per_project: Vec<ProjectTerminalUi>,
    selection: Option<selection::OutputSelection>,
}

impl TerminalPaneState {
    fn build_project_ui(data: &ProjectData) -> ProjectTerminalUi {
        let mut tabs = Vec::new();
        let mut next_id = 1;
        for seed in &data.initial_terminals {
            tabs.push(TerminalTab {
                id: next_id,
                name: seed.name.clone(),
                cwd: seed.cwd.clone(),
                linked_session: seed.linked_session,
            });
            next_id += 1;
        }
        let active_id = tabs.first().map(|t| t.id);
        ProjectTerminalUi {
            tabs,
            next_id,
            active_id,
            split_id: None,
            focused_side: TermSide::Left,
            renaming_id: None,
            folder_menu_open: false,
            search_open: false,
            search_case_sensitive: false,
            search_whole_word: false,
            search_cursor: 0,
            rename_input: None,
            search_input: None,
            prompt_input: None,
            subscriptions: Vec::new(),
        }
    }

    pub(super) fn push_project(&mut self, data: &ProjectData) {
        self.per_project.push(Self::build_project_ui(data));
    }

    pub(super) fn reset_project(&mut self, idx: usize, data: &ProjectData) {
        self.selection = None;
        if let Some(slot) = self.per_project.get_mut(idx) {
            *slot = Self::build_project_ui(data);
        }
    }
}

impl ProjectTerminalUi {
    fn focused_tab(&self) -> Option<usize> {
        match (self.split_id, self.focused_side) {
            (Some(right), TermSide::Right) => Some(right),
            _ => self.active_id,
        }
    }

    fn close_focused(&mut self) -> bool {
        if let Some(id) = self.focused_tab() {
            close_terminal_tab(self, id);
        }
        // Closing the final terminal also dismisses its outer surface.
        !self.tabs.is_empty()
    }
}

fn ensure_terminal_inputs(
    this: &mut Workbench,
    proj_idx: usize,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let t = this.theme;

    if this.panes.terminal.per_project[proj_idx]
        .rename_input
        .is_none()
    {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("Terminal name", "终端名称")));
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this: &mut Workbench, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing()
                {
                    commit_tab_rename(this, proj_idx, cx);
                }
            },
        );
        let ui = &mut this.panes.terminal.per_project[proj_idx];
        ui.rename_input = Some(input);
        ui.subscriptions.push(sub);
    }

    if this.panes.terminal.per_project[proj_idx]
        .search_input
        .is_none()
    {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t.tr("Find…", "查找…")));
        let sub = cx.subscribe(
            &input,
            move |this: &mut Workbench, state, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.panes.terminal.per_project[proj_idx].search_cursor = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } if !state.read(cx).is_composing() => {
                    let ui = &mut this.panes.terminal.per_project[proj_idx];
                    if *shift {
                        ui.search_cursor = ui.search_cursor.wrapping_sub(1);
                    } else {
                        ui.search_cursor = ui.search_cursor.wrapping_add(1);
                    }
                    cx.notify();
                }
                _ => {}
            },
        );
        let ui = &mut this.panes.terminal.per_project[proj_idx];
        ui.search_input = Some(input);
        ui.subscriptions.push(sub);
    }

    if this.panes.terminal.per_project[proj_idx]
        .prompt_input
        .is_none()
    {
        let placeholder = t.tr(
            "Isolated preview — shell execution is disabled…",
            "隔离预览模式 — 未连接终端宿主，输入命令不会执行…",
        );
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this: &mut Workbench, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing()
                {
                    let typed = state.read(cx).value().trim().to_string();
                    if !typed.is_empty() {
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                        this.notice(
                            this.theme.tr(
                                "Isolated preview: no PTY shell process is connected, so commands are not executed.",
                                "隔离预览模式：未连接终端宿主，不会执行任何 Shell 命令。",
                            ),
                            cx,
                        );
                    }
                }
            },
        );
        let ui = &mut this.panes.terminal.per_project[proj_idx];
        ui.prompt_input = Some(input);
        ui.subscriptions.push(sub);
    }
}

fn commit_tab_rename(this: &mut Workbench, proj_idx: usize, cx: &mut Context<Workbench>) {
    let ui = &mut this.panes.terminal.per_project[proj_idx];
    let Some(target_id) = ui.renaming_id.take() else {
        return;
    };
    let next_name = ui
        .rename_input
        .as_ref()
        .map(|inp| inp.read(cx).value().trim().to_string())
        .unwrap_or_default();
    if !next_name.is_empty()
        && let Some(tab) = ui.tabs.iter_mut().find(|t| t.id == target_id)
    {
        tab.name = next_name;
    }
    cx.notify();
}

impl Workbench {
    pub(crate) fn render_bot_terminal_pane(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let project = self.terminal_project_index().unwrap_or(usize::MAX);
        live::render(self, project, width, height, window, cx)
    }

    fn terminal_project_index(&self) -> Option<usize> {
        let session = self.sessions.get(self.terminal_row()?)?;
        let key = if self.live.is_some() {
            session.workspace_folder().unwrap_or("")
        } else {
            session.project.trim()
        };
        self.panes.projects.iter().position(|p| p.key == key)
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn terminal_tab_state(&self) -> (usize, Option<&str>) {
        let Some(index) = self.terminal_project_index() else {
            return (0, None);
        };
        let ui = &self.panes.terminal.per_project[index];
        let focused = ui
            .focused_tab()
            .and_then(|id| ui.tabs.iter().find(|t| t.id == id));
        (ui.tabs.len(), focused.map(|t| t.name.as_str()))
    }

    pub(crate) fn terminal_inner_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        if self.live.is_some() {
            return self.current_terminal_panel().is_some_and(|panel| {
                panel.any_tab_focused(window)
                    || panel.rename_focused(window, cx)
                    || panel.search_focused(window, cx)
            });
        }
        let Some(proj_idx) = self.terminal_project_index() else {
            return false;
        };
        let ui = &self.panes.terminal.per_project[proj_idx];
        ui.prompt_input
            .as_ref()
            .is_some_and(|inp| inp.read(cx).focus_handle(cx).is_focused(window))
            || ui
                .search_input
                .as_ref()
                .is_some_and(|inp| inp.read(cx).focus_handle(cx).is_focused(window))
            || ui
                .rename_input
                .as_ref()
                .is_some_and(|inp| inp.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(crate) fn terminal_find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.terminal_visible()
            || self.overlay.is_some()
            || self.layout.drawer
            || self.layout.tabs_menu
            || self.sidebar.has_popup()
            || self.sidebar.peek.visible()
            || self.composer.is_composing(cx)
        {
            return false;
        }
        let handled = if self.live.is_some() {
            self.live_terminal_find_key(event, window, cx)
        } else {
            self.demo_terminal_find_key(event, window, cx)
        };
        if handled {
            window.prevent_default();
            cx.stop_propagation();
        }
        handled
    }

    fn demo_terminal_find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let stroke = &event.keystroke;
        let is_mod_find = matches_binding(stroke, "Mod+F");
        let is_shift_find = !cfg!(target_os = "macos") && matches_binding(stroke, "Ctrl+Shift+F");
        let is_find = is_mod_find || is_shift_find;
        let is_esc = matches_binding(stroke, "Esc");
        let is_next = matches_binding(stroke, "F3")
            || (cfg!(target_os = "macos") && matches_binding(stroke, "Mod+G"));
        let is_prev = matches_binding(stroke, "Shift+F3")
            || (cfg!(target_os = "macos") && matches_binding(stroke, "Mod+Shift+G"));
        if !is_find && !is_esc && !is_next && !is_prev {
            return false;
        }
        let Some(proj_idx) = self.terminal_project_index() else {
            return false;
        };
        let in_bottom = self.terminal_bottom_open();
        let bottom_active = !in_bottom
            || self.layout.bottom_terminal_used
            || self.bottom_terminal_has_focus(window, cx);
        let ui = &self.panes.terminal.per_project[proj_idx];
        if ui.search_open {
            if !is_shift_find && !bottom_active {
                return false;
            }
            if ui
                .search_input
                .as_ref()
                .is_some_and(|inp| inp.read(cx).is_composing())
            {
                return false;
            }
            if is_esc {
                let prompt = self.panes.terminal.per_project[proj_idx]
                    .prompt_input
                    .clone();
                self.panes.terminal.per_project[proj_idx].search_open = false;
                if let Some(prompt) = prompt {
                    prompt.update(cx, |s, cx| s.focus(window, cx));
                } else {
                    self.focus_terminal_fallback(window, cx);
                }
                cx.notify();
                return true;
            }
            if is_find {
                if let Some(inp) = self.panes.terminal.per_project[proj_idx]
                    .search_input
                    .clone()
                {
                    inp.update(cx, |s, cx| {
                        s.focus(window, cx);
                        if !s.is_composing() {
                            s.select_all(window, cx);
                        }
                    });
                }
                cx.notify();
                return true;
            }
            if is_next || is_prev {
                let ui = &mut self.panes.terminal.per_project[proj_idx];
                if is_next {
                    ui.search_cursor = ui.search_cursor.wrapping_add(1);
                } else {
                    ui.search_cursor = ui.search_cursor.wrapping_sub(1);
                }
                cx.notify();
                return true;
            }
            return false;
        }
        if is_esc && ui.renaming_id.is_some() {
            if !bottom_active {
                return false;
            }
            if ui
                .rename_input
                .as_ref()
                .is_some_and(|inp| inp.read(cx).is_composing())
            {
                return false;
            }
            self.panes.terminal.per_project[proj_idx].renaming_id = None;
            cx.notify();
            return true;
        }
        if is_find && !ui.tabs.is_empty() {
            let owns_focus = if in_bottom {
                self.bottom_terminal_has_focus(window, cx)
                    || (self.layout.bottom_terminal_used
                        && !self.composer.editor_focused(window, cx))
            } else {
                ui.prompt_input
                    .as_ref()
                    .is_some_and(|inp| inp.read(cx).focus_handle(cx).is_focused(window))
                    || ui
                        .rename_input
                        .as_ref()
                        .is_some_and(|inp| inp.read(cx).focus_handle(cx).is_focused(window))
                    || self.has_terminal_selection(window, cx)
                    || self.panel_covers_chat(window)
                    || (self.focus.is_focused(window) && !self.composer.editor_focused(window, cx))
            };
            if is_shift_find || owns_focus {
                let ui = &mut self.panes.terminal.per_project[proj_idx];
                ui.search_open = true;
                let inp = ui.search_input.clone();
                if let Some(inp) = inp {
                    inp.update(cx, |s, cx| {
                        s.focus(window, cx);
                        if !s.is_composing() {
                            s.select_all(window, cx);
                        }
                    });
                }
                cx.notify();
                return true;
            }
        }
        false
    }

    pub(crate) fn focus_terminal_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        if self.live.is_some() {
            self.focus_live_terminal_pane(window, cx);
            return;
        }
        let Some(proj_idx) = self.terminal_project_index() else {
            self.focus_terminal_fallback(window, cx);
            return;
        };
        let ui = &self.panes.terminal.per_project[proj_idx];
        if ui.search_open || ui.renaming_id.is_some() {
            return;
        }
        if let Some(prompt) = ui.prompt_input.clone() {
            prompt.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.focus_terminal_fallback(window, cx);
        }
    }

    pub(crate) fn close_active_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_some() {
            return self.close_live_terminal(None, true, cx);
        }
        let Some(index) = self.terminal_project_index() else {
            return false;
        };
        let keep_surface = self.panes.terminal.per_project[index].close_focused();
        self.sync_terminal_selection(window, cx);
        cx.notify();
        keep_surface
    }

    pub(crate) fn new_terminal_tab(&mut self, cx: &mut Context<Self>) {
        self.show_pane(Some(crate::Pane::Terminal), cx);
        if self.live.is_some() {
            self.create_live_terminal(false, cx);
            return;
        }
        let index = self
            .panes
            .ensure_project(&self.sessions[self.active].project);
        let cwd = self.panes.projects[index]
            .folder_choices
            .first()
            .cloned()
            .unwrap_or_default();
        spawn_synthetic_terminal(self, index, cwd);
        cx.notify();
    }
}

fn spawn_synthetic_terminal(this: &mut Workbench, proj_idx: usize, cwd: String) -> usize {
    this.panes.terminal.selection = None;
    let ui = &mut this.panes.terminal.per_project[proj_idx];
    let id = ui.next_id;
    ui.next_id += 1;
    let folder_base = file_name(&cwd);
    let name = if folder_base.is_empty() {
        format!("term-{id}")
    } else if ui.tabs.iter().any(|t| t.name == folder_base) {
        format!("{folder_base} ({id})")
    } else {
        folder_base.to_string()
    };
    ui.tabs.push(TerminalTab {
        id,
        name,
        cwd,
        linked_session: false,
    });
    ui.active_id = Some(id);
    ui.focused_side = TermSide::Left;
    ui.folder_menu_open = false;
    id
}

fn close_terminal_tab(ui: &mut ProjectTerminalUi, close_id: usize) {
    let Some(pos) = ui.tabs.iter().position(|t| t.id == close_id) else {
        return;
    };
    if ui.focused_tab() == Some(close_id) {
        ui.search_cursor = 0;
    }
    ui.tabs.remove(pos);
    if ui.renaming_id == Some(close_id) {
        ui.renaming_id = None;
    }
    if ui.split_id == Some(close_id) {
        ui.split_id = None;
        ui.focused_side = TermSide::Left;
    }
    if ui.active_id == Some(close_id) {
        if let Some(right) = ui.split_id.take() {
            ui.active_id = Some(right);
            ui.focused_side = TermSide::Left;
        } else {
            let fallback = ui
                .tabs
                .get(pos.min(ui.tabs.len().saturating_sub(1)))
                .map(|t| t.id);
            ui.active_id = fallback;
        }
    }
    if ui.tabs.len() < 2 {
        ui.split_id = None;
        ui.focused_side = TermSide::Left;
    }
    if ui.tabs.is_empty() {
        ui.folder_menu_open = false;
        ui.search_open = false;
    }
}

pub(super) fn render_terminal_pane(
    this: &mut Workbench,
    proj_idx: usize,
    session_ctx: &SessionCtx,
    width: f32,
    height: f32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    if this.live.is_some() {
        return live::render(this, proj_idx, width, height, window, cx);
    }
    ensure_terminal_inputs(this, proj_idx, window, cx);
    if width < 360.0 {
        this.panes.terminal.per_project[proj_idx].focused_side = TermSide::Left;
    }
    this.sync_terminal_selection(window, cx);
    let t = this.theme;

    let tabbar = render_terminal_tabbar(this, proj_idx, session_ctx, t, cx);
    let folder_dropdown = render_folder_dropdown(this, proj_idx, t, cx);
    let body = render_terminal_stage(this, proj_idx, session_ctx, width, t, cx);

    col()
        .relative()
        .w(px(width))
        .h(px(height))
        .bg(t.c("bg-app"))
        .overflow_hidden()
        .child(tabbar)
        .child(body)
        .when_some(folder_dropdown, |d, menu| d.child(menu))
        .into_any_element()
}

fn render_terminal_tabbar(
    this: &mut Workbench,
    proj_idx: usize,
    session_ctx: &SessionCtx,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let docked = in_bottom_sheet(this);
    let ui = &this.panes.terminal.per_project[proj_idx];
    let tabs_snapshot = ui.tabs.clone();
    let active_id = ui.active_id;
    let split_id = ui.split_id;
    let focused_tab_id = ui.focused_tab();
    let renaming_id = ui.renaming_id;
    let folder_menu_open = ui.folder_menu_open;
    let search_open = ui.search_open;
    let rename_input = ui.rename_input.clone();
    let default_cwd = this.panes.projects[proj_idx]
        .folder_choices
        .first()
        .cloned()
        .unwrap_or_else(|| format!("~/workspace/{}", this.panes.projects[proj_idx].key));

    let mut strip = row()
        .id("terminal-tabs")
        .role(gpui::Role::TabList)
        .h_full()
        .gap(px(3.))
        .pr(px(4.));

    for tab in &tabs_snapshot {
        let tab_id = tab.id;
        let is_left = active_id == Some(tab_id);
        let is_right = split_id == Some(tab_id);
        let is_focused = focused_tab_id == Some(tab_id);
        let is_visible = is_left || is_right;

        if renaming_id == Some(tab_id)
            && let Some(ref inp) = rename_input
        {
            strip = strip.child(
                row()
                    .h(px(26.))
                    .px(px(6.))
                    .gap(px(4.))
                    .rounded(px(7.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("focus"))
                    .child(icon("ComputerTerminal01Icon", 13., t.c("control-on")))
                    .child(
                        div().w(px(116.)).child(
                            Input::new(inp)
                                .with_size(Size::XSmall)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(12.))
                                .text_color(t.c("text-primary")),
                        ),
                    )
                    .child(
                        icon_tool_btn("term-rename-ok", "Tick02Icon", false, false, t).on_click(
                            cx.listener(move |this, _, _, cx| {
                                commit_tab_rename(this, proj_idx, cx);
                            }),
                        ),
                    )
                    .child(
                        icon_tool_btn("term-rename-cancel", "Cancel01Icon", false, false, t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.panes.terminal.per_project[proj_idx].renaming_id = None;
                                cx.notify();
                            })),
                    ),
            );
            continue;
        }

        let item_id: SharedString = format!("term-tab-{proj_idx}-{tab_id}").into();
        let close_id: SharedString = format!("term-tab-x-{proj_idx}-{tab_id}").into();
        let current_name_for_rename = tab.name.clone();

        strip = strip.child(
            terminal_tab(item_id, &tab.name, is_visible, is_focused, t)
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    let ui = &mut this.panes.terminal.per_project[proj_idx];
                    if ev.is_middle_click() {
                        close_terminal_tab(ui, tab_id);
                        cx.notify();
                        return;
                    }
                    if is_double_click(ev) {
                        ui.renaming_id = Some(tab_id);
                        if let Some(ref inp) = ui.rename_input {
                            let val = current_name_for_rename.clone();
                            inp.update(cx, |s, cx| {
                                s.set_value(val, window, cx);
                                s.focus(window, cx);
                            });
                        }
                        cx.notify();
                        return;
                    }
                    if ui.split_id == Some(tab_id) {
                        ui.focused_side = TermSide::Right;
                    } else if ui.active_id == Some(tab_id) {
                        ui.focused_side = TermSide::Left;
                    } else if matches!(ui.focused_side, TermSide::Right) && ui.split_id.is_some() {
                        ui.split_id = Some(tab_id);
                    } else {
                        ui.active_id = Some(tab_id);
                        ui.focused_side = TermSide::Left;
                    }
                    this.focus_terminal_pane(window, cx);
                    cx.notify();
                }))
                .child(icon(
                    "ComputerTerminal01Icon",
                    13.5,
                    if is_focused {
                        t.c("text-primary")
                    } else {
                        t.c("text-tertiary")
                    },
                ))
                .child(div().min_w(px(0.)).truncate().child(tab.name.clone()))
                .when(tab.linked_session, |d| {
                    d.child(icon(session_ctx.agent, 11.5, t.c("pane-fox")))
                })
                .child(
                    terminal_close(
                        close_id,
                        format!("{} {}", t.tr("Close", "关闭"), tab.name),
                        is_visible,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        close_terminal_tab(&mut this.panes.terminal.per_project[proj_idx], tab_id);
                        cx.notify();
                    })),
                ),
        );
    }

    let is_split = split_id.is_some() && active_id.is_some();
    let has_any_tab = !tabs_snapshot.is_empty();
    let cwd_for_plus = default_cwd.clone();
    let cwd_for_split = default_cwd;

    tab_strip(t, docked)
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .h_full()
                .overflow_x_scrollbar()
                .child(strip),
        )
        .child(
            row()
                .flex_none()
                .gap(px(2.))
                .child(
                    icon_tool_btn("term-new", "PlusSignIcon", false, false, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            spawn_synthetic_terminal(this, proj_idx, cwd_for_plus.clone());
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    icon_tool_btn(
                        "term-folder-picker",
                        "FolderOpenIcon",
                        folder_menu_open,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ui = &mut this.panes.terminal.per_project[proj_idx];
                        ui.folder_menu_open = !ui.folder_menu_open;
                        cx.notify();
                    })),
                )
                .child(
                    icon_tool_btn(
                        "term-rename-btn",
                        "PencilEdit02Icon",
                        false,
                        !has_any_tab,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let ui = &mut this.panes.terminal.per_project[proj_idx];
                        let Some(tid) = ui.focused_tab() else {
                            return;
                        };
                        let current = ui
                            .tabs
                            .iter()
                            .find(|tab| tab.id == tid)
                            .map(|tab| tab.name.clone())
                            .unwrap_or_default();
                        ui.renaming_id = Some(tid);
                        if let Some(ref inp) = ui.rename_input {
                            inp.update(cx, |s, cx| {
                                s.set_value(current, window, cx);
                                s.focus(window, cx);
                            });
                        }
                        cx.notify();
                    })),
                )
                .child(
                    icon_tool_btn(
                        "term-split-toggle",
                        "Layout2ColumnIcon",
                        is_split,
                        !has_any_tab,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.panes.terminal.per_project[proj_idx].tabs.is_empty() {
                            return;
                        }
                        if this.panes.terminal.per_project[proj_idx].split_id.is_some() {
                            let ui = &mut this.panes.terminal.per_project[proj_idx];
                            ui.split_id = None;
                            ui.focused_side = TermSide::Left;
                        } else {
                            let existing_other = {
                                let ui = &this.panes.terminal.per_project[proj_idx];
                                ui.tabs
                                    .iter()
                                    .find(|tab| Some(tab.id) != ui.active_id)
                                    .map(|tab| tab.id)
                            };
                            let right_id = existing_other.unwrap_or_else(|| {
                                let left = this.panes.terminal.per_project[proj_idx].active_id;
                                let created =
                                    spawn_synthetic_terminal(this, proj_idx, cwd_for_split.clone());
                                this.panes.terminal.per_project[proj_idx].active_id = left;
                                created
                            });
                            let ui = &mut this.panes.terminal.per_project[proj_idx];
                            ui.split_id = Some(right_id);
                            ui.focused_side = TermSide::Right;
                        }
                        cx.notify();
                    })),
                )
                .child(
                    icon_tool_btn(
                        "term-search-toggle",
                        "Search01Icon",
                        search_open,
                        !has_any_tab,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let ui = &mut this.panes.terminal.per_project[proj_idx];
                        ui.search_open = !ui.search_open;
                        if ui.search_open
                            && let Some(ref inp) = ui.search_input
                        {
                            inp.update(cx, |s, cx| s.focus(window, cx));
                        }
                        cx.notify();
                    })),
                ),
        )
        .when(docked, |strip| strip.child(dock_actions(t, cx)))
}

fn render_folder_dropdown(
    this: &mut Workbench,
    proj_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if !this.panes.terminal.per_project[proj_idx].folder_menu_open {
        return None;
    }
    let choices = this.panes.projects[proj_idx].folder_choices.clone();
    let mut menu = col()
        .absolute()
        .top(px(strip_height(t, in_bottom_sheet(this)) + 2.))
        .right(px(8.))
        .w(px(232.))
        .p(px(5.))
        .gap(px(2.))
        .rounded(px(10.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow_lg()
        .child(
            div()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(t.tr("In this project", "项目内目录")),
        );

    for (idx, folder) in choices.into_iter().enumerate() {
        let id: SharedString = format!("term-folder-opt-{idx}").into();
        let f_pick = folder.clone();
        menu = menu.child(
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(7.))
                .w_full()
                .h(px(28.))
                .px(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    spawn_synthetic_terminal(this, proj_idx, f_pick.clone());
                    cx.notify();
                }))
                .child(icon("FolderOpenIcon", 13., t.c("project-folder-body")))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(folder),
                ),
        );
    }

    Some(menu)
}

fn render_terminal_stage(
    this: &mut Workbench,
    proj_idx: usize,
    session_ctx: &SessionCtx,
    width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let ui = &this.panes.terminal.per_project[proj_idx];
    let left_tab = ui
        .active_id
        .and_then(|id| ui.tabs.iter().find(|tab| tab.id == id))
        .or_else(|| ui.tabs.first())
        .cloned();

    let Some(left) = left_tab else {
        let default_cwd = this.panes.projects[proj_idx]
            .folder_choices
            .first()
            .cloned()
            .unwrap_or_else(|| format!("~/workspace/{}", this.panes.projects[proj_idx].key));

        return col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .items_center()
            .justify_center()
            .p(px(24.))
            .gap(px(10.))
            .bg(t.c("bg-surface"))
            .child(icon("ComputerTerminal01Icon", 20., t.c("text-disabled")))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("No terminal in this project.", "此项目还没有终端。")),
            )
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        pane_btn(
                            "term-empty-new",
                            Some("PlusSignIcon"),
                            t.tr("New terminal", "新建终端"),
                            true,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            spawn_synthetic_terminal(this, proj_idx, default_cwd.clone());
                            cx.notify();
                        })),
                    )
                    .child(
                        pane_btn(
                            "term-empty-folder",
                            Some("FolderOpenIcon"),
                            t.tr("Terminal in folder", "在目录中打开终端"),
                            false,
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ui = &mut this.panes.terminal.per_project[proj_idx];
                            ui.folder_menu_open = !ui.folder_menu_open;
                            cx.notify();
                        })),
                    ),
            );
    };

    let right_tab = ui
        .split_id
        .filter(|&rid| rid != left.id && width >= 360.0)
        .and_then(|rid| ui.tabs.iter().find(|tab| tab.id == rid))
        .cloned();

    let is_split = right_tab.is_some();
    let focused_side = ui.focused_side;
    let search_open = ui.search_open;

    let search_overlay = if search_open {
        let focused_tab = match (&right_tab, focused_side) {
            (Some(r), TermSide::Right) => r,
            _ => &left,
        };
        Some(render_search_bar(
            this,
            proj_idx,
            focused_tab,
            session_ctx,
            t,
            cx,
        ))
    } else {
        None
    };

    let left_view = render_terminal_side(
        this,
        proj_idx,
        &left,
        session_ctx,
        TermSide::Left,
        !is_split || matches!(focused_side, TermSide::Left),
        t,
        cx,
    );

    let stage_row = if let Some(right) = right_tab {
        let right_view = render_terminal_side(
            this,
            proj_idx,
            &right,
            session_ctx,
            TermSide::Right,
            matches!(focused_side, TermSide::Right),
            t,
            cx,
        );
        row()
            .size_full()
            .items_stretch()
            .child(left_view)
            .child(
                div()
                    .flex_none()
                    .w(px(1.))
                    .h_full()
                    .bg(t.c("border-default")),
            )
            .child(right_view)
    } else {
        row().size_full().items_stretch().child(left_view)
    };

    div()
        .relative()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_hidden()
        .child(stage_row)
        .when_some(search_overlay, |d, bar| d.child(bar))
}

fn viewport_lines(tab: &TerminalTab, session_ctx: &SessionCtx, t: Theme) -> Vec<String> {
    let mut lines = vec![
        format!("{} · {}", tab.name, tab.cwd),
        t.tr(
            "Isolated GPUI terminal preview — terminal host is not attached.",
            "隔离 GPUI 终端预览 — 未接入终端宿主进程。",
        )
        .to_string(),
        t.tr(
            "No shell process is spawned and no command output is fabricated.",
            "不启动本地 Shell 进程，也不伪造任何已执行的命令输出。",
        )
        .to_string(),
    ];
    if tab.linked_session {
        lines.push(if t.zh {
            format!("关联当前会话：{}", session_ctx.title)
        } else {
            format!("Linked session: {}", session_ctx.title)
        });
    }
    lines
}

fn line_matches_query(line: &str, query: &str, case_sensitive: bool, whole_word: bool) -> bool {
    if query.is_empty() {
        return false;
    }
    let (hay, needle) = if case_sensitive {
        (line.to_string(), query.to_string())
    } else {
        (line.to_lowercase(), query.to_lowercase())
    };
    if !whole_word {
        return hay.contains(&needle);
    }
    let mut start = 0;
    while let Some(rel) = hay[start..].find(&needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let before_ok = hay[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let after_ok = hay[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if before_ok && after_ok {
            return true;
        }
        start = hay.ceil_char_boundary(idx + 1);
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn render_terminal_side(
    this: &mut Workbench,
    proj_idx: usize,
    tab: &TerminalTab,
    session_ctx: &SessionCtx,
    side: TermSide,
    focused: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let ui = &this.panes.terminal.per_project[proj_idx];
    let prompt_input = ui.prompt_input.clone();
    let search_open = ui.search_open;
    let case_sensitive = ui.search_case_sensitive;
    let whole_word = ui.search_whole_word;
    let search_cursor = ui.search_cursor;
    let query = if search_open {
        ui.search_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };

    let lines = viewport_lines(tab, session_ctx, t);
    let matched_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            line_matches_query(line, &query, case_sensitive, whole_word).then_some(i)
        })
        .collect();
    let active_match_line = if matched_indices.is_empty() {
        None
    } else {
        Some(matched_indices[search_cursor % matched_indices.len()])
    };

    let side_id: SharedString = match side {
        TermSide::Left => format!("term-side-left-{proj_idx}").into(),
        TermSide::Right => format!("term-side-right-{proj_idx}").into(),
    };
    let copy_cwd_id: SharedString = format!("term-copy-cwd-{}-{}", proj_idx, tab.id).into();
    let cwd_for_copy = tab.cwd.clone();

    let owner_strip = row()
        .flex_none()
        .w_full()
        .h(px(28.))
        .px(px(10.))
        .gap(px(6.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .when(tab.linked_session, |d| {
            d.child(icon(session_ctx.agent, 13., t.c("text-secondary")))
                .child(
                    div()
                        .max_w(px(160.))
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(session_ctx.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(t.c("text-disabled"))
                        .child("·"),
                )
        })
        .child(
            div()
                .id(copy_cwd_id)
                .flex()
                .items_center()
                .gap(px(4.))
                .min_w(px(0.))
                .cursor_pointer()
                .hover(|s| s.text_color(t.c("text-primary")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(cwd_for_copy.clone()));
                    this.notice(
                        this.theme
                            .tr("Copied working directory", "已复制工作目录路径"),
                        cx,
                    );
                }))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(tab.cwd.clone()),
                )
                .child(icon("Copy01Icon", 11., t.c("text-disabled"))),
        )
        .child(div().flex_1())
        .child(isolation_badge(t));

    let mut output = selection::Output::new(lines);
    let selection = this.panes.terminal.selection.as_ref().filter(|_| focused);
    let mut buffer_col = col().w_full().p(px(12.)).gap(px(4.));
    for idx in 0..output.line_count() {
        let is_hit = matched_indices.contains(&idx);
        let is_current_hit = active_match_line == Some(idx);
        buffer_col = buffer_col.child(
            div()
                .w_full()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .when(is_current_hit, |d| {
                    d.bg(t.c("control-on").opacity(0.22))
                        .border_1()
                        .border_color(t.c("control-on"))
                })
                .when(is_hit && !is_current_hit, |d| d.bg(t.c("bg-selected")))
                .font_family(MONO_FONT)
                .text_size(px(12.))
                .line_height(px(18.5))
                .text_color(if idx == 0 {
                    t.c("text-primary")
                } else {
                    t.c("text-tertiary")
                })
                .child(output.render_line(idx, selection, t)),
        );
    }

    let prompt_row = row()
        .w_full()
        .px(px(18.))
        .pb(px(12.))
        .gap(px(6.))
        .font_family(MONO_FONT)
        .text_size(px(12.))
        .child(
            div()
                .flex_none()
                .text_color(t.c("syntax-function"))
                .child(file_name(&tab.cwd).to_string()),
        )
        .child(
            div()
                .flex_none()
                .text_color(if focused {
                    t.c("control-on")
                } else {
                    t.c("text-disabled")
                })
                .child("$"),
        )
        .child(if focused {
            if let Some(inp) = prompt_input {
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        Input::new(&inp)
                            .with_size(Size::XSmall)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(t.c("text-primary")),
                    )
                    .into_any_element()
            } else {
                div().flex_1().into_any_element()
            }
        } else {
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_color(t.c("text-disabled"))
                .child(t.tr("Click to focus pane", "点击聚焦此分栏"))
                .into_any_element()
        });

    let scroll_id: SharedString = format!("term-scroll-{proj_idx}-{}", tab.id).into();
    let content = output.interactive(buffer_col, prompt_row, proj_idx, tab.id, side, this, cx);

    div()
        .id(side_id)
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .flex()
        .flex_col()
        .bg(t.c("bg-code-block"))
        .on_click(cx.listener(move |this, _, window, cx| {
            let ui = &mut this.panes.terminal.per_project[proj_idx];
            ui.focused_side = side;
            if let Some(ref inp) = ui.prompt_input {
                inp.update(cx, |s, cx| s.focus(window, cx));
            }
            cx.notify();
        }))
        .when(focused, |d| {
            d.child(div().flex_none().w_full().h(px(2.)).bg(t.c("control-on")))
        })
        .when(!focused, |d| {
            d.child(div().flex_none().w_full().h(px(2.)).bg(t.c("bg-subtle")))
        })
        .child(owner_strip)
        .child(
            div()
                .id(scroll_id)
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scrollbar()
                .child(content),
        )
}

fn render_search_bar(
    this: &mut Workbench,
    proj_idx: usize,
    tab: &TerminalTab,
    session_ctx: &SessionCtx,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let ui = &this.panes.terminal.per_project[proj_idx];
    let search_input = ui.search_input.clone();
    let case_sensitive = ui.search_case_sensitive;
    let whole_word = ui.search_whole_word;
    let cursor = ui.search_cursor;

    let query = search_input
        .as_ref()
        .map(|inp| inp.read(cx).value().trim().to_string())
        .unwrap_or_default();

    let lines = viewport_lines(tab, session_ctx, t);
    let total = lines
        .iter()
        .filter(|line| line_matches_query(line, &query, case_sensitive, whole_word))
        .count();

    let count_text = if query.is_empty() {
        String::new()
    } else if total == 0 {
        t.tr("No results", "无结果").to_string()
    } else {
        format!("{} / {}", (cursor % total) + 1, total)
    };

    row()
        .id(("term-demo-search-bar", proj_idx))
        .absolute()
        .top(px(34.))
        .right(px(10.))
        .h(px(30.))
        .px(px(7.))
        .gap(px(4.))
        .occlude()
        .rounded(px(8.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow_md()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            this.terminal_find_key(event, window, cx);
        }))
        .child(icon("Search01Icon", 12.5, t.c("text-tertiary")))
        .when_some(search_input, |d, inp| {
            d.child(
                div().w(px(136.)).child(
                    Input::new(&inp)
                        .with_size(Size::XSmall)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .text_size(px(12.))
                        .text_color(t.c("text-primary")),
                ),
            )
        })
        .when(!count_text.is_empty(), |d| {
            d.child(
                div()
                    .px(px(4.))
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .text_color(if total == 0 {
                        t.c("danger")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child(count_text),
            )
        })
        .child(
            div()
                .id("term-search-case")
                .flex()
                .items_center()
                .justify_center()
                .h(px(20.))
                .px(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(case_sensitive, |d| {
                    d.bg(t.c("bg-selected")).text_color(t.c("text-primary"))
                })
                .when(!case_sensitive, |d| {
                    d.text_color(t.c("text-tertiary"))
                        .hover(|s| s.bg(t.c("bg-hover")))
                })
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let ui = &mut this.panes.terminal.per_project[proj_idx];
                    ui.search_case_sensitive = !ui.search_case_sensitive;
                    ui.search_cursor = 0;
                    cx.notify();
                }))
                .child("Aa"),
        )
        .child(
            div()
                .id("term-search-word")
                .flex()
                .items_center()
                .justify_center()
                .h(px(20.))
                .px(px(5.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(whole_word, |d| {
                    d.bg(t.c("bg-selected")).text_color(t.c("text-primary"))
                })
                .when(!whole_word, |d| {
                    d.text_color(t.c("text-tertiary"))
                        .hover(|s| s.bg(t.c("bg-hover")))
                })
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let ui = &mut this.panes.terminal.per_project[proj_idx];
                    ui.search_whole_word = !ui.search_whole_word;
                    ui.search_cursor = 0;
                    cx.notify();
                }))
                .child("ab"),
        )
        .child(
            icon_tool_btn("term-search-prev", "ArrowUp01Icon", false, total == 0, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if total > 0 {
                        let ui = &mut this.panes.terminal.per_project[proj_idx];
                        ui.search_cursor = (ui.search_cursor + total - 1) % total;
                        cx.notify();
                    }
                }),
            ),
        )
        .child(
            icon_tool_btn("term-search-next", "ArrowDown01Icon", false, total == 0, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if total > 0 {
                        let ui = &mut this.panes.terminal.per_project[proj_idx];
                        ui.search_cursor = (ui.search_cursor + 1) % total;
                        cx.notify();
                    }
                }),
            ),
        )
        .child(
            icon_tool_btn("term-search-close", "Cancel01Icon", false, false, t).on_click(
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let prompt = this.panes.terminal.per_project[proj_idx]
                        .prompt_input
                        .clone();
                    this.panes.terminal.per_project[proj_idx].search_open = false;
                    if let Some(prompt) = prompt {
                        prompt.update(cx, |s, cx| s.focus(window, cx));
                    }
                    cx.notify();
                }),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split_pair(focus: TermSide) -> ProjectTerminalUi {
        let data = ProjectData::seed("habit-tracker", true);
        let mut ui = TerminalPaneState::build_project_ui(&data);
        ui.tabs.push(TerminalTab {
            id: 2,
            name: "right".to_string(),
            cwd: "src".to_string(),
            linked_session: false,
        });
        ui.split_id = Some(2);
        ui.focused_side = focus;
        ui
    }

    #[test]
    fn closing_a_split_preserves_the_other_terminal_and_clears_its_search_position() {
        for (focused, remaining) in [(TermSide::Left, 2), (TermSide::Right, 1)] {
            let mut ui = split_pair(focused);
            ui.renaming_id = ui.focused_tab();
            ui.search_cursor = 7;
            assert!(ui.close_focused());
            assert_eq!(ui.focused_tab(), Some(remaining));
            assert_eq!(ui.tabs.len(), 1);
            assert_eq!(ui.tabs[0].id, remaining);
            assert_eq!(ui.split_id, None);
            assert_eq!(ui.renaming_id, None);
            assert_eq!(ui.search_cursor, 0);
        }
    }

    #[test]
    fn closing_terminals_hands_off_to_the_outer_surface_only_when_empty() {
        let mut ui = split_pair(TermSide::Left);
        ui.split_id = None;
        ui.search_open = true;
        assert!(ui.close_focused());
        assert_eq!(ui.focused_tab(), Some(2));
        assert!(!ui.close_focused());
        assert!(ui.tabs.is_empty());
        assert_eq!(ui.focused_tab(), None);
        assert!(!ui.search_open);
        assert!(!ui.close_focused());
    }
}
