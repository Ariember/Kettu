use crate::{Page, Session, Workbench, host::Request};
use gpui::{Context, Pixels, Point, Window};
use std::time::Duration;

mod details;
mod history;
use details::normalize_detail;
pub(crate) use details::{DetailStatus, DetailTarget};
pub(crate) use history::{History, SubPage};
use history::{Place, normalize_subpage};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Overlay {
    Settings,
    Find(crate::search::Mode),
    Session(usize, Point<Pixels>),
    SessionMore(usize, Point<Pixels>),
    Rename(usize, bool),
    History,
    HistoryMenu(bool, Point<Pixels>),
    Shortcuts,
    ImagePreview,
    Handoff,
}

impl Page {
    pub(crate) fn available_on_host(self) -> bool {
        matches!(
            self,
            Self::Chat
                | Self::Overview
                | Self::Routines
                | Self::Artifacts
                | Self::Usage
                | Self::Marketplace
                | Self::Bots
                | Self::PluginView
        )
    }

    pub(crate) fn available_in_live(self) -> bool {
        matches!(
            self,
            Self::Chat
                | Self::Overview
                | Self::Artifacts
                | Self::Routines
                | Self::Marketplace
                | Self::Usage
                | Self::Settings
                | Self::RemoteDesktop
                | Self::Bots
                | Self::PluginView
        )
    }
}

fn page_available(page: Page, live: bool, remote_workspace: bool) -> bool {
    if remote_workspace {
        return live && page.available_on_host();
    }
    !live || page.available_in_live()
}

fn should_leave_rd(from_page: Page, from_settings: bool, to_page: Page, to_settings: bool) -> bool {
    from_page == Page::RemoteDesktop
        && (to_page != Page::RemoteDesktop || (!from_settings && to_settings))
}

fn should_leave_chat_session(
    from_page: Page,
    from_settings: bool,
    from_session: usize,
    to_page: Page,
    to_settings: bool,
    to_session: usize,
) -> bool {
    from_session != to_session
        || (from_page == Page::Chat && (to_page != Page::Chat || (!from_settings && to_settings)))
}

#[allow(clippy::too_many_arguments)]
fn should_leave_market(
    from_page: Page,
    from_subpage: SubPage,
    from_settings: bool,
    from_session: usize,
    to_page: Page,
    to_subpage: SubPage,
    to_settings: bool,
    to_session: usize,
) -> bool {
    from_session != to_session
        || (from_page == Page::Marketplace
            && from_subpage == SubPage::Root
            && (to_page != Page::Marketplace
                || to_subpage != SubPage::Root
                || (!from_settings && to_settings)))
}

fn should_clear_workspace_search(from: Option<Overlay>, to: Option<Overlay>) -> bool {
    matches!(from, Some(Overlay::Find(crate::search::Mode::Global)))
        && to != Some(Overlay::Find(crate::search::Mode::Global))
}

impl Workbench {
    fn clear_workspace_search_if_leaving(&mut self, next: Option<Overlay>) {
        if should_clear_workspace_search(self.overlay, next) {
            self.clear_workspace_search();
        }
    }

    pub(crate) fn page_available(&self, page: Page) -> bool {
        page_available(page, self.live.is_some(), self.is_remote_workspace())
    }

    fn current_subpage(&self) -> SubPage {
        if self.live.is_some() {
            match self.page {
                Page::Overview if self.live_tasks.visible => SubPage::Tasks,
                Page::Marketplace if self.live_workflows.visible => SubPage::Workflows,
                _ => SubPage::Root,
            }
        } else {
            SubPage::Root
        }
    }

    fn place(&self) -> Place {
        let subpage = self.current_subpage();
        let detail = self.current_detail_for(self.page, subpage);
        Place {
            page: self.page,
            subpage,
            detail,
            session: self.active,
            settings: (self.overlay == Some(Overlay::Settings)).then_some(self.settings.section),
        }
    }

    fn place_title_hint(&self, place: &Place) -> Option<String> {
        if place.settings.is_some() {
            return None;
        }
        place.detail.as_ref().and_then(|d| self.detail_title(d))
    }

    fn arm_history_landing(&mut self, page: Page, subpage: SubPage, cx: &mut Context<Self>) {
        self.history.set_landing(Some((page, subpage)));
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = view.update(cx, |this, _| {
                this.history.clear_landing();
            });
        });
    }

    pub(crate) fn record_live_detail_transition(
        &mut self,
        page: Page,
        subpage: SubPage,
        next_detail: Option<DetailTarget>,
    ) {
        if self.live.is_none()
            || self.history.is_restoring()
            || self.overlay == Some(Overlay::Settings)
        {
            return;
        }
        let subpage = normalize_subpage(page, subpage, true);
        if self.page != page || self.current_subpage() != subpage {
            return;
        }
        let next_detail = normalize_detail(page, subpage, next_detail, true);
        if self.history.consume_landing(page, subpage) {
            return;
        }
        let old = self.place();
        if old.detail == next_detail {
            return;
        }
        let hint = self.place_title_hint(&old);
        self.history.push(old, hint);
    }

    fn visit(
        &mut self,
        mut place: Place,
        arm_landing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = self.live.is_some();
        let remote_workspace = self.is_remote_workspace();
        if !page_available(place.page, live, remote_workspace) {
            place.page = Page::Chat;
        }
        if remote_workspace {
            place.settings = None;
        }
        place.subpage = normalize_subpage(place.page, place.subpage, live);
        place.detail = normalize_detail(place.page, place.subpage, place.detail, live);
        let old = self.place();
        let surface_changed =
            (old.page, old.subpage, old.settings) != (place.page, place.subpage, place.settings);
        if old != place {
            let hint = self.place_title_hint(&old);
            self.history.push(old, hint);
        }
        self.restore(place.clone(), window, cx);
        if arm_landing && live && surface_changed && place.settings.is_none() {
            self.arm_history_landing(place.page, place.subpage, cx);
        }
    }

    fn restore(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        let was_restoring = self.history.set_restoring(true);
        self.history.clear_landing();
        let live = self.live.is_some();
        let remote_workspace = self.is_remote_workspace();
        let page = if !page_available(place.page, live, remote_workspace) {
            Page::Chat
        } else {
            place.page
        };
        let settings_section = (!remote_workspace).then_some(place.settings).flatten();
        self.deep_links
            .on_manual_navigation(settings_section != Some(crate::settings::SectionId::Providers));
        let subpage = normalize_subpage(page, place.subpage, live);
        if should_leave_rd(
            self.page,
            self.overlay == Some(Overlay::Settings),
            page,
            settings_section.is_some(),
        ) {
            self.leave_rd(cx);
        }
        if should_leave_chat_session(
            self.page,
            self.overlay == Some(Overlay::Settings),
            self.active,
            page,
            settings_section.is_some(),
            place.session,
        ) {
            self.leave_live_devices(cx);
            self.on_active_session_changed();
            self.cancel_live_review_html(cx);
        }
        if should_leave_market(
            self.page,
            self.current_subpage(),
            self.overlay == Some(Overlay::Settings),
            self.active,
            page,
            subpage,
            settings_section.is_some(),
            place.session,
        ) {
            self.leave_live_market(cx);
        }
        if live && self.page == Page::Overview && self.live_tasks.visible {
            self.flush_live_tasks_for_history(cx);
        }
        if live
            && self.page == Page::Overview
            && (page != Page::Overview || subpage == SubPage::Tasks)
        {
            self.leave_overview();
        }
        if self.overlay == Some(Overlay::Settings) {
            self.settings.cancel_recording();
            self.leave_settings_host(window, cx);
            self.dismiss_hosting_pair(cx);
            self.cancel_live_sync(Some(window), cx);
        }
        self.clear_workspace_search_if_leaving(None);
        self.session_browser.close_panel();
        self.close_sidebar_popups(cx);
        self.sidebar.peek.clear();
        self.thread.clear_selection();
        self.overlay = None;
        self.close_image_lightbox();
        self.dismiss_unapplied_turn_undo(cx);
        self.layout.drawer = false;
        self.layout.tabs_menu = false;
        self.layout.maximized = false;
        let detail = normalize_detail(page, subpage, place.detail, live);
        if self.page == Page::Bots && (page != Page::Bots || settings_section.is_some()) {
            self.close_bot_channels(cx);
            self.clear_live_bot_shown(cx);
        }
        self.page = page;
        self.live_workflows.visible = subpage == SubPage::Workflows;
        self.live_tasks.visible = subpage == SubPage::Tasks;
        self.split.navigate(place.session);
        if place.session != self.active {
            self.clear_session_selection(cx);
            let previous = self.active;
            self.sessions[previous].draft = self.composer.value(cx);
            self.flush_live_draft(previous, cx);
            self.composer.switch_session(previous, place.session);
            self.active = place.session;
            self.flush_returned_draft(previous, window, cx);
            let draft = self.sessions[self.active].draft.clone();
            self.with_suppressed_draft_change(|this| {
                this.composer.set_value(draft, window, cx);
            });
            if page == Page::Chat
                && settings_section.is_none()
                && self.settings.sidebar_auto_follow
                && !self.sidebar.activity_view
            {
                self.locate_active_session(cx);
            }
        }
        if page == Page::Chat && settings_section.is_none() {
            self.load_session_control_state(self.active, cx);
        }
        self.close_thread_insights(cx);
        self.pane = self.sessions[self.active].panel.current;
        self.tab_strip.dismiss();
        self.tab_strip.used = false;
        self.layout.bottom_terminal_used = false;
        self.reconcile_terminal_dock(self.layout.narrow);
        self.sync_request_panel(cx);
        self.sync_working_diff(cx);
        if settings_section.is_none() {
            self.apply_history_detail(page, subpage, detail, window, cx);
        }
        if self.page == Page::Chat {
            self.sessions[self.active].unread = false;
            if self.live.is_none()
                && self.host.is_some()
                && !self.sessions[self.active].messages.is_empty()
            {
                self.send_host(Request::Watch, cx);
            }
        }
        self.sync_live_sessions(cx);
        self.sync_session_browser_focus(cx);
        self.schedule_live_draft_load(self.active, cx);
        if let Some(section) = settings_section {
            self.settings.open_section(section);
            self.overlay = Some(Overlay::Settings);
            self.focus.focus(window, cx);
        } else {
            self.focus_page(window, cx);
        }
        self.history.set_restoring(was_restoring);
        cx.notify();
    }

    pub(crate) fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if !self.page_available(page) {
            self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
            return;
        }
        if page == Page::Settings {
            self.deep_links.on_manual_navigation(
                self.settings.section != crate::settings::SectionId::Providers,
            );
            if self.page == Page::Bots {
                self.close_bot_channels(cx);
                self.clear_live_bot_shown(cx);
            }
            let from_subpage = self.current_subpage();
            if should_leave_rd(
                self.page,
                self.overlay == Some(Overlay::Settings),
                self.page,
                true,
            ) {
                self.leave_rd(cx);
            }
            if should_leave_chat_session(
                self.page,
                self.overlay == Some(Overlay::Settings),
                self.active,
                self.page,
                true,
                self.active,
            ) {
                self.leave_live_devices(cx);
                self.on_active_session_changed();
                self.cancel_live_review_html(cx);
            }
            if should_leave_market(
                self.page,
                from_subpage,
                self.overlay == Some(Overlay::Settings),
                self.active,
                self.page,
                from_subpage,
                true,
                self.active,
            ) {
                self.leave_live_market(cx);
            }
            if self.overlay != Some(Overlay::Settings) {
                let current = self.place();
                let hint = self.place_title_hint(&current);
                self.history.push(current, hint);
            }
            self.clear_workspace_search_if_leaving(Some(Overlay::Settings));
            self.overlay = Some(Overlay::Settings);
            self.dismiss_unapplied_turn_undo(cx);
            self.layout.drawer = false;
            self.layout.tabs_menu = false;
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            let detail = self.current_detail_for(page, SubPage::Root);
            self.visit(
                Place {
                    page,
                    subpage: SubPage::Root,
                    detail,
                    session: self.active,
                    settings: None,
                },
                true,
                window,
                cx,
            );
        }
    }

    pub(crate) fn navigate_subpage(
        &mut self,
        page: Page,
        subpage: SubPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.page_available(page) {
            self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
            return;
        }
        let subpage = normalize_subpage(page, subpage, self.live.is_some());
        let detail = self.current_detail_for(page, subpage);
        self.visit(
            Place {
                page,
                subpage,
                detail,
                session: self.active,
                settings: None,
            },
            true,
            window,
            cx,
        );
    }

    pub(crate) fn navigate_subpage_detail(
        &mut self,
        page: Page,
        subpage: SubPage,
        detail: Option<DetailTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.page_available(page) {
            self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
            return;
        }
        let live = self.live.is_some();
        let subpage = normalize_subpage(page, subpage, live);
        let detail = normalize_detail(page, subpage, detail, live);
        self.visit(
            Place {
                page,
                subpage,
                detail,
                session: self.active,
                settings: None,
            },
            false,
            window,
            cx,
        );
    }

    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
    }

    pub(crate) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dismiss_session_delete_dialog(cx) {
            return;
        }
        if self.close_session_browser_panel(cx) {
            return;
        }
        let closing_settings = self.overlay == Some(Overlay::Settings);
        let history_origin = if matches!(
            self.overlay,
            Some(Overlay::History | Overlay::HistoryMenu(..))
        ) {
            self.history
                .origin
                .take()
                .and_then(|handle| handle.upgrade())
        } else {
            None
        };
        if closing_settings && self.dismiss_report_dialog(window, cx) {
            return;
        }
        if closing_settings && self.close_browser_update(window, cx) {
            return;
        }
        if closing_settings && self.close_installed_notes(window, cx) {
            return;
        }
        if closing_settings && self.close_computer_files(window, cx) {
            return;
        }
        if closing_settings && self.close_sync_dialog(window, cx) {
            return;
        }
        if closing_settings && self.close_route_dialog(window, cx) {
            return;
        }
        if closing_settings {
            self.hide_theme_library();
            self.settings.cancel_recording();
            self.leave_settings_host(window, cx);
            self.settings.close_confirmation(window, cx);
            self.close_topology_overlay(window, cx);
            self.close_catalog_editors(None, window, cx);
            self.live_ssh.close_page();
            self.leave_settings_archives(cx);
            self.clear_report_editor(cx);
            self.dismiss_hosting_pair(cx);
            self.commit_live_settings_inputs(window, cx);
            self.cancel_live_sync(Some(window), cx);
            self.deep_links.cancel_provider_import();
            let current = self.place();
            let hint = self.place_title_hint(&current);
            self.history.push(current, hint);
        }
        self.clear_workspace_search_if_leaving(None);
        self.overlay = None;
        self.close_image_lightbox();
        self.dismiss_unapplied_turn_undo(cx);
        if self.layout.drawer || self.sidebar.peek.visible() {
            self.close_sidebar_popups(cx);
        }
        self.sidebar.peek.clear();
        self.layout.drawer = false;
        self.layout.tabs_menu = false;
        if let Some(origin) = history_origin {
            origin.focus(window, cx);
        } else {
            self.focus_page(window, cx);
        }
        if closing_settings && self.live.is_some() {
            self.sync_live_settings(cx);
        }
        cx.notify();
    }

    fn focus_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Chat && self.panel_covers_chat(window) {
            self.focus_panel(window, cx);
        } else if self.page == Page::Chat && !self.sessions[self.active].subagent_read_only() {
            self.composer.focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
    }

    pub(crate) fn open_session(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .sessions
            .get(index)
            .is_some_and(Session::can_open_thread)
        {
            self.visit(
                Place {
                    page: Page::Chat,
                    subpage: SubPage::Root,
                    detail: None,
                    session: index,
                    settings: None,
                },
                false,
                window,
                cx,
            );
        }
    }

    fn project_is_available(&self, path: &str) -> bool {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return false;
        }
        match &self.live {
            Some(live) => live
                .projects
                .iter()
                .any(|p| !p.missing && p.path == trimmed),
            None => true,
        }
    }

    pub(crate) fn leave_project_for(&self, index: usize) -> Option<String> {
        let session = self.sessions.get(index)?;
        resolve_leave_project(session, |path| self.project_is_available(path))
    }

    pub(crate) fn new_session_shortcut_project(&self) -> Option<String> {
        resolve_new_session_project(
            self.page,
            self.sessions.get(self.active),
            |path| self.project_is_available(path),
            self.default_draft_project(),
        )
    }

    fn draft_session_id(&mut self, project: Option<String>) -> usize {
        let project = project.unwrap_or_default();
        self.sessions
            .iter()
            .enumerate()
            .position(|(index, s)| {
                (index == self.active || !self.split.contains(index))
                    && !s.archived
                    && !s.running
                    && s.is_draft()
                    && s.project == project
            })
            .unwrap_or_else(|| {
                let mut session = Session::blank(project, self.theme);
                if self.live.is_some() {
                    session.agent = crate::host::live::mark("");
                } else if self.host.is_some() {
                    session.agent = crate::session::FAKE_AGENT;
                }
                self.sessions.push(session);
                self.sessions.len() - 1
            })
    }

    pub(crate) fn new_session(
        &mut self,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.draft_session_id(project);
        self.open_session(id, window, cx);
    }

    pub(crate) fn leave_active_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Chat {
            return;
        }
        let Some(sess) = self.sessions.get(self.active) else {
            return;
        };
        if sess.is_draft() {
            return;
        }
        let target = self.leave_project_for(self.active);
        self.new_session(target, window, cx);
    }

    pub(crate) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_history(-1, window, cx);
    }

    pub(crate) fn forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to_history(1, window, cx);
    }

    pub(crate) fn session_menu(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_menu_at(index, window.mouse_position(), window, cx)
    }

    pub(crate) fn session_menu_at(
        &mut self,
        index: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_workspace_search_if_leaving(Some(Overlay::Session(index, at)));
        self.overlay = Some(Overlay::Session(index, at));
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_search(crate::search::Mode::Global, window, cx);
    }

    pub(crate) fn open_query(
        &mut self,
        overlay: Overlay,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_workspace_search_if_leaving(Some(overlay));
        self.overlay = Some(overlay);
        if matches!(overlay, Overlay::Shortcuts | Overlay::History) {
            self.layout.drawer = false;
        }
        let t = self.theme;
        self.query.update(cx, |input, cx| {
            input.set_placeholder(
                match overlay {
                    Overlay::Shortcuts => t.tr("Search shortcuts", "搜索快捷键"),
                    Overlay::History => t.tr("Search history", "搜索历史记录"),
                    _ => t.tr("Session title", "会话标题"),
                },
                window,
                cx,
            );
            input.set_value(value, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_query(Overlay::Shortcuts, String::new(), window, cx);
    }

    pub(crate) fn jump_to_message(
        &mut self,
        id: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if index >= session.messages.len() {
            return;
        }
        if session.archived && !session.can_open_thread() {
            self.notice(
                self.theme.tr(
                    "Restore this session before opening it.",
                    "请先恢复此归档会话。",
                ),
                cx,
            );
            return;
        }
        self.open_session(id, window, cx);
        self.thread.request_reveal(id, index);
        cx.notify();
    }

    pub(crate) fn archive(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let sending = self.host.as_ref().is_some_and(|host| host.sending(index));
        if let Some(reason) = self.sessions[index].archive_blocker(sending, self.theme) {
            self.notice(reason, cx);
            return;
        }
        if self.live.is_some() {
            if self.archive_live_session(index, cx) {
                self.dismiss(window, cx);
            }
            return;
        }
        let fallback_project = self.leave_project_for(index);
        let place = self.place();
        if self.split.contains(index) {
            self.close_split(index, window, cx);
        }
        self.sessions[index].archived = true;
        if self.active == index {
            let draft_id = self.draft_session_id(fallback_project);
            if place.page == Page::Chat && place.settings.is_none() {
                self.open_session(draft_id, window, cx);
            } else {
                self.restore(
                    Place {
                        session: draft_id,
                        ..place
                    },
                    window,
                    cx,
                );
            }
        }
        self.history.remove_session(index);
        if self.overlay != Some(Overlay::Settings) {
            self.dismiss(window, cx);
        }
    }

    pub(crate) fn leave_removed_session(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session_controls.drop_session(index);
        self.session_browser.drop_row(index);
        self.thread_insights.drop_session(index);
        self.composer.clear_session_quotes(self.active, index);
        self.dismiss_unapplied_turn_undo_for(index, cx);
        self.cancel_live_review_html_for_row(index, cx);
        self.navigate_from_removed_session(index, window, cx);
        self.history.remove_session(index);
        self.history.reset_cursor();
        self.sync_live_sessions(cx);
        self.sync_session_browser_focus(cx);
        self.schedule_live_draft_load(self.active, cx);
        cx.notify();
    }

    // A pending delete can move the view, but only a confirmed removal may drop its state.
    pub(crate) fn navigate_from_removed_session(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.place();
        let fallback_project = self.leave_project_for(index);
        let was_active = self.active == index;
        if self.split.contains(index) {
            // Removing a pane is not a new visit. Keep the forward stack and
            // the page the user navigated to while the host was working.
            let history = std::mem::take(&mut self.history);
            self.close_split(index, window, cx);
            self.history = history;
        }
        if self.active == index {
            let session = self.draft_session_id(fallback_project);
            self.with_automatic_deep_link_navigation(|this| {
                this.restore(
                    Place {
                        session,
                        ..place.clone()
                    },
                    window,
                    cx,
                );
            });
        }
        if self.page != place.page
            || self.place().subpage != place.subpage
            || self.place().detail != place.detail
            || self.place().settings != place.settings
        {
            self.with_automatic_deep_link_navigation(|this| {
                this.restore(
                    Place {
                        session: this.active,
                        ..place
                    },
                    window,
                    cx,
                );
            });
        } else if matches!(
            self.overlay,
            Some(Overlay::Session(i, _) | Overlay::SessionMore(i, _) | Overlay::Rename(i, _))
                if i == index
        ) || (self.overlay == Some(Overlay::Handoff) && was_active)
        {
            self.dismiss(window, cx);
        }
    }

    pub(crate) fn submit(
        &mut self,
        message: crate::composer::Submission,
        now: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.turn_undo_blocking_chat() {
            return false;
        }
        let id = self.active;
        if self.sessions[id].subagent_read_only() {
            self.notice(
                self.theme.tr(
                    "Send messages in the parent session.",
                    "请在父会话中发送消息。",
                ),
                cx,
            );
            return false;
        }
        if message.text.trim().is_empty() && !message.has_files() {
            return false;
        }
        if message.has_files() && (self.live.is_none() || self.host.is_none()) {
            self.notice(
                self.theme.tr(
                    "Reconnect to local services before sending attachments.",
                    "请先重新连接本机服务，再发送附件。",
                ),
                cx,
            );
            return false;
        }
        if let Some(reason) = self.live_reason(id) {
            self.notice(crate::host::live::label(reason, self.theme), cx);
            return false;
        }
        // A pending review can hold a follow-up for later. It cannot be
        // interrupted by a send-now request or start a second local turn.
        if self.sessions[id].waiting && (now || !self.sessions[id].running) {
            self.notice(
                self.theme.tr(
                    "Answer the pending request first.",
                    "请先处理待审批的请求。",
                ),
                cx,
            );
            return false;
        }
        let from_card = message.reply_card.is_some();
        let mut queued_live = false;
        if self.sessions[id].running
            || self.sessions[id].queue.has_messages()
            || (self.live.is_some() && self.host.as_ref().is_some_and(|host| host.sending(id)))
        {
            if !self.enqueue(message, now, cx) {
                return false;
            }
            queued_live = true;
        } else if self.host.is_some() {
            if !self.send_host(Request::Prompt { text: message }, cx) {
                return false;
            }
            self.sessions[id].running = true;
        } else {
            self.start_preview(id, message.text, cx);
        }
        if from_card {
            cx.notify();
            return true;
        }
        self.sessions[id].draft.clear();
        self.with_suppressed_draft_change(|this| {
            this.composer.set_value(String::new(), window, cx);
        });
        self.live_draft_on_submit(id, queued_live, cx);
        self.composer.focus(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn start_preview(&mut self, id: usize, text: String, cx: &mut Context<Self>) {
        let generation = self.sessions[id].start(text);
        self.sessions[id]
            .list
            .set_follow_mode(self.settings.follow_mode());
        let reply=self.theme.tr(
                "**Local preview**\n\nThis conversation runs in memory. No request was sent to a model and no project files were changed.\n\nUse the test host to exercise streaming, tools and approvals with Oinas’s Fake agent.",
                "**本地预览**\n\n这段对话保存在内存中，没有发送给模型，也没有改动项目文件。\n\n切换到测试主机后，可以用 Oinas 的模拟智能体验证流式输出、工具调用和审批。"
            );
        cx.spawn(async move |view, cx| {
            let mut chars = reply.chars().peekable();
            while chars.peek().is_some() {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                let chunk: String = chars.by_ref().take(3).collect();
                let done = chars.peek().is_none();
                let Some(view) = view.upgrade() else { break };
                let alive = view.update(cx, |this, cx| {
                    let session = &mut this.sessions[id];
                    let changed = session.stream(generation, &chunk, done);
                    if changed {
                        if done && (this.active != id || this.page != Page::Chat) {
                            session.unread = true;
                        }
                        if done {
                            this.advance_preview_queue(id, cx);
                        }
                        if done || this.active == id || this.split.contains(id) {
                            cx.notify();
                        }
                    }
                    changed
                });
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_session(self.active, window, cx)
    }

    pub(crate) fn stop_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .sessions
            .get(id)
            .is_none_or(|s| !s.running && !s.waiting)
        {
            return;
        }
        if let Some(host) = &self.host {
            let pending = host.pending_prompt(id);
            if self.send_host_for(id, Request::Cancel, cx) {
                self.mark_interrupted(id, pending);
            }
        } else {
            self.mark_interrupted(id, None);
            self.sessions[id].cancel();
            self.sessions[id].queue.pause();
            self.finish_interruption(id, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn answer_in_session(
        &mut self,
        id: usize,
        index: usize,
        allow: bool,
        cx: &mut Context<Self>,
    ) {
        if self.host.is_none()
            && self
                .sessions
                .get_mut(id)
                .is_some_and(|session| session.answer(index, allow))
        {
            self.notice(
                self.theme.tr(
                    "Preview only. No command was run.",
                    "仅用于预览，未执行命令。",
                ),
                cx,
            );
        }
    }
}

fn resolve_leave_project(
    session: &Session,
    project_available: impl Fn(&str) -> bool,
) -> Option<String> {
    if session.live.is_scratch() || session.project.trim().is_empty() {
        return None;
    }
    project_available(&session.project).then(|| session.project.clone())
}

fn resolve_new_session_project(
    page: Page,
    active: Option<&Session>,
    project_available: impl Fn(&str) -> bool,
    remembered: Option<String>,
) -> Option<String> {
    if page == Page::Chat
        && let Some(sess) = active
    {
        if sess.is_draft() {
            let project = sess.project.trim();
            if !project.is_empty() && project_available(project) {
                return Some(sess.project.clone());
            }
            return None;
        }
        if sess.live.is_scratch() || sess.project.trim().is_empty() {
            return None;
        }
        if project_available(&sess.project) {
            return Some(sess.project.clone());
        }
    }
    remembered.filter(|p| !p.trim().is_empty() && project_available(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message};

    fn real_session(project: &str, key: &str, scratch: bool) -> Session {
        let mut session = Session::new(
            project.into(),
            key,
            FAKE_AGENT,
            vec![Message::User("hello".into())],
        );
        session.live.bind_test_hierarchy(key, None, scratch);
        session
    }

    #[test]
    fn paired_windows_expose_host_pages_and_keep_desktop_settings_local() {
        let all_pages = [
            Page::Chat,
            Page::Overview,
            Page::Artifacts,
            Page::Routines,
            Page::Marketplace,
            Page::Usage,
            Page::Settings,
            Page::RemoteDesktop,
            Page::Bots,
        ];
        for page in all_pages {
            assert!(page.available_in_live(), "{page:?} should be open in live");
            assert!(
                page_available(page, true, false),
                "{page:?} should be open in local live"
            );
            assert!(
                page_available(page, false, false),
                "{page:?} should keep demo/preview navigation semantics"
            );
            assert_eq!(
                page_available(page, true, true),
                !matches!(page, Page::Settings | Page::RemoteDesktop),
                "{page:?} remote workspace availability mismatch"
            );
        }
    }

    #[test]
    fn leaving_remote_desktop_triggers_cleanup_for_page_and_settings_transitions() {
        assert!(should_leave_rd(
            Page::RemoteDesktop,
            false,
            Page::Chat,
            false
        ));
        assert!(should_leave_rd(
            Page::RemoteDesktop,
            false,
            Page::Overview,
            false
        ));
        assert!(should_leave_rd(
            Page::RemoteDesktop,
            false,
            Page::RemoteDesktop,
            true
        ));
        assert!(should_leave_rd(
            Page::RemoteDesktop,
            true,
            Page::Chat,
            false
        ));
        assert!(!should_leave_rd(
            Page::RemoteDesktop,
            false,
            Page::RemoteDesktop,
            false
        ));
        assert!(!should_leave_rd(
            Page::RemoteDesktop,
            true,
            Page::RemoteDesktop,
            true
        ));
        assert!(!should_leave_rd(
            Page::RemoteDesktop,
            true,
            Page::RemoteDesktop,
            false
        ));
        assert!(!should_leave_rd(Page::Chat, false, Page::Settings, true));
        assert!(!should_leave_rd(
            Page::Chat,
            false,
            Page::RemoteDesktop,
            false
        ));
    }

    #[test]
    fn leaving_chat_session_clears_device_preview_and_pending_terminal_confirm() {
        assert!(should_leave_chat_session(
            Page::Chat,
            false,
            0,
            Page::Chat,
            false,
            1
        ));
        assert!(should_leave_chat_session(
            Page::Chat,
            false,
            0,
            Page::Overview,
            false,
            0
        ));
        assert!(should_leave_chat_session(
            Page::Chat,
            false,
            0,
            Page::Chat,
            true,
            0
        ));
        assert!(!should_leave_chat_session(
            Page::Chat,
            false,
            0,
            Page::Chat,
            false,
            0
        ));
        assert!(!should_leave_chat_session(
            Page::Chat,
            true,
            0,
            Page::Chat,
            true,
            0
        ));
        assert!(!should_leave_chat_session(
            Page::Chat,
            true,
            0,
            Page::Chat,
            false,
            0
        ));
        assert!(!should_leave_chat_session(
            Page::Overview,
            false,
            0,
            Page::Usage,
            false,
            0
        ));
        assert!(should_leave_chat_session(
            Page::Overview,
            false,
            0,
            Page::Chat,
            false,
            2
        ));
    }

    #[test]
    fn leaving_marketplace_root_cleans_up_on_page_workflows_settings_and_session_switches() {
        assert!(should_leave_market(
            Page::Marketplace,
            SubPage::Root,
            false,
            0,
            Page::Chat,
            SubPage::Root,
            false,
            0
        ));
        assert!(should_leave_market(
            Page::Marketplace,
            SubPage::Root,
            false,
            0,
            Page::Marketplace,
            SubPage::Workflows,
            false,
            0
        ));
        assert!(should_leave_market(
            Page::Marketplace,
            SubPage::Root,
            false,
            0,
            Page::Marketplace,
            SubPage::Root,
            true,
            0
        ));
        assert!(should_leave_market(
            Page::Marketplace,
            SubPage::Root,
            true,
            0,
            Page::Chat,
            SubPage::Root,
            false,
            0
        ));
        assert!(should_leave_market(
            Page::Marketplace,
            SubPage::Root,
            false,
            0,
            Page::Marketplace,
            SubPage::Root,
            false,
            1
        ));
        assert!(should_leave_market(
            Page::Overview,
            SubPage::Root,
            false,
            0,
            Page::Overview,
            SubPage::Root,
            false,
            2
        ));
        assert!(!should_leave_market(
            Page::Marketplace,
            SubPage::Root,
            false,
            0,
            Page::Marketplace,
            SubPage::Root,
            false,
            0
        ));
        assert!(!should_leave_market(
            Page::Marketplace,
            SubPage::Root,
            true,
            0,
            Page::Marketplace,
            SubPage::Root,
            true,
            0
        ));
        assert!(!should_leave_market(
            Page::Marketplace,
            SubPage::Root,
            true,
            0,
            Page::Marketplace,
            SubPage::Root,
            false,
            0
        ));
        assert!(!should_leave_market(
            Page::Marketplace,
            SubPage::Workflows,
            false,
            0,
            Page::Marketplace,
            SubPage::Workflows,
            false,
            0
        ));
        assert!(!should_leave_market(
            Page::Overview,
            SubPage::Root,
            false,
            0,
            Page::Usage,
            SubPage::Root,
            false,
            0
        ));
    }

    #[test]
    fn leave_project_keeps_valid_project_and_falls_back_to_no_project_for_scratch_or_missing() {
        let avail = |p: &str| p == "/repo";
        let normal = real_session("/repo", "s1", false);
        let missing = real_session("/gone", "s2", false);
        let scratch = real_session("", "s3", true);

        assert_eq!(
            resolve_leave_project(&normal, avail).as_deref(),
            Some("/repo")
        );
        assert_eq!(resolve_leave_project(&missing, avail), None);
        assert_eq!(resolve_leave_project(&scratch, avail), None);
    }

    #[test]
    fn new_session_shortcut_uses_valid_context_explicit_no_project_or_remembered_project() {
        let avail = |p: &str| p == "/repo" || p == "/remembered";
        let normal = real_session("/repo", "s1", false);
        let missing = real_session("/gone", "s2", false);
        let scratch = real_session("", "s3", true);
        let draft_proj = Session::new("/repo".into(), "d1", FAKE_AGENT, vec![]);
        let draft_none = Session::new(String::new(), "d2", FAKE_AGENT, vec![]);

        // Active Chat session with valid project keeps it.
        assert_eq!(
            resolve_new_session_project(
                Page::Chat,
                Some(&normal),
                avail,
                Some("/remembered".into())
            )
            .as_deref(),
            Some("/repo")
        );
        // Active scratch session opens No project explicitly instead of jumping to remembered.
        assert_eq!(
            resolve_new_session_project(
                Page::Chat,
                Some(&scratch),
                avail,
                Some("/remembered".into())
            ),
            None
        );
        // Active session with missing/archived project falls back to remembered valid project.
        assert_eq!(
            resolve_new_session_project(
                Page::Chat,
                Some(&missing),
                avail,
                Some("/remembered".into())
            )
            .as_deref(),
            Some("/remembered")
        );
        // Existing draft keeps its selected project or explicit No project.
        assert_eq!(
            resolve_new_session_project(
                Page::Chat,
                Some(&draft_proj),
                avail,
                Some("/remembered".into())
            )
            .as_deref(),
            Some("/repo")
        );
        assert_eq!(
            resolve_new_session_project(
                Page::Chat,
                Some(&draft_none),
                avail,
                Some("/remembered".into())
            ),
            None
        );
        // Non-Chat page falls back to remembered project if available, else No project.
        assert_eq!(
            resolve_new_session_project(
                Page::Overview,
                Some(&normal),
                avail,
                Some("/remembered".into())
            )
            .as_deref(),
            Some("/remembered")
        );
        assert_eq!(
            resolve_new_session_project(
                Page::Overview,
                Some(&normal),
                avail,
                Some("/missing".into())
            ),
            None
        );
    }

    #[test]
    fn leaving_global_find_overlay_clears_workspace_search_only_on_exit() {
        use crate::search::Mode;

        assert!(should_clear_workspace_search(
            Some(Overlay::Find(Mode::Global)),
            None
        ));
        assert!(should_clear_workspace_search(
            Some(Overlay::Find(Mode::Global)),
            Some(Overlay::Settings)
        ));
        assert!(should_clear_workspace_search(
            Some(Overlay::Find(Mode::Global)),
            Some(Overlay::Find(Mode::Find))
        ));
        assert!(should_clear_workspace_search(
            Some(Overlay::Find(Mode::Global)),
            Some(Overlay::Shortcuts)
        ));
        assert!(!should_clear_workspace_search(
            Some(Overlay::Find(Mode::Global)),
            Some(Overlay::Find(Mode::Global))
        ));
        assert!(!should_clear_workspace_search(
            Some(Overlay::Find(Mode::Find)),
            None
        ));
        assert!(!should_clear_workspace_search(
            Some(Overlay::Settings),
            None
        ));
        assert!(!should_clear_workspace_search(None, None));
    }
}
