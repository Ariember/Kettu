mod find;
mod global;
mod history_hits;
mod index;
mod live;
mod outline;
mod resources;

use gpui::{AnyElement, Context, Entity, KeyDownEvent, Subscription, Window, prelude::*};
use gpui_component::input::{InputEvent, InputState};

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
    resources: resources::LiveResources,
    reveal: Option<live::Reveal>,
    find: FindState,
    session_find: history_hits::SessionFindState,
    outline: OutlineState,
    session_outline: history_hits::SessionOutlineState,
}

impl Workbench {
    fn ensure_finder_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.global_input.is_none() {
            let entity = cx.new(|cx| InputState::new(window, cx));
            let sub = cx.subscribe_in(
                &entity,
                window,
                |this, _, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.finder.global.selected = 0;
                        this.finder.global.invalidate();
                        this.finder.history = Default::default();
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
                        this.finder.outline.invalidate();
                        cx.notify();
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
                self.finder.resources.clear_errors_for_reopen();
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
                        inp.update(cx, |s, cx| s.focus(window, cx));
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

    pub(crate) fn finder_key(
        &mut self,
        event: &KeyDownEvent,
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

        let key = event.keystroke.key.as_str();
        let m = event.keystroke.modifiers;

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
                        input.update(cx, |s, cx| s.focus(window, cx));
                        cx.notify();
                    } else {
                        self.begin_search(Mode::Find, window, cx);
                    }
                    cx.stop_propagation();
                    return true;
                }
                ("j", true) => {
                    if mode == Mode::Outline {
                        self.dismiss(window, cx);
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

        match key {
            "escape" if !m.shift => {
                if mode == Mode::Global && !input.read(cx).value().is_empty() {
                    input.update(cx, |s, cx| {
                        s.set_value(String::new(), window, cx);
                        s.focus(window, cx);
                    });
                    self.finder.global.selected = 0;
                    self.finder.global.invalidate();
                    self.finder.history = Default::default();
                    cx.notify();
                } else {
                    self.dismiss(window, cx);
                }
                cx.stop_propagation();
                true
            }
            "f3" if mode == Mode::Find => {
                self.step_find(if m.shift { -1 } else { 1 }, true, window, cx);
                cx.stop_propagation();
                true
            }
            "up" if !m.shift => {
                match mode {
                    Mode::Global => {
                        self.finder.global.move_selection(-1);
                        cx.notify();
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
                        self.finder.global.move_selection(1);
                        cx.notify();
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
                        let next = self.finder.global.scope.step(dir, live);
                        self.finder.global.set_scope(next, live);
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
                    Mode::Outline => self.accept_outline(window, cx),
                }
                cx.stop_propagation();
                true
            }
            _ => false,
        }
    }
}
