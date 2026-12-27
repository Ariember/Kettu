mod find;
mod global;
mod history_hits;
mod index;
mod live;
mod outline;
mod plugins;
mod rail;
mod resources;

use gpui::Focusable as _;
use gpui::{AnyElement, Context, Entity, KeyDownEvent, Subscription, Window, prelude::*};
use gpui_component::input::{
    Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MovePageDown, MovePageUp,
    MoveUp, OutdentInline,
};

use crate::{Workbench, actions::Overlay};

use self::{find::FindState, global::GlobalState, index::IndexStore, outline::OutlineState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Global,
    Find,
    Outline,
}

/// A selected host-issued read-only result. No Session, normal session
/// handle, entry id, project path, restore or delete authority crosses here.
pub(crate) struct ArchivedSearchLink {
    pub(crate) revision: u64,
    pub(crate) key: usize,
    pub(crate) title: String,
    pub(crate) project_name: String,
    query: String,
    scope: global::GlobalScope,
}

pub(crate) fn archive_highlight(text: &str, query: &str, t: crate::Theme) -> AnyElement {
    index::marked_text(
        text,
        &index::query_words(query),
        t.c("comment-mark"),
        None,
        None,
    )
}

pub(crate) fn plugin_icon_glyph(name: Option<&str>) -> Option<&'static str> {
    plugins::plugin_view_icon_glyph(name)
}

#[derive(Default)]
pub(crate) struct Search {
    global_input: Option<Entity<InputState>>,
    find_input: Option<Entity<InputState>>,
    outline_input: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
    last_zh: Option<bool>,
    index: IndexStore,
    global: GlobalState,
    history: live::History,
    plugins: plugins::PluginSearchState,
    resources: resources::LiveResources,
    reveal: Option<live::Reveal>,
    find: FindState,
    session_find: history_hits::SessionFindState,
    outline: OutlineState,
    rail: rail::Rail,
    session_outline: history_hits::SessionOutlineState,
}

fn should_clear_workspace_search_on_begin(previous: Option<Overlay>, next_mode: Mode) -> bool {
    next_mode == Mode::Global || previous == Some(Overlay::Find(Mode::Global))
}

fn should_clear_workspace_search_for_query(query: &str) -> bool {
    query.trim().is_empty()
}

// GPUI dispatches input actions before raw keystrokes. In particular, Tab
// would reach the root focus traversal before the finder sees the key.
fn finder_field(field: Input, cx: &mut Context<Workbench>) -> gpui::Div {
    gpui::div()
        .flex_1()
        .min_w_0()
        .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
            this.finder_action("tab", false, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
            this.finder_action("tab", true, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
            this.finder_action("up", false, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
            this.finder_action("down", false, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &MovePageUp, window, cx| {
            this.finder_action("pageup", false, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &MovePageDown, window, cx| {
            this.finder_action("pagedown", false, window, cx);
        }))
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            this.finder_action("escape", false, window, cx);
        }))
        .capture_action(cx.listener(|this, action: &Enter, window, cx| {
            if !action.secondary {
                this.finder_action("enter", action.shift, window, cx);
            }
        }))
        .child(field)
}

impl Workbench {
    fn ensure_finder_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.global_input.is_none() {
            let entity = cx.new(|cx| InputState::new(window, cx));
            let sub = cx.subscribe_in(
                &entity,
                window,
                |this, input, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.finder.global.clear_results();
                        this.finder.global.clear_expanded();
                        this.finder.history = Default::default();
                        this.finder.plugins.on_query_edited();
                        if should_clear_workspace_search_for_query(&input.read(cx).value()) {
                            this.clear_workspace_search();
                        }
                        cx.notify();
                    }
                },
            );
            self.finder.subscriptions.push(sub);
            self.finder.global_input = Some(entity);
            self.finder.last_zh = None;
        }

        if self.finder.find_input.is_none() {
            let entity = cx.new(|cx| InputState::new(window, cx));
            let sub = cx.subscribe_in(
                &entity,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.on_find_query_changed(window, cx);
                    }
                },
            );
            self.finder.subscriptions.push(sub);
            self.finder.find_input = Some(entity);
            self.finder.last_zh = None;
        }

        if self.finder.outline_input.is_none() {
            let entity = cx.new(|cx| InputState::new(window, cx));
            let sub = cx.subscribe_in(
                &entity,
                window,
                |this, _, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.cancel_outline_locator(cx);
                    }
                },
            );
            self.finder.subscriptions.push(sub);
            self.finder.outline_input = Some(entity);
            self.finder.last_zh = None;
        }

        let zh = self.theme.zh;
        if self.finder.last_zh != Some(zh) {
            self.finder.last_zh = Some(zh);
            let t = self.theme;
            if let Some(inp) = self.finder.global_input.clone() {
                let ph = t.tr(
                    "Search sessions, Bots, tasks and more",
                    "搜索会话、Bot、需求、产物等",
                );
                inp.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
            }
            if let Some(inp) = self.finder.find_input.clone() {
                let ph = t.tr("Find in this session", "在会话中查找");
                inp.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
            }
            if let Some(inp) = self.finder.outline_input.clone() {
                let ph = t.tr("Filter messages", "筛选消息");
                inp.update(cx, |s, cx| s.set_placeholder(ph, window, cx));
            }
        }
    }

    fn input_for_mode(&self, mode: Mode) -> Option<Entity<InputState>> {
        match mode {
            Mode::Global => self.finder.global_input.clone(),
            Mode::Find => self.finder.find_input.clone(),
            Mode::Outline => self.finder.outline_input.clone(),
        }
    }

    pub(crate) fn search_archived_conversations(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_with_archives(query, global::GlobalScope::Conversations, window, cx);
    }

    pub(crate) fn return_to_archive_search(
        &mut self,
        link: ArchivedSearchLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_with_archives(link.query, link.scope, window, cx);
    }

    fn search_with_archives(
        &mut self,
        query: String,
        scope: global::GlobalScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace() || self.live.is_none() {
            return;
        }
        if self.overlay == Some(Overlay::Settings) {
            self.close_settings(window, cx);
            if self.overlay == Some(Overlay::Settings) {
                return;
            }
        }
        self.begin_search(Mode::Global, window, cx);
        self.finder.global.include_archived = true;
        self.finder.global.set_scope(scope, true);
        if let Some(input) = self.finder.global_input.clone() {
            input.update(cx, |state, cx| {
                state.set_value(query, window, cx);
                state.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn begin_search(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_finder_inputs(window, cx);
        if should_clear_workspace_search_on_begin(self.overlay, mode) {
            self.clear_workspace_search();
        }
        self.finder.history = Default::default();
        self.finder.reveal = None;
        self.finder.session_find.clear_locator();
        self.finder.session_outline.clear_locator();
        self.sidebar.close_popups();
        self.layout.drawer = false;
        self.layout.tabs_menu = false;
        self.overlay = Some(Overlay::Find(mode));

        match mode {
            Mode::Global => {
                self.finder.global.reset_for_open();
                self.finder.plugins.reset_for_open();
                self.finder.resources.clear_errors_for_reopen();
                self.clear_market_views_surfaces_error_for_reopen();
                if let Some(inp) = self.finder.global_input.clone() {
                    inp.update(cx, |s, cx| {
                        s.set_value(String::new(), window, cx);
                        s.focus(window, cx);
                    });
                }
            }
            Mode::Find => {
                let switched_session = self.finder.find.session_ix != Some(self.active);
                self.finder.find.session_ix = Some(self.active);
                self.finder.find.invalidate();
                if let Some(inp) = self.finder.find_input.clone() {
                    if switched_session {
                        self.finder.find.cursor = None;
                        self.finder.session_find.reset();
                        inp.update(cx, |s, cx| {
                            s.set_value(String::new(), window, cx);
                            s.focus(window, cx);
                        });
                    } else {
                        inp.update(cx, |s, cx| {
                            s.focus(window, cx);
                            s.select_all(window, cx);
                        });
                        let q = inp.read(cx).value().to_string();
                        let active = self.active;
                        if let Some(session) = self.sessions.get(active) {
                            self.finder
                                .find
                                .sync(active, session, &q, &mut self.finder.index);
                        }
                    }
                }
            }
            Mode::Outline => {
                let active = self.active;
                let key = self
                    .sessions
                    .get(active)
                    .and_then(history_hits::bound_session_key)
                    .map(str::to_owned);
                self.finder
                    .session_outline
                    .mark_stale_for_open(active, key.as_deref());
                self.finder.outline.invalidate();
                if let Some(inp) = self.finder.outline_input.clone() {
                    inp.update(cx, |s, cx| {
                        s.set_value(String::new(), window, cx);
                        s.focus(window, cx);
                    });
                }
                let _ = self.sync_session_outline(cx);
                self.sync_outline_state(active, "");
                let reading_msg = self.current_reading_user_msg(active);
                self.finder.outline.align_to_reading(reading_msg);
            }
        }

        cx.notify();
    }

    pub(crate) fn render_finder(
        &mut self,
        mode: Mode,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_finder_inputs(window, cx);
        let Some(input) = self.input_for_mode(mode) else {
            return gpui::div().into_any_element();
        };

        match mode {
            Mode::Global => self.render_global_panel(w, h, &input, cx),
            Mode::Find => self.render_find_panel(w, h, &input, cx),
            Mode::Outline => self.render_outline_panel(w, h, &input, cx),
        }
    }

    pub(crate) fn dismiss_finder(
        &mut self,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay != Some(Overlay::Find(mode)) {
            return;
        }
        match mode {
            Mode::Find => self.cancel_find_locator(cx),
            Mode::Outline => self.cancel_outline_locator(cx),
            Mode::Global => {}
        }
        self.dismiss(window, cx);
    }

    pub(crate) fn finder_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.dispatch_finder_key(
            &event.keystroke.key,
            event.keystroke.modifiers,
            event.is_held,
            window,
            cx,
        )
    }

    fn finder_action(
        &mut self,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = gpui::Modifiers {
            shift,
            ..Default::default()
        };
        if self.dispatch_finder_key(key, modifiers, false, window, cx) {
            window.prevent_default();
        }
    }

    fn dispatch_finder_key(
        &mut self,
        key: &str,
        m: gpui::Modifiers,
        is_held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Overlay::Find(mode)) = self.overlay else {
            return false;
        };
        let Some(input) = self.input_for_mode(mode) else {
            return false;
        };
        if input.read(cx).is_composing() {
            return false;
        }

        let input_focused = input.read(cx).focus_handle(cx).is_focused(window);

        // Allow mode-switching shortcuts while a finder overlay is already open.
        if m.secondary(cx) && !m.alt {
            match (key, m.shift) {
                ("k", false) => {
                    if mode == Mode::Global {
                        input.update(cx, |s, cx| s.focus(window, cx));
                        cx.notify();
                    } else {
                        self.begin_search(Mode::Global, window, cx);
                    }
                    cx.stop_propagation();
                    return true;
                }
                ("f", false) => {
                    if mode == Mode::Find {
                        input.update(cx, |s, cx| {
                            s.focus(window, cx);
                            s.select_all(window, cx);
                        });
                        cx.notify();
                    } else {
                        self.begin_search(Mode::Find, window, cx);
                    }
                    cx.stop_propagation();
                    return true;
                }
                ("j", true) => {
                    if mode == Mode::Outline {
                        self.dismiss_finder(mode, window, cx);
                    } else {
                        self.begin_search(Mode::Outline, window, cx);
                    }
                    cx.stop_propagation();
                    return true;
                }
                ("g", shift) if mode == Mode::Find => {
                    self.step_find(if shift { -1 } else { 1 }, true, window, cx);
                    cx.stop_propagation();
                    return true;
                }
                ("c", true) if mode == Mode::Outline => {
                    if !is_held {
                        self.activate_outline(history_hits::OutlineAction::Copy, window, cx);
                    }
                    cx.stop_propagation();
                    return true;
                }
                // Let standard text-editing chords reach the focused InputState.
                ("a" | "c" | "v" | "x" | "z" | "y", _)
                | ("left" | "right" | "home" | "end" | "backspace" | "delete", _) => {
                    return false;
                }
                _ => {
                    cx.stop_propagation();
                    return true;
                }
            }
        }

        if m.control || m.platform || m.alt {
            return false;
        }

        // When focus is inside the embedded remote workspace results section, let
        // Up/Down move between focusable remote rows, Enter/Space activate the focused
        // button, Tab cycle scopes back into the input, and Esc return to the input.
        if mode == Mode::Global && !input_focused {
            match key {
                "escape" if !m.shift => {
                    input.update(cx, |s, cx| s.focus(window, cx));
                    cx.notify();
                    cx.stop_propagation();
                    return true;
                }
                "down" | "pagedown" if !m.shift => {
                    window.focus_next(cx);
                    cx.stop_propagation();
                    return true;
                }
                "up" | "pageup" if !m.shift => {
                    window.focus_prev(cx);
                    cx.stop_propagation();
                    return true;
                }
                "tab" => {
                    let dir = if m.shift { -1 } else { 1 };
                    let live = self.live.is_some();
                    let remote = self.is_remote_workspace();
                    let next = self.finder.global.scope.step_for(dir, live, remote);
                    self.finder.global.set_scope_for(next, live, remote);
                    input.update(cx, |s, cx| s.focus(window, cx));
                    cx.notify();
                    cx.stop_propagation();
                    return true;
                }
                "enter" | "space" => return false,
                _ => return false,
            }
        }

        match key {
            "escape" if !m.shift => {
                if mode == Mode::Global && !input.read(cx).value().is_empty() {
                    input.update(cx, |s, cx| {
                        s.set_value(String::new(), window, cx);
                        s.focus(window, cx);
                    });
                    self.finder.global.clear_results();
                    self.finder.global.clear_expanded();
                    self.finder.history = Default::default();
                    self.finder.plugins.on_query_edited();
                    self.clear_workspace_search();
                    cx.notify();
                } else {
                    self.dismiss_finder(mode, window, cx);
                }
                cx.stop_propagation();
                true
            }
            "f3" if mode == Mode::Find => {
                self.step_find(if m.shift { -1 } else { 1 }, true, window, cx);
                cx.stop_propagation();
                true
            }
            "f6" if mode == Mode::Global && self.finder.global.has_remote_matches => {
                window.focus_next(cx);
                cx.stop_propagation();
                true
            }
            "up" if !m.shift => {
                match mode {
                    Mode::Global => {
                        if self.finder.global.rows.is_empty()
                            && self.finder.global.has_remote_matches
                        {
                            window.focus_prev(cx);
                        } else {
                            self.finder.global.move_selection(-1);
                            cx.notify();
                        }
                    }
                    Mode::Find => self.step_find(-1, true, window, cx),
                    Mode::Outline => {
                        self.finder.outline.move_selection(-1);
                        cx.notify();
                    }
                }
                cx.stop_propagation();
                true
            }
            "down" if !m.shift => {
                match mode {
                    Mode::Global => {
                        if self.finder.global.has_remote_matches
                            && (self.finder.global.rows.is_empty()
                                || self.finder.global.selected + 1 >= self.finder.global.rows.len())
                        {
                            window.focus_next(cx);
                        } else {
                            self.finder.global.move_selection(1);
                            cx.notify();
                        }
                    }
                    Mode::Find => self.step_find(1, true, window, cx),
                    Mode::Outline => {
                        self.finder.outline.move_selection(1);
                        cx.notify();
                    }
                }
                cx.stop_propagation();
                true
            }
            "pageup" if !m.shift => {
                match mode {
                    Mode::Global => {
                        self.finder.global.move_selection(-8);
                        cx.notify();
                    }
                    Mode::Find => self.step_find(-5, true, window, cx),
                    Mode::Outline => {
                        self.finder.outline.move_selection(-8);
                        cx.notify();
                    }
                }
                cx.stop_propagation();
                true
            }
            "pagedown" if !m.shift => {
                match mode {
                    Mode::Global => {
                        self.finder.global.move_selection(8);
                        cx.notify();
                    }
                    Mode::Find => self.step_find(5, true, window, cx),
                    Mode::Outline => {
                        self.finder.outline.move_selection(8);
                        cx.notify();
                    }
                }
                cx.stop_propagation();
                true
            }
            "tab" => {
                let dir = if m.shift { -1 } else { 1 };
                match mode {
                    Mode::Global => {
                        let live = self.live.is_some();
                        let remote = self.is_remote_workspace();
                        let next = self.finder.global.scope.step_for(dir, live, remote);
                        self.finder.global.set_scope_for(next, live, remote);
                        cx.notify();
                    }
                    Mode::Find => self.step_find(dir, true, window, cx),
                    Mode::Outline => {
                        self.finder.outline.move_selection(dir);
                        cx.notify();
                    }
                }
                cx.stop_propagation();
                true
            }
            "enter" => {
                match mode {
                    Mode::Global => self.accept_global(window, cx),
                    Mode::Find => self.step_find(if m.shift { -1 } else { 1 }, true, window, cx),
                    Mode::Outline => {
                        self.activate_outline(history_hits::OutlineAction::Jump, window, cx)
                    }
                }
                cx.stop_propagation();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_search_clears_when_opening_leaving_or_emptying_global_search() {
        assert!(should_clear_workspace_search_on_begin(None, Mode::Global));
        assert!(should_clear_workspace_search_on_begin(
            Some(Overlay::Find(Mode::Global)),
            Mode::Global
        ));
        assert!(should_clear_workspace_search_on_begin(
            Some(Overlay::Find(Mode::Global)),
            Mode::Find
        ));
        assert!(should_clear_workspace_search_on_begin(
            Some(Overlay::Find(Mode::Global)),
            Mode::Outline
        ));
        assert!(!should_clear_workspace_search_on_begin(None, Mode::Find));
        assert!(!should_clear_workspace_search_on_begin(
            Some(Overlay::Find(Mode::Find)),
            Mode::Outline
        ));

        assert!(should_clear_workspace_search_for_query(""));
        assert!(should_clear_workspace_search_for_query("   \t  "));
        assert!(!should_clear_workspace_search_for_query("deploy"));
    }
}
