//! Session panes share the same workbench and host subscriptions. The tree
//! owns geometry and pane view kind (`Session` vs independent `NewChat`).
//! Closing or replacing a pane never deletes a session.
mod model;

use crate::{
    Page, Workbench,
    keys::matches_binding,
    layout::{CAPTION_ROOM, HAS_CAPTION_BUTTONS, HEADER},
    session::Session,
    sidebar,
    ui::{self, Theme, col, icon, row},
};
use gpui::{
    AnyElement, Bounds, Context, CursorStyle, DragMoveEvent, Empty, FontWeight, KeyDownEvent,
    Keystroke, MouseButton, MouseDownEvent, Pixels, Point, Render, SharedString, Window,
    WindowControlArea, div, prelude::*, px,
};
use model::{Divider, Model, Side};
pub(crate) use model::{
    Model as SplitModel, PaneItem, SplitReason, StepDirection, TreeNode as SplitTreeNode,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitShortcut {
    PrevPane,
    NextPane,
    FocusDirection(StepDirection),
    FocusNumbered(usize),
    NewSplitRight,
    NewSplitBelow,
    NewSessionInPane,
}

/// Parses step-navigation split shortcuts into a signed pane delta:
/// - `Mod+Shift+[` or `Ctrl+Shift+Tab` -> `Some(-1)` (previous pane)
/// - `Mod+Shift+]` or `Ctrl+Tab` -> `Some(1)` (next pane)
///
/// Designed to plug directly into `keys.rs::split_step_delta` after focus/terminal/editor guards.
pub(crate) fn split_step_shortcut_delta(stroke: &Keystroke) -> Option<isize> {
    if matches_binding(stroke, "Mod+Shift+[") || matches_binding(stroke, "Ctrl+Shift+Tab") {
        return Some(-1);
    }
    if matches_binding(stroke, "Mod+Shift+]") || matches_binding(stroke, "Ctrl+Tab") {
        return Some(1);
    }
    None
}

/// Parses keyboard shortcuts for split-pane navigation and independent new-chat panes.
///
/// Key bindings are chosen to stay conflict-free with `keys.rs` and `SHORTCUT_DEFS`:
/// - `Mod+Shift+[` / `Ctrl+Shift+Tab` -> previous pane
/// - `Mod+Shift+]` / `Ctrl+Tab` -> next pane
/// - `Mod+Alt+Left/Right/Up/Down` -> geometric neighbor pane
/// - `Mod+1..9` -> numbered pane in tree order
/// - `Mod+\` / `Mod+Shift+\` -> open an independent new-chat pane to the right / below
/// - `Mod+Alt+N` -> switch/focus independent new-chat pane in split view
pub(crate) fn match_split_shortcut(stroke: &Keystroke) -> Option<SplitShortcut> {
    if let Some(delta) = split_step_shortcut_delta(stroke) {
        return Some(if delta < 0 {
            SplitShortcut::PrevPane
        } else {
            SplitShortcut::NextPane
        });
    }
    if matches_binding(stroke, "Mod+Alt+Left") {
        return Some(SplitShortcut::FocusDirection(StepDirection::Left));
    }
    if matches_binding(stroke, "Mod+Alt+Right") {
        return Some(SplitShortcut::FocusDirection(StepDirection::Right));
    }
    if matches_binding(stroke, "Mod+Alt+Up") {
        return Some(SplitShortcut::FocusDirection(StepDirection::Up));
    }
    if matches_binding(stroke, "Mod+Alt+Down") {
        return Some(SplitShortcut::FocusDirection(StepDirection::Down));
    }
    if matches_binding(stroke, "Mod+Shift+\\") {
        return Some(SplitShortcut::NewSplitBelow);
    }
    if matches_binding(stroke, "Mod+\\") {
        return Some(SplitShortcut::NewSplitRight);
    }
    if matches_binding(stroke, "Mod+Alt+N") {
        return Some(SplitShortcut::NewSessionInPane);
    }
    if let Ok(number) = stroke.key.parse::<usize>()
        && (1..=9).contains(&number)
        && matches_binding(stroke, &format!("Mod+{number}"))
    {
        return Some(SplitShortcut::FocusNumbered(number));
    }
    None
}

#[derive(Default)]
pub(crate) struct Split {
    model: Option<Model>,
    hover: Option<Hint>,
    last_area_bounds: Option<Bounds<Pixels>>,
    resize_dirty: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Hint {
    session: usize,
    side: Side,
    full_edge: bool,
    is_swap: bool,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Hint {
    fn label(self, t: Theme) -> &'static str {
        match (self.side, self.full_edge, self.is_swap) {
            (Side::Left, true, _) => t.tr("Dock to left edge", "停靠左侧边缘"),
            (Side::Right, true, _) => t.tr("Dock to right edge", "停靠右侧边缘"),
            (Side::Top, true, _) => t.tr("Dock to top edge", "停靠顶部边缘"),
            (Side::Bottom, true, _) => t.tr("Dock to bottom edge", "停靠底部边缘"),
            (Side::Left, false, _) => t.tr("Split left", "在左侧分屏"),
            (Side::Right, false, _) => t.tr("Split right", "在右侧分屏"),
            (Side::Top, false, _) => t.tr("Split above", "在上方分屏"),
            (Side::Bottom, false, _) => t.tr("Split below", "在下方分屏"),
            (Side::Center, _, true) => t.tr("Swap panes", "交换窗格"),
            (Side::Center, _, false) => t.tr("Replace pane", "替换此窗格"),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SessionDrag(pub usize);

pub(crate) struct DragLabel {
    title: String,
    agent: &'static str,
    is_new_chat: bool,
    t: Theme,
    offset: Point<Pixels>,
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mark = if self.is_new_chat {
            icon("PlusSignIcon", 14., self.t.c("text-secondary"))
        } else {
            icon(
                self.agent,
                14.,
                sidebar::agent_mark_color(self.agent, self.t),
            )
        };
        row()
            .absolute()
            .left(self.offset.x + px(10.))
            .top(self.offset.y + px(8.))
            .h(px(32.))
            .max_w(px(240.))
            .pl(px(8.))
            .pr(px(10.))
            .gap(px(9.))
            .rounded(px(8.))
            .bg(self.t.c("bg-surface"))
            .border_1()
            .border_color(self.t.c("border-default"))
            .text_size(px(self.t.ui))
            .text_color(self.t.c("text-primary"))
            .shadow_lg()
            .child(mark)
            .child(div().min_w_0().truncate().child(self.title.clone()))
    }
}

fn short_project_name(project: &str) -> Option<&str> {
    let trimmed = project.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    trimmed
        .rsplit(['/', '\\'])
        .find(|segment| !segment.is_empty())
}

impl Split {
    pub(crate) fn clear_drop_hint(&mut self) -> bool {
        self.hover.take().is_some()
    }

    pub(crate) fn pane_box(
        &self,
        session: usize,
        width: f32,
        height: f32,
    ) -> Option<gpui::Bounds<Pixels>> {
        self.model
            .as_ref()?
            .layout(width, height)
            .0
            .into_iter()
            .find(|leaf| leaf.session == session)
            .map(|leaf| {
                gpui::Bounds::new(
                    gpui::point(px(leaf.x), px(leaf.y)),
                    gpui::size(px(leaf.w), px(leaf.h)),
                )
            })
    }

    pub(crate) fn is_split(&self) -> bool {
        self.model.is_some()
    }

    pub(crate) fn is_resizing(&self) -> bool {
        self.resize_dirty
    }

    pub(crate) fn export_typed_tree(&self) -> Option<(SplitTreeNode<PaneItem>, PaneItem)> {
        self.model.as_ref().map(Model::export_typed_tree)
    }

    pub(crate) fn install_restored(&mut self, model: SplitModel) {
        self.model = Some(model);
        self.hover = None;
        self.last_area_bounds = None;
        self.resize_dirty = false;
    }

    pub(crate) fn numbered_pane(&self, number: usize) -> Option<usize> {
        self.model
            .as_ref()?
            .order()
            .get(number.checked_sub(1)?)
            .copied()
    }

    pub(crate) fn contains(&self, index: usize) -> bool {
        self.model.as_ref().is_some_and(|tree| tree.contains(index))
    }

    pub(crate) fn is_new_chat_pane(&self, index: usize) -> bool {
        self.model
            .as_ref()
            .and_then(|tree| tree.item_for(index))
            .is_some_and(PaneItem::is_new_chat)
    }

    pub(crate) fn new_chat_pane(&self) -> Option<usize> {
        self.model.as_ref().and_then(Model::new_chat_pane)
    }

    pub(crate) fn navigate(&mut self, index: usize) {
        if let Some(tree) = self.model.as_mut() {
            if !tree.contains(index) {
                tree.replace(tree.active(), index);
            }
            tree.focus(index);
        }
    }

    fn navigate_item(&mut self, item: PaneItem) {
        let index = item.session_index();
        if let Some(tree) = self.model.as_mut() {
            if !tree.contains(index) {
                tree.replace_item(tree.active(), item);
            }
            tree.focus(index);
        }
    }

    fn remove(&mut self, index: usize) -> Option<usize> {
        let tree = self.model.as_mut()?;
        if !tree.close(index) {
            return None;
        }
        let next = tree.active();
        if tree.len() == 1 {
            self.model = None;
        }
        Some(next)
    }

    fn candidate(
        &self,
        active_item: PaneItem,
        dragged: PaneItem,
        point: Point<Pixels>,
        width: f32,
        height: f32,
    ) -> Option<(Model, Hint)> {
        let session = dragged.session_index();
        let mut tree = self
            .model
            .clone()
            .unwrap_or_else(|| Model::new_item(active_item));
        let was_in_tree = tree.contains(session);
        let (pane, side) = tree.hit(point.x.as_f32(), point.y.as_f32(), width, height, session)?;
        if tree
            .try_drop_item(dragged, pane, side, width, height)
            .is_err()
        {
            return None;
        }
        let leaf = tree
            .layout(width, height)
            .0
            .into_iter()
            .find(|leaf| leaf.session == session)?;
        let hint = Hint {
            session,
            side,
            full_edge: pane.is_none(),
            is_swap: side == Side::Center && was_in_tree,
            x: leaf.x,
            y: leaf.y,
            w: leaf.w,
            h: leaf.h,
        };
        Some((tree, hint))
    }
}

impl Workbench {
    fn pane_item_for(&self, index: usize) -> PaneItem {
        if let Some(item) = self
            .split
            .model
            .as_ref()
            .and_then(|tree| tree.item_for(index))
        {
            return item;
        }
        if self.sessions.get(index).is_some_and(Session::is_draft) {
            PaneItem::NewChat(index)
        } else {
            PaneItem::Session(index)
        }
    }

    fn reconcile_pane_kinds(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self.split.model.as_mut() else {
            return;
        };
        let to_promote: Vec<usize> = model
            .order_items()
            .into_iter()
            .filter(|item| item.is_new_chat())
            .map(PaneItem::session_index)
            .filter(|&idx| self.sessions.get(idx).is_some_and(|s| !s.is_draft()))
            .collect();
        let mut changed = false;
        for idx in to_promote {
            changed |= model.promote_session(idx);
        }
        if changed {
            self.schedule_live_split_save(cx);
        }
    }

    fn allocate_split_new_chat_slot(&mut self, project: Option<String>) -> usize {
        let project = project.unwrap_or_default();
        if let Some(existing) = self.sessions.iter().enumerate().position(|(index, s)| {
            index != self.active
                && !self.split.contains(index)
                && !s.archived
                && !s.running
                && s.is_draft()
                && s.project == project
                && s.draft.is_empty()
        }) {
            return existing;
        }
        let mut session = Session::blank(project, self.theme);
        if self.live.is_some() {
            session.agent = crate::host::live::mark("");
        } else if self.host.is_some() {
            session.agent = crate::session::FAKE_AGENT;
        }
        self.sessions.push(session);
        self.sessions.len() - 1
    }

    pub(crate) fn session_drag(
        &self,
        index: usize,
    ) -> impl Fn(&SessionDrag, Point<Pixels>, &mut Window, &mut gpui::App) -> gpui::Entity<DragLabel>
    + use<> {
        let t = self.theme;
        let is_new_chat = self.split.is_new_chat_pane(index)
            || self.sessions.get(index).is_some_and(Session::is_draft);
        let title = if is_new_chat {
            let base = t.tr("New session", "新建会话");
            match self
                .sessions
                .get(index)
                .and_then(|s| short_project_name(&s.project))
            {
                Some(proj) => format!("{base} · {proj}"),
                None => base.to_owned(),
            }
        } else {
            self.sessions[index].title.clone()
        };
        let agent = self.sessions[index].agent;
        move |_, offset, _, cx| {
            cx.new(|_| DragLabel {
                title: title.clone(),
                agent,
                is_new_chat,
                t,
                offset,
            })
        }
    }

    pub(crate) fn focus_split(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != index && self.split.contains(index) {
            self.open_session(index, window, cx);
        }
    }

    fn beside(&self, index: usize, below: bool, window: &Window) -> Result<Model, SplitReason> {
        if index == self.active
            || self.split.contains(index)
            || self.sessions.get(index).is_none_or(|s| s.archived)
        {
            return Err(SplitReason::NoRoom);
        }
        let size = window.viewport_size();
        let rect = self
            .layout
            .geometry(size.width.as_f32(), size.height.as_f32(), self.pane);
        let mut model = self
            .split
            .model
            .clone()
            .unwrap_or_else(|| Model::new_item(self.pane_item_for(self.active)));
        let side = if below { Side::Bottom } else { Side::Right };
        let item = self.pane_item_for(index);
        model
            .try_drop_item(item, Some(self.active), side, rect.content, rect.height)
            .map(|()| model)
    }

    fn beside_new_chat_preview(&self, below: bool, window: &Window) -> Result<(), SplitReason> {
        let size = window.viewport_size();
        let rect = self
            .layout
            .geometry(size.width.as_f32(), size.height.as_f32(), self.pane);
        let mut model = self
            .split
            .model
            .clone()
            .unwrap_or_else(|| Model::new_item(self.pane_item_for(self.active)));
        let side = if below { Side::Bottom } else { Side::Right };
        model.try_drop_item(
            PaneItem::NewChat(usize::MAX),
            Some(self.active),
            side,
            rect.content,
            rect.height,
        )
    }

    fn report_split_denied(
        &mut self,
        reason: SplitReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss(window, cx);
        let msg = match reason {
            SplitReason::MaxPanes => self
                .theme
                .tr("Up to 9 panes at a time.", "最多同时分屏 9 个窗格。"),
            SplitReason::NoRoom => self
                .theme
                .tr("No room for another pane.", "没有足够的空间打开新窗格。"),
        };
        self.notice(msg, cx);
    }

    pub(crate) fn can_open_session_in_split(
        &self,
        index: usize,
        below: bool,
        window: &Window,
    ) -> bool {
        self.beside(index, below, window).is_ok()
    }

    /// Whether a standalone "New session" pane can be opened beside or below the focused pane.
    pub(crate) fn can_open_new_session_in_split(&self, below: bool, window: &Window) -> bool {
        self.beside_new_chat_preview(below, window).is_ok()
    }

    pub(crate) fn open_session_in_split(
        &mut self,
        index: usize,
        below: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.beside(index, below, window) {
            Ok(model) => {
                self.split.model = Some(model);
                self.open_session(index, window, cx);
                self.schedule_live_split_save(cx);
            }
            Err(reason) => self.report_split_denied(reason, window, cx),
        }
    }

    /// Opens an independent "New session" pane to the right (`below == false`) or below
    /// (`below == true`) the currently focused pane without requiring an existing session.
    pub(crate) fn open_new_session_in_split(
        &mut self,
        project: Option<String>,
        below: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(reason) = self.beside_new_chat_preview(below, window) {
            self.report_split_denied(reason, window, cx);
            return false;
        }
        let slot = self.allocate_split_new_chat_slot(project);
        let size = window.viewport_size();
        let rect = self
            .layout
            .geometry(size.width.as_f32(), size.height.as_f32(), self.pane);
        let mut model = self
            .split
            .model
            .clone()
            .unwrap_or_else(|| Model::new_item(self.pane_item_for(self.active)));
        let side = if below { Side::Bottom } else { Side::Right };
        match model.try_drop_item(
            PaneItem::NewChat(slot),
            Some(self.active),
            side,
            rect.content,
            rect.height,
        ) {
            Ok(()) => {
                self.split.model = Some(model);
                self.open_session(slot, window, cx);
                self.reveal_composer(window, cx);
                self.schedule_live_split_save(cx);
                true
            }
            Err(reason) => {
                self.report_split_denied(reason, window, cx);
                false
            }
        }
    }

    /// Mirrors upstream `showView(layout, newSessionView())`: focuses an existing standalone
    /// new-session pane if present, or switches the focused split pane to a fresh new-session pane.
    pub(crate) fn open_new_session_pane_in_focus(
        &mut self,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.split.is_split() {
            self.new_session(project, window, cx);
            return;
        }
        if let Some(existing) = self.split.new_chat_pane() {
            if let Some(proj) = project
                && self.sessions.get(existing).is_some_and(Session::is_draft)
            {
                self.sessions[existing].project = proj;
            }
            self.focus_split(existing, window, cx);
            self.reveal_composer(window, cx);
            return;
        }
        let slot = self.allocate_split_new_chat_slot(project);
        self.split.navigate_item(PaneItem::NewChat(slot));
        self.open_session(slot, window, cx);
        self.reveal_composer(window, cx);
        self.schedule_live_split_save(cx);
    }

    pub(crate) fn visible_split_sessions(&self, width: f32, height: f32) -> Vec<usize> {
        let Some(model) = self.split.model.as_ref() else {
            return vec![self.active];
        };
        model
            .layout(width, height)
            .0
            .into_iter()
            .map(|leaf| leaf.session)
            .collect()
    }

    /// Steps focus across all split panes in canonical tree order (wrapping around, including
    /// panes folded at narrow window widths) and moves keyboard focus to the target composer.
    pub(crate) fn focus_split_step(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self
            .split
            .model
            .as_ref()
            .and_then(|model| model.step_pane(delta))
        else {
            return false;
        };
        let target_id = target.session_index();
        if target_id == self.active {
            return false;
        }
        self.focus_split(target_id, window, cx);
        self.reveal_composer(window, cx);
        true
    }

    /// Moves focus to the nearest visible split pane in `dir` and focuses its composer.
    pub(crate) fn focus_split_direction(
        &mut self,
        dir: StepDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let size = window.viewport_size();
        let rect = self
            .layout
            .geometry(size.width.as_f32(), size.height.as_f32(), self.pane);
        let Some(target) = self
            .split
            .model
            .as_ref()
            .and_then(|model| model.neighbor_pane(dir, rect.content, rect.height))
        else {
            return false;
        };
        let target_id = target.session_index();
        if target_id == self.active {
            return false;
        }
        self.focus_split(target_id, window, cx);
        self.reveal_composer(window, cx);
        true
    }

    fn split_shortcut_blocked(
        &self,
        action: SplitShortcut,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        if self.page != Page::Chat
            || self.overlay.is_some()
            || self.onboarding.is_some()
            || self.session_delete_dialog().is_some()
            || self.settings.recording_shortcut()
            || self.composer.is_composing(cx)
            || self.composer.worktree.is_composing(cx)
            || self.layout.drawer
            || self.layout.tabs_menu
            || self.sidebar.has_popup()
            || self.sidebar.peek.visible()
            || self.is_tray_panel_open()
            || self.is_market_views_open()
            || self.live_market.publish.has_overlay()
            || self.live_ssh.sign_in.current().is_some()
            || self.remote_folder_picker_open()
            || self.edit_project_dialog_open()
            || self.migration_dialog_open()
            || self.has_market_view_prompt()
            || self.report_dialog_open()
            || self.installed_notes_open()
            || self.hosting_dialog_open()
        {
            return true;
        }
        let is_step_or_dir = matches!(
            action,
            SplitShortcut::PrevPane | SplitShortcut::NextPane | SplitShortcut::FocusDirection(_)
        );
        let in_terminal = self.terminal_inner_focused(window, cx);
        // Keep terminal focus isolated: on Windows/Linux all chords go to the PTY;
        // on macOS step/direction chords stay out of terminals while Cmd+1..9 and Cmd+\ work.
        if in_terminal && (!cfg!(target_os = "macos") || is_step_or_dir) {
            return true;
        }
        let in_code_editor = self.live_files.projects.values().any(|ws| {
            ws.documents.values().any(|doc| match doc {
                crate::files_live::Document::Text(text) => {
                    gpui::Focusable::focus_handle(text.editor.read(cx), cx).is_focused(window)
                }
                _ => false,
            })
        });
        let in_text_input = !in_terminal
            && !in_code_editor
            && !self.composer.editor_focused(window, cx)
            && gpui::Focusable::focus_handle(self.query.read(cx), cx).is_focused(window);
        is_step_or_dir && (in_code_editor || in_text_input)
    }

    /// Executes a parsed `SplitShortcut`. Callers in `keys.rs` should run this after
    /// their own overlay, IME, shortcut-recording, terminal, and editor focus guards.
    ///
    /// Returns `true` when the keystroke was consumed (including key-repeat suppression
    /// on split-creation actions).
    pub(crate) fn run_split_shortcut(
        &mut self,
        action: SplitShortcut,
        is_held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if is_held
            && matches!(
                action,
                SplitShortcut::NewSplitRight
                    | SplitShortcut::NewSplitBelow
                    | SplitShortcut::NewSessionInPane
            )
        {
            return true;
        }
        match action {
            SplitShortcut::PrevPane => self.focus_split_step(-1, window, cx),
            SplitShortcut::NextPane => self.focus_split_step(1, window, cx),
            SplitShortcut::FocusDirection(dir) => self.focus_split_direction(dir, window, cx),
            SplitShortcut::FocusNumbered(number) => {
                if let Some(session) = self.split.numbered_pane(number) {
                    self.focus_split(session, window, cx);
                    self.reveal_composer(window, cx);
                    true
                } else {
                    false
                }
            }
            SplitShortcut::NewSplitRight => {
                let project = self.new_session_shortcut_project();
                self.open_new_session_in_split(project, false, window, cx);
                true
            }
            SplitShortcut::NewSplitBelow => {
                let project = self.new_session_shortcut_project();
                self.open_new_session_in_split(project, true, window, cx);
                true
            }
            SplitShortcut::NewSessionInPane => {
                let project = self.new_session_shortcut_project();
                self.open_new_session_pane_in_focus(project, window, cx);
                true
            }
        }
    }

    /// Unified keyboard dispatcher for split-pane stepping, numbered pane focus, and
    /// independent new-chat split creation, enforcing full modal/IME/terminal/editor guards.
    pub(crate) fn handle_split_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = match_split_shortcut(&event.keystroke) else {
            return false;
        };
        if self.split_shortcut_blocked(action, window, cx) {
            return false;
        }
        let handled = self.run_split_shortcut(action, event.is_held, window, cx);
        if handled {
            window.prevent_default();
            cx.stop_propagation();
        }
        handled
    }

    fn on_split_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.handle_split_shortcut(event, window, cx);
    }

    pub(crate) fn close_other_splits(
        &mut self,
        keep: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.split.is_split() || !self.split.contains(keep) {
            return;
        }
        self.split.model = None;
        self.split.hover = None;
        self.split.last_area_bounds = None;
        self.split.resize_dirty = false;
        if self.active != keep {
            self.open_session(keep, window, cx);
        } else {
            self.dismiss(window, cx);
            self.sync_live_sessions(cx);
        }
        self.schedule_live_split_save(cx);
        cx.notify();
    }

    pub(crate) fn swap_split_sessions(
        &mut self,
        a: usize,
        b: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(model) = self.split.model.as_mut() else {
            return false;
        };
        if !model.swap(a, b) {
            return false;
        }
        self.schedule_live_split_save(cx);
        cx.notify();
        true
    }

    pub(crate) fn close_split(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) = self.split.remove(index) {
            if self.active != next {
                self.open_session(next, window, cx);
            } else {
                self.dismiss(window, cx);
                self.sync_live_sessions(cx);
            }
            self.reveal_composer(window, cx);
            self.schedule_live_split_save(cx);
        }
    }

    fn session_moved(
        &mut self,
        event: &DragMoveEvent<SessionDrag>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rect = event.bounds;
        self.split.last_area_bounds = Some(rect);
        let dragged_id = event.drag(cx).0;
        let next = self
            .split
            .candidate(
                self.pane_item_for(self.active),
                self.pane_item_for(dragged_id),
                event.event.position - rect.origin,
                rect.size.width.as_f32(),
                rect.size.height.as_f32(),
            )
            .map(|(_, hint)| hint);
        let cleared_sidebar = next.is_some() && self.sidebar.reorder.clear_hover();
        if self.split.hover != next || cleared_sidebar {
            self.split.hover = next;
            cx.notify();
        }
    }

    fn drop_session(&mut self, drag: &SessionDrag, window: &mut Window, cx: &mut Context<Self>) {
        let session = drag.0;
        let cached_bounds = self.split.last_area_bounds.take();
        self.sidebar.reorder.clear_hover();
        self.split.hover = None;
        cx.notify();
        if self.overlay.is_some()
            || self.page != Page::Chat
            || self.sessions.get(session).is_none_or(|s| s.archived)
        {
            return;
        }
        let (point, width, height) = if let Some(bounds) = cached_bounds {
            (
                window.mouse_position() - bounds.origin,
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            )
        } else {
            let size = window.viewport_size();
            let f = self
                .layout
                .frame(size.width.as_f32(), size.height.as_f32(), self.pane);
            (
                window.mouse_position() - gpui::point(px(f.left), px(0.)),
                f.content,
                f.height,
            )
        };
        let Some((tree, _)) = self.split.candidate(
            self.pane_item_for(self.active),
            self.pane_item_for(session),
            point,
            width,
            height,
        ) else {
            return;
        };
        self.split.model = (tree.len() > 1).then_some(tree);
        self.open_session(session, window, cx);
        self.reveal_composer(window, cx);
        self.schedule_live_split_save(cx);
    }

    fn new_chat_pane_header(
        &self,
        index: usize,
        pane_number: usize,
        width: f32,
        edges: crate::shell::HeaderEdges,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let crate::shell::HeaderEdges {
            cornered,
            captioned,
        } = edges;
        let t = self.theme;
        let focused = index == self.active;
        let pane = focused.then_some(self.pane).flatten();
        let project_tag = self
            .sessions
            .get(index)
            .and_then(|s| short_project_name(&s.project))
            .map(str::to_owned);
        let can_right = self.can_open_new_session_in_split(false, window);
        let can_below = self.can_open_new_session_in_split(true, window);
        let left_pad = self.header_left_padding(cornered, if width < 480. { 12. } else { 16. });

        let mut head = row()
            .h(px(HEADER))
            .flex_shrink_0()
            .gap(px(6.))
            .pl(px(left_pad))
            .pr(px(10.))
            .child(
                row()
                    .id(("new-chat-pane-title", index))
                    .min_w_0()
                    .gap(px(6.))
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.c("bg-hover")))
                    .on_drag(SessionDrag(index), self.session_drag(index))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_split(index, window, cx);
                        this.reveal_composer(window, cx);
                    }))
                    .child(icon("PlusSignIcon", 14., t.c("text-secondary")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("thread-ink"))
                            .child(t.tr("New session", "新建会话")),
                    )
                    .when_some(project_tag, |el, proj| {
                        el.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(t.c("shell-select"))
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-secondary"))
                                .child(proj),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(t.ui - 2.5))
                            .text_color(t.c("text-tertiary"))
                            .child(format!("#{pane_number}")),
                    ),
            )
            .child(
                div()
                    .min_w(px(6.))
                    .flex_1()
                    .h_full()
                    .when(focused, |bar| {
                        bar.window_control_area(WindowControlArea::Drag)
                    })
                    .when(!focused, |bar| {
                        bar.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                this.focus_split(index, window, cx);
                                this.reveal_composer(window, cx);
                            }),
                        )
                    }),
            );

        if can_right {
            head = head.child(
                div()
                    .id(("new-chat-split-right", index))
                    .size(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.c("bg-hover")))
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("New session to the right", "在右侧分屏新建会话"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_split(index, window, cx);
                        let project = this.new_session_shortcut_project();
                        this.open_new_session_in_split(project, false, window, cx);
                    }))
                    .child(icon("Layout2ColumnIcon", 14., t.c("text-secondary"))),
            );
        }
        if can_below {
            head = head.child(
                div()
                    .id(("new-chat-split-below", index))
                    .size(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.c("bg-hover")))
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("New session below", "在下方分屏新建会话"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_split(index, window, cx);
                        let project = this.new_session_shortcut_project();
                        this.open_new_session_in_split(project, true, window, cx);
                    }))
                    .child(icon("SidebarBottomIcon", 14., t.c("text-secondary"))),
            );
        }
        head = head.child(
            div()
                .id(("new-chat-close-pane", index))
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |s| s.bg(t.c("bg-hover")))
                .role(gpui::Role::Button)
                .aria_label(t.tr("Close pane", "关闭窗格"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_split(index, window, cx);
                }))
                .child(icon("Cancel01Icon", 14., t.c("text-secondary"))),
        );
        if pane.is_none() {
            head = head.child(
                div()
                    .id(("new-chat-toggle-panel", index))
                    .size(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.c("bg-hover")))
                    .role(gpui::Role::Button)
                    .aria_label(t.tr("Open side panel", "打开侧面板"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus_split(index, window, cx);
                        if this.pane.is_none() {
                            this.toggle_panel(window, cx);
                        }
                    }))
                    .child(icon("SidebarRightIcon", 14., t.c("text-secondary"))),
            );
        }
        if captioned {
            head = head.child(div().w(px(CAPTION_ROOM)).flex_shrink_0());
        }
        head.into_any_element()
    }

    pub(crate) fn session_area(
        &mut self,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.reconcile_pane_kinds(cx);
        let t = self.theme;
        let single = Model::new_item(self.pane_item_for(self.active));
        let is_split = self.split.is_split();
        let order = self.split.model.as_ref().unwrap_or(&single).order();
        let (leaves, bars) = self.split.model.as_ref().unwrap_or(&single).layout(w, h);
        let mut container = div()
            .id("session-area")
            .relative()
            .size_full()
            .on_key_down(cx.listener(Self::on_split_key_down))
            .on_drag_move::<SessionDrag>(cx.listener(Self::session_moved))
            .on_drop(cx.listener(Self::drop_session))
            .on_drag_move::<Resize>(cx.listener(Self::drag_session_edge))
            .on_drop(cx.listener(Self::finish_resize_edge));
        let window_cornered = self.layout.collapsed || self.layout.narrow;
        let main_at_right_edge = self.pane.is_none() && HAS_CAPTION_BUTTONS;
        for leaf in leaves {
            let index = leaf.session;
            let active = self.active == index;
            let top_row = leaf.y <= 0.5;
            let cornered = top_row && leaf.x <= 1. && window_cornered;
            let captioned = top_row && leaf.x + leaf.w >= w - 1. && main_at_right_edge;
            let width = (leaf.w - 2.).max(1.);
            let content_h = (leaf.h - HEADER - 2.).max(1.);
            let header_w = if top_row { leaf.w } else { width };
            let pane_number = order
                .iter()
                .position(|&id| id == index)
                .map_or(1, |pos| pos + 1);
            let header = if is_split
                && leaf.item.is_new_chat()
                && self.sessions.get(index).is_some_and(Session::is_draft)
            {
                self.new_chat_pane_header(
                    index,
                    pane_number,
                    header_w,
                    crate::shell::HeaderEdges {
                        cornered,
                        captioned,
                    },
                    window,
                    cx,
                )
            } else {
                self.session_header(index, header_w, cornered, captioned, cx)
            };
            let chat = self.chat(index, width, content_h, window, cx);
            let body = div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(chat)
                .when(!active, |body| {
                    // The first click focuses a pane. An inactive permission
                    // or send button must never act on the old focus.
                    body.child(
                        div()
                            .id(("activate-pane", index))
                            .absolute()
                            .inset_0()
                            .block_mouse_except_scroll()
                            .role(gpui::Role::Button)
                            .aria_label(t.tr("Focus pane", "聚焦窗格"))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.focus_split(index, window, cx);
                                }),
                            ),
                    )
                });
            let sheet = if top_row {
                col().size_full().min_w_0().min_h_0().child(header).child(
                    ui::sheet(t)
                        .flex_1()
                        .when(active && is_split, |s| s.border_color(t.c("border-strong")))
                        .child(body),
                )
            } else {
                ui::sheet(t)
                    .when(active && is_split, |s| s.border_color(t.c("border-strong")))
                    .child(header)
                    .child(body)
            };
            container = container.child(
                div()
                    .id(("session-pane", index))
                    .absolute()
                    .top(px(leaf.y))
                    .left(px(leaf.x))
                    .w(px(leaf.w))
                    .h(px(leaf.h))
                    .child(sheet),
            );
        }
        for (index, bar) in bars.into_iter().enumerate() {
            container = container.child(self.session_edge(
                index,
                bar,
                self.split.model.as_ref().unwrap_or(&single),
                cx,
            ));
        }
        if !cx.has_active_drag() {
            self.split.hover = None;
            self.split.last_area_bounds = None;
            if std::mem::take(&mut self.split.resize_dirty) {
                self.schedule_live_split_save(cx);
            }
        }
        if let Some(rect) = self.split.hover {
            let label = rect.label(t);
            container = container.child(
                div()
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.))
                    .bg(t.c("selection"))
                    .border_1()
                    .border_color(t.c("focus"))
                    .child(
                        row()
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(999.))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-strong"))
                            .shadow_md()
                            .text_size(px(t.ui - 1.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(label),
                    ),
            );
        }
        container.into_any_element()
    }

    fn session_edge(
        &self,
        index: usize,
        bar: Divider,
        tree: &Model,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ink = self.theme.c("border-strong");
        let focused_ink = self.theme.c("control-on-tint");
        let vertical = bar.vertical;
        let group = SharedString::from(format!("split-handle-{index}"));
        let reset_bar = bar.clone();
        let key_bar = bar.clone();
        let stroke = div()
            .when(vertical, |line| line.h_full().w(px(1.)))
            .when(!vertical, |line| line.w_full().h(px(1.)))
            .group_hover(group.clone(), move |style| style.bg(ink));
        let (bar_top, bar_h) = if vertical && bar.y <= 0.5 {
            (bar.y + HEADER, (bar.h - HEADER).max(0.))
        } else {
            (bar.y, bar.h)
        };
        div()
            .id(("split-handle", index))
            .group(group)
            .absolute()
            .flex()
            .items_center()
            .justify_center()
            .left(px(bar.x))
            .top(px(bar_top))
            .w(px(bar.w))
            .h(px(bar_h))
            .cursor(if vertical {
                CursorStyle::ResizeColumn
            } else {
                CursorStyle::ResizeRow
            })
            .focusable()
            .tab_stop(true)
            .focus_visible(move |s| s.bg(focused_ink))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    if ev.click_count >= 2
                        && let Some(tree) = this.split.model.as_mut()
                        && tree.reset_divider(&reset_bar)
                    {
                        this.schedule_live_split_save(cx);
                        cx.notify();
                    }
                }),
            )
            .on_drag(
                Resize {
                    base: tree.clone(),
                    bar,
                },
                |_, _, _, cx| cx.new(|_| Empty),
            )
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                if matches!(key, "0" | "home") {
                    if let Some(tree) = this.split.model.as_mut()
                        && tree.reset_divider(&key_bar)
                    {
                        this.schedule_live_split_save(cx);
                        cx.notify();
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                let forward = match (vertical, key) {
                    (true, "left") | (false, "up") => false,
                    (true, "right") | (false, "down") => true,
                    _ => return,
                };
                let step = if ev.keystroke.modifiers.shift {
                    48.
                } else {
                    8.
                };
                if let Some(tree) = this.split.model.as_mut()
                    && tree.resize(&key_bar, if forward { step } else { -step })
                {
                    this.schedule_live_split_save(cx);
                    cx.notify();
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(stroke)
            .into_any_element()
    }

    fn drag_session_edge(
        &mut self,
        ev: &DragMoveEvent<Resize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = ev.drag(cx);
        let bar = &state.bar;
        let mut tree = state.base.clone();
        let pt = ev.event.position - ev.bounds.origin;
        let delta = if bar.vertical {
            pt.x.as_f32() - bar.x - bar.w / 2.
        } else {
            pt.y.as_f32() - bar.y - bar.h / 2.
        };
        tree.resize(bar, delta);
        if self.split.is_split() {
            self.split.model = Some(tree);
            self.split.resize_dirty = true;
            cx.notify();
        }
    }

    fn finish_resize_edge(&mut self, _: &Resize, _: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.split.resize_dirty) {
            self.remember_live_split(cx);
        }
    }
}

struct Resize {
    base: Model,
    bar: Divider,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_key(spec: impl AsRef<str>) -> Keystroke {
        Keystroke::parse_with_os(
            spec.as_ref(),
            if cfg!(target_os = "macos") {
                gpui::OperatingSystem::Mac
            } else if cfg!(windows) {
                gpui::OperatingSystem::Windows
            } else {
                gpui::OperatingSystem::Linux
            },
        )
        .unwrap()
    }

    #[test]
    fn split_shortcuts_parse_step_direction_numbered_and_new_chat_combos() {
        let mod_prefix = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };

        let mut prev = parse_key(format!("{mod_prefix}-shift-["));
        prev.key = "{".into();
        assert_eq!(split_step_shortcut_delta(&prev), Some(-1));
        assert_eq!(match_split_shortcut(&prev), Some(SplitShortcut::PrevPane));

        let mut next = parse_key(format!("{mod_prefix}-shift-]"));
        next.key = "}".into();
        assert_eq!(split_step_shortcut_delta(&next), Some(1));
        assert_eq!(match_split_shortcut(&next), Some(SplitShortcut::NextPane));

        let ctrl_tab = parse_key("ctrl-tab");
        assert_eq!(split_step_shortcut_delta(&ctrl_tab), Some(1));
        assert_eq!(
            match_split_shortcut(&ctrl_tab),
            Some(SplitShortcut::NextPane)
        );
        let ctrl_shift_tab = parse_key("ctrl-shift-tab");
        assert_eq!(split_step_shortcut_delta(&ctrl_shift_tab), Some(-1));
        assert_eq!(
            match_split_shortcut(&ctrl_shift_tab),
            Some(SplitShortcut::PrevPane)
        );

        let left = parse_key(format!("{mod_prefix}-alt-left"));
        assert_eq!(
            match_split_shortcut(&left),
            Some(SplitShortcut::FocusDirection(StepDirection::Left))
        );
        let right = parse_key(format!("{mod_prefix}-alt-right"));
        assert_eq!(
            match_split_shortcut(&right),
            Some(SplitShortcut::FocusDirection(StepDirection::Right))
        );
        let up = parse_key(format!("{mod_prefix}-alt-up"));
        assert_eq!(
            match_split_shortcut(&up),
            Some(SplitShortcut::FocusDirection(StepDirection::Up))
        );
        let down = parse_key(format!("{mod_prefix}-alt-down"));
        assert_eq!(
            match_split_shortcut(&down),
            Some(SplitShortcut::FocusDirection(StepDirection::Down))
        );

        let split_right = parse_key(format!("{mod_prefix}-\\"));
        assert_eq!(
            match_split_shortcut(&split_right),
            Some(SplitShortcut::NewSplitRight)
        );
        let mut below = parse_key(format!("{mod_prefix}-shift-\\"));
        below.key = "|".into();
        assert_eq!(
            match_split_shortcut(&below),
            Some(SplitShortcut::NewSplitBelow)
        );

        let new_in_pane = parse_key(format!("{mod_prefix}-alt-n"));
        assert_eq!(
            match_split_shortcut(&new_in_pane),
            Some(SplitShortcut::NewSessionInPane)
        );

        let num3 = parse_key(format!("{mod_prefix}-3"));
        assert_eq!(
            match_split_shortcut(&num3),
            Some(SplitShortcut::FocusNumbered(3))
        );
        let num0 = parse_key(format!("{mod_prefix}-0"));
        assert_eq!(match_split_shortcut(&num0), None);

        // Plain Mod+[ / Mod+] stays reserved for history navigation on macOS.
        let back = parse_key(format!("{mod_prefix}-["));
        assert_eq!(split_step_shortcut_delta(&back), None);
        assert_eq!(match_split_shortcut(&back), None);
        let fwd = parse_key(format!("{mod_prefix}-]"));
        assert_eq!(split_step_shortcut_delta(&fwd), None);
        assert_eq!(match_split_shortcut(&fwd), None);
    }

    #[test]
    fn short_project_name_trims_slashes_for_posix_and_windows() {
        assert_eq!(short_project_name("/Users/ada/code/kettu/"), Some("kettu"));
        assert_eq!(short_project_name("E:\\code\\Kettu\\"), Some("Kettu"));
        assert_eq!(short_project_name("   "), None);
    }
}
