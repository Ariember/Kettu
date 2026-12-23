mod blocks;
mod form;
mod inline;
mod model;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use gpui::{
    Context, Div, FontWeight, Image, SharedString, Task, Window, div, prelude::*, px, relative,
};
use gpui_component::{scroll::ScrollableElement as _, tooltip::Tooltip};
use serde_json::{Value, json};

use self::{
    form::CardFormState,
    model::{
        PluginTableAsk, PluginTableSort, PluginViewAction, PluginViewContent, PluginViewError,
        WireViewsActionResponse, WireViewsChangedPush, WireViewsDataResponse,
        build_card_action_payload, build_card_data_payload, card_action_busy_key,
        card_action_error_text, card_error_title, card_icon_name, collect_view_pictures,
        decode_card_data_image,
    },
};
use crate::{
    Workbench,
    market_live::slots::Entry,
    pages::kit::{action_btn, surface_card},
    ui::{col, icon, row},
};

const MAX_DECODED_CARD_IMAGES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardSlotKind {
    Inline,
    Overview,
    Usage,
}

impl CardSlotKind {
    pub(crate) fn slot_name(self) -> &'static str {
        match self {
            Self::Overview => "overview.card",
            Self::Usage => "usage.card",
            Self::Inline => unreachable!("inline views resolve their own slot"),
        }
    }

    fn id_prefix(self) -> &'static str {
        match self {
            Self::Overview => "ov-pcard",
            Self::Usage => "usg-pcard",
            Self::Inline => "inline-pcard",
        }
    }
}

#[derive(Clone, Debug)]
enum CardLoadState {
    Idle,
    Loading,
    Ready(Box<PluginViewContent>),
    Error(PluginViewError),
}

#[derive(Clone, Debug)]
struct PendingDataMeta {
    quiet: bool,
    table_rollback: Option<(String, Option<PluginTableAsk>)>,
}

#[derive(Clone, Debug)]
struct PendingCardAction {
    id: usize,
    token: u32,
    label: String,
    busy_key: String,
    reset_form_key: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct ConfirmingCardAction {
    pub(super) card_key: String,
    pub(super) entry: Entry,
    pub(super) action: PluginViewAction,
    pub(super) block: Option<String>,
    pub(super) row_id: Option<String>,
    pub(super) values: Option<Value>,
    pub(super) reset_form_key: Option<String>,
}

pub(super) enum DecodedCardImage {
    Pending,
    Ready(Arc<Image>),
    Failed,
}

struct CardCache {
    plugin_id: String,
    entry_id: String,
    view_id: String,
    locale_zh: bool,
    revision: String,
    state: CardLoadState,
    fallback_view_id: Option<String>,
    view_revision: u64,
    stale: bool,
    refreshing: bool,
    needs_refresh: bool,
    pending_data: Option<(usize, u32)>,
    pending_data_meta: Option<PendingDataMeta>,
    pending_action: Option<PendingCardAction>,
    refresh_task: Option<Task<()>>,
    table_asks: BTreeMap<String, PluginTableAsk>,
    table_local_sorts: HashMap<String, Option<PluginTableSort>>,
    asking_table: Option<String>,
}

impl CardCache {
    fn new(
        plugin_id: String,
        entry_id: String,
        view_id: String,
        locale_zh: bool,
        revision: String,
    ) -> Self {
        Self {
            plugin_id,
            entry_id,
            view_id,
            locale_zh,
            revision,
            state: CardLoadState::Idle,
            fallback_view_id: None,
            view_revision: 0,
            stale: false,
            refreshing: false,
            needs_refresh: false,
            pending_data: None,
            pending_data_meta: None,
            pending_action: None,
            refresh_task: None,
            table_asks: BTreeMap::new(),
            table_local_sorts: HashMap::new(),
            asking_table: None,
        }
    }

    fn busy_action_key(&self) -> Option<&str> {
        self.pending_action.as_ref().map(|p| p.busy_key.as_str())
    }
}

#[derive(Default)]
pub(crate) struct PluginCardsState {
    cards: HashMap<String, CardCache>,
    bindings: HashMap<String, inline::Binding>,
    active_tabs: HashMap<String, String>,
    open_disclosures: HashMap<String, bool>,
    open_row_menu: Option<String>,
    confirming_action: Option<ConfirmingCardAction>,
    forms: HashMap<String, CardFormState>,
    form_reset_counts: HashMap<String, u64>,
    decoded_images: HashMap<String, DecodedCardImage>,
}

type CardDataOutcome = (String, Option<u64>, bool);

type CardActionResult = (
    String,
    String,
    String,
    Option<String>,
    Result<WireViewsActionResponse, Option<String>>,
);

impl PluginCardsState {
    pub(crate) fn clear_on_disconnect(&mut self) {
        self.confirming_action = None;
        self.open_row_menu = None;
        for card in self.cards.values_mut() {
            card.pending_data = None;
            card.pending_data_meta = None;
            card.pending_action = None;
            card.asking_table = None;
            card.refreshing = false;
            card.refresh_task = None;
            if matches!(card.state, CardLoadState::Loading) {
                card.state = CardLoadState::Idle;
            }
        }
    }

    fn prune_missing(&mut self, live_keys: &HashSet<String>) {
        self.cards.retain(|key, _| live_keys.contains(key));
        self.active_tabs
            .retain(|k, _| live_keys.iter().any(|live| k.starts_with(live)));
        self.open_disclosures
            .retain(|k, _| live_keys.iter().any(|live| k.starts_with(live)));
        self.forms
            .retain(|k, _| live_keys.iter().any(|live| k.starts_with(live)));
        self.form_reset_counts
            .retain(|k, _| live_keys.iter().any(|live| k.starts_with(live)));
        if let Some(confirming) = &self.confirming_action
            && !live_keys.contains(&confirming.card_key)
        {
            self.confirming_action = None;
        }
        if let Some(menu) = &self.open_row_menu
            && !live_keys.iter().any(|live| menu.starts_with(live))
        {
            self.open_row_menu = None;
        }
    }

    fn mark_changed(&mut self, plugin_id: Option<&str>, views: Option<&[String]>) -> bool {
        let mut touched = false;
        for card in self.cards.values_mut() {
            let plugin_match = plugin_id.is_none_or(|pid| pid == card.plugin_id);
            if !plugin_match {
                continue;
            }
            let view_match = views.is_none_or(|list| list.iter().any(|view| view == &card.view_id));
            if view_match {
                card.needs_refresh = true;
                touched = true;
            }
        }
        touched
    }

    fn apply_data_result(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
    ) -> Option<CardDataOutcome> {
        let matched_key = self.cards.iter().find_map(|(key, card)| {
            (card.pending_data == Some((id, token))).then(|| key.clone())
        })?;
        let card = self.cards.get_mut(&matched_key)?;
        card.pending_data = None;
        let meta = card.pending_data_meta.take();
        card.refreshing = false;
        card.needs_refresh = false;
        card.asking_table = None;

        let parsed = result
            .as_ref()
            .ok()
            .and_then(|v| serde_json::from_value::<WireViewsDataResponse>(v.clone()).ok())
            .filter(|r| r.action == "views.data");

        let mut next_refresh = None;
        let mut is_ready = false;
        match parsed {
            Some(resp) if resp.ok => {
                if let Some(view) = resp.view {
                    next_refresh = view.refresh_seconds();
                    let quiet = meta.as_ref().is_some_and(|m| m.quiet);
                    if !quiet || !matches!(card.state, CardLoadState::Ready(_)) {
                        card.view_revision = card.view_revision.saturating_add(1);
                    }
                    card.fallback_view_id = resp.fallback_view_id;
                    card.stale = false;
                    card.state = CardLoadState::Ready(Box::new(view));
                    is_ready = true;
                } else {
                    Self::apply_data_failure(
                        card,
                        meta,
                        PluginViewError {
                            code: "invalid".to_owned(),
                            detail: None,
                        },
                    );
                }
            }
            Some(resp) => {
                Self::apply_data_failure(
                    card,
                    meta,
                    resp.error.unwrap_or(PluginViewError {
                        code: "failed".to_owned(),
                        detail: None,
                    }),
                );
            }
            None => {
                Self::apply_data_failure(
                    card,
                    meta,
                    PluginViewError {
                        code: "request_failed".to_owned(),
                        detail: result.as_ref().err().cloned(),
                    },
                );
            }
        }
        Some((matched_key, next_refresh, is_ready))
    }

    fn apply_data_failure(
        card: &mut CardCache,
        meta: Option<PendingDataMeta>,
        error: PluginViewError,
    ) {
        if let Some((table_id, rollback)) = meta.as_ref().and_then(|m| m.table_rollback.clone()) {
            if let Some(prev) = rollback {
                card.table_asks.insert(table_id, prev);
            } else {
                card.table_asks.remove(&table_id);
            }
        }
        if meta.as_ref().is_some_and(|m| m.quiet) && matches!(card.state, CardLoadState::Ready(_)) {
            card.stale = true;
            return;
        }
        card.stale = false;
        card.state = CardLoadState::Error(error);
    }

    fn apply_action_result(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
    ) -> Option<CardActionResult> {
        let matched_key = self.cards.iter().find_map(|(key, card)| {
            card.pending_action
                .as_ref()
                .is_some_and(|p| p.id == id && p.token == token)
                .then(|| key.clone())
        })?;
        let card = self.cards.get_mut(&matched_key)?;
        let pending = card.pending_action.take()?;
        let plugin_id = card.plugin_id.clone();

        let parsed = result
            .as_ref()
            .ok()
            .and_then(|v| serde_json::from_value::<WireViewsActionResponse>(v.clone()).ok())
            .filter(|r| r.action == "views.action");

        let outcome = match parsed {
            Some(resp) => Ok(resp),
            None => Err(result.as_ref().err().cloned()),
        };
        Some((
            matched_key,
            plugin_id,
            pending.label,
            pending.reset_form_key,
            outcome,
        ))
    }
}

impl Workbench {
    fn plugin_cards_state(&self, kind: CardSlotKind) -> &PluginCardsState {
        match kind {
            CardSlotKind::Overview => &self.pages.overview.plugin_cards,
            CardSlotKind::Usage => &self.pages.usage.plugin_cards,
            CardSlotKind::Inline => &self.pages.overview.inline_plugins,
        }
    }

    fn plugin_cards_state_mut(&mut self, kind: CardSlotKind) -> &mut PluginCardsState {
        match kind {
            CardSlotKind::Overview => &mut self.pages.overview.plugin_cards,
            CardSlotKind::Usage => &mut self.pages.usage.plugin_cards,
            CardSlotKind::Inline => &mut self.pages.overview.inline_plugins,
        }
    }

    fn active_card_project_path(&self) -> Option<String> {
        self.sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned)
    }

    fn surface_missing_settings(&self, plugin_id: &str) -> Vec<String> {
        self.live_market
            .views
            .surface_for(plugin_id)
            .map(|s| {
                s.missing_settings
                    .iter()
                    .map(|m| m.title.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }

    fn surface_revision_for(&self, plugin_id: &str) -> String {
        self.live_market
            .views
            .surface_for(plugin_id)
            .map(|s| s.revision.clone())
            .unwrap_or_default()
    }

    /// Navigates directly to the plugin's settings page and focuses its first missing setting.
    pub(crate) fn open_card_plugin_setup(
        &mut self,
        plugin_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first_key = self
            .live_market
            .views
            .surface_for(plugin_id)
            .and_then(|s| s.missing_settings.first())
            .map(|m| m.key.clone())
            .unwrap_or_default();
        self.open_market_plugin_setting(plugin_id.to_owned(), first_key, window, cx);
    }

    pub(crate) fn sync_plugin_cards(&mut self, kind: CardSlotKind, cx: &mut Context<Self>) {
        let entries: Vec<Entry> = self.plugin_slots(kind.slot_name()).cloned().collect();
        let live_keys: HashSet<String> = entries.iter().map(|e| e.key.clone()).collect();
        self.plugin_cards_state_mut(kind).prune_missing(&live_keys);

        if entries.is_empty() {
            return;
        }
        if !self.services_ready() {
            self.plugin_cards_state_mut(kind).clear_on_disconnect();
            return;
        }

        let zh = self.theme.zh;
        let mut to_fetch: Vec<(String, String, String, String, bool)> = Vec::new();
        for entry in entries {
            let Some(view_id) = entry.view.clone().filter(|v| !v.trim().is_empty()) else {
                continue;
            };
            let missing = self.surface_missing_settings(&entry.plugin_id);
            if !missing.is_empty() {
                if let Some(cached) = self.plugin_cards_state_mut(kind).cards.get_mut(&entry.key) {
                    cached.pending_data = None;
                    cached.pending_data_meta = None;
                    cached.refreshing = false;
                    cached.refresh_task = None;
                }
                continue;
            }
            let revision = self.surface_revision_for(&entry.plugin_id);
            let state = self.plugin_cards_state_mut(kind);
            let cached = state.cards.entry(entry.key.clone()).or_insert_with(|| {
                CardCache::new(
                    entry.plugin_id.clone(),
                    entry.id.clone(),
                    view_id.clone(),
                    zh,
                    revision.clone(),
                )
            });

            let changed_meta =
                cached.view_id != view_id || cached.locale_zh != zh || cached.revision != revision;
            if changed_meta {
                cached.plugin_id = entry.plugin_id.clone();
                cached.entry_id = entry.id.clone();
                cached.view_id = view_id.clone();
                cached.locale_zh = zh;
                cached.revision = revision;
                cached.needs_refresh = true;
            }

            let needs_fetch = cached.pending_data.is_none()
                && (cached.needs_refresh || matches!(cached.state, CardLoadState::Idle));
            if needs_fetch {
                let quiet = matches!(cached.state, CardLoadState::Ready(_));
                cached.needs_refresh = false;
                to_fetch.push((entry.key, entry.plugin_id, entry.id, view_id, quiet));
            }
        }

        for (card_key, plugin_id, entry_id, view_id, quiet) in to_fetch {
            self.request_plugin_card_data(kind, card_key, plugin_id, entry_id, view_id, quiet, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn request_plugin_card_data(
        &mut self,
        kind: CardSlotKind,
        card_key: String,
        plugin_id: String,
        entry_id: String,
        view_id: String,
        quiet: bool,
        cx: &mut Context<Self>,
    ) {
        self.request_plugin_card_data_with_rollback(
            kind, card_key, plugin_id, entry_id, view_id, quiet, None, cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn request_plugin_card_data_with_rollback(
        &mut self,
        kind: CardSlotKind,
        card_key: String,
        plugin_id: String,
        entry_id: String,
        view_id: String,
        quiet: bool,
        table_rollback: Option<(String, Option<PluginTableAsk>)>,
        cx: &mut Context<Self>,
    ) {
        if !self.services_ready() {
            return;
        }
        let id = self.active;
        let project_path = self.active_card_project_path();
        let tables = self
            .plugin_cards_state(kind)
            .cards
            .get(&card_key)
            .map(|c| c.table_asks.clone())
            .unwrap_or_default();
        let default_about = json!({
            "kind": "card",
            "entry": entry_id,
        });
        let payload = build_card_data_payload(
            &plugin_id,
            &view_id,
            default_about,
            &tables,
            project_path.as_deref(),
        );
        let (id, payload) = self.contextual_card_request(kind, &card_key, id, payload);
        if let Some(token) = self.send_service("market", id, payload, cx) {
            if let Some(card) = self.plugin_cards_state_mut(kind).cards.get_mut(&card_key) {
                card.pending_data = Some((id, token));
                card.pending_data_meta = Some(PendingDataMeta {
                    quiet,
                    table_rollback,
                });
                card.refreshing = quiet;
                if !quiet {
                    card.state = CardLoadState::Loading;
                }
            }
        } else if let Some(card) = self.plugin_cards_state_mut(kind).cards.get_mut(&card_key) {
            if let Some((table_id, rollback)) = table_rollback {
                if let Some(prev) = rollback {
                    card.table_asks.insert(table_id, prev);
                } else {
                    card.table_asks.remove(&table_id);
                }
            }
            card.pending_data = None;
            card.pending_data_meta = None;
            card.asking_table = None;
            card.refreshing = false;
            if !quiet {
                card.state = CardLoadState::Error(PluginViewError {
                    code: "request_failed".to_owned(),
                    detail: None,
                });
            }
        }
    }

    pub(super) fn trigger_plugin_card_refresh(
        &mut self,
        kind: CardSlotKind,
        entry: &Entry,
        force_loading: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(view_id) = entry.view.clone().filter(|v| !v.trim().is_empty()) else {
            return;
        };
        let zh = self.theme.zh;
        let revision = self.surface_revision_for(&entry.plugin_id);
        let quiet = {
            let state = self.plugin_cards_state_mut(kind);
            let card = state.cards.entry(entry.key.clone()).or_insert_with(|| {
                CardCache::new(
                    entry.plugin_id.clone(),
                    entry.id.clone(),
                    view_id.clone(),
                    zh,
                    revision.clone(),
                )
            });
            card.refresh_task = None;
            card.needs_refresh = false;
            !force_loading && matches!(card.state, CardLoadState::Ready(_))
        };
        self.request_plugin_card_data(
            kind,
            entry.key.clone(),
            entry.plugin_id.clone(),
            entry.id.clone(),
            view_id,
            quiet,
            cx,
        );
        cx.notify();
    }

    pub(super) fn ask_plugin_card_table(
        &mut self,
        kind: CardSlotKind,
        entry: &Entry,
        table_id: String,
        page: Option<u32>,
        sort: Option<PluginTableSort>,
        cx: &mut Context<Self>,
    ) {
        let Some(view_id) = entry.view.clone().filter(|v| !v.trim().is_empty()) else {
            return;
        };
        let prev = {
            let Some(card) = self.plugin_cards_state_mut(kind).cards.get_mut(&entry.key) else {
                return;
            };
            let prev = card.table_asks.get(&table_id).cloned();
            let next = PluginTableAsk { page, sort };
            if next.page.is_none() && next.sort.is_none() {
                card.table_asks.remove(&table_id);
            } else {
                card.table_asks.insert(table_id.clone(), next);
            }
            card.asking_table = Some(table_id.clone());
            prev
        };
        self.request_plugin_card_data_with_rollback(
            kind,
            entry.key.clone(),
            entry.plugin_id.clone(),
            entry.id.clone(),
            view_id,
            true,
            Some((table_id, prev)),
            cx,
        );
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn trigger_plugin_card_action(
        &mut self,
        kind: CardSlotKind,
        entry: Entry,
        action: PluginViewAction,
        block: Option<String>,
        row_id: Option<String>,
        values: Option<Value>,
        reset_form_key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.disabled {
            return;
        }
        if let Some(open) = action.open {
            self.open_market_view(entry.plugin_id, open.view, open.params, window, cx);
            return;
        }
        if action.destructive {
            self.plugin_cards_state_mut(kind).confirming_action = Some(ConfirmingCardAction {
                card_key: entry.key.clone(),
                entry,
                action,
                block,
                row_id,
                values,
                reset_form_key,
            });
            cx.notify();
            return;
        }
        self.send_plugin_card_action(
            kind,
            entry,
            action,
            block,
            row_id,
            values,
            reset_form_key,
            window,
            cx,
        );
    }

    pub(super) fn confirm_plugin_card_action(
        &mut self,
        kind: CardSlotKind,
        cx: &mut Context<Self>,
    ) {
        let Some(confirming) = self.plugin_cards_state_mut(kind).confirming_action.take() else {
            return;
        };
        self.execute_plugin_card_action(
            kind,
            confirming.entry,
            confirming.action,
            confirming.block,
            confirming.row_id,
            confirming.values,
            confirming.reset_form_key,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn send_plugin_card_action(
        &mut self,
        kind: CardSlotKind,
        entry: Entry,
        action: PluginViewAction,
        block: Option<String>,
        row_id: Option<String>,
        values: Option<Value>,
        reset_form_key: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.view.as_deref().is_none_or(|v| v.trim().is_empty()) {
            let about = self.plugin_card_about(kind, &entry);
            self.invoke_plugin_slot(entry, about, window, cx);
            return;
        }
        self.execute_plugin_card_action(
            kind,
            entry,
            action,
            block,
            row_id,
            values,
            reset_form_key,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_plugin_card_action(
        &mut self,
        kind: CardSlotKind,
        entry: Entry,
        action: PluginViewAction,
        block: Option<String>,
        row_id: Option<String>,
        values: Option<Value>,
        reset_form_key: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(view_id) = entry.view.clone().filter(|v| !v.trim().is_empty()) else {
            return;
        };
        if !self.services_ready() {
            self.notice(
                card_action_error_text("request_failed", &action.label, None, self.theme),
                cx,
            );
            return;
        }
        let id = self.active;
        let project_path = self.active_card_project_path();
        let about = self.plugin_card_about(kind, &entry);
        let payload = build_card_action_payload(
            &entry.plugin_id,
            &view_id,
            about,
            &action.id,
            block.as_deref(),
            row_id.as_deref(),
            values.as_ref(),
            project_path.as_deref(),
        );
        let (id, payload) = self.contextual_card_request(kind, &entry.key, id, payload);
        let busy_key = card_action_busy_key(&action.id, block.as_deref(), row_id.as_deref());
        if let Some(token) = self.send_service("market", id, payload, cx) {
            if let Some(card) = self.plugin_cards_state_mut(kind).cards.get_mut(&entry.key) {
                card.pending_action = Some(PendingCardAction {
                    id,
                    token,
                    label: action.label,
                    busy_key,
                    reset_form_key,
                });
            }
            cx.notify();
        } else {
            self.notice(
                card_action_error_text("request_failed", &action.label, None, self.theme),
                cx,
            );
        }
    }

    fn schedule_card_image_decodes(
        &mut self,
        kind: CardSlotKind,
        view: &PluginViewContent,
        cx: &mut Context<Self>,
    ) {
        let pictures = collect_view_pictures(view);
        if pictures.is_empty() {
            return;
        }
        let background = cx.background_executor().clone();
        for (hash, src) in pictures {
            let already = self
                .plugin_cards_state(kind)
                .decoded_images
                .contains_key(&hash);
            if already {
                continue;
            }
            {
                let state = self.plugin_cards_state_mut(kind);
                if state.decoded_images.len() >= MAX_DECODED_CARD_IMAGES {
                    state.decoded_images.clear();
                }
                state
                    .decoded_images
                    .insert(hash.clone(), DecodedCardImage::Pending);
            }
            let bg = background.clone();
            cx.spawn(async move |weak, cx| {
                let decoded = bg.spawn(async move { decode_card_data_image(&src) }).await;
                let _ = weak.update(cx, |this, cx| {
                    let entry = match decoded {
                        Some(image) => DecodedCardImage::Ready(image),
                        None => DecodedCardImage::Failed,
                    };
                    this.plugin_cards_state_mut(kind)
                        .decoded_images
                        .insert(hash, entry);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn hydrate_cached_card_forms(
        &mut self,
        kind: CardSlotKind,
        card_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self
            .plugin_cards_state(kind)
            .cards
            .get(card_key)
            .and_then(|c| match &c.state {
                CardLoadState::Ready(view) => Some((view.as_ref().clone(), c.view_revision)),
                _ => None,
            });
        if let Some((view, rev)) = snapshot {
            self.hydrate_card_forms(kind, card_key, &view, rev, window, cx);
        }
    }

    fn schedule_card_refresh(
        &mut self,
        kind: CardSlotKind,
        card_key: String,
        seconds: u64,
        cx: &mut Context<Self>,
    ) {
        let clamped = seconds.clamp(5, 86_400);
        let key_for_task = card_key.clone();
        let task = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(clamped))
                .await;
            weak.update(cx, |this, cx| {
                if let Some(card) = this
                    .plugin_cards_state_mut(kind)
                    .cards
                    .get_mut(&key_for_task)
                {
                    card.refresh_task = None;
                    card.needs_refresh = true;
                    cx.notify();
                }
            })
            .ok();
        });
        if let Some(card) = self.plugin_cards_state_mut(kind).cards.get_mut(&card_key) {
            card.refresh_task = Some(task);
        }
    }

    pub(crate) fn receive_plugin_cards_response(
        &mut self,
        kind: CardSlotKind,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            if let Ok(val) = result
                && let Ok(push) = serde_json::from_value::<WireViewsChangedPush>(val.clone())
                && push.event == "views.changed"
            {
                let view_ids: Option<Vec<String>> = push
                    .views
                    .map(|list| list.into_iter().map(|item| item.view).collect());
                if self
                    .plugin_cards_state_mut(kind)
                    .mark_changed(push.plugin_id.as_deref(), view_ids.as_deref())
                {
                    cx.notify();
                }
            }
            // Never swallow push broadcasts so other slots and market views also receive them.
            return false;
        }

        if let Some((card_key, next_refresh, is_ready)) = self
            .plugin_cards_state_mut(kind)
            .apply_data_result(id, token, result)
        {
            if is_ready {
                let snapshot = self
                    .plugin_cards_state(kind)
                    .cards
                    .get(&card_key)
                    .and_then(|c| match &c.state {
                        CardLoadState::Ready(view) => {
                            Some((view.as_ref().clone(), c.view_revision))
                        }
                        _ => None,
                    });
                if let Some((view, rev)) = snapshot {
                    self.hydrate_card_forms(kind, &card_key, &view, rev, window, cx);
                    self.schedule_card_image_decodes(kind, &view, cx);
                }
            }
            if let Some(secs) = next_refresh {
                self.schedule_card_refresh(kind, card_key, secs, cx);
            } else if let Some(card) = self.plugin_cards_state_mut(kind).cards.get_mut(&card_key) {
                card.refresh_task = None;
            }
            cx.notify();
            return true;
        }

        if let Some((card_key, plugin_id, label, reset_form_key, outcome)) = self
            .plugin_cards_state_mut(kind)
            .apply_action_result(id, token, result)
        {
            match outcome {
                Ok(resp) if resp.ok => {
                    if let Some(fkey) = reset_form_key {
                        let count = self
                            .plugin_cards_state_mut(kind)
                            .form_reset_counts
                            .entry(fkey)
                            .or_insert(0);
                        *count = count.saturating_add(1);
                    }
                    if let Some(msg) = resp.notice {
                        self.notice(msg, cx);
                    }
                    if let Some(open) = resp.open {
                        self.open_market_view(plugin_id, open.view, open.params, window, cx);
                        return true;
                    }
                    let refresh_target = self
                        .plugin_cards_state(kind)
                        .cards
                        .get(&card_key)
                        .map(|c| (c.plugin_id.clone(), c.entry_id.clone(), c.view_id.clone()));
                    if let Some((pid, eid, vid)) = refresh_target {
                        self.request_plugin_card_data(kind, card_key, pid, eid, vid, true, cx);
                    }
                }
                Ok(resp) => {
                    let err = resp.error.unwrap_or(PluginViewError {
                        code: "failed".to_owned(),
                        detail: None,
                    });
                    self.notice(
                        card_action_error_text(
                            &err.code,
                            &label,
                            err.detail.as_deref(),
                            self.theme,
                        ),
                        cx,
                    );
                }
                Err(detail) => {
                    self.notice(
                        card_action_error_text(
                            "request_failed",
                            &label,
                            detail.as_deref(),
                            self.theme,
                        ),
                        cx,
                    );
                }
            }
            cx.notify();
            return true;
        }

        false
    }

    pub(crate) fn sync_overview_plugin_cards(&mut self, cx: &mut Context<Self>) {
        self.sync_plugin_cards(CardSlotKind::Overview, cx);
    }

    /// Wire into `receive_market` (before `receive_market_views`) to route `overview.card`
    /// and inline slot `views.data` / `views.action` responses and observe `views.changed`.
    pub(crate) fn receive_overview_plugin_cards(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.receive_plugin_cards_response(CardSlotKind::Overview, id, token, result, window, cx)
            || self.receive_plugin_cards_response(
                CardSlotKind::Inline,
                id,
                token,
                result,
                window,
                cx,
            )
    }

    pub(crate) fn clear_overview_plugin_cards_on_disconnect(&mut self) {
        self.pages.overview.plugin_cards.clear_on_disconnect();
        self.pages.overview.inline_plugins = PluginCardsState::default();
    }

    pub(crate) fn render_plugin_card_slot(
        &self,
        kind: CardSlotKind,
        container_width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let entries: Vec<Entry> = self.plugin_slots(kind.slot_name()).cloned().collect();
        if entries.is_empty() {
            return None;
        }
        let cols = if container_width < 640.0 || entries.len() <= 1 {
            1
        } else if container_width < 980.0 || entries.len() == 2 {
            2
        } else {
            3.min(entries.len())
        };

        let mut grid = div().grid().grid_cols(cols as u16).w_full().gap(px(12.0));
        for (idx, entry) in entries.into_iter().enumerate() {
            grid = grid.child(self.render_single_plugin_card(kind, idx, entry, cx));
        }
        Some(grid)
    }

    /// Renders a standalone framed plugin card (header + scrollable interactive body),
    /// reusable across `overview.card`, `usage.card`, and inline slot surfaces.
    pub(crate) fn render_single_plugin_card(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: Entry,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let prefix = kind.id_prefix();
        let entry_icon = card_icon_name(entry.icon.as_deref());
        let missing_settings = self.surface_missing_settings(&entry.plugin_id);
        let cache = self.plugin_cards_state(kind).cards.get(&entry.key);
        let refreshing = cache.is_some_and(|c| c.refreshing || c.pending_data.is_some());
        let has_view = entry.view.as_deref().is_some_and(|v| !v.trim().is_empty());

        let open_entry_head = entry.clone();
        let open_entry_owner = entry.clone();
        let refresh_entry = entry.clone();
        let needs_setup_head = !missing_settings.is_empty();
        let needs_setup_owner = !missing_settings.is_empty();
        let owner_tip = if t.zh {
            format!("打开 {}", entry.plugin_name)
        } else {
            format!("Open {}", entry.plugin_name)
        };
        let refresh_tip = t.tr("Refresh card", "刷新卡片");

        let head = row()
            .flex_none()
            .h(px(40.0))
            .pl(px(14.0))
            .pr(px(8.0))
            .gap(px(8.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .id(SharedString::from(format!("{prefix}-head-{card_ix}")))
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if needs_setup_head {
                            this.open_card_plugin_setup(&open_entry_head.plugin_id, window, cx);
                        } else {
                            let about = this.plugin_card_about(kind, &open_entry_head);
                            this.invoke_plugin_slot(open_entry_head.clone(), about, window, cx);
                        }
                    }))
                    .child(icon(entry_icon, 15.0, t.c("text-secondary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .line_height(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(entry.title.clone()),
                    ),
            )
            .when(
                has_view && missing_settings.is_empty() && self.services_ready(),
                |r| {
                    r.child(
                        row()
                            .id(SharedString::from(format!("{prefix}-ref-{card_ix}")))
                            .flex_none()
                            .justify_center()
                            .size(px(24.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .when(refreshing, |el| el.opacity(0.45))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .tooltip(move |w, cx| Tooltip::new(refresh_tip).build(w, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.trigger_plugin_card_refresh(kind, &refresh_entry, false, cx);
                            }))
                            .child(icon(
                                "ArrowReloadHorizontalIcon",
                                12.5,
                                t.c("text-tertiary"),
                            )),
                    )
                },
            )
            .child(
                row()
                    .id(SharedString::from(format!("{prefix}-own-{card_ix}")))
                    .flex_none()
                    .max_w(px(136.0))
                    .h(px(24.0))
                    .px(px(6.0))
                    .gap(px(3.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .tooltip(move |w, cx| Tooltip::new(owner_tip.clone()).build(w, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if needs_setup_owner {
                            this.open_card_plugin_setup(&open_entry_owner.plugin_id, window, cx);
                        } else {
                            let about = this.plugin_card_about(kind, &open_entry_owner);
                            this.invoke_plugin_slot(open_entry_owner.clone(), about, window, cx);
                        }
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(t.c("text-tertiary"))
                            .child(entry.plugin_name.clone()),
                    )
                    .child(icon("ArrowUpRight01Icon", 11.0, t.c("text-tertiary"))),
            );

        surface_card(t)
            .min_w_0()
            .overflow_hidden()
            .child(head)
            .child(self.render_embedded_plugin_view_body(kind, card_ix, &entry, Some(340.0), cx))
    }

    /// Renders only the interactive embedded view body (setup gate / loading / error / ready
    /// view with forms, images, tables, actions, and inline destructive confirmation).
    /// Callable directly by `overview.card`, `usage.card`, and inline slots (`code.fence`,
    /// `file.preview`, `thread.tool-card`).
    pub(crate) fn render_embedded_plugin_view_body(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        max_height: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Div {
        let prefix = kind.id_prefix();
        let missing_settings = self.surface_missing_settings(&entry.plugin_id);
        let cache = self.plugin_cards_state(kind).cards.get(&entry.key);
        let has_view = entry.view.as_deref().is_some_and(|v| !v.trim().is_empty());

        let body = if !missing_settings.is_empty() {
            self.render_card_setup_body(kind, card_ix, entry, &missing_settings, cx)
        } else if !has_view {
            self.render_card_action_entry_body(kind, card_ix, entry, cx)
        } else {
            match cache.map(|c| &c.state) {
                Some(CardLoadState::Ready(content)) => self.render_card_content_body(
                    kind,
                    card_ix,
                    entry,
                    content,
                    cache.and_then(|c| c.busy_action_key()),
                    cx,
                ),
                Some(CardLoadState::Error(err)) => {
                    self.render_card_error_body(kind, card_ix, entry, err, cx)
                }
                Some(CardLoadState::Loading) | Some(CardLoadState::Idle) | None => {
                    self.render_card_loading_body(kind, card_ix, entry, cx)
                }
            }
        };

        let container = div()
            .id(SharedString::from(format!("{prefix}-scroll-{card_ix}")))
            .w_full()
            .min_w_0();
        let container = container.child(body);
        let content = if let Some(mh) = max_height {
            container
                .max_h(px(mh))
                .overflow_y_scrollbar()
                .into_any_element()
        } else {
            container.into_any_element()
        };
        div().w_full().min_w_0().child(content)
    }

    fn render_card_setup_body(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        missing: &[String],
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let plugin_id = entry.plugin_id.clone();
        let names = missing.join(t.tr(", ", "、"));
        col()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .child(
                row()
                    .gap(px(6.0))
                    .child(icon("Settings01Icon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Plugin needs setup", "插件待配置")),
                    ),
            )
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .line_height(px(17.0))
                    .text_color(t.c("text-secondary"))
                    .child(if t.zh {
                        format!("需要先配置：{names}")
                    } else {
                        format!("Required settings: {names}")
                    }),
            )
            .child(
                row().child(
                    action_btn(
                        SharedString::from(format!("{}-setup-{card_ix}", kind.id_prefix())),
                        Some("Settings01Icon"),
                        t.tr("Open setup", "前往配置"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_card_plugin_setup(&plugin_id, window, cx);
                    })),
                ),
            )
    }

    fn render_card_action_entry_body(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let open_entry = entry.clone();
        col()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .when_some(
                entry
                    .description
                    .as_deref()
                    .filter(|d| !d.trim().is_empty()),
                |el, desc| {
                    el.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .text_color(t.c("text-secondary"))
                            .child(desc.to_owned()),
                    )
                },
            )
            .child(
                row().child(
                    action_btn(
                        SharedString::from(format!("{}-open-{card_ix}", kind.id_prefix())),
                        Some("ArrowUpRight01Icon"),
                        t.tr("Open", "打开"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let about = this.plugin_card_about(kind, &open_entry);
                        this.invoke_plugin_slot(open_entry.clone(), about, window, cx);
                    })),
                ),
            )
    }

    fn render_card_loading_body(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        if !self.services_ready() {
            let open_entry = entry.clone();
            return col()
                .w_full()
                .p(px(14.0))
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Waiting for host connection…", "等待连接主机服务…")),
                )
                .child(
                    row().child(
                        action_btn(
                            SharedString::from(format!("{}-wait-open-{card_ix}", kind.id_prefix())),
                            Some("ArrowUpRight01Icon"),
                            t.tr("Open view", "打开视图"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let about = this.plugin_card_about(kind, &open_entry);
                                this.invoke_plugin_slot(open_entry.clone(), about, window, cx);
                            },
                        )),
                    ),
                );
        }
        col()
            .w_full()
            .min_h(px(96.0))
            .p(px(14.0))
            .gap(px(10.0))
            .child(
                div()
                    .w(relative(0.62))
                    .h(px(12.0))
                    .rounded(px(4.0))
                    .bg(t.c("bg-subtle")),
            )
            .child(
                div()
                    .w(relative(0.90))
                    .h(px(10.0))
                    .rounded(px(4.0))
                    .bg(t.c("bg-subtle")),
            )
            .child(
                div()
                    .w(relative(0.48))
                    .h(px(10.0))
                    .rounded(px(4.0))
                    .bg(t.c("bg-subtle")),
            )
    }

    fn render_card_error_body(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        err: &PluginViewError,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let retry_entry = entry.clone();
        let open_entry = entry.clone();
        col()
            .w_full()
            .p(px(14.0))
            .gap(px(8.0))
            .child(
                row()
                    .gap(px(6.0))
                    .child(icon("Alert02Icon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(card_error_title(&err.code, t)),
                    ),
            )
            .when_some(
                err.detail.as_deref().filter(|d| !d.trim().is_empty()),
                |el, detail| {
                    el.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(t.c("text-tertiary"))
                            .child(detail.to_owned()),
                    )
                },
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            SharedString::from(format!("{}-retry-{card_ix}", kind.id_prefix())),
                            Some("ArrowReloadHorizontalIcon"),
                            t.tr("Try again", "重试"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.trigger_plugin_card_refresh(kind, &retry_entry, true, cx);
                        })),
                    )
                    .child(
                        action_btn(
                            SharedString::from(format!("{}-err-open-{card_ix}", kind.id_prefix())),
                            Some("ArrowUpRight01Icon"),
                            t.tr("Open", "打开"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                let about = this.plugin_card_about(kind, &open_entry);
                                this.invoke_plugin_slot(open_entry.clone(), about, window, cx);
                            },
                        )),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn state_routes_matching_tokens_rolls_back_failed_table_asks_and_tracks_revisions() {
        let mut state = PluginCardsState::default();
        let key = "acme.metrics:overview.card:ov-summary".to_owned();
        let mut cache = CardCache::new(
            "acme.metrics".into(),
            "ov-summary".into(),
            "summary".into(),
            false,
            "r1".into(),
        );
        cache.state = CardLoadState::Loading;
        cache.pending_data = Some((0, 42));
        cache.pending_data_meta = Some(PendingDataMeta {
            quiet: false,
            table_rollback: None,
        });
        state.cards.insert(key.clone(), cache);

        // Unrelated token is ignored.
        assert!(
            state
                .apply_data_result(0, 99, &Ok(json!({ "action": "views.data", "ok": true })))
                .is_none()
        );

        // Matching views.data populates ready state, increments revision, and records fallbackViewId.
        let ok_res = Ok(json!({
            "action": "views.data",
            "pluginId": "acme.metrics",
            "viewId": "summary",
            "ok": true,
            "fallbackViewId": "plain-summary",
            "view": {
                "kind": "detail",
                "title": "Healthy",
                "refreshSeconds": 30,
                "fields": [{ "label": "Uptime", "value": "99.9%" }]
            }
        }));
        let (matched, refresh, is_ready) = state
            .apply_data_result(0, 42, &ok_res)
            .expect("matched token");
        assert_eq!(matched, key);
        assert_eq!(refresh, Some(30));
        assert!(is_ready);
        assert_eq!(state.cards[&key].view_revision, 1);
        assert_eq!(
            state.cards[&key].fallback_view_id.as_deref(),
            Some("plain-summary")
        );

        // Quiet refresh preserves view_revision so form edits are not wiped.
        {
            let card = state.cards.get_mut(&key).unwrap();
            card.pending_data = Some((0, 43));
            card.pending_data_meta = Some(PendingDataMeta {
                quiet: true,
                table_rollback: None,
            });
        }
        let (_, _, ready2) = state
            .apply_data_result(0, 43, &ok_res)
            .expect("quiet matched");
        assert!(ready2);
        assert_eq!(state.cards[&key].view_revision, 1);
        assert!(!state.cards[&key].stale);

        // Failed quiet table paging rolls back table_asks and marks card stale (keeping ready data).
        {
            let card = state.cards.get_mut(&key).unwrap();
            let prev = PluginTableAsk {
                page: Some(1),
                sort: None,
            };
            card.table_asks.insert(
                "runs".into(),
                PluginTableAsk {
                    page: Some(2),
                    sort: None,
                },
            );
            card.pending_data = Some((0, 44));
            card.pending_data_meta = Some(PendingDataMeta {
                quiet: true,
                table_rollback: Some(("runs".into(), Some(prev))),
            });
        }
        let (_, _, ready3) = state
            .apply_data_result(
                0,
                44,
                &Ok(json!({
                    "action": "views.data",
                    "pluginId": "acme.metrics",
                    "viewId": "summary",
                    "ok": false,
                    "error": { "code": "timeout" }
                })),
            )
            .expect("failed table ask matched");
        assert!(!ready3);
        assert!(state.cards[&key].stale);
        assert_eq!(state.cards[&key].table_asks["runs"].page, Some(1));
        assert!(matches!(state.cards[&key].state, CardLoadState::Ready(_)));

        // views.changed matching plugin & view marks card for refresh.
        assert!(!state.mark_changed(Some("other.plugin"), None));
        assert!(!state.mark_changed(Some("acme.metrics"), Some(&["other-view".into()])));
        assert!(state.mark_changed(Some("acme.metrics"), Some(&["summary".into()])));
        assert!(state.cards[&key].needs_refresh);

        // Disconnect clears pending requests & confirm without discarding ready content.
        state.cards.get_mut(&key).unwrap().pending_data = Some((0, 77));
        state.clear_on_disconnect();
        assert!(state.cards[&key].pending_data.is_none());
        assert!(matches!(state.cards[&key].state, CardLoadState::Ready(_)));
    }

    #[test]
    fn action_response_propagates_form_reset_key_and_pruning_clears_associated_state() {
        let mut state = PluginCardsState::default();
        let key = "acme.metrics:usage.card:budget".to_owned();
        let mut cache = CardCache::new(
            "acme.metrics".into(),
            "budget".into(),
            "budget-view".into(),
            true,
            "r1".into(),
        );
        let form_key = format!("{key}:root-form");
        cache.pending_action = Some(PendingCardAction {
            id: 1,
            token: 15,
            label: "Save budget".into(),
            busy_key: "save::".into(),
            reset_form_key: Some(form_key.clone()),
        });
        state.cards.insert(key.clone(), cache);
        state
            .forms
            .insert(form_key.clone(), CardFormState::default());
        state.form_reset_counts.insert(form_key.clone(), 1);

        let action_ok = Ok(json!({
            "action": "views.action",
            "pluginId": "acme.metrics",
            "ok": true,
            "notice": "Budget updated"
        }));
        let (matched, plugin_id, label, reset_key, outcome) = state
            .apply_action_result(1, 15, &action_ok)
            .expect("action matched");
        assert_eq!(matched, key);
        assert_eq!(plugin_id, "acme.metrics");
        assert_eq!(label, "Save budget");
        assert_eq!(reset_key.as_deref(), Some(form_key.as_str()));
        assert_eq!(outcome.unwrap().notice.as_deref(), Some("Budget updated"));

        state.prune_missing(&HashSet::new());
        assert!(state.cards.is_empty());
        assert!(state.forms.is_empty());
        assert!(state.form_reset_counts.is_empty());
    }
}
