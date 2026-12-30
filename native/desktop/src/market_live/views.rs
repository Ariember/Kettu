//! Interactive live plugin views sub-module for GPUI Marketplace (`crate::market_live::views`).
//!
//! Renders plugin-declared views (`list`, `detail`, `form`, `actions`, `page`, and `custom` HTML
//! frame fallback), declared Search actions, content slots, and host-level `projects.add`
//! confirmation cards over the typed `views.*` market service protocol.

mod blocks;
mod compose;
mod form;
pub(crate) mod frame_window;
pub(crate) mod model;
mod slots;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    time::Duration,
};

use gpui::{
    AnyElement, Context, Div, MouseButton, SharedString, Task, Window, WindowControlArea, div,
    prelude::*, px,
};
use serde_json::{Value, json};

use self::{
    form::FormRuntimeState,
    frame_window::FrameWindowEvent,
    model::{
        PluginTableAsk, PluginTableSort, PluginUiRequest, PluginViewAction, PluginViewContent,
        PluginViewError, ViewsPushEvent, WireAnswerProjectAddResponse, WireBadgeValue,
        WireFrameOpenResponse, WireFrameSayResponse, WirePluginSurface, WireProjectAddAsk,
        WireViewsActionResponse, WireViewsDataResponse, WireViewsListResponse, action_error_text,
        frame_theme_json, is_valid_http_url, missing_settings_words, plugin_state_pill, slot_label,
        tone_pill, view_error_title, view_icon_name, view_kind_label,
    },
    slots::{PendingSlotItems, PendingSlotRun, SlotItemsCacheEntry, SlotItemsKey, is_item_slot},
};

/// Minimum interval between automatic quiet view refreshes (matching upstream `QUIET_READ_EVERY_MS`).
const QUIET_READ_EVERY_MS: u64 = 1_000;
use crate::{
    Page, Pane, Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, status_pill, text_medium,
    },
    layout::PluginPaneTarget,
    market_live::{LiveDetailTarget, now_unix_ms},
    ui::{SCROLLBAR_WIDTH, Theme, col, dialog_shadow, icon, row, scrollbar},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ViewEntry {
    pub(crate) plugin_id: String,
    pub(crate) view_id: String,
    pub(crate) params: BTreeMap<String, String>,
    pub(crate) about: Option<Value>,
    pub(crate) project_path: Option<String>,
    pub(crate) session_id: Option<String>,
}

impl ViewEntry {
    pub(crate) fn simple(
        plugin_id: String,
        view_id: String,
        params: BTreeMap<String, String>,
    ) -> Self {
        Self {
            plugin_id,
            view_id,
            params,
            about: None,
            project_path: None,
            session_id: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct ActionExtra {
    pub(super) block: Option<String>,
    pub(super) row: Option<String>,
    pub(super) values: Option<Value>,
    pub(super) reset_form_id: Option<String>,
}

pub(super) fn busy_key(action: &PluginViewAction, extra: &ActionExtra) -> String {
    format!(
        "{}:{}:{}",
        action.id,
        extra.block.as_deref().unwrap_or(""),
        extra.row.as_deref().unwrap_or("")
    )
}

#[derive(Clone, Debug)]
struct PendingSurfaces {
    id: usize,
    token: u32,
    filtered_plugin_id: Option<String>,
    auto_open_plugin: Option<String>,
}

#[derive(Clone, Debug)]
struct PendingData {
    id: usize,
    token: u32,
    entry: ViewEntry,
    nav_version: u64,
    quiet: bool,
    table_rollback: Option<(String, Option<PluginTableAsk>)>,
}

#[derive(Clone, Debug)]
struct PendingAction {
    id: usize,
    token: u32,
    nav_version: u64,
    busy_key: String,
    label: String,
    reset_form_id: Option<String>,
}

#[derive(Clone, Debug)]
struct PendingRunAction {
    id: usize,
    token: u32,
    plugin_id: String,
    label: String,
}

#[derive(Clone, Debug)]
struct PendingProjectAddAnswer {
    id: usize,
    token: u32,
    request_id: String,
}

const MAX_OPEN_CUSTOM_FRAMES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CustomFrameKey {
    plugin_id: String,
    view_id: String,
    params: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
struct PendingFrameOpen {
    key: CustomFrameKey,
    generation: u64,
    sent_dark: bool,
    sent_zh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CustomFrameStatus {
    Opening,
    Live,
    Stopped(String),
    Closed,
    Error(String),
}

pub(super) struct ActiveCustomFrame {
    pub(super) plugin_id: String,
    pub(super) view_id: String,
    pub(super) status: CustomFrameStatus,
    pub(super) trouble: Option<PluginViewError>,
}

struct ManagedCustomFrame {
    key: CustomFrameKey,
    window_id: u64,
    generation: u64,
    last_touched: u64,
    frame_id: Option<String>,
    about: Option<Value>,
    session_id: Option<String>,
    project_path: Option<String>,
    status: CustomFrameStatus,
    trouble: Option<PluginViewError>,
    height: Option<u16>,
    guard: Option<frame_window::WindowGuard>,
    _task: Option<Task<()>>,
    last_dark: bool,
    last_zh: bool,
}

#[derive(Clone, Debug)]
struct ConfirmingAction {
    action: PluginViewAction,
    extra: ActionExtra,
}

#[derive(Clone, Debug)]
struct PendingUiViewPrompt {
    plugin_id: String,
    plugin_title: String,
    view_id: String,
    params: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
enum LoadedViewState {
    Loading,
    Ready {
        view: Box<PluginViewContent>,
        fallback_view_id: Option<String>,
        revision: u64,
        stale: bool,
    },
    Error(PluginViewError),
}

/// Which workbench host currently owns the active plugin view stack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ViewHostMode {
    #[default]
    Marketplace,
    StandalonePage,
    SidePane,
}

/// Summary of an installed plugin view declaring `pane: true` for the session side panel picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluginPaneCandidate {
    pub(crate) plugin_id: String,
    pub(crate) plugin_title: String,
    pub(crate) view_id: String,
    pub(crate) view_title: String,
    pub(crate) icon_glyph: &'static str,
}

/// Pure routing decision separating Marketplace browsing, standalone `Page::PluginView`
/// (`sidebar.page` / standalone pages), and session-scoped `Pane::Plugin` (`pane: true`).
pub(crate) fn resolve_view_host_mode(
    current_page: Page,
    market_views_open: bool,
    is_sidebar_page: bool,
    is_pane: bool,
    is_page: bool,
) -> ViewHostMode {
    if is_sidebar_page {
        return ViewHostMode::StandalonePage;
    }
    if is_pane {
        return ViewHostMode::SidePane;
    }
    if current_page == Page::PluginView {
        return ViewHostMode::StandalonePage;
    }
    if is_page && current_page != Page::Marketplace && !market_views_open {
        return ViewHostMode::StandalonePage;
    }
    ViewHostMode::Marketplace
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) open: bool,
    pub(crate) host_mode: ViewHostMode,
    pub(crate) standalone_entry: Option<ViewEntry>,
    pub(crate) standalone_sidebar_key: Option<String>,
    pub(crate) filter_plugin_id: Option<String>,
    pub(crate) surfaces: Vec<WirePluginSurface>,
    pub(crate) surfaces_loaded: bool,
    pub(crate) surfaces_error: Option<String>,
    pub(crate) pending_setting_focus: Option<(String, String)>,
    pub(crate) badges: HashMap<String, HashMap<String, WireBadgeValue>>,

    stack: Vec<ViewEntry>,
    nav_version: u64,
    view_revision_seq: u64,
    view_state: Option<LoadedViewState>,
    refreshing: bool,

    surfaces_pending: Option<PendingSurfaces>,
    data_pending: Option<PendingData>,
    action_pending: Option<PendingAction>,
    run_pending: Option<PendingRunAction>,
    slot_run_pending: HashMap<(usize, u32), PendingSlotRun>,
    slot_items_pending: HashMap<(usize, u32), PendingSlotItems>,
    answer_project_add_pending: Option<PendingProjectAddAnswer>,
    frame_open_pending: HashMap<(usize, u32), PendingFrameOpen>,
    frame_say_pending: HashMap<(usize, u32), String>,
    frame_log_pending: HashSet<(usize, u32)>,
    frame_close_pending: HashSet<(usize, u32)>,

    frame_gen_seq: u64,
    frame_window_seq: u64,
    frame_touch_seq: u64,
    custom_frames: HashMap<CustomFrameKey, ManagedCustomFrame>,
    pub(super) active_frame: Option<ActiveCustomFrame>,
    pub(super) slot_items_seq: u64,
    slot_items_reads: HashMap<SlotItemsKey, u64>,
    slot_items: HashMap<SlotItemsKey, SlotItemsCacheEntry>,
    slot_items_timers: HashMap<SlotItemsKey, Task<()>>,
    owed_refresh: bool,
    last_quiet_ms: u64,
    quiet_coalesce_task: Option<Task<()>>,
    refresh_task: Option<Task<()>>,
    live_clock_task: Option<Task<()>>,
    last_locale_zh: Option<bool>,
    last_session_key: Option<String>,

    confirming_action: Option<ConfirmingAction>,
    ui_view_prompt: Option<PendingUiViewPrompt>,
    compose: compose::ComposeState,
    project_add_queue: VecDeque<WireProjectAddAsk>,
    project_add_error: Option<String>,

    forms: HashMap<String, FormRuntimeState>,
    pub(super) form_reset_counts: HashMap<String, u64>,
    pub(super) table_asks: BTreeMap<String, PluginTableAsk>,
    pub(super) table_local_sorts: HashMap<String, Option<PluginTableSort>>,
    pub(super) asking_table: Option<String>,
    pub(super) active_tabs: HashMap<String, String>,
    pub(super) open_disclosures: HashMap<String, bool>,
    pub(super) open_row_menu: Option<String>,
    pub(super) decoded_images: blocks::image_cache::ViewImageCache,
}

impl State {
    pub(crate) fn current_entry(&self) -> Option<&ViewEntry> {
        self.stack.last()
    }

    pub(crate) fn stack_depth(&self) -> usize {
        self.stack.len()
    }

    pub(super) fn active_busy_key(&self) -> Option<String> {
        self.action_pending
            .as_ref()
            .filter(|p| p.nav_version == self.nav_version)
            .map(|p| p.busy_key.clone())
    }

    pub(crate) fn surface_for(&self, plugin_id: &str) -> Option<&WirePluginSurface> {
        self.surfaces.iter().find(|s| s.plugin_id == plugin_id)
    }

    #[allow(dead_code)]
    pub(crate) fn pending_setting_focus_for(&self, plugin_id: &str) -> Option<&str> {
        self.pending_setting_focus
            .as_ref()
            .filter(|(pid, _)| pid == plugin_id)
            .map(|(_, key)| key.as_str())
    }

    #[allow(dead_code)]
    pub(crate) fn clear_pending_setting_focus(&mut self) {
        self.pending_setting_focus = None;
    }

    fn reset_view_ephemerals(&mut self) {
        self.forms.clear();
        self.form_reset_counts.clear();
        self.table_asks.clear();
        self.table_local_sorts.clear();
        self.asking_table = None;
        self.active_tabs.clear();
        self.open_disclosures.clear();
        self.open_row_menu = None;
        self.confirming_action = None;
        self.owed_refresh = false;
        self.quiet_coalesce_task = None;
        self.refresh_task = None;
        self.live_clock_task = None;
    }

    fn push_entry(&mut self, entry: ViewEntry) {
        self.nav_version = self.nav_version.saturating_add(1);
        self.stack.push(entry);
        self.view_state = Some(LoadedViewState::Loading);
        self.refreshing = false;
        self.data_pending = None;
        self.action_pending = None;
        self.reset_view_ephemerals();
    }

    fn replace_stack(&mut self, entry: ViewEntry) {
        self.nav_version = self.nav_version.saturating_add(1);
        self.stack.clear();
        self.stack.push(entry);
        self.view_state = Some(LoadedViewState::Loading);
        self.refreshing = false;
        self.data_pending = None;
        self.action_pending = None;
        self.reset_view_ephemerals();
    }

    fn pop_entry(&mut self) -> bool {
        if self.stack.len() <= 1 {
            return false;
        }
        self.nav_version = self.nav_version.saturating_add(1);
        self.stack.pop();
        self.view_state = Some(LoadedViewState::Loading);
        self.refreshing = false;
        self.data_pending = None;
        self.action_pending = None;
        self.reset_view_ephemerals();
        true
    }

    fn clear_active_view(&mut self) {
        self.nav_version = self.nav_version.saturating_add(1);
        self.stack.clear();
        self.view_state = None;
        self.refreshing = false;
        self.data_pending = None;
        self.action_pending = None;
        self.reset_view_ephemerals();
    }

    fn upsert_project_add(&mut self, ask: WireProjectAddAsk) {
        if let Some(existing) = self
            .project_add_queue
            .iter_mut()
            .find(|item| item.request_id == ask.request_id)
        {
            *existing = ask;
        } else {
            self.project_add_queue.push_back(ask);
        }
    }

    fn remove_project_add(&mut self, request_id: &str) {
        self.project_add_queue
            .retain(|item| item.request_id != request_id);
        if self.project_add_queue.is_empty() {
            self.project_add_error = None;
        }
    }

    /// Preserves host-wide plugin surfaces, badges, cached slot items (window-wide and per-session),
    /// in-flight slot actions, project-add confirmations, and open custom HTML windows when switching
    /// between sessions on the same host (unlike `clear_on_disconnect`).
    pub(crate) fn rebind_row(&mut self, _row: usize) {
        let should_refresh = self.open
            && self.current_entry().is_some_and(|e| e.session_id.is_none())
            && matches!(
                self.view_state,
                Some(LoadedViewState::Ready { ref view, .. }) if !view.is_custom()
            );
        if should_refresh {
            self.owed_refresh = true;
        }
    }

    pub(super) fn prune_slot_items_for_surfaces_state(&mut self, surfaces: &[WirePluginSurface]) {
        let keep = |plugin_id: &str| {
            surfaces
                .iter()
                .any(|s| s.plugin_id == plugin_id && s.enabled && s.missing_settings.is_empty())
        };
        self.slot_items.retain(|k, _| keep(&k.plugin_id));
        self.slot_items_reads.retain(|k, _| keep(&k.plugin_id));
        self.slot_items_timers.retain(|k, _| keep(&k.plugin_id));
    }

    pub(crate) fn clear_on_disconnect(&mut self) {
        self.surfaces.clear();
        self.surfaces_loaded = false;
        self.surfaces_error = None;
        self.pending_setting_focus = None;
        self.badges.clear();
        self.slot_items.clear();
        self.slot_items_reads.clear();
        self.slot_items_timers.clear();
        self.surfaces_pending = None;
        self.data_pending = None;
        self.action_pending = None;
        self.run_pending = None;
        self.slot_run_pending.clear();
        self.slot_items_pending.clear();
        self.answer_project_add_pending = None;
        self.frame_open_pending.clear();
        self.frame_say_pending.clear();
        self.frame_log_pending.clear();
        self.frame_close_pending.clear();
        self.custom_frames.clear();
        self.active_frame = None;
        self.confirming_action = None;
        self.ui_view_prompt = None;
        self.compose = Default::default();
        self.project_add_queue.clear();
        self.project_add_error = None;
        self.quiet_coalesce_task = None;
        self.refresh_task = None;
        self.live_clock_task = None;
        self.owed_refresh = false;
        self.last_quiet_ms = 0;
        self.last_session_key = None;
        self.refreshing = false;
        self.asking_table = None;
        self.decoded_images.clear();
        match self.view_state.as_mut() {
            Some(LoadedViewState::Loading) => {
                self.view_state = Some(LoadedViewState::Error(PluginViewError {
                    code: "request_failed".to_owned(),
                    detail: None,
                }));
            }
            Some(LoadedViewState::Ready { stale, .. }) => {
                *stale = true;
            }
            Some(LoadedViewState::Error(_)) | None => {}
        }
    }
}

fn pick_default_view_id(surface: &WirePluginSurface) -> Option<String> {
    surface
        .views
        .iter()
        .find(|v| v.page && v.kind != "custom")
        .or_else(|| surface.views.iter().find(|v| v.kind != "custom"))
        .or_else(|| surface.views.first())
        .map(|v| v.id.clone())
}

impl Workbench {
    /// Ensures the Marketplace view host is active so plugin views/panes/details opened from
    /// any workbench page (Chat, Overview, Artifacts, Usage, Settings) become visible at once.
    fn ensure_views_page_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Marketplace || self.overlay.is_some() || self.live_workflows.visible {
            self.navigate(Page::Marketplace, window, cx);
        }
    }

    /// Lists all enabled plugins' `pane: true` views for the session side panel picker.
    pub(crate) fn plugin_pane_candidates(&self) -> Vec<PluginPaneCandidate> {
        let mut out = Vec::new();
        for surf in &self.live_market.views.surfaces {
            if !surf.enabled {
                continue;
            }
            for view in &surf.views {
                if !view.pane {
                    continue;
                }
                out.push(PluginPaneCandidate {
                    plugin_id: surf.plugin_id.clone(),
                    plugin_title: surf.title.clone(),
                    view_id: view.id.clone(),
                    view_title: view.title.clone(),
                    icon_glyph: view_icon_name(view.icon.as_deref()).unwrap_or("PuzzleIcon"),
                });
            }
        }
        out
    }

    /// Resolves the tab label shown for `Pane::Plugin` in the active session's side panel strip.
    pub(crate) fn active_plugin_pane_tab_label(&self) -> SharedString {
        let Some(target) = self
            .sessions
            .get(self.active)
            .and_then(|s| s.panel.active_plugin_pane())
        else {
            return Pane::Plugin.label(self.theme).into();
        };
        if let Some(title) = self
            .live_market
            .views
            .surface_for(&target.plugin_id)
            .and_then(|s| s.views.iter().find(|v| v.id == target.view_id))
            .map(|v| v.title.trim())
            .filter(|s| !s.is_empty())
        {
            return title.to_owned().into();
        }
        if let Some(title) = target.title.as_deref().filter(|s| !s.trim().is_empty()) {
            return title.to_owned().into();
        }
        if !target.view_id.trim().is_empty() {
            return target.view_id.clone().into();
        }
        Pane::Plugin.label(self.theme).into()
    }

    /// Opens plugin views for a specific installed plugin (or the full plugin views directory
    /// when `plugin_id` is empty).
    pub(crate) fn open_market_views(
        &mut self,
        plugin_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = plugin_id.trim().to_owned();
        if trimmed.is_empty() {
            self.open_market_views_list(window, cx);
            return;
        }
        self.ensure_views_page_visible(window, cx);
        self.live_market.views.host_mode = ViewHostMode::Marketplace;
        self.live_market.views.open = true;
        self.live_market.views.filter_plugin_id = Some(trimmed.clone());
        self.live_market.views.clear_active_view();
        self.sync_active_custom_frame_mirror();

        let auto_view = self
            .live_market
            .views
            .surface_for(&trimmed)
            .and_then(pick_default_view_id);
        self.request_market_views_list(Some(trimmed.clone()), auto_view.is_none(), cx);
        if let Some(view_id) = auto_view {
            self.open_market_view(trimmed, view_id, BTreeMap::new(), window, cx);
        } else {
            cx.notify();
        }
    }

    /// Opens the directory listing all installed plugins' registered views, pages, panes, slots,
    /// and runnable actions.
    pub(crate) fn open_market_views_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_views_page_visible(window, cx);
        self.live_market.views.host_mode = ViewHostMode::Marketplace;
        self.live_market.views.open = true;
        self.live_market.views.filter_plugin_id = None;
        self.live_market.views.clear_active_view();
        self.sync_active_custom_frame_mirror();
        self.request_market_views_list(None, false, cx);
        cx.notify();
    }

    /// Opens a `pane: true` plugin view directly inside the active session's side panel
    /// (`Pane::Plugin`), preserving both conversation context and Marketplace browsing state.
    pub(crate) fn open_plugin_side_pane(
        &mut self,
        plugin_id: String,
        view_id: String,
        params: BTreeMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_plugin_side_pane_entry(ViewEntry::simple(plugin_id, view_id, params), window, cx);
    }

    pub(super) fn open_plugin_side_pane_entry(
        &mut self,
        mut entry: ViewEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.session_id.is_none() {
            entry.session_id = self.active_live_session_id();
        }
        if entry.project_path.is_none() {
            entry.project_path = self
                .sessions
                .get(self.active)
                .and_then(|s| s.workspace_folder())
                .map(str::to_owned);
        }
        let meta = self
            .live_market
            .views
            .surface_for(&entry.plugin_id)
            .and_then(|s| s.views.iter().find(|v| v.id == entry.view_id));
        let target = PluginPaneTarget {
            plugin_id: entry.plugin_id.clone(),
            view_id: entry.view_id.clone(),
            title: meta.map(|v| v.title.clone()),
            icon: meta.and_then(|v| v.icon.clone()),
            params: entry.params.clone(),
        };
        if let Some(session) = self.sessions.get_mut(self.active) {
            session.panel.open_plugin_pane(target);
        }
        if self.page != Page::Chat || self.overlay.is_some() || self.live_workflows.visible {
            self.navigate(Page::Chat, window, cx);
        }
        self.activate_tab(Pane::Plugin, window, cx);
        self.load_view_entry_in_host(entry, ViewHostMode::SidePane, window, cx);
    }

    /// Closes only the currently active plugin view inside `Pane::Plugin` (collapsing the tab
    /// when the last open plugin pane for the session closes).
    pub(crate) fn close_active_plugin_side_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_idx = self
            .sessions
            .get(self.active)
            .and_then(|s| s.panel.active_plugin_pane)
            .unwrap_or(0);
        self.close_plugin_side_pane_at(active_idx, window, cx);
    }

    fn close_plugin_side_pane_at(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let collapse_empty = self.settings.collapse_empty_panel;
        let Some(session) = self.sessions.get_mut(self.active) else {
            return;
        };
        if !session.panel.close_plugin_pane(index, collapse_empty) {
            return;
        }
        let next_pane = session.panel.current;
        if next_pane != Some(Pane::Plugin) {
            self.on_plugin_side_pane_closed(cx);
            if self.pane != next_pane {
                self.show_pane(next_pane, cx);
                self.focus_panel(window, cx);
                return;
            }
        }
        cx.notify();
    }

    /// Cleans up transient view/frame resources when the session's `Pane::Plugin` tab is closed,
    /// without disturbing Marketplace browsing state or `Page::PluginView`.
    pub(crate) fn on_plugin_side_pane_closed(&mut self, cx: &mut Context<Self>) {
        if self.live_market.views.host_mode == ViewHostMode::SidePane {
            self.close_active_custom_frame(false, cx);
            self.live_market.views.clear_active_view();
        }
    }

    /// Opens a standalone plugin page on independent `Page::PluginView`, leaving both the
    /// current session and Marketplace browsing state untouched.
    pub(crate) fn open_plugin_standalone_page(
        &mut self,
        plugin_id: String,
        view_id: String,
        params: BTreeMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_plugin_standalone_page_entry(
            ViewEntry::simple(plugin_id, view_id, params),
            None,
            window,
            cx,
        );
    }

    pub(super) fn open_plugin_standalone_page_entry(
        &mut self,
        entry: ViewEntry,
        sidebar_key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(key) = sidebar_key.clone() {
            self.live_market.views.standalone_sidebar_key = Some(key.clone());
            self.set_active_plugin_sidebar_page(Some(key));
        }
        self.live_market.views.standalone_entry = Some(entry.clone());
        if self.page != Page::PluginView || self.overlay.is_some() || self.live_workflows.visible {
            self.navigate(Page::PluginView, window, cx);
        }
        self.load_view_entry_in_host(entry, ViewHostMode::StandalonePage, window, cx);
    }

    /// Opens one specific plugin view directly and fetches its live data.
    pub(crate) fn open_market_view(
        &mut self,
        plugin_id: String,
        view_id: String,
        params: BTreeMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_market_view_entry(ViewEntry::simple(plugin_id, view_id, params), window, cx);
    }

    pub(super) fn open_market_view_entry(
        &mut self,
        entry: ViewEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known_view = self
            .live_market
            .views
            .surface_for(&entry.plugin_id)
            .and_then(|s| s.views.iter().find(|v| v.id == entry.view_id))
            .cloned();
        let mode = resolve_view_host_mode(
            self.page,
            self.live_market.views.open,
            false,
            known_view.as_ref().is_some_and(|v| v.pane),
            known_view.as_ref().is_some_and(|v| v.page),
        );
        match mode {
            ViewHostMode::SidePane => self.open_plugin_side_pane_entry(entry, window, cx),
            ViewHostMode::StandalonePage => {
                let keep_key = self.live_market.views.standalone_sidebar_key.clone();
                self.open_plugin_standalone_page_entry(entry, keep_key, window, cx);
            }
            ViewHostMode::Marketplace => {
                self.ensure_views_page_visible(window, cx);
                self.live_market.views.open = true;
                self.load_view_entry_in_host(entry, ViewHostMode::Marketplace, window, cx);
            }
        }
    }

    fn load_view_entry_in_host(
        &mut self,
        entry: ViewEntry,
        host_mode: ViewHostMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let switched_host = self.live_market.views.host_mode != host_mode;
        self.live_market.views.host_mode = host_mode;
        let plugin_id = entry.plugin_id.clone();
        let view_id = entry.view_id.clone();
        let same_plugin_stack = !switched_host
            && self
                .live_market
                .views
                .current_entry()
                .is_some_and(|cur| cur.plugin_id == plugin_id);
        if same_plugin_stack {
            self.live_market.views.push_entry(entry);
        } else {
            self.live_market.views.replace_stack(entry);
        }
        self.sync_active_custom_frame_mirror();
        if !self.live_market.views.surfaces_loaded
            || self.live_market.views.surface_for(&plugin_id).is_none()
        {
            self.request_market_views_list(None, false, cx);
        }
        let known_view = self
            .live_market
            .views
            .surface_for(&plugin_id)
            .and_then(|s| s.views.iter().find(|v| v.id == view_id))
            .cloned();
        let needs_setup = self
            .live_market
            .views
            .surface_for(&plugin_id)
            .is_some_and(|s| !s.missing_settings.is_empty());
        if !needs_setup
            && known_view.as_ref().is_some_and(|v| v.kind == "custom")
            && frame_window::supports_native_frame_window()
        {
            self.live_market.views.view_revision_seq += 1;
            let rev = self.live_market.views.view_revision_seq;
            self.live_market.views.view_state = Some(LoadedViewState::Ready {
                view: Box::new(PluginViewContent::Custom {
                    scope: Vec::new(),
                    html: String::new(),
                }),
                fallback_view_id: known_view.and_then(|v| v.fallback),
                revision: rev,
                stale: false,
            });
            self.focus_or_open_custom_frame_window(plugin_id, view_id, window, cx);
            return;
        }
        self.request_active_view_data(false, None, cx);
        cx.notify();
    }

    /// Runs a declared plugin Search action (`plugins.actionRun`).
    pub(crate) fn run_market_plugin_action(
        &mut self,
        plugin_id: String,
        action_id: String,
        label: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        let mut payload = json!({
            "action": "views.runAction",
            "pluginId": plugin_id,
            "actionId": action_id,
        });
        if let Some(folder) = self
            .sessions
            .get(id)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned)
        {
            payload["projectPath"] = Value::String(folder);
        }
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.views.run_pending = Some(PendingRunAction {
                id,
                token,
                plugin_id,
                label,
            });
            cx.notify();
        } else {
            self.notice(
                action_error_text("request_failed", &label, None, self.theme),
                cx,
            );
        }
    }

    fn custom_frame_key_for(&self, plugin_id: &str, view_id: &str) -> CustomFrameKey {
        let params = self
            .live_market
            .views
            .current_entry()
            .filter(|e| e.plugin_id == plugin_id && e.view_id == view_id)
            .map(|e| e.params.clone())
            .unwrap_or_default();
        CustomFrameKey {
            plugin_id: plugin_id.to_owned(),
            view_id: view_id.to_owned(),
            params,
        }
    }

    fn sync_active_custom_frame_mirror(&mut self) {
        let current = self.live_market.views.current_entry().cloned();
        self.live_market.views.active_frame = current.and_then(|entry| {
            let key = CustomFrameKey {
                plugin_id: entry.plugin_id.clone(),
                view_id: entry.view_id.clone(),
                params: entry.params,
            };
            self.live_market
                .views
                .custom_frames
                .get(&key)
                .or_else(|| {
                    self.live_market.views.custom_frames.values().find(|f| {
                        f.key.plugin_id == entry.plugin_id && f.key.view_id == entry.view_id
                    })
                })
                .map(|f| ActiveCustomFrame {
                    plugin_id: f.key.plugin_id.clone(),
                    view_id: f.key.view_id.clone(),
                    status: f.status.clone(),
                    trouble: f.trouble.clone(),
                })
        });
    }

    fn focus_or_open_custom_frame_window(
        &mut self,
        plugin_id: String,
        view_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !frame_window::supports_native_frame_window() {
            return;
        }
        let key = self.custom_frame_key_for(&plugin_id, &view_id);
        let touch = {
            self.live_market.views.frame_touch_seq =
                self.live_market.views.frame_touch_seq.saturating_add(1);
            self.live_market.views.frame_touch_seq
        };
        if let Some(existing) = self.live_market.views.custom_frames.get_mut(&key)
            && matches!(
                existing.status,
                CustomFrameStatus::Opening | CustomFrameStatus::Live
            )
            && existing.guard.is_some()
        {
            existing.last_touched = touch;
            if let Some(guard) = existing.guard.as_ref() {
                guard.focus();
            }
            self.sync_active_custom_frame_mirror();
            cx.notify();
            return;
        }
        self.open_custom_frame_window(plugin_id, view_id, window, cx);
    }

    pub(super) fn open_custom_frame_window(
        &mut self,
        plugin_id: String,
        view_id: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !frame_window::supports_native_frame_window() {
            return;
        }
        let current_entry = self
            .live_market
            .views
            .current_entry()
            .filter(|e| e.plugin_id == plugin_id && e.view_id == view_id)
            .cloned();
        let key = CustomFrameKey {
            plugin_id,
            view_id,
            params: current_entry
                .as_ref()
                .map(|e| e.params.clone())
                .unwrap_or_default(),
        };
        let about = current_entry.as_ref().and_then(|e| e.about.clone());
        let session_id = current_entry.as_ref().and_then(|e| e.session_id.clone());
        let project_path = current_entry.and_then(|e| e.project_path);
        self.start_or_reload_custom_frame(key, about, session_id, project_path, cx);
    }

    fn evict_oldest_custom_frame_if_full(
        &mut self,
        keep_key: &CustomFrameKey,
        cx: &mut Context<Self>,
    ) {
        let open_count = self
            .live_market
            .views
            .custom_frames
            .iter()
            .filter(|(k, f)| {
                *k != keep_key
                    && (f.guard.is_some() || matches!(f.status, CustomFrameStatus::Opening))
            })
            .count();
        if open_count < MAX_OPEN_CUSTOM_FRAMES {
            return;
        }
        let oldest_key = self
            .live_market
            .views
            .custom_frames
            .iter()
            .filter(|(k, f)| {
                *k != keep_key
                    && (f.guard.is_some() || matches!(f.status, CustomFrameStatus::Opening))
            })
            .min_by_key(|(_, f)| f.last_touched)
            .map(|(k, _)| k.clone());
        if let Some(evict_key) = oldest_key
            && let Some(evicted) = self.live_market.views.custom_frames.remove(&evict_key)
            && let Some(fid) = evicted.frame_id
        {
            self.send_frame_close(fid, cx);
        }
    }

    fn start_or_reload_custom_frame(
        &mut self,
        key: CustomFrameKey,
        about: Option<Value>,
        session_id: Option<String>,
        project_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !frame_window::supports_native_frame_window() {
            return;
        }
        let id = self.active;
        self.live_market.views.frame_gen_seq =
            self.live_market.views.frame_gen_seq.saturating_add(1);
        let generation = self.live_market.views.frame_gen_seq;
        self.live_market.views.frame_touch_seq =
            self.live_market.views.frame_touch_seq.saturating_add(1);
        let touch = self.live_market.views.frame_touch_seq;
        let sent_dark = self.theme.dark;
        let sent_zh = self.theme.zh;

        // Close any previous host frame registration for this instance while keeping a live
        // WebView2 window intact for flicker-free in-place reload.
        let mut old_frame_id = None;
        if let Some(existing) = self.live_market.views.custom_frames.get_mut(&key) {
            old_frame_id = existing.frame_id.take();
        } else {
            self.evict_oldest_custom_frame_if_full(&key, cx);
        }
        if let Some(fid) = old_frame_id {
            self.send_frame_close(fid, cx);
        }

        if self.live.is_none() || !self.services_ready() {
            let entry = self
                .live_market
                .views
                .custom_frames
                .entry(key.clone())
                .or_insert_with(|| ManagedCustomFrame {
                    key: key.clone(),
                    window_id: 0,
                    generation,
                    last_touched: touch,
                    frame_id: None,
                    about: about.clone(),
                    session_id: session_id.clone(),
                    project_path: project_path.clone(),
                    status: CustomFrameStatus::Error("request_failed".to_owned()),
                    trouble: None,
                    height: None,
                    guard: None,
                    _task: None,
                    last_dark: sent_dark,
                    last_zh: sent_zh,
                });
            entry.generation = generation;
            entry.last_touched = touch;
            entry.status = CustomFrameStatus::Error("request_failed".to_owned());
            if let Some(guard) = entry.guard.as_ref() {
                guard.tell(&json!({
                    "t": "reloadFailed",
                    "text": view_error_title("request_failed", self.theme),
                }));
            }
            self.sync_active_custom_frame_mirror();
            cx.notify();
            return;
        }

        let mut payload = json!({
            "action": "views.frameOpen",
            "pluginId": key.plugin_id,
            "viewId": key.view_id,
            "theme": if sent_dark { "dark" } else { "light" },
            "locale": if sent_zh { "zh-CN" } else { "en" },
        });
        if !key.params.is_empty() {
            payload["params"] = json!(key.params);
        }
        if let Some(about_val) = about.as_ref() {
            payload["about"] = about_val.clone();
        }
        if let Some(sid) = session_id.as_ref() {
            payload["sessionId"] = Value::String(sid.clone());
        }
        let resolved_folder = project_path.clone().or_else(|| {
            self.sessions
                .get(id)
                .and_then(|s| s.workspace_folder())
                .map(str::to_owned)
        });
        if let Some(folder) = resolved_folder {
            payload["projectPath"] = Value::String(folder);
        }

        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.views.frame_open_pending.insert(
                (id, token),
                PendingFrameOpen {
                    key: key.clone(),
                    generation,
                    sent_dark,
                    sent_zh,
                },
            );
            let entry = self
                .live_market
                .views
                .custom_frames
                .entry(key.clone())
                .or_insert_with(|| ManagedCustomFrame {
                    key: key.clone(),
                    window_id: 0,
                    generation,
                    last_touched: touch,
                    frame_id: None,
                    about: about.clone(),
                    session_id: session_id.clone(),
                    project_path: project_path.clone(),
                    status: CustomFrameStatus::Opening,
                    trouble: None,
                    height: None,
                    guard: None,
                    _task: None,
                    last_dark: sent_dark,
                    last_zh: sent_zh,
                });
            entry.generation = generation;
            entry.last_touched = touch;
            entry.about = about;
            entry.session_id = session_id;
            entry.project_path = project_path;
            entry.height = None;
            entry.status = CustomFrameStatus::Opening;
            entry.trouble = None;
            entry.last_dark = sent_dark;
            entry.last_zh = sent_zh;
        } else {
            let entry = self
                .live_market
                .views
                .custom_frames
                .entry(key.clone())
                .or_insert_with(|| ManagedCustomFrame {
                    key: key.clone(),
                    window_id: 0,
                    generation,
                    last_touched: touch,
                    frame_id: None,
                    about,
                    session_id,
                    project_path,
                    status: CustomFrameStatus::Error("request_failed".to_owned()),
                    trouble: None,
                    height: None,
                    guard: None,
                    _task: None,
                    last_dark: sent_dark,
                    last_zh: sent_zh,
                });
            entry.generation = generation;
            entry.last_touched = touch;
            entry.status = CustomFrameStatus::Error("request_failed".to_owned());
            if let Some(guard) = entry.guard.as_ref() {
                guard.tell(&json!({
                    "t": "reloadFailed",
                    "text": view_error_title("request_failed", self.theme),
                }));
            }
        }
        self.sync_active_custom_frame_mirror();
        cx.notify();
    }

    pub(super) fn close_active_custom_frame(&mut self, mark_closed: bool, cx: &mut Context<Self>) {
        let Some(cur) = self.live_market.views.current_entry().cloned() else {
            self.sync_active_custom_frame_mirror();
            return;
        };
        let key = CustomFrameKey {
            plugin_id: cur.plugin_id,
            view_id: cur.view_id,
            params: cur.params,
        };
        self.close_custom_frame_by_key(&key, mark_closed, cx);
    }

    fn close_custom_frame_by_key(
        &mut self,
        key: &CustomFrameKey,
        mark_closed: bool,
        cx: &mut Context<Self>,
    ) {
        self.live_market
            .views
            .frame_open_pending
            .retain(|_, pending| &pending.key != key);
        if mark_closed {
            let frame_to_close =
                self.live_market
                    .views
                    .custom_frames
                    .get_mut(key)
                    .and_then(|frame| {
                        frame.guard = None;
                        frame._task = None;
                        frame.window_id = 0;
                        frame.status = CustomFrameStatus::Closed;
                        frame.frame_id.take()
                    });
            if let Some(fid) = frame_to_close {
                self.send_frame_close(fid, cx);
            }
        } else if let Some(frame) = self.live_market.views.custom_frames.remove(key)
            && let Some(fid) = frame.frame_id
        {
            self.send_frame_close(fid, cx);
        }
        self.sync_active_custom_frame_mirror();
    }

    fn send_frame_say(
        &mut self,
        frame_id: String,
        message: String,
        clicked: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        let mut payload = json!({
            "action": "views.frameSay",
            "frame": frame_id,
            "message": message,
        });
        if clicked {
            payload["clicked"] = Value::Bool(true);
        }
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .views
                .frame_say_pending
                .insert((id, token), frame_id);
        }
    }

    fn send_frame_log(&mut self, frame_id: String, text: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "views.frameLog",
            "frame": frame_id,
            "text": text,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.views.frame_log_pending.insert((id, token));
        }
    }

    fn send_frame_close(&mut self, frame_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "views.frameClose",
            "frame": frame_id,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .views
                .frame_close_pending
                .insert((id, token));
        }
    }

    fn handle_frame_window_event(
        &mut self,
        window_id: u64,
        event: FrameWindowEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self
            .live_market
            .views
            .custom_frames
            .values()
            .find(|f| f.window_id == window_id)
            .map(|f| f.key.clone())
        else {
            return;
        };

        match event {
            FrameWindowEvent::Live => {
                if let Some(frame) = self.live_market.views.custom_frames.get_mut(&key) {
                    frame.status = CustomFrameStatus::Live;
                    frame.trouble = None;
                }
                self.sync_custom_frame_appearance();
                self.sync_active_custom_frame_mirror();
                cx.notify();
            }
            FrameWindowEvent::Height(px) => {
                if let Some(frame) = self.live_market.views.custom_frames.get_mut(&key)
                    && frame.height != Some(px)
                {
                    frame.height = Some(px);
                    cx.notify();
                }
            }
            FrameWindowEvent::Say { json, clicked } => {
                if let Some(frame_id) = self
                    .live_market
                    .views
                    .custom_frames
                    .get(&key)
                    .and_then(|f| f.frame_id.clone())
                {
                    self.send_frame_say(frame_id, json, clicked, cx);
                }
            }
            FrameWindowEvent::Log { text } => {
                if let Some(frame_id) = self
                    .live_market
                    .views
                    .custom_frames
                    .get(&key)
                    .and_then(|f| f.frame_id.clone())
                {
                    self.send_frame_log(frame_id, text, cx);
                }
            }
            FrameWindowEvent::Reload => {
                let meta = self.live_market.views.custom_frames.get(&key).map(|f| {
                    (
                        f.about.clone(),
                        f.session_id.clone(),
                        f.project_path.clone(),
                    )
                });
                if let Some((about, session_id, project_path)) = meta {
                    self.start_or_reload_custom_frame(key, about, session_id, project_path, cx);
                }
            }
            FrameWindowEvent::Stopped { reason } => {
                // Close host frame registration while keeping the WebView2 window open so the
                // user sees the stopped banner and can trigger an upstream reload in-place.
                let old_fid =
                    self.live_market
                        .views
                        .custom_frames
                        .get_mut(&key)
                        .and_then(|frame| {
                            frame.status = CustomFrameStatus::Stopped(reason);
                            frame.frame_id.take()
                        });
                if let Some(fid) = old_fid {
                    self.send_frame_close(fid, cx);
                }
                self.sync_active_custom_frame_mirror();
                cx.notify();
            }
            FrameWindowEvent::Closed => {
                let old_fid =
                    self.live_market
                        .views
                        .custom_frames
                        .get_mut(&key)
                        .and_then(|frame| {
                            frame.status = CustomFrameStatus::Closed;
                            frame.guard = None;
                            frame._task = None;
                            frame.window_id = 0;
                            frame.frame_id.take()
                        });
                if let Some(fid) = old_fid {
                    self.send_frame_close(fid, cx);
                }
                self.sync_active_custom_frame_mirror();
                cx.notify();
            }
            FrameWindowEvent::Error(code) => {
                let old_fid =
                    self.live_market
                        .views
                        .custom_frames
                        .get_mut(&key)
                        .and_then(|frame| {
                            frame.status = CustomFrameStatus::Error(code.to_owned());
                            frame.guard = None;
                            frame._task = None;
                            frame.window_id = 0;
                            frame.frame_id.take()
                        });
                if let Some(fid) = old_fid {
                    self.send_frame_close(fid, cx);
                }
                self.sync_active_custom_frame_mirror();
                cx.notify();
            }
        }
    }

    fn sync_custom_frame_appearance(&mut self) {
        let dark = self.theme.dark;
        let zh = self.theme.zh;
        let theme_payload = frame_theme_json(dark);
        let locale = if zh { "zh-CN" } else { "en" };
        for frame in self.live_market.views.custom_frames.values_mut() {
            if frame.status != CustomFrameStatus::Live {
                continue;
            }
            let Some(guard) = frame.guard.as_ref() else {
                continue;
            };
            if frame.last_dark != dark {
                frame.last_dark = dark;
                guard.tell(&json!({
                    "t": "theme",
                    "theme": theme_payload,
                }));
            }
            if frame.last_zh != zh {
                frame.last_zh = zh;
                guard.tell(&json!({
                    "t": "locale",
                    "locale": locale,
                }));
            }
        }
    }

    fn schedule_refresh_timer(&mut self, seconds: Option<u64>, cx: &mut Context<Self>) {
        self.live_market.views.refresh_task = None;
        let Some(secs) = seconds.filter(|&s| s > 0) else {
            return;
        };
        let nav_version = self.live_market.views.nav_version;
        let clamped = secs.clamp(5, 86_400);
        self.live_market.views.refresh_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(clamped))
                .await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    if !this.live_market.views.open
                        || this.live_market.views.nav_version != nav_version
                    {
                        return;
                    }
                    // Pause background polling while the views surface is off-screen;
                    // `render_market_views` flushes `owed_refresh` immediately on return.
                    if this.page != Page::Marketplace {
                        this.live_market.views.owed_refresh = true;
                        return;
                    }
                    this.request_quiet_active_view_refresh(cx);
                });
            }
        }));
    }

    /// Throttles automatic quiet view refreshes to at most once per `QUIET_READ_EVERY_MS`
    /// (matching upstream `use-plugin-view.ts`) so rapid change bursts never flood the host.
    pub(super) fn request_quiet_active_view_refresh(&mut self, cx: &mut Context<Self>) {
        if !self.live_market.views.open || self.live_market.views.current_entry().is_none() {
            return;
        }
        if matches!(
            self.live_market.views.view_state,
            Some(LoadedViewState::Ready { ref view, .. }) if view.is_custom()
        ) {
            return;
        }
        if self.live_market.views.data_pending.is_some() {
            self.live_market.views.owed_refresh = true;
            return;
        }
        let now = now_unix_ms();
        let elapsed = now.saturating_sub(self.live_market.views.last_quiet_ms);
        if elapsed < QUIET_READ_EVERY_MS {
            self.live_market.views.owed_refresh = true;
            if self.live_market.views.quiet_coalesce_task.is_none() {
                let wait_ms = QUIET_READ_EVERY_MS - elapsed;
                let nav_version = self.live_market.views.nav_version;
                self.live_market.views.quiet_coalesce_task =
                    Some(cx.spawn(async move |view, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(wait_ms))
                            .await;
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| {
                                this.live_market.views.quiet_coalesce_task = None;
                                if this.live_market.views.open
                                    && this.live_market.views.nav_version == nav_version
                                    && this.live_market.views.owed_refresh
                                    && this.page == Page::Marketplace
                                {
                                    this.live_market.views.owed_refresh = false;
                                    this.request_quiet_active_view_refresh(cx);
                                }
                            });
                        }
                    }));
            }
            return;
        }
        self.live_market.views.last_quiet_ms = now;
        self.live_market.views.owed_refresh = false;
        self.request_active_view_data(true, None, cx);
    }

    /// Runs a lightweight 1-second UI tick only while the visible plugin view renders live
    /// `since` / `until` elapsed timers (matching upstream `RunningSince` / live progress).
    fn sync_live_clock_timer(&mut self, cx: &mut Context<Self>) {
        let needs_clock = self.live_market.views.open
            && self.page == Page::Marketplace
            && matches!(
                self.live_market.views.view_state,
                Some(LoadedViewState::Ready { ref view, .. }) if view.has_live_clock()
            );
        if !needs_clock {
            self.live_market.views.live_clock_task = None;
            return;
        }
        if self.live_market.views.live_clock_task.is_some() {
            return;
        }
        let nav_version = self.live_market.views.nav_version;
        self.live_market.views.live_clock_task = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Some(view) = view.upgrade() else {
                    break;
                };
                let keep_going = view.update(cx, |this, cx| {
                    let active = this.live_market.views.open
                        && this.page == Page::Marketplace
                        && this.live_market.views.nav_version == nav_version
                        && matches!(
                            this.live_market.views.view_state,
                            Some(LoadedViewState::Ready { ref view, .. }) if view.has_live_clock()
                        );
                    if active {
                        cx.notify();
                    } else {
                        this.live_market.views.live_clock_task = None;
                    }
                    active
                });
                if !keep_going {
                    break;
                }
            }
        }));
    }

    /// Synchronizes plugin views and all four item slots (`statusbar.item`, `board.status`,
    /// `tray.widget`, `island.item`) after switching sessions on the same host without wiping
    /// cached host state.
    pub(crate) fn on_market_views_session_changed(&mut self, cx: &mut Context<Self>) {
        self.live_market.views.rebind_row(self.active);
        self.live_market.views.last_session_key = self.active_live_session_id();
        self.sync_plugin_slot_items_for_active_session(cx);
    }

    pub(crate) fn close_market_views(&mut self, cx: &mut Context<Self>) {
        self.live_market.views.open = false;
        self.live_market.views.filter_plugin_id = None;
        if self.live_market.views.host_mode == ViewHostMode::Marketplace {
            self.live_market.views.clear_active_view();
            self.sync_active_custom_frame_mirror();
        }
        cx.notify();
    }

    pub(crate) fn is_market_views_open(&self) -> bool {
        self.live_market.views.open
    }

    pub(crate) fn clear_market_views_on_disconnect(&mut self) {
        self.live_market.views.clear_on_disconnect();
    }

    /// Search and the session pane picker both use the same surface inventory.
    pub(crate) fn ensure_market_views_surfaces_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if self.live_market.views.surfaces_loaded
            || self.live_market.views.surfaces_pending.is_some()
            || self.live_market.views.surfaces_error.is_some()
        {
            return;
        }
        self.request_market_views_list(None, false, cx);
    }

    pub(crate) fn clear_market_views_surfaces_error_for_reopen(&mut self) {
        if !self.live_market.views.surfaces_loaded {
            self.live_market.views.surfaces_error = None;
        }
    }

    /// Opens an installed plugin's Marketplace page focused on a declared setting key
    /// (matching upstream `openPluginPage(pluginId, { row: settingRow(key) })`).
    pub(crate) fn open_market_plugin_setting(
        &mut self,
        plugin_id: String,
        setting_key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed_id = plugin_id.trim().to_owned();
        if trimmed_id.is_empty() {
            return;
        }
        self.close_market_views(cx);
        self.navigate(Page::Marketplace, window, cx);
        let key = setting_key.trim().to_owned();
        self.live_market.views.pending_setting_focus =
            (!key.is_empty()).then_some((trimmed_id.clone(), key));
        self.open_live_market_detail(LiveDetailTarget::InstalledPlugin(trimmed_id), cx);
    }

    fn request_market_views_list(
        &mut self,
        filter_plugin_id: Option<String>,
        auto_open: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            self.live_market.views.surfaces_error = Some("request_failed".to_owned());
            return;
        }
        let id = self.active;
        let payload = if let Some(pid) = filter_plugin_id.as_ref() {
            json!({ "action": "views.list", "pluginId": pid })
        } else {
            json!({ "action": "views.list" })
        };
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.views.surfaces_pending = Some(PendingSurfaces {
                id,
                token,
                filtered_plugin_id: filter_plugin_id.clone(),
                auto_open_plugin: if auto_open { filter_plugin_id } else { None },
            });
            self.live_market.views.surfaces_error = None;
        } else {
            self.live_market.views.surfaces_error = Some("request_failed".to_owned());
        }
    }

    fn request_active_view_data(
        &mut self,
        quiet: bool,
        table_rollback: Option<(String, Option<PluginTableAsk>)>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.live_market.views.current_entry().cloned() else {
            return;
        };
        if self.live.is_none() || !self.services_ready() {
            self.live_market.views.refreshing = false;
            self.live_market.views.asking_table = None;
            if quiet {
                if let Some(LoadedViewState::Ready { stale, .. }) =
                    self.live_market.views.view_state.as_mut()
                {
                    *stale = true;
                }
            } else {
                self.live_market.views.view_state = Some(LoadedViewState::Error(PluginViewError {
                    code: "request_failed".to_owned(),
                    detail: None,
                }));
            }
            return;
        }
        // If plugin needs setup, do not invoke the script yet.
        if let Some(surface) = self.live_market.views.surface_for(&entry.plugin_id)
            && !surface.missing_settings.is_empty()
        {
            return;
        }

        let id = self.active;
        let nav_version = self.live_market.views.nav_version;
        let mut payload = json!({
            "action": "views.data",
            "pluginId": entry.plugin_id,
            "viewId": entry.view_id,
        });
        if !entry.params.is_empty() {
            payload["params"] = json!(entry.params);
        }
        if let Some(about) = &entry.about {
            payload["about"] = about.clone();
        }
        if let Some(sid) = &entry.session_id {
            payload["sessionId"] = Value::String(sid.clone());
        }
        if !self.live_market.views.table_asks.is_empty() {
            payload["tables"] = json!(self.live_market.views.table_asks);
        }
        if let Some(folder) = entry.project_path.clone().or_else(|| {
            self.sessions
                .get(id)
                .and_then(|s| s.workspace_folder())
                .map(str::to_owned)
        }) {
            payload["projectPath"] = Value::String(folder);
        }

        if let Some(token) = self.send_service("market", id, payload, cx) {
            if !quiet {
                self.live_market.views.refreshing = matches!(
                    self.live_market.views.view_state,
                    Some(LoadedViewState::Ready { .. })
                );
            }
            self.live_market.views.data_pending = Some(PendingData {
                id,
                token,
                entry,
                nav_version,
                quiet,
                table_rollback,
            });
        } else {
            self.live_market.views.refreshing = false;
            self.live_market.views.asking_table = None;
            if !quiet {
                self.live_market.views.view_state = Some(LoadedViewState::Error(PluginViewError {
                    code: "request_failed".to_owned(),
                    detail: None,
                }));
            }
        }
    }

    pub(super) fn ask_plugin_table(
        &mut self,
        table_id: String,
        page: Option<u32>,
        sort: Option<PluginTableSort>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = self.live_market.views.table_asks.get(&table_id).cloned();
        let next = PluginTableAsk { page, sort };
        if next.page.is_none() && next.sort.is_none() {
            self.live_market.views.table_asks.remove(&table_id);
        } else {
            self.live_market
                .views
                .table_asks
                .insert(table_id.clone(), next);
        }
        self.live_market.views.asking_table = Some(table_id.clone());
        self.request_active_view_data(true, Some((table_id, prev)), cx);
        cx.notify();
    }

    pub(super) fn trigger_plugin_view_action(
        &mut self,
        action: PluginViewAction,
        extra: ActionExtra,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = &action.open {
            if let Some(cur) = self.live_market.views.current_entry().cloned() {
                self.open_market_view(
                    cur.plugin_id,
                    open.view.clone(),
                    open.params.clone(),
                    window,
                    cx,
                );
            }
            return;
        }
        if action.destructive {
            self.live_market.views.confirming_action = Some(ConfirmingAction { action, extra });
            cx.notify();
            return;
        }
        self.execute_plugin_view_action(action, extra, cx);
    }

    fn execute_plugin_view_action(
        &mut self,
        action: PluginViewAction,
        extra: ActionExtra,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.live_market.views.current_entry().cloned() else {
            return;
        };
        if self.live.is_none() || !self.services_ready() {
            self.notice(
                action_error_text("request_failed", &action.label, None, self.theme),
                cx,
            );
            return;
        }
        let id = self.active;
        let nav_version = self.live_market.views.nav_version;
        let bkey = busy_key(&action, &extra);

        let mut payload = json!({
            "action": "views.action",
            "pluginId": entry.plugin_id,
            "viewId": entry.view_id,
            "actionId": action.id,
        });
        if !entry.params.is_empty() {
            payload["params"] = json!(entry.params);
        }
        if let Some(about) = &entry.about {
            payload["about"] = about.clone();
        }
        if let Some(sid) = &entry.session_id {
            payload["sessionId"] = Value::String(sid.clone());
        }
        if let Some(block) = &extra.block {
            payload["block"] = Value::String(block.clone());
        }
        if let Some(row_id) = &extra.row {
            payload["row"] = Value::String(row_id.clone());
        }
        if let Some(values) = &extra.values {
            payload["values"] = values.clone();
        }
        if let Some(folder) = entry.project_path.clone().or_else(|| {
            self.sessions
                .get(id)
                .and_then(|s| s.workspace_folder())
                .map(str::to_owned)
        }) {
            payload["projectPath"] = Value::String(folder);
        }

        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.views.action_pending = Some(PendingAction {
                id,
                token,
                nav_version,
                busy_key: bkey,
                label: action.label,
                reset_form_id: extra.reset_form_id,
            });
            cx.notify();
        } else {
            self.notice(
                action_error_text("request_failed", &action.label, None, self.theme),
                cx,
            );
        }
    }

    fn answer_project_add(&mut self, request_id: String, allow: bool, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_market.views.answer_project_add_pending.is_some()
        {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "views.answerProjectAdd",
            "requestId": request_id,
            "allow": allow,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.views.project_add_error = None;
            self.live_market.views.answer_project_add_pending = Some(PendingProjectAddAnswer {
                id,
                token,
                request_id,
            });
            cx.notify();
        } else {
            self.live_market.views.project_add_error = Some("request_failed".to_owned());
            cx.notify();
        }
    }

    /// Consumes responses for `views.*` pending requests and `views.*` push events only.
    /// Returns `false` for all other tokens and events so the parent market handler keeps them.
    pub(crate) fn receive_market_views(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            let Ok(val) = result else {
                return false;
            };
            let is_views_event = val
                .get("event")
                .and_then(Value::as_str)
                .is_some_and(|name| name.starts_with("views."));
            if !is_views_event {
                return false;
            }
            if val.get("event").and_then(Value::as_str) == Some("views.badges") {
                self.apply_plugin_badges(val, cx);
            }
            let raw_slot_items = val
                .get("shows")
                .and_then(|s| s.get("items"))
                .and_then(Value::as_array)
                .cloned();
            if let Ok(event) = serde_json::from_value::<ViewsPushEvent>(val.clone()) {
                self.handle_views_push_event(event, raw_slot_items, window, cx);
            }
            return true;
        }

        if let Some(pending) = self
            .live_market
            .views
            .surfaces_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            match result {
                Ok(val) => match serde_json::from_value::<WireViewsListResponse>(val.clone()) {
                    Ok(resp) if resp.action == "views.list" => {
                        if let Some(raw_badges) = val.get("badges") {
                            self.apply_plugin_badges(raw_badges, cx);
                        }
                        if let Some(filtered_pid) = pending.filtered_plugin_id.as_deref() {
                            self.live_market
                                .views
                                .surfaces
                                .retain(|s| s.plugin_id != filtered_pid);
                            self.live_market.views.surfaces.extend(resp.plugins);
                        } else {
                            self.live_market.views.surfaces = resp.plugins;
                            self.live_market.views.surfaces_loaded = true;
                        }
                        self.live_market.views.surfaces_error = None;
                        self.live_market.views.badges = resp.badges;
                        for ask in resp.pending_project_adds {
                            self.live_market.views.upsert_project_add(ask);
                        }
                        let surfaces_snapshot = self.live_market.views.surfaces.clone();
                        self.prune_slot_items_for_surfaces(&surfaces_snapshot);
                        let invalid_frame_keys: Vec<CustomFrameKey> = self
                            .live_market
                            .views
                            .custom_frames
                            .values()
                            .filter(|f| {
                                f.guard.is_some()
                                    || matches!(
                                        f.status,
                                        CustomFrameStatus::Opening | CustomFrameStatus::Live
                                    )
                            })
                            .filter(|f| {
                                !surfaces_snapshot.iter().any(|s| {
                                    s.plugin_id == f.key.plugin_id
                                        && s.enabled
                                        && s.missing_settings.is_empty()
                                })
                            })
                            .map(|f| f.key.clone())
                            .collect();
                        for key in invalid_frame_keys {
                            self.close_custom_frame_by_key(&key, true, cx);
                        }
                        self.sync_plugin_slot_items_for_active_session(cx);
                        if let Some(auto_pid) = pending.auto_open_plugin
                            && self.live_market.views.current_entry().is_none()
                            && let Some(view_id) = self
                                .live_market
                                .views
                                .surface_for(&auto_pid)
                                .and_then(pick_default_view_id)
                        {
                            self.open_market_view(auto_pid, view_id, BTreeMap::new(), window, cx);
                            return true;
                        }
                        if let Some(cur) = self.live_market.views.current_entry().cloned()
                            && matches!(
                                self.live_market.views.view_state,
                                Some(LoadedViewState::Loading)
                            )
                            && self.live_market.views.data_pending.is_none()
                            && self
                                .live_market
                                .views
                                .surface_for(&cur.plugin_id)
                                .is_some_and(|s| s.missing_settings.is_empty())
                        {
                            self.request_active_view_data(false, None, cx);
                        }
                    }
                    _ => {
                        self.live_market.views.surfaces_error = Some("request_failed".to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.views.surfaces_error = Some(code.clone());
                }
            }
            cx.notify();
            return true;
        }

        if let Some(pending) = self
            .live_market
            .views
            .data_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            if pending.nav_version != self.live_market.views.nav_version
                || self.live_market.views.current_entry() != Some(&pending.entry)
            {
                return true;
            }
            self.live_market.views.refreshing = false;
            self.live_market.views.asking_table = None;

            let parsed = result
                .as_ref()
                .ok()
                .and_then(|v| serde_json::from_value::<WireViewsDataResponse>(v.clone()).ok())
                .filter(|r| r.action == "views.data");

            match parsed {
                Some(resp) if resp.ok => {
                    if let Some(view) = resp.view {
                        let refresh_secs = view.refresh_seconds();
                        let is_custom_view = view.is_custom();
                        let fallback_vid = resp.fallback_view_id.clone();
                        let next_rev = if pending.quiet {
                            match &self.live_market.views.view_state {
                                Some(LoadedViewState::Ready { revision, .. }) => *revision,
                                _ => {
                                    self.live_market.views.view_revision_seq += 1;
                                    self.live_market.views.view_revision_seq
                                }
                            }
                        } else {
                            self.live_market.views.view_revision_seq += 1;
                            self.live_market.views.view_revision_seq
                        };
                        self.live_market.views.view_state = Some(LoadedViewState::Ready {
                            view: Box::new(view),
                            fallback_view_id: resp.fallback_view_id,
                            revision: next_rev,
                            stale: false,
                        });
                        if is_custom_view {
                            self.live_market.views.refresh_task = None;
                            if frame_window::supports_native_frame_window() {
                                self.focus_or_open_custom_frame_window(
                                    pending.entry.plugin_id.clone(),
                                    pending.entry.view_id.clone(),
                                    window,
                                    cx,
                                );
                            } else if let Some(fb) = fallback_vid
                                && fb != pending.entry.view_id
                            {
                                self.open_market_view(
                                    pending.entry.plugin_id.clone(),
                                    fb,
                                    BTreeMap::new(),
                                    window,
                                    cx,
                                );
                                return true;
                            }
                        } else {
                            self.schedule_refresh_timer(refresh_secs, cx);
                        }
                    } else {
                        self.apply_data_failure(
                            pending,
                            PluginViewError {
                                code: "invalid".to_owned(),
                                detail: None,
                            },
                        );
                    }
                }
                Some(resp) => {
                    self.apply_data_failure(
                        pending,
                        resp.error.unwrap_or(PluginViewError {
                            code: "failed".to_owned(),
                            detail: None,
                        }),
                    );
                }
                None => {
                    let detail = result.as_ref().err().cloned();
                    self.apply_data_failure(
                        pending,
                        PluginViewError {
                            code: "request_failed".to_owned(),
                            detail,
                        },
                    );
                }
            }
            if let Some(LoadedViewState::Ready {
                ref view, stale, ..
            }) = self.live_market.views.view_state
                && stale
                && !view.is_custom()
            {
                let refresh_secs = view.refresh_seconds();
                self.schedule_refresh_timer(refresh_secs, cx);
            }
            if self.live_market.views.owed_refresh {
                self.live_market.views.owed_refresh = false;
                let is_custom_now = matches!(
                    self.live_market.views.view_state,
                    Some(LoadedViewState::Ready { ref view, .. }) if view.is_custom()
                );
                if !is_custom_now && self.page == Page::Marketplace {
                    self.request_quiet_active_view_refresh(cx);
                }
            }
            self.sync_live_clock_timer(cx);
            cx.notify();
            return true;
        }

        if let Some(pending) = self
            .live_market
            .views
            .action_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            let parsed = result
                .as_ref()
                .ok()
                .and_then(|v| serde_json::from_value::<WireViewsActionResponse>(v.clone()).ok())
                .filter(|r| r.action == "views.action");

            match parsed {
                Some(resp) if resp.ok => {
                    if let Some(msg) = resp.notice {
                        self.notice(msg, cx);
                    }
                    if pending.nav_version == self.live_market.views.nav_version {
                        if let Some(fid) = pending.reset_form_id {
                            let count = self
                                .live_market
                                .views
                                .form_reset_counts
                                .entry(fid)
                                .or_insert(0);
                            *count = count.saturating_add(1);
                        }
                        if let Some(open) = resp.open {
                            self.open_market_view(
                                resp.plugin_id,
                                open.view,
                                open.params,
                                window,
                                cx,
                            );
                            return true;
                        }
                        self.request_active_view_data(false, None, cx);
                    }
                }
                Some(resp) => {
                    let err = resp.error.unwrap_or(PluginViewError {
                        code: "failed".to_owned(),
                        detail: None,
                    });
                    self.notice(
                        action_error_text(
                            &err.code,
                            &pending.label,
                            err.detail.as_deref(),
                            self.theme,
                        ),
                        cx,
                    );
                }
                None => {
                    self.notice(
                        action_error_text(
                            "request_failed",
                            &pending.label,
                            result.as_ref().err().map(String::as_str),
                            self.theme,
                        ),
                        cx,
                    );
                }
            }
            cx.notify();
            return true;
        }

        if let Some(pending) = self
            .live_market
            .views
            .run_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            let parsed = result
                .as_ref()
                .ok()
                .and_then(|v| serde_json::from_value::<WireViewsActionResponse>(v.clone()).ok())
                .filter(|r| r.action == "views.runAction");

            match parsed {
                Some(resp) if resp.ok => {
                    if let Some(msg) = resp.notice {
                        self.notice(msg, cx);
                    }
                    if let Some(open) = resp.open {
                        self.open_market_view(
                            pending.plugin_id,
                            open.view,
                            open.params,
                            window,
                            cx,
                        );
                        return true;
                    }
                }
                Some(resp) => {
                    let err = resp.error.unwrap_or(PluginViewError {
                        code: "failed".to_owned(),
                        detail: None,
                    });
                    self.notice(
                        action_error_text(
                            &err.code,
                            &pending.label,
                            err.detail.as_deref(),
                            self.theme,
                        ),
                        cx,
                    );
                }
                None => {
                    self.notice(
                        action_error_text(
                            "request_failed",
                            &pending.label,
                            result.as_ref().err().map(String::as_str),
                            self.theme,
                        ),
                        cx,
                    );
                }
            }
            cx.notify();
            return true;
        }

        if let Some(pending) = self.live_market.views.slot_run_pending.remove(&(id, token)) {
            self.receive_slot_run_response(pending, result, window, cx);
            return true;
        }

        if let Some(pending) = self
            .live_market
            .views
            .slot_items_pending
            .remove(&(id, token))
        {
            self.receive_slot_items_response(pending, result, cx);
            return true;
        }

        if let Some(pending) = self
            .live_market
            .views
            .frame_open_pending
            .remove(&(id, token))
        {
            let parsed = result
                .as_ref()
                .ok()
                .and_then(|v| serde_json::from_value::<WireFrameOpenResponse>(v.clone()).ok())
                .filter(|r| r.action == "views.frameOpen");

            let still_current = self
                .live_market
                .views
                .custom_frames
                .get(&pending.key)
                .is_some_and(|f| f.generation == pending.generation);

            match parsed {
                Some(resp) if resp.ok => {
                    let Some(frame_id) = resp.frame else {
                        if still_current
                            && let Some(frame) =
                                self.live_market.views.custom_frames.get_mut(&pending.key)
                        {
                            frame.status = CustomFrameStatus::Error("invalid".to_owned());
                            if let Some(guard) = frame.guard.as_ref() {
                                guard.tell(&json!({
                                    "t": "reloadFailed",
                                    "text": view_error_title("invalid", self.theme),
                                }));
                            }
                        }
                        self.sync_active_custom_frame_mirror();
                        cx.notify();
                        return true;
                    };
                    if !still_current {
                        self.send_frame_close(frame_id, cx);
                        return true;
                    }
                    let (Some(document), Some(bridge_token)) = (resp.document, resp.bridge_token)
                    else {
                        self.send_frame_close(frame_id, cx);
                        if let Some(frame) =
                            self.live_market.views.custom_frames.get_mut(&pending.key)
                        {
                            frame.status = CustomFrameStatus::Error("invalid".to_owned());
                            if let Some(guard) = frame.guard.as_ref() {
                                guard.tell(&json!({
                                    "t": "reloadFailed",
                                    "text": view_error_title("invalid", self.theme),
                                }));
                            }
                        }
                        self.sync_active_custom_frame_mirror();
                        cx.notify();
                        return true;
                    };

                    if let Some(LoadedViewState::Ready {
                        fallback_view_id, ..
                    }) = self.live_market.views.view_state.as_mut()
                        && resp.fallback_view_id.is_some()
                    {
                        *fallback_view_id = resp.fallback_view_id;
                    }

                    let win_title = match (resp.view_title.as_deref(), resp.plugin_title.as_deref())
                    {
                        (Some(vt), Some(pt)) if !vt.is_empty() && !pt.is_empty() && vt != pt => {
                            format!("{vt} — {pt}")
                        }
                        (Some(vt), _) if !vt.is_empty() => vt.to_owned(),
                        (_, Some(pt)) if !pt.is_empty() => pt.to_owned(),
                        _ => pending.key.view_id.clone(),
                    };

                    // Prefer in-place reload when this view's WebView2 window is still alive.
                    let reloaded_in_place = self
                        .live_market
                        .views
                        .custom_frames
                        .get_mut(&pending.key)
                        .is_some_and(|frame| {
                            if let Some(guard) = frame.guard.as_ref()
                                && guard
                                    .reload(
                                        win_title.clone(),
                                        document.clone(),
                                        bridge_token.clone(),
                                    )
                                    .is_ok()
                            {
                                frame.frame_id = Some(frame_id.clone());
                                frame.status = CustomFrameStatus::Opening;
                                frame.trouble = None;
                                frame.last_dark = pending.sent_dark;
                                frame.last_zh = pending.sent_zh;
                                guard.focus();
                                true
                            } else {
                                false
                            }
                        });

                    if !reloaded_in_place {
                        match frame_window::open(win_title, document, bridge_token, self.theme.zh) {
                            Ok((guard, rx)) => {
                                self.live_market.views.frame_window_seq =
                                    self.live_market.views.frame_window_seq.saturating_add(1);
                                let window_id = self.live_market.views.frame_window_seq;
                                let task = cx.spawn(async move |view, cx| {
                                    while let Ok(event) = rx.recv().await {
                                        let is_terminal = matches!(
                                            event,
                                            FrameWindowEvent::Closed | FrameWindowEvent::Error(_)
                                        );
                                        let Some(view) = view.upgrade() else {
                                            break;
                                        };
                                        view.update(cx, |this, cx| {
                                            this.handle_frame_window_event(window_id, event, cx);
                                        });
                                        if is_terminal {
                                            break;
                                        }
                                    }
                                });
                                if let Some(frame) =
                                    self.live_market.views.custom_frames.get_mut(&pending.key)
                                {
                                    frame.window_id = window_id;
                                    frame.frame_id = Some(frame_id);
                                    frame.guard = Some(guard);
                                    frame._task = Some(task);
                                    frame.last_dark = pending.sent_dark;
                                    frame.last_zh = pending.sent_zh;
                                }
                            }
                            Err(code) => {
                                self.send_frame_close(frame_id, cx);
                                if let Some(frame) =
                                    self.live_market.views.custom_frames.get_mut(&pending.key)
                                {
                                    frame.status = CustomFrameStatus::Error(code.to_owned());
                                    frame.guard = None;
                                    frame._task = None;
                                    frame.window_id = 0;
                                }
                            }
                        }
                    }
                }
                Some(resp) => {
                    if still_current
                        && let Some(frame) =
                            self.live_market.views.custom_frames.get_mut(&pending.key)
                    {
                        let err = resp.error.unwrap_or(PluginViewError {
                            code: "failed".to_owned(),
                            detail: None,
                        });
                        let err_text = view_error_title(&err.code, self.theme).to_owned();
                        frame.status = CustomFrameStatus::Error(err.code.clone());
                        frame.trouble = Some(err);
                        if let Some(guard) = frame.guard.as_ref() {
                            guard.tell(&json!({
                                "t": "reloadFailed",
                                "text": err_text,
                            }));
                        }
                    }
                }
                None => {
                    if still_current
                        && let Some(frame) =
                            self.live_market.views.custom_frames.get_mut(&pending.key)
                    {
                        frame.status = CustomFrameStatus::Error("request_failed".to_owned());
                        if let Some(guard) = frame.guard.as_ref() {
                            guard.tell(&json!({
                                "t": "reloadFailed",
                                "text": view_error_title("request_failed", self.theme),
                            }));
                        }
                    }
                }
            }
            self.sync_active_custom_frame_mirror();
            cx.notify();
            return true;
        }

        if let Some(frame_id) = self
            .live_market
            .views
            .frame_say_pending
            .remove(&(id, token))
        {
            let parsed = result
                .as_ref()
                .ok()
                .and_then(|v| serde_json::from_value::<WireFrameSayResponse>(v.clone()).ok())
                .filter(|r| r.action == "views.frameSay");
            let theme = self.theme;
            if let Some(frame) = self
                .live_market
                .views
                .custom_frames
                .values_mut()
                .find(|f| f.frame_id.as_deref() == Some(frame_id.as_str()))
            {
                match parsed {
                    Some(resp) if resp.ok => {
                        frame.trouble = None;
                        if let Some(guard) = frame.guard.as_ref() {
                            guard.tell(&json!({
                                "t": "trouble",
                                "text": Value::Null,
                            }));
                        }
                    }
                    Some(resp) => {
                        let err = resp.error.unwrap_or(PluginViewError {
                            code: "failed".to_owned(),
                            detail: None,
                        });
                        let banner_text = match err.detail.as_deref() {
                            Some(detail) if !detail.is_empty() => {
                                format!("{} ({detail})", view_error_title(&err.code, theme))
                            }
                            _ => view_error_title(&err.code, theme).to_owned(),
                        };
                        frame.trouble = Some(err);
                        if let Some(guard) = frame.guard.as_ref() {
                            guard.tell(&json!({
                                "t": "trouble",
                                "text": banner_text,
                            }));
                        }
                    }
                    None => {
                        let detail = result.as_ref().err().cloned();
                        let banner_text = view_error_title("request_failed", theme).to_owned();
                        frame.trouble = Some(PluginViewError {
                            code: "request_failed".to_owned(),
                            detail,
                        });
                        if let Some(guard) = frame.guard.as_ref() {
                            guard.tell(&json!({
                                "t": "trouble",
                                "text": banner_text,
                            }));
                        }
                    }
                }
                self.sync_active_custom_frame_mirror();
                cx.notify();
            }
            return true;
        }

        if self
            .live_market
            .views
            .frame_log_pending
            .remove(&(id, token))
        {
            return true;
        }

        if self
            .live_market
            .views
            .frame_close_pending
            .remove(&(id, token))
        {
            return true;
        }

        if let Some(pending) = self
            .live_market
            .views
            .answer_project_add_pending
            .take_if(|p| p.id == id && p.token == token)
        {
            let ok = result
                .as_ref()
                .ok()
                .and_then(|v| {
                    serde_json::from_value::<WireAnswerProjectAddResponse>(v.clone()).ok()
                })
                .is_some_and(|r| r.action == "views.answerProjectAdd" && r.ok);
            if ok {
                self.live_market
                    .views
                    .remove_project_add(&pending.request_id);
            } else {
                let code = result
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "request_failed".to_owned());
                self.live_market.views.project_add_error = Some(code);
            }
            cx.notify();
            return true;
        }

        false
    }

    fn apply_data_failure(&mut self, pending: PendingData, error: PluginViewError) {
        if let Some((table_id, rollback)) = pending.table_rollback {
            if let Some(prev) = rollback {
                self.live_market.views.table_asks.insert(table_id, prev);
            } else {
                self.live_market.views.table_asks.remove(&table_id);
            }
        }
        if pending.quiet
            && let Some(LoadedViewState::Ready { stale, .. }) =
                self.live_market.views.view_state.as_mut()
        {
            *stale = true;
            return;
        }
        self.live_market.views.view_state = Some(LoadedViewState::Error(error));
    }

    fn handle_views_push_event(
        &mut self,
        event: ViewsPushEvent,
        raw_slot_items: Option<Vec<Value>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ViewsPushEvent::Changed { plugin_id, views } => {
                self.invalidate_slot_items_for_plugin(plugin_id.as_deref(), cx);
                self.sync_plugin_slot_items_for_active_session(cx);
                if self.live_market.views.open || !self.live_market.views.custom_frames.is_empty() {
                    let filter = self.live_market.views.filter_plugin_id.clone();
                    self.request_market_views_list(filter, false, cx);
                    if let Some(cur) = self.live_market.views.current_entry().cloned() {
                        let is_custom = matches!(
                            self.live_market.views.view_state,
                            Some(LoadedViewState::Ready { ref view, .. }) if view.is_custom()
                        );
                        let plugin_matches =
                            plugin_id.as_deref().is_none_or(|p| p == cur.plugin_id);
                        let view_matches = views.as_ref().is_none_or(|list| {
                            list.iter().any(|ch| {
                                ch.view == cur.view_id
                                    && ch.params.as_ref().is_none_or(|p| p == &cur.params)
                            })
                        });
                        if !is_custom && plugin_matches && view_matches {
                            if self.page == Page::Marketplace {
                                self.request_quiet_active_view_refresh(cx);
                            } else {
                                self.live_market.views.owed_refresh = true;
                            }
                        }
                    }
                }
            }
            ViewsPushEvent::Badges { badges } => {
                self.live_market.views.badges = badges;
                cx.notify();
            }
            ViewsPushEvent::Ui {
                plugin_id,
                title,
                request,
            } => match request {
                PluginUiRequest::Compose(request) => {
                    self.open_plugin_compose(title, request, window, cx);
                }
                PluginUiRequest::Toast { text, .. } => {
                    self.notice(text, cx);
                }
                PluginUiRequest::View {
                    view,
                    params,
                    clicked,
                } => {
                    if clicked {
                        self.open_market_view(plugin_id, view, params, window, cx);
                    } else {
                        self.live_market.views.ui_view_prompt = Some(PendingUiViewPrompt {
                            plugin_id,
                            plugin_title: title,
                            view_id: view,
                            params,
                        });
                        cx.notify();
                    }
                }
                PluginUiRequest::Session { session_id } => {
                    self.open_linked_session(&session_id, window, cx);
                }
                PluginUiRequest::Artifact { artifact_id } => {
                    self.navigate(Page::Artifacts, window, cx);
                    self.open_live_artifact(artifact_id, cx);
                }
                PluginUiRequest::Other => {}
            },
            ViewsPushEvent::ProjectAddAsked { ask } => {
                self.live_market.views.upsert_project_add(ask);
                cx.notify();
            }
            ViewsPushEvent::ProjectAddSettled { request_id } => {
                self.live_market.views.remove_project_add(&request_id);
                cx.notify();
            }
            ViewsPushEvent::SlotItems {
                plugin_id,
                entry_id,
                session_id,
                shows,
                again,
            } => {
                self.handle_slot_items_push_event(
                    SlotItemsKey {
                        plugin_id,
                        entry_id,
                        session_id,
                    },
                    shows,
                    raw_slot_items,
                    again,
                    cx,
                );
            }
            ViewsPushEvent::FrameTold { frames, message } => {
                for frame in self.live_market.views.custom_frames.values() {
                    if let Some(fid) = frame.frame_id.as_deref()
                        && frames.iter().any(|id| id == fid)
                        && let Some(guard) = frame.guard.as_ref()
                    {
                        guard.tell(&json!({
                            "t": "message",
                            "json": message,
                        }));
                    }
                }
            }
        }
    }

    fn sync_active_view_runtime_hooks(&mut self, cx: &mut Context<Self>) {
        self.sync_custom_frame_appearance();
        self.sync_live_clock_timer(cx);
        let cur_session_key = self.active_live_session_id();
        if self.live_market.views.last_session_key != cur_session_key {
            self.on_market_views_session_changed(cx);
        }
        let prev_zh = self.live_market.views.last_locale_zh.replace(self.theme.zh);
        let locale_changed = prev_zh.is_some_and(|old| old != self.theme.zh)
            && self.live_market.views.current_entry().is_some()
            && !matches!(
                self.live_market.views.view_state,
                Some(LoadedViewState::Ready { ref view, .. }) if view.is_custom()
            );
        let refresh_due = self.live_market.views.owed_refresh
            && self.live_market.views.data_pending.is_none()
            && self.live_market.views.quiet_coalesce_task.is_none();
        if locale_changed || refresh_due {
            self.request_quiet_active_view_refresh(cx);
        }
    }

    /// Renders `Pane::Plugin` directly inside the active session's side panel, carrying the
    /// session's real `sessionId` and `projectPath` without leaving `Page::Chat` or clobbering
    /// Marketplace browsing state.
    pub(crate) fn render_plugin_side_pane(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_market_views_surfaces_loaded(cx);
        let t = self.theme;
        let open_panes = self
            .sessions
            .get(self.active)
            .map(|s| s.panel.plugin_panes.clone())
            .unwrap_or_default();
        let active_idx = self
            .sessions
            .get(self.active)
            .and_then(|s| s.panel.active_plugin_pane)
            .unwrap_or(0);
        let Some(target) = self
            .sessions
            .get(self.active)
            .and_then(|s| s.panel.active_plugin_pane())
            .cloned()
        else {
            return div()
                .w(px(width.max(1.0)))
                .h(px(height.max(1.0)))
                .bg(t.c("bg-surface"))
                .flex()
                .items_center()
                .justify_center()
                .p(px(20.0))
                .child(
                    col()
                        .items_center()
                        .gap(px(8.0))
                        .child(icon("PuzzleIcon", 22.0, t.c("text-disabled")))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(text_medium(t.tr("No plugin panel open", "未打开插件面板")))
                                .text_color(t.c("text-primary"))
                                .child(t.tr("No plugin panel open", "未打开插件面板")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Choose a plugin panel from the + menu to inspect it alongside this session.",
                                    "点击侧栏 + 菜单选择插件面板，即可在当前会话旁并排使用。",
                                )),
                        ),
                )
                .into_any_element();
        };

        let cur_sid = self.active_live_session_id();
        let cur_proj = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned);
        let needs_sync = self.live_market.views.host_mode != ViewHostMode::SidePane
            || self.live_market.views.current_entry().is_none_or(|cur| {
                cur.plugin_id != target.plugin_id
                    || (self.live_market.views.stack_depth() <= 1
                        && (cur.view_id != target.view_id
                            || cur.params != target.params
                            || cur.session_id != cur_sid
                            || cur.project_path != cur_proj))
            });
        if needs_sync {
            let entry = ViewEntry {
                plugin_id: target.plugin_id.clone(),
                view_id: target.view_id.clone(),
                params: target.params.clone(),
                about: None,
                project_path: cur_proj,
                session_id: cur_sid,
            };
            self.load_view_entry_in_host(entry, ViewHostMode::SidePane, window, cx);
        }
        self.sync_active_view_runtime_hooks(cx);

        let entry = self
            .live_market
            .views
            .current_entry()
            .cloned()
            .unwrap_or_else(|| {
                ViewEntry::simple(
                    target.plugin_id.clone(),
                    target.view_id.clone(),
                    target.params.clone(),
                )
            });

        let scroll_key = SharedString::from(format!(
            "live-plugin-pane-{}-{}",
            self.active, self.live_market.views.nav_version
        ));
        let scroll = window.use_keyed_state(scroll_key, cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();

        let pane_switcher = (open_panes.len() > 1).then(|| {
            let mut bar = row()
                .w_full()
                .flex_wrap()
                .gap(px(5.))
                .pb(px(8.))
                .border_b_1()
                .border_color(t.c("border-subtle"));
            for (idx, item) in open_panes.iter().enumerate() {
                let is_active = idx == active_idx;
                let title = self
                    .live_market
                    .views
                    .surface_for(&item.plugin_id)
                    .and_then(|s| s.views.iter().find(|v| v.id == item.view_id))
                    .map(|v| v.title.clone())
                    .or_else(|| item.title.clone())
                    .unwrap_or_else(|| item.view_id.clone());
                bar = bar.child(
                    row()
                        .id(SharedString::from(format!(
                            "pv-pane-pill-{}-{}",
                            idx, item.view_id
                        )))
                        .h(px(26.))
                        .pl(px(9.))
                        .pr(px(5.))
                        .gap(px(5.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .bg(if is_active {
                            t.c("bg-selected")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if is_active {
                            t.c("border-strong")
                        } else {
                            t.c("border-subtle")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(session) = this.sessions.get_mut(this.active)
                                && session.panel.select_plugin_pane(idx)
                            {
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-primary"))
                                .child(title),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "pv-pane-close-{}-{}",
                                    idx, item.view_id
                                )))
                                .p(px(2.))
                                .rounded(px(4.))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_plugin_side_pane_at(idx, window, cx);
                                }))
                                .child(icon("Cancel01Icon", 11., t.c("text-tertiary"))),
                        ),
                );
            }
            bar
        });

        let missing_surface = self.live_market.views.surfaces_loaded
            && self
                .live_market
                .views
                .surface_for(&entry.plugin_id)
                .is_none();
        let body = if missing_surface {
            let pid = entry.plugin_id.clone();
            card_surface(t)
                .w_full()
                .p(px(20.))
                .items_center()
                .gap(px(8.))
                .child(icon("PuzzleIcon", 22., t.c("shell-faint")))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(text_medium(
                            t.tr("Plugin panel unavailable", "插件面板暂不可用"),
                        ))
                        .text_color(t.c("shell-strong"))
                        .child(t.tr("Plugin panel unavailable", "插件面板暂不可用")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                        "This plugin was turned off, removed, or no longer provides this panel.",
                        "该插件已停用、卸载，或不再提供此侧边面板。",
                    )),
                )
                .child(
                    button_base(
                        "pv-pane-gone-open-market",
                        t.tr("Open plugin in Marketplace", "在市场中查看插件"),
                        Some("Store01Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.live_market.views.open = false;
                        this.navigate(Page::Marketplace, window, cx);
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledPlugin(pid.clone()),
                            cx,
                        );
                    })),
                )
        } else {
            self.render_active_plugin_view(&entry, width < 560., window, cx)
        };
        let confirm_overlay = self.render_destructive_confirm_overlay(cx);

        div()
            .relative()
            .w(px(width.max(1.0)))
            .h(px(height.max(1.0)))
            .bg(t.c("bg-surface"))
            .child(
                div()
                    .id("live-plugin-pane-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div().w_full().pr(px(SCROLLBAR_WIDTH)).child(
                            col()
                                .w_full()
                                .px(px(14.))
                                .py(px(14.))
                                .gap(px(10.))
                                .children(pane_switcher)
                                .child(body),
                        ),
                    ),
            )
            .child(scrollbar("live-plugin-pane-sb", &scroll, t))
            .when_some(confirm_overlay, |el, ov| el.child(ov))
            .into_any_element()
    }

    /// Renders an independent `Page::PluginView` (for `sidebar.page` entries and standalone
    /// plugin pages) without touching `Page::Marketplace` or the active chat session.
    pub(crate) fn render_standalone_plugin_view_page(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_market_views_surfaces_loaded(cx);
        let t = self.theme;
        if let Some(standalone) = self.live_market.views.standalone_entry.clone()
            && (self.live_market.views.host_mode != ViewHostMode::StandalonePage
                || self.live_market.views.current_entry().is_none())
        {
            self.load_view_entry_in_host(standalone, ViewHostMode::StandalonePage, window, cx);
        }
        self.sync_active_view_runtime_hooks(cx);

        let narrow = width < 740.;
        let side_pad = if narrow { 16. } else { 28. };
        let scroll_key = SharedString::from(format!(
            "live-plugin-page-{}",
            self.live_market.views.nav_version
        ));
        let scroll = window.use_keyed_state(scroll_key, cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();

        let body = if let Some(entry) = self.live_market.views.current_entry().cloned() {
            let missing_surface = self.live_market.views.surfaces_loaded
                && self
                    .live_market
                    .views
                    .surface_for(&entry.plugin_id)
                    .is_none();
            if missing_surface {
                let pid = entry.plugin_id.clone();
                card_surface(t)
                    .w_full()
                    .p(px(28.))
                    .items_center()
                    .gap(px(10.))
                    .child(icon("PuzzleIcon", 24., t.c("shell-faint")))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(text_medium(
                                t.tr("Plugin view unavailable", "插件页面暂不可用"),
                            ))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Plugin view unavailable", "插件页面暂不可用")),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                            "This plugin was turned off, removed, or no longer provides this page.",
                            "该插件已停用、卸载，或不再提供此页面。",
                        )),
                    )
                    .child(
                        button_base(
                            "pv-gone-open-market",
                            t.tr("Open plugin in Marketplace", "在市场中查看插件"),
                            Some("Store01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.navigate(Page::Marketplace, window, cx);
                                this.open_live_market_detail(
                                    LiveDetailTarget::InstalledPlugin(pid.clone()),
                                    cx,
                                );
                            },
                        )),
                    )
            } else {
                self.render_active_plugin_view(&entry, narrow, window, cx)
            }
        } else {
            card_surface(t)
                .w_full()
                .p(px(28.))
                .items_center()
                .gap(px(10.))
                .child(icon("PuzzleIcon", 24., t.c("shell-faint")))
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "Select a plugin page from the sidebar.",
                            "请从侧栏选择一个插件页面。",
                        )),
                )
        };

        let confirm_overlay = self.render_destructive_confirm_overlay(cx);

        div()
            .relative()
            .w(px(width.max(1.0)))
            .h(px(height.max(1.0)))
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("live-plugin-page-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(36.))
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(
                        div().w_full().pr(px(SCROLLBAR_WIDTH)).child(
                            col()
                                .w_full()
                                .max_w(px(960.))
                                .mx_auto()
                                .px(px(side_pad))
                                .pt(px(28.))
                                .pb(px(56.))
                                .gap(px(16.))
                                .child(body),
                        ),
                    ),
            )
            .child(scrollbar("live-plugin-page-sb", &scroll, t))
            .when_some(confirm_overlay, |el, ov| el.child(ov))
            .into_any_element()
    }

    pub(crate) fn render_market_views(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.live_market.views.host_mode != ViewHostMode::Marketplace {
            self.live_market.views.host_mode = ViewHostMode::Marketplace;
            self.live_market.views.clear_active_view();
        }
        self.sync_active_view_runtime_hooks(cx);

        let t = self.theme;
        let width = self.market_sheet_width(window);
        let narrow = width < 740.;

        let scroll_key = SharedString::from(format!(
            "live-mkt-views-{}",
            self.live_market.views.nav_version
        ));
        let scroll = window.use_keyed_state(scroll_key, cx, |_, _| gpui::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();

        let body = if let Some(entry) = self.live_market.views.current_entry().cloned() {
            self.render_active_plugin_view(&entry, narrow, window, cx)
        } else {
            self.render_plugin_views_directory(narrow, cx)
        };

        let confirm_overlay = self.render_destructive_confirm_overlay(cx);

        div()
            .relative()
            .size_full()
            .bg(t.c("bg-app"))
            .child(
                div()
                    .id("live-mkt-views-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(24.))
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(self.market_sheet_column(width).child(body)),
            )
            .child(scrollbar("live-mkt-views-sb", &scroll, t))
            .when_some(confirm_overlay, |el, ov| el.child(ov))
            .into_any_element()
    }

    fn render_plugin_views_directory(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let loading = self.live_market.views.surfaces_pending.is_some();
        let filter_pid = self.live_market.views.filter_plugin_id.clone();

        let header = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(10.))
            .child(
                row()
                    .max_w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        button_base(
                            "pv-dir-back",
                            t.tr("Marketplace", "市场"),
                            Some("ArrowLeft01Icon"),
                            BtnVariant::Ghost,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.focus.focus(window, cx);
                            this.close_market_views(cx);
                        })),
                    )
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(text_medium(t.tr("Plugin views", "插件视图")))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Plugin views", "插件视图")),
                    ),
            )
            .child(
                row()
                    .max_w_full()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(filter_pid.is_some(), |el| {
                        el.child(
                            button_base(
                                "pv-dir-all",
                                t.tr("All plugins", "全部插件"),
                                Some("ListViewIcon"),
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.open_market_views_list(window, cx);
                                },
                            )),
                        )
                    })
                    .child(
                        button_base(
                            "pv-dir-refresh",
                            if loading {
                                t.tr("Refreshing…", "刷新中…")
                            } else {
                                t.tr("Refresh", "刷新")
                            },
                            Some("RefreshIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(loading, |b| b.opacity(0.5).cursor_default().tab_stop(false))
                        .when(!loading, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                let f = this.live_market.views.filter_plugin_id.clone();
                                this.request_market_views_list(f, false, cx);
                                cx.notify();
                            }))
                        }),
                    ),
            );

        let mut out = col().w_full().gap(px(14.)).child(header);

        if let Some(err) = &self.live_market.views.surfaces_error {
            out = out.child(
                card_surface(t)
                    .w_full()
                    .p(px(20.))
                    .items_center()
                    .gap(px(8.))
                    .child(icon("Alert02Icon", 20., t.c("tone-red")))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .text_color(t.c("shell-ink"))
                            .child(view_error_title(err, t)),
                    ),
            );
            return out;
        }

        if !self.live_market.views.surfaces_loaded && loading {
            out = out.child(render_skeleton_card(t));
            return out;
        }

        let plugins: Vec<&WirePluginSurface> = self
            .live_market
            .views
            .surfaces
            .iter()
            .filter(|s| {
                if let Some(pid) = filter_pid.as_deref() {
                    s.plugin_id == pid
                } else {
                    !s.views.is_empty() || !s.actions.is_empty() || !s.slots.is_empty()
                }
            })
            .collect();

        if plugins.is_empty() {
            out = out.child(
                card_surface(t)
                    .w_full()
                    .py(px(36.))
                    .px(px(20.))
                    .items_center()
                    .gap(px(8.))
                    .child(icon("PuzzleIcon", 24., t.c("shell-faint")))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(text_medium(t.tr("No plugin views yet", "暂无插件视图")))
                            .text_color(t.c("shell-ink"))
                            .child(t.tr("No plugin views yet", "暂无插件视图")),
                    )
                    .child(
                        div()
                            .max_w(px(420.))
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Install and enable a plugin that declares views, pages, or actions to inspect and run them here.",
                                "安装并启用声明了视图、页面或操作的插件后，即可在这里直接浏览和交互。",
                            )),
                    ),
            );
            return out;
        }

        for plugin in plugins {
            out = out.child(self.render_plugin_directory_card(plugin, narrow, cx));
        }

        out
    }

    fn render_plugin_directory_card(
        &self,
        plugin: &WirePluginSurface,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let (st_lbl, st_tone) = plugin_state_pill(&plugin.state, t);
        let pid_settings = plugin.plugin_id.clone();

        let mut card = card_surface(t).w_full().p(px(16.)).gap(px(12.)).child(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    col()
                        .flex_1()
                        .min_w(px(180.))
                        .gap(px(3.))
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .font_weight(text_medium(&plugin.title))
                                        .text_color(t.c("shell-strong"))
                                        .child(plugin.title.clone()),
                                )
                                .child(status_pill(t, st_lbl, st_tone))
                                .when_some(plugin.version.as_ref(), |el, ver| {
                                    el.child(status_pill(t, format!("v{ver}"), PillTone::Neutral))
                                }),
                        )
                        .when(!plugin.description.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(plugin.description.clone()),
                            )
                        })
                        .when_some(plugin.status.as_ref(), |el, status| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-faint"))
                                    .child(status.clone()),
                            )
                        }),
                )
                .child(
                    button_base(
                        SharedString::from(format!("pv-pset-{}", plugin.plugin_id)),
                        t.tr("Plugin settings", "插件设置"),
                        Some("Settings02Icon"),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_market_views(cx);
                        this.open_live_market_detail(
                            LiveDetailTarget::InstalledPlugin(pid_settings.clone()),
                            cx,
                        );
                    })),
                ),
        );

        if !plugin.views.is_empty() {
            let mut views_grid = row().w_full().flex_wrap().gap(px(8.));
            for view in &plugin.views {
                let pid = plugin.plugin_id.clone();
                let vid = view.id.clone();
                let is_pane = view.pane;
                let is_page = view.page;
                let kind_badge = if view.page {
                    t.tr("Page", "页面")
                } else if view.pane {
                    t.tr("Side panel", "侧边面板")
                } else {
                    view_kind_label(&view.kind, t)
                };
                views_grid = views_grid.child(
                    row()
                        .id(SharedString::from(format!(
                            "pv-open-{}-{}",
                            plugin.plugin_id, view.id
                        )))
                        .role(gpui::Role::Button)
                        .aria_label(view.title.clone())
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_color(t.c("focus")))
                        .w(if narrow {
                            gpui::relative(1.)
                        } else {
                            gpui::relative(0.485)
                        })
                        .min_w(px(210.))
                        .p(px(10.))
                        .gap(px(10.))
                        .rounded(px(9.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if is_pane {
                                this.open_plugin_side_pane(
                                    pid.clone(),
                                    vid.clone(),
                                    BTreeMap::new(),
                                    window,
                                    cx,
                                );
                            } else if is_page {
                                this.open_plugin_standalone_page(
                                    pid.clone(),
                                    vid.clone(),
                                    BTreeMap::new(),
                                    window,
                                    cx,
                                );
                            } else {
                                this.open_market_view(
                                    pid.clone(),
                                    vid.clone(),
                                    BTreeMap::new(),
                                    window,
                                    cx,
                                );
                            }
                        }))
                        .child(icon(
                            view_icon_name(view.icon.as_deref()).unwrap_or("ListViewIcon"),
                            16.,
                            t.c("shell-ink"),
                        ))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.))
                                                .font_weight(text_medium(&view.title))
                                                .text_color(t.c("shell-ink"))
                                                .child(view.title.clone()),
                                        )
                                        .child(status_pill(t, kind_badge, PillTone::Neutral)),
                                )
                                .when_some(view.description.as_ref(), |el, desc| {
                                    el.child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(desc.clone()),
                                    )
                                }),
                        )
                        .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
                );
            }
            card = card.child(views_grid);
        }

        if !plugin.slots.is_empty() {
            let mut slot_row = row().w_full().flex_wrap().gap(px(8.));
            let mut slot_item_rows = col().w_full().gap(px(6.));
            let mut has_slot_items = false;
            let plugin_badges = self.live_market.views.badges.get(&plugin.plugin_id);
            for slot in &plugin.slots {
                let badge_text = plugin_badges
                    .and_then(|map| map.get(&slot.id))
                    .map(|b| match b {
                        WireBadgeValue::Count(n) if *n > 99 => "99+".to_owned(),
                        WireBadgeValue::Count(n) => n.to_string(),
                        WireBadgeValue::Dot(true) => "•".to_owned(),
                        WireBadgeValue::Dot(false) => String::new(),
                    });
                let pid = plugin.plugin_id.clone();
                let slot_name = slot.slot.clone();
                let slot_entry_id = slot.id.clone();
                let slot_title = slot.title.clone();
                let target_view = slot.view.clone();
                let item_slot = is_item_slot(&slot.slot);
                let enabled = plugin.enabled;
                slot_row = slot_row.child(
                    row()
                        .id(SharedString::from(format!(
                            "pv-slot-{}-{}",
                            plugin.plugin_id, slot.id
                        )))
                        .h(px(28.))
                        .px(px(10.))
                        .gap(px(6.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .when(enabled, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(view_id) = &target_view {
                                        if slot_name == "sidebar.page" {
                                            this.open_plugin_standalone_page_entry(
                                                ViewEntry::simple(
                                                    pid.clone(),
                                                    view_id.clone(),
                                                    BTreeMap::new(),
                                                ),
                                                Some(format!("{pid}:{slot_entry_id}")),
                                                window,
                                                cx,
                                            );
                                        } else {
                                            this.open_market_view(
                                                pid.clone(),
                                                view_id.clone(),
                                                BTreeMap::new(),
                                                window,
                                                cx,
                                            );
                                        }
                                    } else if item_slot {
                                        this.fetch_market_plugin_slot_items(
                                            pid.clone(),
                                            slot_entry_id.clone(),
                                            true,
                                            cx,
                                        );
                                    } else {
                                        this.run_market_plugin_slot(
                                            pid.clone(),
                                            slot_entry_id.clone(),
                                            slot_title.clone(),
                                            json!({ "kind": "window" }),
                                            window,
                                            cx,
                                        );
                                    }
                                }))
                        })
                        .when_some(view_icon_name(slot.icon.as_deref()), |el, ic| {
                            el.child(icon(ic, 13., t.c("shell-muted")))
                        })
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("shell-ink"))
                                .child(slot.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("shell-faint"))
                                .child(slot_label(&slot.slot, t)),
                        )
                        .when_some(badge_text.filter(|s| !s.is_empty()), |el, b| {
                            el.child(status_pill(t, b, PillTone::Accent))
                        }),
                );

                if let Some(items) =
                    self.directory_slot_items(&plugin.plugin_id, &slot.id, &slot.slot)
                    && !items.is_empty()
                {
                    has_slot_items = true;
                    for (idx, item) in items.iter().take(6).enumerate() {
                        let pid_item = plugin.plugin_id.clone();
                        let entry_item = slot.id.clone();
                        let item_id = item.id.clone();
                        let item_open = item.open.clone();
                        let item_url = item.url.clone();
                        let item_label = item.text.clone();
                        let item_clickable = enabled
                            && (item_open.is_some()
                                || item_url.as_deref().is_some_and(is_valid_http_url)
                                || item_id.is_some());
                        slot_item_rows = slot_item_rows.child(
                            row()
                                .id(SharedString::from(format!(
                                    "pv-sitem-{}-{}-{idx}",
                                    plugin.plugin_id, slot.id
                                )))
                                .w_full()
                                .justify_between()
                                .gap(px(8.))
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(7.))
                                .bg(t.c("bg-subtle"))
                                .when(item_clickable, |el| {
                                    el.cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Some(open) = &item_open {
                                                this.open_market_view(
                                                    pid_item.clone(),
                                                    open.view.clone(),
                                                    open.params.clone(),
                                                    window,
                                                    cx,
                                                );
                                            } else if let Some(url) =
                                                item_url.as_deref().filter(|u| is_valid_http_url(u))
                                            {
                                                this.request_link(url, window, cx);
                                            } else {
                                                let subj = match &item_id {
                                                    Some(id) => {
                                                        json!({ "kind": "item", "id": id })
                                                    }
                                                    None => json!({ "kind": "item" }),
                                                };
                                                this.run_market_plugin_slot(
                                                    pid_item.clone(),
                                                    entry_item.clone(),
                                                    item_label.clone(),
                                                    subj,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        }))
                                })
                                .child(
                                    row()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(6.))
                                        .when_some(
                                            view_icon_name(item.icon.as_deref()),
                                            |el, ic| el.child(icon(ic, 12., t.c("shell-muted"))),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.))
                                                .text_color(t.c("shell-ink"))
                                                .child(item.text.clone()),
                                        )
                                        .when_some(item.detail.as_ref(), |el, det| {
                                            el.child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("shell-faint"))
                                                    .child(det.clone()),
                                            )
                                        }),
                                )
                                .when_some(item.value.as_ref(), |el, val| {
                                    let tone = tone_pill(item.tone.as_deref());
                                    el.child(status_pill(t, val.clone(), tone))
                                }),
                        );
                    }
                }
            }
            card = card.child(slot_row);
            if has_slot_items {
                card = card.child(slot_item_rows);
            }
        }

        if !plugin.actions.is_empty() {
            let mut actions_row = row().w_full().flex_wrap().gap(px(8.));
            let busy = self.live_market.views.run_pending.is_some();
            for act in &plugin.actions {
                let pid = plugin.plugin_id.clone();
                let aid = act.id.clone();
                let lbl = act.title.clone();
                actions_row = actions_row.child(
                    button_base(
                        SharedString::from(format!("pv-run-{}-{}", plugin.plugin_id, act.id)),
                        act.title.clone(),
                        view_icon_name(act.icon.as_deref()).or(Some("PlayIcon")),
                        BtnVariant::Secondary,
                        BtnSize::Sm,
                        t,
                    )
                    .when(busy || !plugin.enabled, |el| el.opacity(0.5))
                    .when(!busy && plugin.enabled, |el| {
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            this.run_market_plugin_action(
                                pid.clone(),
                                aid.clone(),
                                lbl.clone(),
                                window,
                                cx,
                            );
                        }))
                    }),
                );
            }
            card = card.child(actions_row);
        }

        card
    }

    fn render_active_plugin_view(
        &mut self,
        entry: &ViewEntry,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let surface = self
            .live_market
            .views
            .surface_for(&entry.plugin_id)
            .cloned();
        let plugin_title = surface
            .as_ref()
            .map(|s| s.title.clone())
            .unwrap_or_else(|| entry.plugin_id.clone());
        let view_decl = surface
            .as_ref()
            .and_then(|s| s.views.iter().find(|v| v.id == entry.view_id))
            .cloned();
        let view_title = view_decl
            .as_ref()
            .map(|v| v.title.clone())
            .unwrap_or_else(|| entry.view_id.clone());
        let depth = self.live_market.views.stack_depth();
        let refreshing = self.live_market.views.refreshing;
        let is_loading = matches!(
            self.live_market.views.view_state,
            None | Some(LoadedViewState::Loading)
        );
        let scope_parts: Vec<String> = match &self.live_market.views.view_state {
            Some(LoadedViewState::Ready { view, .. }) => view.scope().to_vec(),
            _ => Vec::new(),
        };
        let is_custom = matches!(
            &self.live_market.views.view_state,
            Some(LoadedViewState::Ready { view, .. }) if view.is_custom()
        );
        let custom_opening = is_custom
            && self
                .live_market
                .views
                .active_frame
                .as_ref()
                .is_some_and(|f| {
                    f.plugin_id == entry.plugin_id
                        && f.view_id == entry.view_id
                        && f.status == CustomFrameStatus::Opening
                });
        let refresh_busy = refreshing || is_loading || custom_opening;
        let pid_settings = entry.plugin_id.clone();

        let host_mode = self.live_market.views.host_mode;
        let show_back = depth > 1 || host_mode == ViewHostMode::Marketplace;
        let back_label = if depth > 1 {
            t.tr("Back", "返回")
        } else {
            t.tr("Plugin views", "插件视图")
        };

        let context_bar = row()
            .w_full()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(
                row()
                    .max_w_full()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(show_back, |el| {
                        el.child(
                            button_base(
                                "pv-back",
                                back_label,
                                Some("ArrowLeft01Icon"),
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_active_custom_frame(false, cx);
                                if this.live_market.views.pop_entry() {
                                    this.request_active_view_data(false, None, cx);
                                } else {
                                    this.live_market.views.clear_active_view();
                                }
                                cx.notify();
                            })),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .max_w_full()
                            .truncate()
                            .text_size(px(15.5))
                            .font_weight(text_medium(&view_title))
                            .text_color(t.c("shell-strong"))
                            .child(view_title.clone()),
                    )
                    .when(is_custom, |el| {
                        let by = if t.zh {
                            format!("插件 {plugin_title} 制作的页面")
                        } else {
                            format!("Page by the plugin {plugin_title}")
                        };
                        el.child(status_pill(t, by, PillTone::Info).max_w_full().truncate())
                    })
                    .when(!is_custom && !scope_parts.is_empty(), |el| {
                        let mut chips = row().max_w_full().flex_wrap().gap(px(5.));
                        for part in &scope_parts {
                            chips = chips.child(
                                status_pill(t, part.clone(), PillTone::Neutral)
                                    .max_w_full()
                                    .truncate(),
                            );
                        }
                        el.child(chips)
                    }),
            )
            .child(
                row()
                    .max_w_full()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        button_base(
                            "pv-refresh",
                            if refreshing || custom_opening {
                                t.tr("Refreshing…", "刷新中…")
                            } else {
                                t.tr("Refresh", "刷新")
                            },
                            Some("ArrowReloadHorizontalIcon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .when(refresh_busy, |el| {
                            el.opacity(0.5).cursor_default().tab_stop(false)
                        })
                        .when(!refresh_busy, |el| {
                            let pid_ref = entry.plugin_id.clone();
                            let vid_ref = entry.view_id.clone();
                            el.on_click(cx.listener(move |this, _, window, cx| {
                                if is_custom && frame_window::supports_native_frame_window() {
                                    this.open_custom_frame_window(
                                        pid_ref.clone(),
                                        vid_ref.clone(),
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.request_active_view_data(false, None, cx);
                                    cx.notify();
                                }
                            }))
                        }),
                    )
                    .child(
                        button_base(
                            "pv-settings",
                            t.tr("Plugin settings", "插件设置"),
                            Some("Settings02Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.live_market.views.open = false;
                                this.navigate(Page::Marketplace, window, cx);
                                this.open_live_market_detail(
                                    LiveDetailTarget::InstalledPlugin(pid_settings.clone()),
                                    cx,
                                );
                            },
                        )),
                    ),
            );

        let mut out = col().w_full().gap(px(12.)).child(context_bar);

        // Quick switcher across sibling views of the same plugin.
        if let Some(surf) = &surface
            && surf.views.len() > 1
        {
            let mut switcher = row().w_full().flex_wrap().gap(px(6.));
            for v in &surf.views {
                let active = v.id == entry.view_id;
                let pid = surf.plugin_id.clone();
                let vid = v.id.clone();
                switcher = switcher.child(
                    row()
                        .id(SharedString::from(format!("pv-swview-{}", v.id)))
                        .role(gpui::Role::Button)
                        .aria_label(v.title.clone())
                        .aria_selected(active)
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(move |s| s.border_color(t.c("focus")))
                        .max_w_full()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .h(px(27.))
                        .px(px(10.))
                        .gap(px(5.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .bg(if active {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .border_1()
                        .border_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("border-subtle")
                        })
                        .text_size(px(12.))
                        .font_weight(text_medium(&v.title))
                        .text_color(if active {
                            t.c("control-on")
                        } else {
                            t.c("shell-muted")
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_active_custom_frame(false, cx);
                            this.live_market.views.replace_stack(ViewEntry::simple(
                                pid.clone(),
                                vid.clone(),
                                BTreeMap::new(),
                            ));
                            let is_custom_target = this
                                .live_market
                                .views
                                .surface_for(&pid)
                                .and_then(|s| s.views.iter().find(|v| v.id == vid))
                                .is_some_and(|v| v.kind == "custom");
                            let needs_setup = this
                                .live_market
                                .views
                                .surface_for(&pid)
                                .is_some_and(|s| !s.missing_settings.is_empty());
                            if !needs_setup
                                && is_custom_target
                                && frame_window::supports_native_frame_window()
                            {
                                let fb = this
                                    .live_market
                                    .views
                                    .surface_for(&pid)
                                    .and_then(|s| s.views.iter().find(|v| v.id == vid))
                                    .and_then(|v| v.fallback.clone());
                                this.live_market.views.view_revision_seq += 1;
                                let rev = this.live_market.views.view_revision_seq;
                                this.live_market.views.view_state = Some(LoadedViewState::Ready {
                                    view: Box::new(PluginViewContent::Custom {
                                        scope: Vec::new(),
                                        html: String::new(),
                                    }),
                                    fallback_view_id: fb,
                                    revision: rev,
                                    stale: false,
                                });
                                this.open_custom_frame_window(pid.clone(), vid.clone(), window, cx);
                            } else {
                                this.request_active_view_data(false, None, cx);
                                cx.notify();
                            }
                        }))
                        .when_some(view_icon_name(v.icon.as_deref()), |el, ic| {
                            el.child(icon(ic, 13., t.c("shell-muted")))
                        })
                        .child(div().min_w_0().truncate().child(v.title.clone())),
                );
            }
            out = out.child(switcher);
        }

        // Needs-setup gate matching upstream `PluginSetUp`.
        if let Some(surf) = &surface
            && !surf.missing_settings.is_empty()
        {
            let missing_str = missing_settings_words(&surf.missing_settings, t.zh);
            let setup_title = if t.zh {
                format!("设置好 {} 才能在这里看到 {view_title}", surf.title)
            } else {
                format!("Set up {} to see {view_title} here", surf.title)
            };
            let setup_text = if t.zh {
                format!("{} 需要 {missing_str}，在插件的页上填好就行。", surf.title)
            } else {
                format!(
                    "{} needs {missing_str}, set once on the plugin's page.",
                    surf.title
                )
            };
            let setup_btn = if t.zh {
                format!("设置 {}", surf.title)
            } else {
                format!("Set up {}", surf.title)
            };
            let pid = surf.plugin_id.clone();
            return out.child(
                card_surface(t)
                    .w_full()
                    .py(px(32.))
                    .px(px(20.))
                    .items_center()
                    .gap(px(10.))
                    .child(icon("Settings02Icon", 24., t.c("focus")))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(text_medium(&setup_title))
                            .text_color(t.c("shell-strong"))
                            .child(setup_title),
                    )
                    .child(
                        div()
                            .max_w(px(440.))
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(t.c("shell-muted"))
                            .child(setup_text),
                    )
                    .child(
                        button_base(
                            "pv-setup-go",
                            setup_btn,
                            Some("Settings02Icon"),
                            BtnVariant::Primary,
                            BtnSize::Sm,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_market_views(cx);
                            this.open_live_market_detail(
                                LiveDetailTarget::InstalledPlugin(pid.clone()),
                                cx,
                            );
                        })),
                    ),
            );
        }

        let state_snapshot = self.live_market.views.view_state.clone();
        match state_snapshot {
            None | Some(LoadedViewState::Loading) => out.child(render_skeleton_card(t)),
            Some(LoadedViewState::Error(err)) => {
                let can_retry = err.code != "not_found";
                out.child(
                    card_surface(t)
                        .w_full()
                        .py(px(32.))
                        .px(px(20.))
                        .items_center()
                        .gap(px(10.))
                        .child(icon("Alert02Icon", 22., t.c("tone-red")))
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(text_medium(view_error_title(&err.code, t)))
                                .text_color(t.c("shell-strong"))
                                .child(view_error_title(&err.code, t)),
                        )
                        .when_some(err.detail, |el, detail| {
                            el.child(
                                div()
                                    .max_w(px(520.))
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(detail),
                            )
                        })
                        .child(
                            row()
                                .gap(px(8.))
                                .when(depth > 1, |el| {
                                    el.child(
                                        button_base(
                                            "pv-err-back",
                                            t.tr("Back", "返回"),
                                            None,
                                            BtnVariant::Secondary,
                                            BtnSize::Sm,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if this.live_market.views.pop_entry() {
                                                    this.request_active_view_data(false, None, cx);
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .when(can_retry, |el| {
                                    el.child(
                                        button_base(
                                            "pv-err-retry",
                                            t.tr("Try again", "重试"),
                                            Some("RefreshIcon"),
                                            BtnVariant::Secondary,
                                            BtnSize::Sm,
                                            t,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.request_active_view_data(false, None, cx);
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                }),
                        ),
                )
            }
            Some(LoadedViewState::Ready {
                view,
                fallback_view_id,
                revision,
                stale,
            }) => {
                if stale {
                    out = out.child(
                        row()
                            .w_full()
                            .justify_between()
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(8.))
                            .bg(t.c("tone-amber-fill"))
                            .border_1()
                            .border_color(t.c("tone-amber-edge"))
                            .child(
                                row()
                                    .gap(px(6.))
                                    .child(icon("Alert02Icon", 14., t.c("tone-amber")))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(t.c("shell-ink"))
                                            .child(t.tr(
                                                "Couldn't refresh. This is from before.",
                                                "刷新失败，下面是之前的内容。",
                                            )),
                                    ),
                            )
                            .child(
                                button_base(
                                    "pv-stale-retry",
                                    t.tr("Try again", "重试"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.request_active_view_data(false, None, cx);
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                }

                if view.stands_in() {
                    out = out.child(
                        row()
                            .w_full()
                            .gap(px(8.))
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(8.))
                            .bg(t.c("info-tint"))
                            .child(icon("InformationCircleIcon", 14., t.c("focus")))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("shell-muted"))
                                    .child(t.tr(
                                        "Showing the plugin's native fallback view.",
                                        "当前显示插件的原生简版视图。",
                                    )),
                            ),
                    );
                }

                let content_el = match *view {
                    PluginViewContent::List {
                        actions,
                        groups,
                        rows,
                        truncated,
                        empty,
                        ..
                    } => {
                        let mut wrap = col().w_full().gap(px(12.)).child(self.render_list_rows(
                            "main",
                            &rows,
                            &groups,
                            truncated,
                            empty.as_ref(),
                            None,
                            cx,
                        ));
                        if let Some(foot) =
                            self.render_foot_actions("list", &actions, ActionExtra::default(), cx)
                        {
                            wrap = wrap.child(foot);
                        }
                        wrap
                    }
                    PluginViewContent::Detail {
                        actions,
                        title,
                        subtitle,
                        icon: icon_token,
                        badges,
                        fields,
                        body,
                        ..
                    } => self.render_detail_body(
                        title.as_deref(),
                        subtitle.as_deref(),
                        icon_token.as_deref(),
                        &badges,
                        &fields,
                        body.as_deref(),
                        &actions,
                        cx,
                    ),
                    PluginViewContent::Form {
                        actions,
                        fields,
                        submit,
                        ..
                    } => {
                        let form_rev = self
                            .live_market
                            .views
                            .form_reset_counts
                            .get("root-form")
                            .copied()
                            .unwrap_or(0)
                            + revision;
                        self.render_plugin_form(
                            "root-form",
                            None,
                            None,
                            form_rev,
                            &fields,
                            &submit,
                            &actions,
                            window,
                            cx,
                        )
                    }
                    PluginViewContent::Actions { text, actions, .. } => {
                        self.render_actions_body(text.as_deref(), &actions, cx)
                    }
                    PluginViewContent::Page {
                        blocks, actions, ..
                    } => self.render_page_body(&blocks, &actions, revision, narrow, window, cx),
                    PluginViewContent::Custom { .. } => {
                        let fb = fallback_view_id.or_else(|| view_decl.and_then(|d| d.fallback));
                        self.render_custom_html_notice(
                            &entry.plugin_id,
                            &entry.view_id,
                            &plugin_title,
                            fb.as_deref(),
                            window,
                            cx,
                        )
                    }
                    PluginViewContent::Unknown => card_surface(t)
                        .w_full()
                        .py(px(28.))
                        .px(px(20.))
                        .items_center()
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(
                                    "This view needs a newer Kettu to show.",
                                    "这个视图需要更新的 Kettu 才能显示。",
                                )),
                        ),
                };

                out.child(content_el)
            }
        }
    }

    pub(crate) fn render_ui_view_prompt_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        if let Some(prompt) = self.compose_prompt_banner(cx) {
            return Some(prompt);
        }
        let prompt = self.live_market.views.ui_view_prompt.as_ref()?.clone();
        let t = self.theme;
        let msg = if t.zh {
            format!("“{}”有内容要给你看", prompt.plugin_title)
        } else {
            format!("{} has something to show", prompt.plugin_title)
        };
        Some(
            row()
                .w_full()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(10.))
                .bg(t.c("info-tint"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(
                    row()
                        .gap(px(8.))
                        .child(icon("SparklesIcon", 15., t.c("focus")))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(t.c("shell-ink"))
                                .child(msg),
                        ),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .child(
                            button_base(
                                "pv-uiprompt-hide",
                                t.tr("Hide", "隐藏"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.views.ui_view_prompt = None;
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                "pv-uiprompt-show",
                                t.tr("Show", "查看"),
                                None,
                                BtnVariant::Primary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.live_market.views.ui_view_prompt = None;
                                    this.open_market_view(
                                        prompt.plugin_id.clone(),
                                        prompt.view_id.clone(),
                                        prompt.params.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        ),
                ),
        )
    }

    pub(crate) fn plugin_confirmation_visible(&self) -> bool {
        self.live_market.views.confirming_action.is_some()
    }

    fn render_destructive_confirm_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirming = self.live_market.views.confirming_action.as_ref()?.clone();
        let t = self.theme;
        let title = if t.zh {
            format!("{}？", confirming.action.label)
        } else {
            format!("{}?", confirming.action.label)
        };
        let action_label = confirming.action.label.clone();

        Some(
            div()
                .id("pv-confirm-scrim")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .bg(t.c("scrim"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    col()
                        .w_full()
                        .max_w(px(400.))
                        .p(px(20.))
                        .gap(px(12.))
                        .rounded(px(14.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .shadow(dialog_shadow(t))
                        .child(
                            div()
                                .text_size(px(15.5))
                                .font_weight(text_medium(&title))
                                .text_color(t.c("shell-strong"))
                                .child(title),
                        )
                        .when_some(confirming.action.confirm.clone(), |el, desc| {
                            el.child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(t.c("shell-muted"))
                                    .child(desc),
                            )
                        })
                        .child(
                            row()
                                .w_full()
                                .justify_end()
                                .gap(px(8.))
                                .pt(px(4.))
                                .child(
                                    button_base(
                                        "pv-confirm-cancel",
                                        t.tr("Cancel", "取消"),
                                        None,
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_market.views.confirming_action = None;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        "pv-confirm-run",
                                        action_label,
                                        None,
                                        BtnVariant::Danger,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.live_market.views.confirming_action = None;
                                            this.execute_plugin_view_action(
                                                confirming.action.clone(),
                                                confirming.extra.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn has_market_view_prompt(&self) -> bool {
        let views = &self.live_market.views;
        !views.project_add_queue.is_empty()
            || self.has_compose_prompt()
            || views.ui_view_prompt.is_some()
            || views.confirming_action.is_some()
    }

    pub(crate) fn dismiss_market_view_prompt(&mut self, cx: &mut Context<Self>) {
        if let Some(ask) = self.live_market.views.project_add_queue.front() {
            self.answer_project_add(ask.request_id.clone(), false, cx);
        } else if self.live_market.views.confirming_action.take().is_some() {
            cx.notify();
        } else if self.has_compose_prompt() {
            self.live_market.views.compose = Default::default();
            cx.notify();
        } else {
            self.live_market.views.ui_view_prompt = None;
            cx.notify();
        }
    }

    pub(crate) fn render_project_add_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.live_market.views.project_add_queue.front()?.clone();
        let total = self.live_market.views.project_add_queue.len();
        let busy = self.live_market.views.answer_project_add_pending.is_some();
        let t = self.theme;

        let now_ms = now_unix_ms();
        let rem_secs = ask.expires_at.saturating_sub(now_ms) / 1000;
        let expiry_text = if t.zh {
            format!("剩余 {rem_secs} 秒")
        } else {
            format!("Expires in {rem_secs}s")
        };
        let meta_line = if total > 1 {
            if t.zh {
                format!("{expiry_text} · 第 1 / {total} 项")
            } else {
                format!("{expiry_text} · 1 of {total}")
            }
        } else {
            expiry_text
        };

        let desc = if t.zh {
            format!(
                "{} 想把下面这个本地文件夹添加为侧边栏项目。",
                ask.plugin_title
            )
        } else {
            format!(
                "{} wants to add this local folder as a sidebar project.",
                ask.plugin_title
            )
        };
        let req_decline = ask.request_id.clone();
        let req_allow = ask.request_id.clone();

        Some(
            div()
                .id("pv-projadd-scrim")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .bg(t.c("scrim"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    col()
                        .w_full()
                        .max_w(px(440.))
                        .p(px(20.))
                        .gap(px(12.))
                        .rounded(px(14.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .shadow(dialog_shadow(t))
                        .child(
                            col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .text_size(px(15.5))
                                        .font_weight(text_medium(
                                            t.tr("Add as sidebar project?", "添加为侧边栏项目？"),
                                        ))
                                        .text_color(t.c("shell-strong"))
                                        .child(
                                            t.tr("Add as sidebar project?", "添加为侧边栏项目？"),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .line_height(px(19.))
                                        .text_color(t.c("shell-muted"))
                                        .child(desc),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("shell-faint"))
                                        .child(meta_line),
                                ),
                        )
                        .child(
                            row()
                                .w_full()
                                .items_start()
                                .gap(px(10.))
                                .p(px(12.))
                                .rounded(px(10.))
                                .bg(t.c("bg-subtle"))
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .child(div().pt(px(2.)).child(icon(
                                    "Folder01Icon",
                                    16.,
                                    t.c("shell-muted"),
                                )))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(3.))
                                        .child(
                                            div()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(12.5))
                                                .text_color(t.c("shell-ink"))
                                                .child(ask.path.clone()),
                                        )
                                        .when(ask.custom_name, |el| {
                                            let nm = if t.zh {
                                                format!("项目名称：{}", ask.name)
                                            } else {
                                                format!("Project name: {}", ask.name)
                                            };
                                            el.child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(nm),
                                            )
                                        })
                                        .when(
                                            !ask.custom_name && !ask.host_name.is_empty(),
                                            |el| {
                                                el.child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(t.c("shell-muted"))
                                                        .child(ask.host_name.clone()),
                                                )
                                            },
                                        ),
                                ),
                        )
                        .when_some(ask.reason.clone(), |el, reason| {
                            el.child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(18.))
                                    .text_color(t.c("shell-muted"))
                                    .child(reason),
                            )
                        })
                        .when_some(
                            self.live_market.views.project_add_error.as_ref(),
                            |el, err| {
                                let msg = if t.zh {
                                    format!("无法添加项目：{err}")
                                } else {
                                    format!("Couldn't add project: {err}")
                                };
                                el.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.c("tone-red"))
                                        .child(msg),
                                )
                            },
                        )
                        .child(
                            row()
                                .w_full()
                                .justify_end()
                                .gap(px(8.))
                                .pt(px(4.))
                                .child(
                                    button_base(
                                        "pv-projadd-decline",
                                        t.tr("Decline", "拒绝"),
                                        None,
                                        BtnVariant::Secondary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.5))
                                    .when(!busy, |el| {
                                        el.on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_project_add(req_decline.clone(), false, cx);
                                        }))
                                    }),
                                )
                                .child(
                                    button_base(
                                        "pv-projadd-allow",
                                        t.tr("Add as project", "添加为项目"),
                                        None,
                                        BtnVariant::Primary,
                                        BtnSize::Sm,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.5))
                                    .when(!busy, |el| {
                                        el.on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_project_add(req_allow.clone(), true, cx);
                                        }))
                                    }),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn render_skeleton_card(t: Theme) -> Div {
    let mut card = card_surface(t).w_full().p(px(16.)).gap(px(14.));
    for _ in 0..3 {
        card = card.child(
            col()
                .w_full()
                .gap(px(6.))
                .child(
                    div()
                        .w(gpui::relative(0.4))
                        .h(px(14.))
                        .rounded(px(6.))
                        .bg(t.c("bg-subtle")),
                )
                .child(
                    div()
                        .w(gpui::relative(0.75))
                        .h(px(12.))
                        .rounded(px(6.))
                        .bg(t.c("bg-subtle")),
                ),
        );
    }
    card
}
