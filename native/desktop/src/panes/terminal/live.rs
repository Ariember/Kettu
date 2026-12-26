mod control;

use super::{
    MONO_FONT, TermSide, dock_actions, icon_tool_btn, in_bottom_sheet, is_double_click, pane_btn,
    selection, strip_height, tab_strip, terminal_close, terminal_tab,
};
use crate::{
    Workbench,
    keys::matches_binding,
    terminal_live::{
        Action, CloseAllConfirm, Control, Panel, Search, TabMenu, TerminalFolderOption,
        TerminalFolderSource, TextInput, TruncatedReason, reply,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementInputHandler, FontWeight, HighlightStyle, Hsla,
    KeyDownEvent, MouseButton, Role, ScrollEvent, Stateful, Window, canvas, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _, Size,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use serde_json::json;

const PADDING: f32 = 8.;
const SPLIT_MIN: f32 = 360.;

#[derive(Clone, Copy)]
struct TermTabDrag {
    row: usize,
    tab: usize,
}

struct TermTabDragView(Theme, String);

impl Render for TermTabDragView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.0;
        row()
            .h(px(26.))
            .max_w(px(168.))
            .gap(px(5.))
            .px(px(8.))
            .rounded(px(7.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow_md()
            .text_size(px(12.))
            .text_color(t.c("text-primary"))
            .child(icon("ComputerTerminal01Icon", 13.5, t.c("text-primary")))
            .child(div().min_w_0().truncate().child(self.1.clone()))
    }
}

fn has_launch_menu(panel: &Panel) -> bool {
    !panel.home_sign_in
        && ((!panel.remote && !panel.scripts.is_empty())
            || !panel.folder_options.is_empty()
            || !panel.folders.is_empty())
}

#[derive(Clone, Copy)]
struct Metrics {
    font: f32,
    cell: f32,
    line: f32,
}

impl Metrics {
    fn new(font: f32, family: gpui::SharedString, window: &Window) -> Self {
        let mut run = window.text_style().to_run(1);
        run.font.family = family;
        let cell = window
            .text_system()
            .shape_line("M".into(), px(font), &[run], None)
            .width
            .as_f32();
        Self {
            font,
            cell,
            line: (font * 1.3).ceil(),
        }
    }

    fn size(self, width: f32, height: f32, t: Theme, docked: bool) -> (u16, u16) {
        let body_height = height - strip_height(t, docked);
        let cols = ((width - PADDING * 2.) / self.cell).floor().clamp(2., 400.);
        let rows = ((body_height - PADDING * 2.) / self.line)
            .floor()
            .clamp(1., 160.);
        (cols as u16, rows as u16)
    }
}

struct Unavailable {
    message: &'static str,
    inspect_worktree: bool,
}

fn unavailable(this: &Workbench) -> Option<Unavailable> {
    let t = this.theme;
    let row = &this.sessions[this.active];
    if !this.services_ready() {
        return Some(Unavailable {
            message: if this.live.as_ref().is_some_and(|live| live.error.is_some()) {
                t.tr("Terminal host disconnected.", "终端宿主已断开。")
            } else {
                t.tr("Connecting…", "正在连接…")
            },
            inspect_worktree: false,
        });
    }
    if this
        .live_terminal
        .panels
        .get(&this.active)
        .is_some_and(|p| p.home_sign_in)
    {
        return None;
    }
    if row.project.is_empty() {
        return Some(Unavailable {
            message: t.tr(
                "Select a project to open a terminal.",
                "选择项目后即可打开终端。",
            ),
            inspect_worktree: false,
        });
    }
    if !this.live.as_ref().is_some_and(|live| {
        live.projects
            .iter()
            .any(|p| p.path == row.project && !p.missing)
    }) {
        return Some(Unavailable {
            message: t.tr("Project folder unavailable.", "项目目录不可用。"),
            inspect_worktree: false,
        });
    }
    if !row.live.is_draft() && !row.live.current() {
        return Some(Unavailable {
            message: if row.live.error.is_some() {
                t.tr("Could not open this session.", "无法打开此会话。")
            } else {
                t.tr("Loading conversation…", "正在载入会话…")
            },
            inspect_worktree: false,
        });
    }
    if row.workspace_folder().is_none() {
        if let Some(wt) = row.worktree.as_ref() {
            if wt.path.is_empty() || wt.branch.is_empty() {
                return Some(Unavailable {
                    message: t.tr(
                        "Worktree metadata is corrupted.",
                        "工作树元数据已损坏，无法打开终端。",
                    ),
                    inspect_worktree: false,
                });
            }
            let message = match wt.state.as_str() {
                "creating" | "setup" => t.tr("Worktree is being prepared…", "工作树正在准备中…"),
                "setup-failed" => t.tr("Worktree setup failed.", "工作树环境准备失败。"),
                "missing" | "removed" | "gone" => {
                    t.tr("Worktree folder is unavailable.", "工作树目录不可用。")
                }
                _ => t.tr("Worktree is not ready.", "工作树尚未就绪。"),
            };
            return Some(Unavailable {
                message,
                inspect_worktree: true,
            });
        }
        return Some(Unavailable {
            message: t.tr("Workspace folder unavailable.", "工作目录不可用。"),
            inspect_worktree: false,
        });
    }
    None
}

impl Workbench {
    pub(crate) fn open_agent_login_terminal(
        &mut self,
        agent_id: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.is_remote_workspace() || !self.services_ready() {
            self.notice(
                self.theme.tr("Sign in on this computer.", "请在本机登录。"),
                cx,
            );
            return;
        }
        let current = self.sessions.get(self.active).map(|s| s.project.as_str());
        let folder = self.live.as_ref().and_then(|live| {
            live.projects
                .iter()
                .filter(|p| !p.missing && !p.path.is_empty())
                .min_by_key(|p| Some(p.path.as_str()) != current)
                .map(|p| p.path.clone())
        });
        let Some(folder) = folder else {
            // No project folder is open: run host `terminals.signIn` in the user's home folder.
            self.close_settings(window, cx);
            if self.page != crate::Page::Chat {
                self.navigate(crate::Page::Chat, window, cx);
            }
            self.show_pane(Some(crate::Pane::Terminal), cx);
            let id = self.active;
            let (cols, rows) = self
                .live_terminal
                .panels
                .get(&id)
                .and_then(|p| p.size)
                .unwrap_or((80, 24));
            if !self.start_home_sign_in_terminal(
                agent_id.to_owned(),
                key.to_owned(),
                cols,
                rows,
                cx,
            ) {
                self.run_live_agent_action_for(
                    "copySignIn",
                    Some(agent_id.to_owned()),
                    json!({"action":"agentCopySignIn","agentId":agent_id,"key":key,"confirmed":true}),
                    cx,
                );
            }
            return;
        };
        let new_session = self.page != crate::Page::Chat || Some(folder.as_str()) != current;
        self.close_settings(window, cx);
        if new_session {
            self.new_session(Some(folder), window, cx);
        }
        if let Some(error) = unavailable(self) {
            self.notice(error.message, cx);
            return;
        }
        self.show_pane(Some(crate::Pane::Terminal), cx);
        self.load_terminals(cx);
        if let Some(panel) = self.live_terminal.panels.get_mut(&self.active)
            && !panel.remote
            && !panel.restricted
            && !panel.creating()
            && panel.error != Some(Action::List)
            && panel.sign_in.is_none()
        {
            panel.new_requested = false;
            panel.sign_in = Some((agent_id.to_owned(), key.to_owned()));
            panel.focus_requested = true;
            cx.notify();
        } else {
            self.notice(
                self.theme
                    .tr("Could not open a sign-in terminal.", "无法打开登录终端。"),
                cx,
            );
        }
    }

    pub(super) fn create_live_terminal(&mut self, split: bool, cx: &mut Context<Self>) {
        self.create_terminal_for(split, None, cx);
    }

    fn create_terminal_for(
        &mut self,
        split: bool,
        sign_in: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if unavailable(self).is_some() {
            return;
        }
        self.load_terminals(cx);
        let Some(panel) = self.live_terminal.panels.get_mut(&self.active) else {
            return;
        };
        if panel.restricted || panel.creating() || panel.error == Some(Action::List) {
            return;
        }
        // Explicitly opening a blank terminal supersedes a queued sign-in. Never
        // attach a login command to an unrelated shortcut or a split action.
        panel.sign_in = None;
        panel.new_requested = false;
        if !panel.loaded || panel.size.is_none() {
            panel.new_requested = sign_in.is_none();
            panel.sign_in = sign_in;
            cx.notify();
            return;
        }
        let (cols, rows) = panel.size.unwrap();
        panel.error = None;
        let mut request = json!({"cols": cols, "rows": rows});
        if let Some((id, key)) = sign_in {
            if panel.remote || panel.restricted {
                return;
            }
            request["signIn"] = json!({"agentId":id, "key":key, "confirmed":true});
        }
        self.terminal_request(Action::Create { split }, None, request, cx);
        cx.notify();
    }

    pub(super) fn restart_live_terminal(&mut self, tab: usize, cx: &mut Context<Self>) {
        if unavailable(self).is_some() {
            return;
        }
        let id = self.active;
        let Some(row) = self.sessions.get(id) else {
            return;
        };
        let Some(workspace) = row.workspace_folder() else {
            return;
        };
        let draft = row.live.is_draft();
        let session = row.live.session_key();
        let remote = self.is_remote_workspace();
        let Some(panel) = self.live_terminal.panels.get_mut(&id).filter(|panel| {
            !panel.restricted && panel.matches_binding(workspace, draft, session, remote)
        }) else {
            return;
        };
        if panel.confirm.is_some()
            || panel.restarting(tab)
            || !panel
                .tab(tab)
                .is_some_and(|target| target.info.exit_code.is_some())
        {
            return;
        }
        panel.right = panel.split == Some(tab);
        panel.error = None;
        self.panes.terminal.selection = None;
        self.terminal_request(Action::Restart, Some(tab), json!({}), cx);
        cx.notify();
    }

    fn send_live_terminal_control(&mut self, action: Action, tab: usize, cx: &mut Context<Self>) {
        if unavailable(self).is_some() || self.is_remote_workspace() {
            return;
        }
        let id = self.active;
        let Some(row) = self.sessions.get(id) else {
            return;
        };
        if row.live.is_draft() || row.live.session_key().is_none() {
            return;
        }
        let Some(workspace) = row.workspace_folder() else {
            return;
        };
        let session = row.live.session_key();
        let Some(panel) = self.live_terminal.panels.get_mut(&id).filter(|panel| {
            !panel.remote
                && !panel.restricted
                && panel.matches_binding(workspace, false, session, false)
        }) else {
            return;
        };
        if panel.control_pending(tab).is_some() || panel.tab(tab).is_none() {
            return;
        }
        panel.error = None;
        self.terminal_request(action, Some(tab), json!({}), cx);
        cx.notify();
    }

    pub(super) fn take_over_live_terminal(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.send_live_terminal_control(Action::TakeOver, tab, cx);
    }

    pub(super) fn hand_back_live_terminal(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.send_live_terminal_control(Action::HandBack, tab, cx);
    }

    pub(super) fn revoke_live_terminal_access(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.send_live_terminal_control(Action::RevokeAccess, tab, cx);
    }

    pub(super) fn focus_live_terminal_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        let id = self.active;
        let Some(row) = self.sessions.get(id) else {
            self.focus_terminal_fallback(window, cx);
            return;
        };
        let workspace = row.workspace_folder();
        let draft = row.live.is_draft();
        let session = row.live.session_key();
        let remote = self.is_remote_workspace();
        let fallback_focus = self
            .terminal_bottom_open()
            .then(|| self.layout.bottom_terminal_focus.clone())
            .flatten();
        let Some(panel) = self.live_terminal.panels.get_mut(&id) else {
            if let Some(focus) = fallback_focus {
                focus.focus(window, cx);
            } else {
                self.focus.focus(window, cx);
            }
            return;
        };
        if panel.search.is_some()
            || panel.rename.is_some()
            || panel.confirm.is_some()
            || panel.confirm_close_all.is_some()
        {
            return;
        }
        if !panel.restricted
            && (panel.home_sign_in
                || workspace
                    .is_some_and(|folder| panel.matches_binding(folder, draft, session, remote)))
        {
            if let Some(focus) = panel
                .focused()
                .and_then(|tab| panel.tab(tab))
                .and_then(|target| target.focus.clone())
            {
                panel.focus_requested = false;
                focus.focus(window, cx);
            } else {
                panel.focus_requested = true;
                if let Some(focus) = fallback_focus {
                    focus.focus(window, cx);
                } else {
                    self.focus.focus(window, cx);
                }
            }
        } else if let Some(focus) = fallback_focus {
            focus.focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
    }

    fn retry_restricted_terminal(&mut self, cx: &mut Context<Self>) {
        if unavailable(self).is_some() {
            return;
        }
        self.retry_restricted_terminals(cx);
    }

    pub(super) fn close_live_terminal(
        &mut self,
        target: Option<usize>,
        close_panel: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self.live_terminal.panels.get_mut(&self.active) else {
            return false;
        };
        let Some(id) = target.or_else(|| panel.focused()) else {
            return panel.creating();
        };
        let Some(tab) = panel.tab(id) else {
            return false;
        };
        if tab.info.busy {
            panel.confirm = Some((id, close_panel));
        } else {
            self.terminal_request(Action::Kill { close_panel }, Some(id), json!({}), cx);
        }
        cx.notify();
        true
    }

    fn rename_live_terminal(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.active;
        let Some(panel) = self.live_terminal.panels.get_mut(&owner) else {
            return;
        };
        let Some(target) = panel.tab(tab) else { return };
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(self.theme.tr("Terminal name", "终端名称"))
        });
        input.update(cx, |state, cx| {
            state.set_value(target.info.name.clone(), window, cx);
            state.focus(window, cx);
        });
        let subscription = cx.subscribe(
            &input,
            move |this: &mut Workbench, input, event: &InputEvent, cx| {
                if owner != this.active || input.read(cx).is_composing() {
                    return;
                }
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().trim().to_owned();
                    if let Some(panel) = this.live_terminal.panels.get_mut(&owner) {
                        panel.rename = None;
                        panel.focus_requested = true;
                    }
                    this.terminal_request(Action::Rename, Some(tab), json!({"name": name}), cx);
                    cx.notify();
                }
            },
        );
        panel.rename = Some((tab, input, subscription));
        cx.notify();
    }

    fn refocus_live_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.live_terminal.panels.get_mut(&self.active) {
            if let Some(focus) = panel
                .focused()
                .and_then(|id| panel.tab(id))
                .and_then(|t| t.focus.clone())
            {
                panel.focus_requested = false;
                focus.focus(window, cx);
            } else {
                panel.focus_requested = true;
            }
        }
    }

    fn send_live_terminal_search(
        &mut self,
        tab: usize,
        direction: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.live_terminal.panels.get_mut(&self.active) else {
            return;
        };
        let Some(search) = panel.search.as_mut().filter(|s| s.tab == tab) else {
            return;
        };
        let query = search.query.clone();
        let case_sensitive = search.case_sensitive;
        let regex = search.regex;
        if query.is_empty() {
            search.total = 0;
            search.current = 0;
            search.invalid_regex = false;
            search.truncated = false;
            search.truncated_reason = None;
            search.pending = false;
        } else {
            search.pending = true;
        }
        panel.error = None;
        self.terminal_request(
            Action::Search,
            Some(tab),
            json!({
                "query": query,
                "caseSensitive": case_sensitive,
                "regex": regex,
                "direction": direction,
            }),
            cx,
        );
        cx.notify();
    }

    pub(super) fn open_live_terminal_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = self.active;
        let seed = self
            .terminal_selection_text(window, cx)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']) && s.chars().count() <= 120);
        let Some(tab) = self
            .live_terminal
            .panels
            .get(&owner)
            .and_then(Panel::focused)
        else {
            return;
        };
        let (reuse_input, prev_options, old_tab) = {
            let panel = &self.live_terminal.panels[&owner];
            match panel.search.as_ref() {
                Some(search) if search.tab == tab => (
                    Some(search.input.clone()),
                    (search.case_sensitive, search.regex),
                    None,
                ),
                Some(search) => (
                    None,
                    (search.case_sensitive, search.regex),
                    Some(search.tab),
                ),
                None => (None, (false, false), None),
            }
        };
        if let Some(input) = reuse_input {
            let changed = if let Some(seed) = seed {
                if let Some(search) = self
                    .live_terminal
                    .panels
                    .get_mut(&owner)
                    .and_then(|p| p.search.as_mut())
                {
                    search.query = seed.clone();
                }
                input.update(cx, |state, cx| {
                    state.set_value(seed, window, cx);
                    state.focus(window, cx);
                    if !state.is_composing() {
                        state.select_all(window, cx);
                    }
                });
                true
            } else {
                input.update(cx, |state, cx| {
                    state.focus(window, cx);
                    if !state.is_composing() {
                        state.select_all(window, cx);
                    }
                });
                false
            };
            if changed {
                self.send_live_terminal_search(tab, "current", cx);
            } else {
                cx.notify();
            }
            return;
        }
        if let Some(old_tab) = old_tab {
            self.terminal_request(
                Action::Search,
                Some(old_tab),
                json!({
                    "query": "",
                    "caseSensitive": false,
                    "regex": false,
                    "direction": "current",
                }),
                cx,
            );
        }
        let initial = seed.unwrap_or_default();
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(self.theme.tr("Find…", "查找…")));
        let subscription = cx.subscribe_in(
            &input,
            window,
            move |this: &mut Workbench, state, event: &InputEvent, _window, cx| {
                if owner != this.active || state.read(cx).is_composing() {
                    return;
                }
                match event {
                    InputEvent::Change => {
                        let value = state.read(cx).value().to_string();
                        let should_search = this
                            .live_terminal
                            .panels
                            .get_mut(&owner)
                            .and_then(|panel| panel.search.as_mut())
                            .filter(|s| s.tab == tab && s.query != value)
                            .map(|s| {
                                s.query = value;
                            })
                            .is_some();
                        if should_search {
                            this.send_live_terminal_search(tab, "current", cx);
                        }
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.step_live_terminal_search(!*shift, cx);
                    }
                    _ => {}
                }
            },
        );
        if let Some(panel) = self.live_terminal.panels.get_mut(&owner) {
            panel.search = Some(Search {
                tab,
                input: input.clone(),
                _subscription: subscription,
                query: initial.clone(),
                case_sensitive: prev_options.0,
                regex: prev_options.1,
                total: 0,
                current: 0,
                invalid_regex: false,
                truncated: false,
                truncated_reason: None,
                pending: false,
            });
        }
        input.update(cx, |state, cx| {
            if !initial.is_empty() {
                state.set_value(initial.clone(), window, cx);
            }
            state.focus(window, cx);
            if !initial.is_empty() && !state.is_composing() {
                state.select_all(window, cx);
            }
        });
        if !initial.is_empty() {
            self.send_live_terminal_search(tab, "current", cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn step_live_terminal_search(
        &mut self,
        forward: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((tab, has_query)) = self
            .live_terminal
            .panels
            .get(&self.active)
            .and_then(|panel| panel.search.as_ref())
            .map(|s| (s.tab, !s.query.is_empty()))
        else {
            return false;
        };
        if has_query {
            self.send_live_terminal_search(tab, if forward { "next" } else { "prev" }, cx);
        }
        true
    }

    pub(super) fn close_live_terminal_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self.live_terminal.panels.get_mut(&self.active) else {
            return false;
        };
        let Some(search) = panel.search.take() else {
            return false;
        };
        let tab = search.tab;
        self.refocus_live_terminal(window, cx);
        self.terminal_request(
            Action::Search,
            Some(tab),
            json!({
                "query": "",
                "caseSensitive": false,
                "regex": false,
                "direction": "current",
            }),
            cx,
        );
        cx.notify();
        true
    }

    pub(super) fn toggle_live_terminal_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_open = self
            .live_terminal
            .panels
            .get(&self.active)
            .is_some_and(|panel| panel.search.is_some());
        if is_open {
            self.close_live_terminal_search(window, cx);
        } else {
            self.open_live_terminal_search(window, cx);
        }
    }

    pub(super) fn live_terminal_find_key(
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
        let in_bottom = self.terminal_bottom_open();
        let bottom_active = !in_bottom
            || self.layout.bottom_terminal_used
            || self.bottom_terminal_has_focus(window, cx);
        let Some(panel) = self.live_terminal.panels.get(&self.active) else {
            return false;
        };
        if let Some(search) = panel.search.as_ref() {
            if !is_shift_find && !bottom_active {
                return false;
            }
            if search.input.read(cx).is_composing() {
                return false;
            }
            if is_esc {
                self.close_live_terminal_search(window, cx);
                return true;
            }
            if is_find {
                self.open_live_terminal_search(window, cx);
                return true;
            }
            if is_next || is_prev {
                return self.step_live_terminal_search(is_next, cx);
            }
            return false;
        }
        if is_esc {
            if !bottom_active {
                return false;
            }
            if panel.confirm.is_some() {
                if let Some(panel) = this_panel_mut(&mut self.live_terminal.panels, self.active) {
                    panel.confirm = None;
                }
                self.refocus_live_terminal(window, cx);
                cx.notify();
                return true;
            }
            if panel.confirm_close_all.is_some() {
                self.cancel_close_all_live_terminals(cx);
                self.refocus_live_terminal(window, cx);
                return true;
            }
            if panel.menu.is_some() {
                if let Some(panel) = self.live_terminal.panels.get_mut(&self.active) {
                    panel.menu = None;
                }
                self.refocus_live_terminal(window, cx);
                cx.notify();
                return true;
            }
            if panel.held_input_notice.is_some() {
                if let Some(panel) = self.live_terminal.panels.get_mut(&self.active) {
                    panel.held_input_notice = None;
                }
                cx.notify();
                return true;
            }
            if let Some((_, input, _)) = panel.rename.as_ref() {
                if input.read(cx).is_composing() {
                    return false;
                }
                if let Some(panel) = self.live_terminal.panels.get_mut(&self.active) {
                    panel.rename = None;
                }
                self.refocus_live_terminal(window, cx);
                cx.notify();
                return true;
            }
            return false;
        }
        if is_find && panel.focused().is_some() {
            let owns_focus = if in_bottom {
                self.bottom_terminal_has_focus(window, cx)
                    || (self.layout.bottom_terminal_used
                        && !self.composer.editor_focused(window, cx))
            } else {
                panel.any_tab_focused(window)
                    || panel.rename_focused(window, cx)
                    || self.panel_covers_chat(window)
                    || (self.focus.is_focused(window) && !self.composer.editor_focused(window, cx))
            };
            if is_shift_find || owns_focus {
                self.open_live_terminal_search(window, cx);
                return true;
            }
        }
        false
    }
}

fn empty(t: Theme, label: &'static str) -> Div {
    col()
        .flex_1()
        .w_full()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .p(px(16.))
        .text_center()
        .text_size(px(t.ui))
        .text_color(t.c("text-secondary"))
        .child(icon("ComputerTerminal01Icon", 20., t.c("text-disabled")))
        .child(label)
}

fn tabbar(
    owner: usize,
    panel: &Panel,
    t: Theme,
    width: f32,
    docked: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let allow_split = width >= SPLIT_MIN;
    let mut strip = row()
        .id("terminal-live-tabs")
        .role(Role::TabList)
        .h_full()
        .gap(px(3.));
    for tab in &panel.tabs {
        let id = tab.id;
        let name = tab.info.name.clone();
        if let Some((_, input, _)) = panel.rename.as_ref().filter(|(target, _, _)| *target == id) {
            strip = strip.child(
                row()
                    .w(px(144.))
                    .gap(px(3.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(input).with_size(Size::XSmall)),
                    )
                    .child(
                        icon_tool_btn("term-live-rename-cancel", "Cancel01Icon", false, false, t)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(panel) = this.live_terminal.panels.get_mut(&this.active)
                                {
                                    panel.rename = None;
                                }
                                this.refocus_live_terminal(window, cx);
                                cx.notify();
                            })),
                    ),
            );
            continue;
        }
        let focused = panel.focused() == Some(id);
        let visible = panel.selected == Some(id) || (allow_split && panel.split == Some(id));
        let fg = t.c(if focused {
            "text-primary"
        } else if visible {
            "text-secondary"
        } else {
            "text-tertiary"
        });
        let ghost = name.clone();
        let close = format!("{} {name}", t.tr("Close", "关闭"));
        strip = strip.child(
            terminal_tab(("live-terminal-tab", id), &name, visible, focused, t)
                .on_drag(
                    TermTabDrag {
                        row: owner,
                        tab: id,
                    },
                    move |_, _, _, cx| cx.new(|_| TermTabDragView(t, ghost.clone())),
                )
                .drag_over::<TermTabDrag>(move |s, d, _, _| {
                    if d.row == owner && d.tab != id {
                        s.bg(t.c("control-on-tint"))
                            .border_1()
                            .border_color(t.c("control-on"))
                    } else {
                        s
                    }
                })
                .on_drop(cx.listener(move |this, d: &TermTabDrag, _, cx| {
                    if d.row == owner && owner == this.active {
                        this.move_live_terminal_tab(d.tab, id, cx);
                    }
                }))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.is_middle_click() {
                        this.close_live_terminal(Some(id), false, cx);
                    } else if is_double_click(event) {
                        this.rename_live_terminal(id, window, cx);
                    } else if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                        panel.select(id, allow_split);
                        cx.notify();
                    }
                }))
                .child(icon("ComputerTerminal01Icon", 13.5, fg))
                .child(div().min_w_0().truncate().child(name))
                .when_some(
                    control::tab_badge(&tab.info, panel.remote, t),
                    |d, badge| d.child(badge),
                )
                .child(
                    terminal_close(("live-terminal-close", id), close, visible, t).on_click(
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_live_terminal(Some(id), false, cx);
                        }),
                    ),
                ),
        );
    }
    let split = panel.split.is_some();
    let search_open = panel.search.is_some();
    let creating = panel.creating();
    let focused_tab = panel.focused();
    let show_launch_menu = has_launch_menu(panel);
    let menu_open = panel.menu;
    tab_strip(t, docked)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_x_scrollbar()
                .child(strip),
        )
        .when(creating, |d| {
            d.child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(t.tr("Starting…", "正在启动…")),
            )
        })
        .when(!panel.tabs.is_empty(), |d| {
            d.child(
                icon_tool_btn("term-live-search", "Search01Icon", search_open, false, t)
                    .role(Role::Button)
                    .aria_label(t.tr("Find in terminal", "在终端中查找"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_live_terminal_search(window, cx);
                    })),
            )
            .when_some(focused_tab, |r, tab_id| {
                r.child(
                    icon_tool_btn("term-live-clear", "Delete02Icon", false, false, t)
                        .role(Role::Button)
                        .aria_label(t.tr("Clear terminal", "清空终端"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.clear_live_terminal(tab_id, cx);
                            this.refocus_live_terminal(window, cx);
                        })),
                )
            })
            .child(
                icon_tool_btn(
                    "term-live-actions-menu",
                    "MoreHorizontalIcon",
                    menu_open == Some(TabMenu::CloseMenu),
                    false,
                    t,
                )
                .role(Role::Button)
                .aria_label(t.tr("More terminal actions", "更多终端操作"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                        panel.menu = if panel.menu == Some(TabMenu::CloseMenu) {
                            None
                        } else {
                            Some(TabMenu::CloseMenu)
                        };
                        cx.notify();
                    }
                })),
            )
        })
        .when(
            allow_split && !panel.tabs.is_empty() && !panel.home_sign_in,
            |d| {
                d.child(
                    icon_tool_btn("term-live-split", "Layout2ColumnIcon", split, creating, t)
                        .role(Role::Button)
                        .aria_label(if split {
                            t.tr("Unsplit", "取消拆分")
                        } else {
                            t.tr("Split", "拆分")
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let Some(panel) = this.live_terminal.panels.get_mut(&this.active)
                            else {
                                return;
                            };
                            if panel.creating() {
                                return;
                            }
                            if panel.split.take().is_some() {
                                panel.right = false;
                                panel.focus_requested = true;
                            } else if let Some(other) =
                                panel.tabs.iter().find(|tab| Some(tab.id) != panel.selected)
                            {
                                panel.split = Some(other.id);
                                panel.right = true;
                                panel.focus_requested = true;
                            } else {
                                this.create_live_terminal(true, cx);
                            }
                            cx.notify();
                        })),
                )
            },
        )
        .when(!panel.home_sign_in, |d| {
            d.child(
                icon_tool_btn("term-live-new", "PlusSignIcon", false, creating, t)
                    .role(Role::Button)
                    .aria_label(t.tr("New terminal", "新建终端"))
                    .on_click(cx.listener(|this, _, _, cx| this.create_live_terminal(false, cx))),
            )
            .when(show_launch_menu, |r| {
                r.child(
                    icon_tool_btn(
                        "term-live-new-menu",
                        "ArrowDown01Icon",
                        menu_open == Some(TabMenu::NewMenu),
                        creating,
                        t,
                    )
                    .role(Role::Button)
                    .aria_label(if !panel.remote && !panel.scripts.is_empty() {
                        t.tr("Folders & project scripts", "目录与项目脚本")
                    } else {
                        t.tr("New terminal in…", "在目录中新建终端…")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                            panel.menu = if panel.menu == Some(TabMenu::NewMenu) {
                                None
                            } else {
                                Some(TabMenu::NewMenu)
                            };
                            cx.notify();
                        }
                    })),
                )
            })
        })
        .when(docked, |strip| strip.child(dock_actions(t, cx)))
}

fn ansi(code: i32, t: Theme) -> Option<Hsla> {
    const PALETTE: [&str; 16] = [
        "ansi-black",
        "ansi-red",
        "ansi-green",
        "ansi-yellow",
        "ansi-blue",
        "ansi-magenta",
        "ansi-cyan",
        "ansi-white",
        "ansi-bright-black",
        "ansi-bright-red",
        "ansi-bright-green",
        "ansi-bright-yellow",
        "ansi-bright-blue",
        "ansi-bright-magenta",
        "ansi-bright-cyan",
        "ansi-bright-white",
    ];
    if (256..=0x00ff_ffff + 256).contains(&code) {
        return Some(gpui::rgb((code - 256) as u32).into());
    }
    PALETTE
        .get(usize::try_from(code).ok()?)
        .map(|name| t.c(name))
}

fn search_bar(
    search: &Search,
    pane_width: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let tab = search.tab;
    let input = search.input.clone();
    let case_sensitive = search.case_sensitive;
    let regex = search.regex;
    let total = search.total;
    let current = search.current;
    let invalid_regex = search.invalid_regex;
    let truncated = search.truncated;
    let truncated_reason = search.truncated_reason;
    let pending = search.pending;
    let has_query = !search.query.is_empty();

    let count_text = if !has_query {
        String::new()
    } else if invalid_regex {
        t.tr("Invalid regex", "正则无效").to_string()
    } else if pending && total == 0 {
        "…".to_string()
    } else if total == 0 && truncated {
        match truncated_reason {
            Some(TruncatedReason::Timeout) => t.tr("Timed out", "搜索超时").to_string(),
            Some(TruncatedReason::Line) => t.tr("Line limit", "超长行截断").to_string(),
            _ => t.tr("Truncated", "结果截断").to_string(),
        }
    } else if total == 0 {
        t.tr("No results", "无结果").to_string()
    } else if truncated {
        format!("{current} / {total}+")
    } else {
        format!("{current} / {total}")
    };

    let notice_text =
        (has_query && truncated && !invalid_regex).then_some(match truncated_reason {
            Some(TruncatedReason::Timeout) => t.tr(
                "Search timed out — results may be incomplete",
                "搜索超时，结果可能不完整",
            ),
            Some(TruncatedReason::Matches) => {
                t.tr("Showing first 1,500 matches", "仅显示前 1,500 处匹配")
            }
            Some(TruncatedReason::Line) => t.tr(
                "Long lines were truncated during search",
                "搜索已截断超长历史行",
            ),
            None => t.tr("Search results were truncated", "搜索结果已截断"),
        });

    col()
        .id(("term-live-search-bar", tab))
        .absolute()
        .top(px(8.))
        .right(px(10.))
        .max_w(px((pane_width - 16.).max(180.)))
        .occlude()
        .rounded(px(8.))
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(if invalid_regex {
            t.c("danger")
        } else if truncated {
            t.c("warning")
        } else {
            t.c("border-default")
        })
        .shadow_md()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(cx.listener(|_, _, _, cx| {
            cx.stop_propagation();
        }))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if this.live_terminal_find_key(event, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
        }))
        .child(
            row()
                .w_full()
                .h(px(30.))
                .px(px(6.))
                .gap(px(3.))
                .child(icon("Search01Icon", 12.5, t.c("text-tertiary")))
                .child(
                    div().flex_1().min_w(px(64.)).w(px(124.)).child(
                        Input::new(&input)
                            .with_size(Size::XSmall)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .text_size(px(12.))
                            .text_color(t.c("text-primary")),
                    ),
                )
                .when(!count_text.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .px(px(3.))
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(
                                if invalid_regex || (total == 0 && !pending && !truncated) {
                                    t.c("danger")
                                } else if truncated {
                                    t.c("warning")
                                } else {
                                    t.c("text-tertiary")
                                },
                            )
                            .child(count_text),
                    )
                })
                .child(
                    div()
                        .id(("term-live-search-case", tab))
                        .role(Role::Button)
                        .aria_label(t.tr("Match case", "区分大小写"))
                        .flex_none()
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
                            let changed = this
                                .live_terminal
                                .panels
                                .get_mut(&this.active)
                                .and_then(|panel| panel.search.as_mut())
                                .filter(|s| s.tab == tab)
                                .map(|s| {
                                    s.case_sensitive = !s.case_sensitive;
                                    !s.query.is_empty()
                                });
                            if let Some(has_query) = changed {
                                if has_query {
                                    this.send_live_terminal_search(tab, "current", cx);
                                } else {
                                    cx.notify();
                                }
                            }
                        }))
                        .child("Aa"),
                )
                .child(
                    div()
                        .id(("term-live-search-regex", tab))
                        .role(Role::Button)
                        .aria_label(t.tr("Use regular expression", "使用正则表达式"))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(20.))
                        .px(px(5.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(regex, |d| {
                            d.bg(t.c("bg-selected")).text_color(t.c("text-primary"))
                        })
                        .when(!regex, |d| {
                            d.text_color(t.c("text-tertiary"))
                                .hover(|s| s.bg(t.c("bg-hover")))
                        })
                        .font_family(MONO_FONT)
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let changed = this
                                .live_terminal
                                .panels
                                .get_mut(&this.active)
                                .and_then(|panel| panel.search.as_mut())
                                .filter(|s| s.tab == tab)
                                .map(|s| {
                                    s.regex = !s.regex;
                                    !s.query.is_empty()
                                });
                            if let Some(has_query) = changed {
                                if has_query {
                                    this.send_live_terminal_search(tab, "current", cx);
                                } else {
                                    cx.notify();
                                }
                            }
                        }))
                        .child(".*"),
                )
                .child(
                    icon_tool_btn(
                        "term-live-search-prev",
                        "ArrowUp01Icon",
                        false,
                        total == 0,
                        t,
                    )
                    .role(Role::Button)
                    .aria_label(t.tr("Previous match", "上一个匹配项"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if total > 0 {
                            this.step_live_terminal_search(false, cx);
                        }
                    })),
                )
                .child(
                    icon_tool_btn(
                        "term-live-search-next",
                        "ArrowDown01Icon",
                        false,
                        total == 0,
                        t,
                    )
                    .role(Role::Button)
                    .aria_label(t.tr("Next match", "下一个匹配项"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if total > 0 {
                            this.step_live_terminal_search(true, cx);
                        }
                    })),
                )
                .child(
                    icon_tool_btn("term-live-search-close", "Cancel01Icon", false, false, t)
                        .role(Role::Button)
                        .aria_label(t.tr("Close find", "关闭查找"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_live_terminal_search(window, cx);
                        })),
                ),
        )
        .when_some(notice_text, |d, note| {
            d.child(
                row()
                    .w_full()
                    .px(px(8.))
                    .py(px(3.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(t.c("warning"))
                            .child(note),
                    ),
            )
        })
}

fn terminal_agent_label(
    this: &Workbench,
    id: usize,
    owner_agent_id: Option<&str>,
) -> gpui::SharedString {
    if let Some(owner_id) = owner_agent_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(name) = this.live.as_ref().and_then(|live| {
            live.agents()
                .iter()
                .find(|a| a.id == owner_id)
                .map(|a| a.name.as_str())
                .filter(|name| !name.trim().is_empty())
        }) {
            return name.to_owned().into();
        }
        return owner_id.to_owned().into();
    }
    reply::session_agent_label(this, id)
}

#[allow(clippy::too_many_arguments)]
fn viewport(
    this: &mut Workbench,
    project: usize,
    tab: usize,
    side: TermSide,
    is_split: bool,
    pane_width: f32,
    metrics: Metrics,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let id = this.active;
    let t = this.theme;
    let local_started = !this.is_remote_workspace()
        && this
            .sessions
            .get(id)
            .is_some_and(|row| !row.live.is_draft() && row.live.session_key().is_some());
    let (
        search_active,
        search_bar_el,
        focus,
        input,
        screen,
        info,
        restarting,
        selected,
        pending_control,
        held_notice,
        remote,
        home_sign_in,
        sign_in_status,
    ) = {
        let panel = this.live_terminal.panels.get_mut(&id).unwrap();
        let remote = panel.remote;
        let home_sign_in = panel.home_sign_in;
        let selected = panel.focused() == Some(tab);
        let restarting = panel.restarting(tab);
        let pending_control = panel.control_pending(tab);
        let held_notice = panel.held_input_notice == Some(tab);
        let search_focused = panel.search_focused(window, cx);
        let can_autofocus = selected
            && panel.focus_requested
            && this.overlay.is_none()
            && panel.rename.is_none()
            && panel.confirm.is_none()
            && panel.confirm_close_all.is_none()
            && panel.search.is_none()
            && !search_focused;
        let search_active = panel
            .search
            .as_ref()
            .is_some_and(|s| s.tab == tab && !s.query.is_empty());
        let search_bar_el = panel
            .search
            .as_ref()
            .filter(|s| s.tab == tab)
            .map(|s| search_bar(s, pane_width, t, cx));
        let Some(target) = panel.tabs.iter_mut().find(|target| target.id == tab) else {
            return div();
        };
        let focus = target
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let workbench = cx.weak_entity();
        let input = target
            .input
            .get_or_insert_with(|| {
                cx.new(|_| TextInput {
                    workbench,
                    row: id,
                    tab,
                    focus: focus.clone(),
                    marked: String::new(),
                })
            })
            .clone();
        let screen = target.screen.clone();
        let info = target.info.clone();
        let sign_in_status = target.sign_in_status.clone();
        if can_autofocus {
            panel.focus_requested = false;
            focus.focus(window, cx);
        }
        (
            search_active,
            search_bar_el,
            focus,
            input,
            screen,
            info,
            restarting,
            selected,
            pending_control,
            held_notice,
            remote,
            home_sign_in,
            sign_in_status,
        )
    };
    let exit = info.exit_code;
    let agent = terminal_agent_label(this, id, info.owner_agent_id.as_deref());
    let allow_local_control = local_started && !remote;
    let agent_exclusive = allow_local_control && info.is_agent_exclusive();
    let agent_locked = allow_local_control && info.blocks_user_input();
    if agent_locked && !input.read(cx).marked.is_empty() {
        input.update(cx, |state, _| state.marked.clear());
    }
    let typing = selected && focus.is_focused(window) && exit.is_none() && !agent_locked;
    let marked = if agent_locked {
        String::new()
    } else {
        input.read(cx).marked.clone()
    };
    let mut output = selection::Output::live(&screen.lines, focus.clone());
    let selection = this.panes.terminal.selection.as_ref().filter(|_| selected);
    let mut buffer = col()
        .relative()
        .w_full()
        .h_full()
        .overflow_hidden()
        .p(px(PADDING))
        .font_family(this.settings.terminal_family())
        .text_size(px(metrics.font))
        .line_height(px(metrics.line))
        .text_color(t.c("text-primary"));
    let mut runs = screen.runs.iter().peekable();
    let search_highlights = search_active
        .then(|| screen.search.as_ref().map(|s| s.highlights.as_slice()))
        .flatten()
        .unwrap_or(&[]);
    for (y, line) in screen.lines.iter().enumerate() {
        let mut styles = Vec::new();
        while let Some(&&(row, start, end, fg, bg, bold)) = runs.peek() {
            if row > y {
                break;
            }
            runs.next();
            let end = end.min(line.len());
            if row != y || start >= end || line.get(start..end).is_none() {
                continue;
            }
            styles.push((
                start..end,
                HighlightStyle {
                    color: ansi(fg, t),
                    background_color: ansi(bg, t),
                    font_weight: bold.then_some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            ));
        }
        if !search_highlights.is_empty() {
            let mut match_overlays = Vec::new();
            let mut active_overlays = Vec::new();
            for &(row, start, end, active) in search_highlights {
                if row != y {
                    continue;
                }
                let end = end.min(line.len());
                if start >= end || line.get(start..end).is_none() {
                    continue;
                }
                if active {
                    active_overlays.push((
                        start..end,
                        HighlightStyle {
                            color: Some(t.c("terminal-match-active-fg")),
                            background_color: Some(t.c("terminal-match-active")),
                            ..Default::default()
                        },
                    ));
                } else {
                    match_overlays.push((
                        start..end,
                        HighlightStyle {
                            color: Some(t.c("terminal-match-fg")),
                            background_color: Some(t.c("terminal-match")),
                            ..Default::default()
                        },
                    ));
                }
            }
            if !match_overlays.is_empty() {
                styles = selection::overlay_highlights(styles, &match_overlays);
            }
            if !active_overlays.is_empty() {
                styles = selection::overlay_highlights(styles, &active_overlays);
            }
        }
        buffer = buffer.child(
            div()
                .flex_none()
                .w_full()
                .h(px(metrics.line))
                .whitespace_nowrap()
                .child(output.render_styled_line(y, selection, t, styles)),
        );
    }
    let left = PADDING + screen.cursor_x as f32 * metrics.cell;
    let top =
        PADDING + screen.cursor_y.min(screen.lines.len().saturating_sub(1)) as f32 * metrics.line;
    if typing && screen.cursor_y < screen.lines.len() {
        buffer = buffer.child(
            div()
                .absolute()
                .top(px(top))
                .left(px(left))
                .h(px(metrics.line))
                .min_w(px(2.))
                .bg(t.c("text-primary"))
                .text_color(t.c("bg-code-block"))
                .child(marked),
        );
    }
    let input_focus = focus.clone();
    let click_focus = focus.clone();
    let right_click_focus = focus.clone();
    let handler = div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(metrics.cell))
        .h(px(metrics.line))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    if exit.is_none() && !agent_locked {
                        window.handle_input(
                            &input_focus,
                            ElementInputHandler::new(bounds, input.clone()),
                            cx,
                        );
                    }
                },
            )
            .size_full(),
        );
    let body = output.interactive(buffer, handler, project, tab, side, this, cx);
    let owner_bar = (allow_local_control || (!remote && info.local_url.is_some()))
        .then(|| {
            control::owner_strip(
                tab,
                &info,
                agent.as_ref(),
                pending_control,
                pane_width,
                t,
                cx,
            )
        })
        .flatten();
    let password_bar = allow_local_control
        .then(|| control::password_strip(&info, agent.as_ref(), pane_width, t))
        .flatten();
    let sign_in_bar = sign_in_status.as_ref().map(|banner| {
        let sign_in_agent_name = this
            .live
            .as_ref()
            .and_then(|live| {
                live.agents()
                    .iter()
                    .find(|a| a.id == banner.agent_id)
                    .map(|a| a.name.clone())
            })
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| banner.agent_id.clone());
        control::sign_in_strip(tab, banner, &sign_in_agent_name, home_sign_in, t, cx)
    });
    let has_password_bar = password_bar.is_some();
    let has_control_pill = allow_local_control && exit.is_none() && info.control != Control::Idle;
    let overlay_bottom = if has_password_bar { 38.0 } else { 10.0 };
    let control_bar = allow_local_control
        .then(|| {
            control::control_overlay(
                tab,
                &info,
                agent.as_ref(),
                pending_control,
                held_notice,
                overlay_bottom,
                pane_width,
                t,
                cx,
            )
        })
        .flatten();
    let mut view = col()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .bg(t.c("bg-code-block"))
        .when(agent_exclusive, |d| {
            d.border_2().border_color(t.c("control-light-1"))
        })
        .track_focus(&focus)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                    panel.focus_side(side == TermSide::Right);
                    panel.focus_requested = false;
                }
                click_focus.focus(window, cx);
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, window, cx| {
                if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                    panel.focus_side(side == TermSide::Right);
                    panel.focus_requested = false;
                }
                right_click_focus.focus(window, cx);
                cx.notify();
            }),
        )
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let locked = !this.is_remote_workspace()
                && this
                    .live_terminal
                    .panels
                    .get(&id)
                    .filter(|panel| !panel.remote)
                    .and_then(|panel| panel.tab(tab))
                    .is_some_and(|target| target.info.blocks_user_input());
            if locked {
                if control::is_modifier_only_key(&event.keystroke) {
                    return;
                }
                let has_selection = this.has_terminal_selection(window, cx);
                if control::is_ctrl_c_interrupt(
                    &event.keystroke,
                    this.settings.terminal_ctrl_c_copy,
                    has_selection,
                ) {
                    this.interrupt_live_terminal(tab, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if control::is_readonly_terminal_shortcut(
                    &event.keystroke,
                    this.settings.terminal_ctrl_c_copy,
                    has_selection,
                ) {
                    if matches_binding(&event.keystroke, "Esc")
                        && !has_selection
                        && let Some(panel) = this.live_terminal.panels.get_mut(&id)
                        && panel.held_input_notice == Some(tab)
                    {
                        panel.held_input_notice = None;
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    this.live_terminal_key(id, tab, event, window, cx);
                    return;
                }
                if let Some(panel) = this.live_terminal.panels.get_mut(&id) {
                    panel.held_input_notice = Some(tab);
                }
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            this.live_terminal_key(id, tab, event, window, cx);
        }))
        .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
            if this.active != id {
                return;
            }
            let dy = event.delta.pixel_delta(px(metrics.line)).y.as_f32();
            if dy != 0. {
                let lines = -(dy / metrics.line)
                    .abs()
                    .ceil()
                    .copysign(dy)
                    .clamp(-10000., 10000.) as i32;
                this.terminal_request(Action::Scroll, Some(tab), json!({"lines": lines}), cx);
                cx.stop_propagation();
            }
        }))
        .when(is_split, |d| {
            d.child(div().flex_none().w_full().h(px(2.)).bg(t.c(if selected {
                "control-on"
            } else {
                "bg-subtle"
            })))
        })
        .when_some(owner_bar, |d, bar| d.child(bar))
        .child(div().relative().flex_1().min_h_0().w_full().child(body))
        .when_some(password_bar, |d, bar| d.child(bar))
        .when_some(sign_in_bar, |d, bar| d.child(bar));
    if screen.top < screen.base {
        let delta = screen.base.saturating_sub(screen.top);
        let jump_lines = delta.min(i32::MAX as usize) as i32;
        let scroll_bottom = if exit.is_some() {
            36.
        } else if has_control_pill && has_password_bar {
            78.
        } else if has_control_pill {
            50.
        } else if has_password_bar {
            38.
        } else {
            8.
        };
        view = view.child(
            row()
                .id(("term-live-scroll-bottom", tab))
                .role(Role::Button)
                .aria_label(t.tr("Jump to bottom", "回到底部"))
                .absolute()
                .right(px(10.))
                .bottom(px(scroll_bottom))
                .px(px(7.))
                .h(px(22.))
                .rounded(px(6.))
                .bg(t.c("bg-surface"))
                .border_1()
                .border_color(t.c("border-default"))
                .shadow_sm()
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .font_family(MONO_FONT)
                .text_size(px(11.))
                .text_color(t.c("text-secondary"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.terminal_request(
                        Action::Scroll,
                        Some(tab),
                        json!({"lines": jump_lines}),
                        cx,
                    );
                    this.refocus_live_terminal(window, cx);
                }))
                .child(format!("↑ {delta}")),
        );
    }
    if let Some(bar) = search_bar_el {
        view = view.child(bar);
    }
    if let Some(overlay) = control_bar {
        view = view.child(overlay);
    }
    if let Some(code) = exit {
        let restart_label = if restarting {
            t.tr("Restarting…", "正在重启…")
        } else {
            t.tr("Restart", "重启")
        };
        view = view.child(
            row()
                .absolute()
                .bottom_0()
                .w_full()
                .h(px(34.))
                .px(px(10.))
                .gap(px(8.))
                .occlude()
                .bg(t.c("bg-surface"))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(12.))
                .text_color(t.c("text-secondary"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(div().min_w_0().flex_1().truncate().child(format!(
                    "{} {code}",
                    t.tr("Exited with code", "已退出，退出码")
                )))
                .child(
                    pane_btn(
                        ("term-live-restart", tab),
                        Some("RefreshIcon"),
                        restart_label,
                        false,
                        restarting,
                        t,
                    )
                    .role(Role::Button)
                    .aria_label(restart_label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.restart_live_terminal(tab, cx);
                    })),
                ),
        );
    }
    view
}

fn preserved_drafts_strip(count: usize, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let message = if t.zh {
        format!("已有 {count} 个主项目终端在后台继续运行，可在同项目新建本地会话并打开终端找回。")
    } else if count == 1 {
        "1 main-project terminal is still running in the background. Open a local new session in this project to reclaim it.".to_owned()
    } else {
        format!(
            "{count} main-project terminals are still running in the background. Open a local new session in this project to reclaim them."
        )
    };
    row()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .px(px(8.))
        .py(px(5.))
        .bg(t.c("bg-subtle"))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .text_size(px(11.5))
        .text_color(t.c("text-secondary"))
        .child(icon("ComputerTerminal01Icon", 13., t.c("text-tertiary")))
        .child(div().flex_1().min_w_0().child(message))
        .child(
            icon_tool_btn(
                "term-live-dismiss-preserved",
                "Cancel01Icon",
                false,
                false,
                t,
            )
            .role(Role::Button)
            .aria_label(t.tr("Dismiss", "关闭"))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                    panel.preserved_drafts = 0;
                    cx.notify();
                }
            })),
        )
}

fn error_strip(action: Action, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let message = match action {
        Action::List => t.tr("Could not load terminals.", "无法载入终端列表。"),
        Action::Create { .. } => t.tr("Could not start the shell.", "无法启动 Shell。"),
        Action::Input => t.tr("Could not send input.", "无法发送终端输入。"),
        Action::Resize => t.tr("Could not resize terminal.", "无法调整终端大小。"),
        Action::Scroll => t.tr("Could not scroll terminal.", "无法滚动终端。"),
        Action::Search => t.tr("Could not search terminal.", "无法搜索终端。"),
        Action::Restart => t.tr("Could not restart terminal.", "无法重启终端。"),
        Action::Kill { .. } => t.tr("Could not stop terminal.", "无法停止终端。"),
        Action::Rename => t.tr("Could not rename terminal.", "无法重命名终端。"),
        Action::RunReply => t.tr("Could not run reply command.", "无法运行回复中的命令。"),
        Action::TakeOver => t.tr("Could not take over terminal.", "无法接管终端。"),
        Action::HandBack => t.tr("Could not hand back terminal.", "无法交还终端。"),
        Action::RevokeAccess => t.tr(
            "Could not revoke terminal access.",
            "无法撤销终端访问权限。",
        ),
    };
    let retry = matches!(action, Action::List | Action::Resize | Action::Search);
    row()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .px(px(8.))
        .py(px(4.))
        .text_color(t.c("danger"))
        .text_size(px(12.))
        .child(div().flex_1().child(message))
        .child(
            pane_btn(
                "term-live-clear-error",
                None,
                if retry {
                    t.tr("Retry", "重试")
                } else {
                    t.tr("Dismiss", "关闭")
                },
                false,
                false,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let retry_search = action == Action::Search
                    && this
                        .live_terminal
                        .panels
                        .get(&this.active)
                        .and_then(|panel| panel.search.as_ref())
                        .is_some_and(|s| !s.query.is_empty());
                let search_tab = this
                    .live_terminal
                    .panels
                    .get(&this.active)
                    .and_then(|panel| panel.search.as_ref())
                    .map(|s| s.tab);
                if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                    panel.error = None;
                    panel.new_requested = false;
                    panel.sign_in = None;
                }
                if retry_search && let Some(tab) = search_tab {
                    this.send_live_terminal_search(tab, "current", cx);
                } else {
                    cx.notify();
                }
            })),
        )
}

fn this_panel_mut(
    panels: &mut std::collections::HashMap<usize, Panel>,
    id: usize,
) -> Option<&mut Panel> {
    panels.get_mut(&id)
}

fn confirm_close_all_overlay(
    confirm: CloseAllConfirm,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let count = confirm.running_names.len();
    let names = confirm
        .running_names
        .iter()
        .take(4)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let extra = count.saturating_sub(4);
    let detail = if t.zh {
        if extra > 0 {
            format!("有 {count} 个终端仍在运行（{names} 等），关闭将结束它们。")
        } else {
            format!("有 {count} 个终端仍在运行（{names}），关闭将结束它们。")
        }
    } else if extra > 0 {
        format!("{count} terminals are still running ({names}, +{extra} more). Closing ends them.")
    } else if count == 1 {
        format!("{names} is still running. Closing ends it.")
    } else {
        format!("{count} terminals are still running ({names}). Closing ends them.")
    };
    col()
        .absolute()
        .inset_0()
        .occlude()
        .justify_center()
        .items_center()
        .gap(px(8.))
        .p(px(16.))
        .bg(t.c("bg-surface"))
        .text_size(px(t.ui))
        .text_color(t.c("text-primary"))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(t.tr("Close running terminals?", "关闭正在运行的终端？")),
        )
        .child(
            div()
                .max_w(px(300.))
                .text_size(px(12.))
                .text_color(t.c("text-secondary"))
                .child(detail),
        )
        .child(
            row()
                .gap(px(6.))
                .child(
                    pane_btn(
                        "term-live-close-all-cancel",
                        None,
                        t.tr("Cancel", "取消"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cancel_close_all_live_terminals(cx);
                        this.refocus_live_terminal(window, cx);
                    })),
                )
                .child(
                    pane_btn(
                        "term-live-close-all-confirm",
                        None,
                        t.tr("End all", "全部结束"),
                        true,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_close_all_live_terminals(cx);
                    })),
                ),
        )
}

fn folder_option_row(
    ix: usize,
    option: &TerminalFolderOption,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let key = option.key.clone();
    let icon_name = match option.source {
        TerminalFolderSource::Discovered => "GitBranchIcon",
        TerminalFolderSource::Root | TerminalFolderSource::Added => "Folder01Icon",
    };
    row()
        .id(("term-live-folder-option", ix))
        .role(Role::Button)
        .w_full()
        .min_h(px(28.))
        .px(px(8.))
        .py(px(4.))
        .gap(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                p.menu = None;
            }
            this.create_live_terminal_in_option(false, key.clone(), cx);
        }))
        .child(icon(icon_name, 13., t.c("text-tertiary")))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .child(
                    row()
                        .w_full()
                        .gap(px(5.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(option.name.clone()),
                        )
                        .when(option.is_current, |r| {
                            r.child(
                                div()
                                    .flex_none()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(99.))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Current", "当前")),
                            )
                        }),
                )
                .when(!option.hint.is_empty(), |c| {
                    c.child(
                        div()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(t.c("text-tertiary"))
                            .child(option.hint.clone()),
                    )
                }),
        )
}

fn tab_menu_overlay(
    panel: &Panel,
    menu: TabMenu,
    t: Theme,
    docked: bool,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let mut box_el = col()
        .id("term-live-menu-popover")
        .absolute()
        .top(px(strip_height(t, docked) + 4.))
        .right(px(8.))
        .min_w(px(216.))
        .max_w(px(296.))
        .max_h(px(360.))
        .overflow_y_scrollbar()
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(8.))
        .occlude()
        .bg(t.c("bg-surface"))
        .border_1()
        .border_color(t.c("border-default"))
        .shadow_md()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    match menu {
        TabMenu::NewMenu => {
            let mut has_section = false;
            if !panel.remote && !panel.scripts.is_empty() {
                has_section = true;
                box_el = box_el.child(
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Project scripts", "项目脚本")),
                );
                for (ix, script) in panel.scripts.iter().enumerate() {
                    let script_id = script.id.clone();
                    box_el = box_el.child(
                        row()
                            .id(("term-live-script", ix))
                            .role(Role::Button)
                            .w_full()
                            .min_h(px(28.))
                            .px(px(8.))
                            .py(px(4.))
                            .gap(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                    p.menu = None;
                                }
                                this.run_live_project_script(script_id.clone(), window, cx);
                            }))
                            .child(icon(
                                match script.icon.as_deref() {
                                    Some("terminal") => "ComputerTerminal01Icon",
                                    Some("spark") => "FlashIcon",
                                    Some("test") => "CheckmarkCircle02Icon",
                                    _ => "PlayIcon",
                                },
                                12.,
                                t.c("success"),
                            ))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(script.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(script.command.clone()),
                                    ),
                            ),
                    );
                }
            }
            if !panel.folder_options.is_empty() {
                let in_project: Vec<(usize, &TerminalFolderOption)> = panel
                    .folder_options
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| o.source != TerminalFolderSource::Added)
                    .collect();
                let added: Vec<(usize, &TerminalFolderOption)> = panel
                    .folder_options
                    .iter()
                    .enumerate()
                    .filter(|(_, o)| o.source == TerminalFolderSource::Added)
                    .collect();
                if !in_project.is_empty() {
                    if has_section {
                        box_el = box_el
                            .child(div().w_full().h(px(1.)).my(px(2.)).bg(t.c("border-subtle")));
                    }
                    has_section = true;
                    box_el = box_el.child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("In this project", "此项目中")),
                    );
                    for (ix, option) in in_project {
                        box_el = box_el.child(folder_option_row(ix, option, t, cx));
                    }
                }
                if !added.is_empty() {
                    if has_section {
                        box_el = box_el
                            .child(div().w_full().h(px(1.)).my(px(2.)).bg(t.c("border-subtle")));
                    }
                    has_section = true;
                    box_el = box_el.child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Added folders", "已添加的目录")),
                    );
                    for (ix, option) in added {
                        box_el = box_el.child(folder_option_row(ix, option, t, cx));
                    }
                }
            }
            let extra_folders: Vec<&String> = panel
                .folders
                .iter()
                .filter(|folder| {
                    !panel.folder_options.iter().any(|opt| {
                        opt.source == TerminalFolderSource::Discovered
                            && opt.hint.eq_ignore_ascii_case(folder)
                    })
                })
                .collect();
            if !extra_folders.is_empty() {
                if has_section {
                    box_el =
                        box_el.child(div().w_full().h(px(1.)).my(px(2.)).bg(t.c("border-subtle")));
                }
                box_el = box_el.child(
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(if panel.folder_options.is_empty() {
                            t.tr("Open in folder", "在子目录打开终端")
                        } else {
                            t.tr("Subfolders", "子目录")
                        }),
                );
                for (ix, folder) in extra_folders.into_iter().enumerate() {
                    let rel = folder.clone();
                    box_el = box_el.child(
                        row()
                            .id(("term-live-folder", ix))
                            .role(Role::Button)
                            .w_full()
                            .h(px(26.))
                            .px(px(8.))
                            .gap(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                    p.menu = None;
                                }
                                this.create_live_terminal_with(false, Some(rel.clone()), None, cx);
                            }))
                            .child(icon("FolderOpenIcon", 12., t.c("text-tertiary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-primary"))
                                    .child(folder.clone()),
                            ),
                    );
                }
            }
        }
        TabMenu::CloseMenu => {
            let focused = panel.focused();
            let all_ids: Vec<usize> = panel.tabs.iter().map(|t| t.id).collect();
            let others: Vec<usize> = focused
                .map(|fid| all_ids.iter().copied().filter(|&id| id != fid).collect())
                .unwrap_or_default();
            let right_tabs: Vec<usize> = focused
                .and_then(|fid| all_ids.iter().position(|&id| id == fid))
                .map(|pos| all_ids[pos + 1..].to_vec())
                .unwrap_or_default();

            if let Some(fid) = focused {
                let terminal_id = panel.tab(fid).map(|tab| tab.info.terminal.clone());
                box_el = box_el
                    .child(
                        row()
                            .id("term-live-menu-mention")
                            .role(Role::Button)
                            .w_full()
                            .h(px(26.))
                            .px(px(8.))
                            .gap(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                    p.menu = None;
                                }
                                if let Some(id) = terminal_id.as_deref() {
                                    this.insert_live_terminal_mention(id, window, cx);
                                }
                            }))
                            .child(icon("ComputerTerminal01Icon", 12., t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Mention in chat", "在聊天中引用")),
                            ),
                    )
                    .child(
                        row()
                            .id("term-live-menu-rename")
                            .role(Role::Button)
                            .w_full()
                            .h(px(26.))
                            .px(px(8.))
                            .gap(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                    p.menu = None;
                                }
                                this.rename_live_terminal(fid, window, cx);
                            }))
                            .child(icon("PencilEdit02Icon", 12., t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Rename terminal", "重命名终端")),
                            ),
                    )
                    .child(
                        row()
                            .id("term-live-menu-clear")
                            .role(Role::Button)
                            .w_full()
                            .h(px(26.))
                            .px(px(8.))
                            .gap(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                    p.menu = None;
                                }
                                this.clear_live_terminal(fid, cx);
                                this.refocus_live_terminal(window, cx);
                            }))
                            .child(icon("Delete02Icon", 12., t.c("text-secondary")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr("Clear terminal", "清空终端")),
                            ),
                    );
            }
            if !others.is_empty() {
                box_el = box_el.child(
                    row()
                        .id("term-live-menu-close-others")
                        .role(Role::Button)
                        .w_full()
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                p.menu = None;
                            }
                            let _ = this.close_all_live_terminals(
                                Some(others.clone()),
                                false,
                                false,
                                cx,
                            );
                        }))
                        .child(icon("Cancel01Icon", 12., t.c("text-secondary")))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Close others", "关闭其他终端")),
                        ),
                );
            }
            if !right_tabs.is_empty() {
                box_el = box_el.child(
                    row()
                        .id("term-live-menu-close-right")
                        .role(Role::Button)
                        .w_full()
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                p.menu = None;
                            }
                            let _ = this.close_all_live_terminals(
                                Some(right_tabs.clone()),
                                false,
                                false,
                                cx,
                            );
                        }))
                        .child(icon("Cancel01Icon", 12., t.c("text-secondary")))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Close to the right", "关闭右侧终端")),
                        ),
                );
            }
            if !all_ids.is_empty() {
                box_el = box_el.child(
                    row()
                        .id("term-live-menu-close-all")
                        .role(Role::Button)
                        .w_full()
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("danger-tint")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                p.menu = None;
                            }
                            let _ = this.close_all_live_terminals(None, true, false, cx);
                        }))
                        .child(icon("Cancel01Icon", 12., t.c("danger")))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("danger"))
                                .child(t.tr("Close all terminals", "关闭全部终端")),
                        ),
                );
            }
        }
    }
    box_el.into_any_element()
}

fn confirm_stop(
    tab: usize,
    name: String,
    close_panel: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let detail = if t.zh {
        format!("{name} 仍在运行，关闭标签页会将其结束。")
    } else {
        format!("{name} is still running. Closing the tab ends it.")
    };
    col()
        .absolute()
        .inset_0()
        .occlude()
        .justify_center()
        .items_center()
        .gap(px(8.))
        .p(px(16.))
        .bg(t.c("bg-surface"))
        .text_size(px(t.ui))
        .text_color(t.c("text-primary"))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(t.tr("End this terminal?", "结束此终端？")),
        )
        .child(
            div()
                .max_w(px(280.))
                .text_size(px(12.))
                .text_color(t.c("text-secondary"))
                .child(detail),
        )
        .child(
            row()
                .gap(px(6.))
                .child(
                    pane_btn(
                        "term-live-cancel",
                        None,
                        t.tr("Cancel", "取消"),
                        false,
                        false,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                            panel.confirm = None;
                        }
                        this.refocus_live_terminal(window, cx);
                        cx.notify();
                    })),
                )
                .child(
                    pane_btn(
                        "term-live-confirm",
                        None,
                        t.tr("End process", "结束进程"),
                        true,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(panel) = this.live_terminal.panels.get_mut(&this.active) {
                            panel.confirm = None;
                            this.terminal_request(
                                Action::Kill { close_panel },
                                Some(tab),
                                json!({}),
                                cx,
                            );
                            cx.notify();
                        }
                    })),
                ),
        )
}

pub(super) fn render(
    this: &mut Workbench,
    project: usize,
    width: f32,
    height: f32,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = this.theme;
    let docked = in_bottom_sheet(this);
    let fallback = |pane: Div, cx: &mut Context<Workbench>| {
        pane.when(docked, |pane| {
            pane.child(
                tab_strip(t, true)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(t.tr("Terminal", "终端")),
                    )
                    .child(dock_actions(t, cx)),
            )
        })
    };
    let mut pane = col()
        .relative()
        .w(px(width))
        .h(px(height))
        .overflow_hidden()
        .bg(t.c("bg-app"));
    if let Some(state) = unavailable(this) {
        let body = empty(t, state.message).when(state.inspect_worktree, |d| {
            d.child(
                pane_btn(
                    "term-live-inspect-worktree",
                    Some("FolderOpenIcon"),
                    t.tr("Inspect worktree", "检查工作树"),
                    false,
                    false,
                    t,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_live_worktree_info(window, cx);
                })),
            )
        });
        return fallback(pane, cx).child(body).into_any_element();
    }
    this.load_terminals(cx);
    this.sync_terminal_selection(window, cx);
    let id = this.active;
    let metrics = Metrics::new(
        f32::from(this.settings.terminal_font_size),
        this.settings.terminal_family(),
        window,
    );
    let Some(panel) = this.live_terminal.panels.get_mut(&id) else {
        return fallback(pane, cx).into_any_element();
    };
    if panel.restricted {
        let refresh = t.tr("Refresh", "刷新");
        let body = empty(
            t,
            t.tr(
                "Remote host has not authorized terminal access.",
                "远端主机未授权终端访问。",
            ),
        )
        .child(
            pane_btn(
                "term-live-restricted-refresh",
                Some("RefreshIcon"),
                refresh,
                false,
                false,
                t,
            )
            .role(Role::Button)
            .aria_label(refresh)
            .on_click(cx.listener(|this, _, _, cx| {
                this.retry_restricted_terminal(cx);
            })),
        );
        return fallback(pane, cx).child(body).into_any_element();
    }
    if !panel.loaded {
        return fallback(pane, cx)
            .when_some(panel.error, |p, error| p.child(error_strip(error, t, cx)))
            .when(panel.error.is_none(), |p| {
                p.child(empty(t, t.tr("Loading terminals…", "正在载入终端…")))
            })
            .into_any_element();
    }
    if width < SPLIT_MIN {
        panel.right = false;
    }
    let right = panel.split.filter(|_| width >= SPLIT_MIN);
    let side_width = if right.is_some() {
        (width - 1.) / 2.
    } else {
        width
    };
    let (cols, rows) = metrics.size(side_width, height, t, docked);
    panel.size = Some((cols, rows));
    if let Some((agent_id, key)) = panel.sign_in.take() {
        let is_home = panel.home_sign_in;
        if is_home {
            let _ = this.start_home_sign_in_terminal(agent_id, key, cols, rows, cx);
        } else {
            this.create_terminal_for(false, Some((agent_id, key)), cx);
        }
    } else if std::mem::take(&mut panel.new_requested) {
        this.create_live_terminal(false, cx);
    }
    let panel = &this.live_terminal.panels[&id];
    let preserved_drafts = panel.preserved_drafts;
    let active_menu = panel.menu;
    let menu_overlay = active_menu.map(|menu| tab_menu_overlay(panel, menu, t, docked, cx));
    let confirm_all = panel.confirm_close_all.clone();
    pane = pane
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                if let Some(p) = this.live_terminal.panels.get_mut(&this.active)
                    && p.menu.take().is_some()
                {
                    cx.notify();
                }
            }),
        )
        .child(tabbar(id, panel, t, width, docked, cx))
        .when_some(panel.error, |p, error| p.child(error_strip(error, t, cx)));
    if preserved_drafts > 0 {
        pane = pane.child(preserved_drafts_strip(preserved_drafts, t, cx));
    }
    let Some(left) = panel.selected else {
        let show_launch_menu = has_launch_menu(panel);
        let body = if panel.creating() {
            empty(t, t.tr("Starting…", "正在启动…"))
        } else {
            empty(
                t,
                t.tr("No terminal in this project.", "此项目还没有终端。"),
            )
            .child(
                row()
                    .gap(px(4.))
                    .child(
                        pane_btn(
                            "term-live-empty-new",
                            Some("PlusSignIcon"),
                            t.tr("New terminal", "新建终端"),
                            true,
                            false,
                            t,
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.create_live_terminal(false, cx)),
                        ),
                    )
                    .when(show_launch_menu, |r| {
                        r.child(
                            icon_tool_btn(
                                "term-live-empty-menu",
                                "ArrowDown01Icon",
                                active_menu == Some(TabMenu::NewMenu),
                                false,
                                t,
                            )
                            .role(Role::Button)
                            .aria_label(t.tr("New terminal in…", "在目录中新建终端…"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(p) = this.live_terminal.panels.get_mut(&this.active) {
                                    p.menu = if p.menu == Some(TabMenu::NewMenu) {
                                        None
                                    } else {
                                        Some(TabMenu::NewMenu)
                                    };
                                    cx.notify();
                                }
                            })),
                        )
                    }),
            )
        };
        return pane
            .child(body)
            .when_some(menu_overlay, |d, menu| d.child(menu))
            .into_any_element();
    };
    let confirm = panel.confirm.and_then(|(tab, close_panel)| {
        let name = panel.tab(tab)?.info.name.clone();
        Some((tab, name, close_panel))
    });
    let is_split = right.is_some();
    let mut stage = row()
        .w_full()
        .flex_1()
        .min_h_0()
        .items_stretch()
        .overflow_hidden();
    for (side, tab) in [(TermSide::Left, Some(left)), (TermSide::Right, right)] {
        let Some(tab) = tab else { continue };
        let panel = &this.live_terminal.panels[&id];
        if panel.error != Some(Action::Resize)
            && panel.tab(tab).is_some_and(|target| {
                target.info.exit_code.is_none()
                    && (target.info.cols, target.info.rows) != (cols, rows)
            })
        {
            this.terminal_request(
                Action::Resize,
                Some(tab),
                json!({"cols": cols, "rows": rows}),
                cx,
            );
        }
        if side == TermSide::Right {
            stage = stage.child(
                div()
                    .flex_none()
                    .w(px(1.))
                    .h_full()
                    .bg(t.c("border-default")),
            );
        }
        stage = stage.child(viewport(
            this, project, tab, side, is_split, side_width, metrics, window, cx,
        ));
    }
    pane.child(stage)
        .when_some(menu_overlay, |d, menu| d.child(menu))
        .when_some(confirm, |d, (tab, name, close_panel)| {
            d.child(confirm_stop(tab, name, close_panel, t, cx))
        })
        .when_some(confirm_all, |d, confirm| {
            d.child(confirm_close_all_overlay(confirm, t, cx))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_grid_accounts_for_the_visible_strip_once_and_follows_ui_scale() {
        let metrics = Metrics {
            font: 14.,
            cell: 8.,
            line: 18.,
        };
        let t = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: true,
            reduce_transparency: false,
        };
        assert_eq!(metrics.size(816., 230., t, false), (100, 10));
        assert_eq!(metrics.size(816., 230., t, true), (100, 9));
        assert_eq!(metrics.size(816., 234., t, true), (100, 10));
        assert_eq!(
            metrics.size(816., 234., Theme { ui: 16., ..t }, true),
            (100, 9)
        );
        assert_eq!(metrics.size(816., 138., t, true), (100, 4));
        assert_eq!(metrics.size(16., 1., t, true), (2, 1));
    }
}
