//! Live Marketplace cross-computer module (`crate::market_live::computers`).
//! Implements Compare Computers (2..4 side-by-side), Install on Other Computers (item rail +
//! multi-host picker + skill conflicts + MCP fingerprint), and "Set up <to> like <from>"
//! with FIFO interactive ask queue (plugin permission consent, MCP per-computer keys, and
//! MCP per-computer OAuth sign-in).

mod dialogs;
mod model;
mod view;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use gpui::{AnyElement, AppContext, Context, Entity, ScrollHandle, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

use crate::Workbench;

use self::model::{
    ComputersModal, ComputersPushEvent, PendingKind, PendingRequest, RemoveConfirmTarget,
    WireComputersOverview, WireInstallOnResponse, WireItemRailResponse,
    WireMcpOAuthConnectResponse, WirePluginBatchInstallResponse, WirePluginInspectResponse,
    WireQueuedAsk, WireSetupLikePlanResponse, WireSetupLikeRunResponse, WireUpdateItemResponse,
};
use super::{market_error_label, mcp_oauth_error_label};

#[derive(Default)]
pub(crate) struct State {
    pub(crate) overview: Option<WireComputersOverview>,
    pub(crate) overview_error: Option<String>,
    pub(crate) action_error: Option<String>,
    pub(crate) only_differences: bool,
    pub(crate) only_differences_initialized: bool,
    pub(crate) custom_compare_ids: Option<Vec<Option<String>>>,
    pub(crate) add_computer_open: bool,
    pub(crate) add_computer_filter: Option<Entity<InputState>>,
    _add_filter_sub: Option<Subscription>,
    pub(crate) setup_banner_dismissed: bool,

    // Active modal/sheet and FIFO interactive ask queue.
    pub(crate) modal: Option<ComputersModal>,
    pub(crate) ask_queue: VecDeque<WireQueuedAsk>,

    // Set up like sheet state.
    pub(crate) setup_plan: Option<WireSetupLikePlanResponse>,
    pub(crate) setup_picks: BTreeSet<String>,
    pub(crate) setup_source_menu_open: bool,

    // Install on other computers (item rail) sheet state.
    pub(crate) item_rail: Option<WireItemRailResponse>,
    pub(crate) rail_picks: BTreeSet<String>,

    // Per-computer MCP keys input state.
    pub(crate) key_inputs: BTreeMap<String, Entity<InputState>>,
    pub(crate) key_validation_error: Option<String>,

    // Plugin consent multi-host checkboxes & recall acknowledgement.
    pub(crate) plugin_selected_hosts: BTreeSet<String>,
    pub(crate) plugin_accept_recall: bool,

    pub(crate) oauth_code_copied: bool,
    pub(crate) scroll: ScrollHandle,
    pending: HashMap<u32, PendingRequest>,
}

impl State {
    pub(crate) fn is_overview_loading(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p.kind, PendingKind::Overview))
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.pending
            .values()
            .any(|p| !matches!(p.kind, PendingKind::Overview | PendingKind::PluginDiscard))
    }

    pub(crate) fn is_item_busy(&self, thing_key: &str) -> bool {
        self.pending.values().any(|p| match &p.kind {
            PendingKind::InstallOn { thing_key: k }
            | PendingKind::PluginInspect { thing_key: k }
            | PendingKind::UpdateItem { thing_key: k } => k == thing_key,
            _ => false,
        })
    }

    pub(crate) fn effective_only_differences(&self) -> bool {
        if self.only_differences_initialized {
            self.only_differences
        } else {
            true
        }
    }

    pub(crate) fn host_generation(&self, host_id: Option<&str>) -> Option<u64> {
        let target = host_id?;
        self.overview.as_ref().and_then(|ov| {
            ov.computers
                .iter()
                .find(|c| c.id.as_deref() == Some(target))
                .and_then(|c| c.generation)
        })
    }

    pub(crate) fn expected_generations_json(&self, host_ids: &[Option<String>]) -> Value {
        let mut map = serde_json::Map::new();
        for host_id in host_ids {
            if let Some(id) = host_id.as_deref()
                && let Some(generation) = self.host_generation(Some(id))
            {
                map.insert(id.to_owned(), json!(generation));
            }
        }
        Value::Object(map)
    }
}

pub(super) fn host_key(host_id: Option<&str>) -> String {
    host_id.unwrap_or("__local__").to_owned()
}

pub(super) fn host_id_from_key(key: &str) -> Option<String> {
    if key == "__local__" {
        None
    } else {
        Some(key.to_owned())
    }
}

impl Workbench {
    /// Opens the Compare Computers & cross-computer Marketplace hub.
    /// Integrator sets `self.live_market.extension_panel = Some(ExtensionPanel::Computers)`.
    pub(crate) fn open_market_computers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.live_market.computers.only_differences_initialized {
            self.live_market.computers.only_differences = true;
            self.live_market.computers.only_differences_initialized = true;
        }
        self.live_market.computers.action_error = None;
        self.live_market.computers.overview_error = None;
        self.live_market.computers.add_computer_open = false;
        self.ensure_computers_filter_input(window, cx);
        self.request_computers_overview(false, cx);
        cx.notify();
    }

    /// Opens directly into the "Set up `<to>` like `<from>`" sheet.
    /// When `from_host_id` / `to_host_id` are `None`, picks the largest online gap automatically.
    pub(crate) fn open_market_computers_setup_like(
        &mut self,
        from_host_id: Option<String>,
        to_host_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_market_computers(window, cx);
        self.live_market.computers.modal = Some(ComputersModal::SetupLike);
        self.live_market.computers.setup_plan = None;
        self.live_market.computers.setup_picks.clear();
        self.live_market.computers.setup_source_menu_open = false;
        self.request_computers_setup_plan(from_host_id, to_host_id, true, cx);
        cx.notify();
    }

    /// One-click entry point from any Marketplace item page ("On your computers" / "Install on
    /// other computers"). `kind` is `"mcp"`, `"skill"`, `"plugin"`, `"workflow"`, or `"native"`.
    pub(crate) fn open_market_computers_install_item(
        &mut self,
        kind: impl Into<String>,
        id: impl Into<String>,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = kind.into();
        let id = id.into();
        self.open_market_computers(window, cx);
        self.live_market.computers.modal = Some(ComputersModal::ItemRail);
        self.live_market.computers.item_rail = None;
        self.live_market.computers.rail_picks.clear();
        self.request_computers_item_rail(kind, id, title, None, true, cx);
        cx.notify();
    }

    /// Discards staged plugin plans and cancels any active OAuth flow when leaving the page.
    pub(crate) fn close_market_computers(&mut self, cx: &mut Context<Self>) {
        self.cleanup_active_computers_modal(cx);
        self.live_market.computers.modal = None;
        self.live_market.computers.ask_queue.clear();
        self.live_market.computers.add_computer_open = false;
        self.live_market.computers.setup_source_menu_open = false;
        self.live_market.computers.action_error = None;
        cx.notify();
    }

    fn ensure_computers_filter_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_market.computers.add_computer_filter.is_some() {
            return;
        }
        let placeholder = self
            .theme
            .tr("Find a computer by name", "按名字找电脑")
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |_this, _ent, ev: &InputEvent, _win, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        self.live_market.computers.add_computer_filter = Some(input);
        self.live_market.computers._add_filter_sub = Some(sub);
    }

    pub(super) fn cleanup_active_computers_modal(&mut self, cx: &mut Context<Self>) {
        let current = self.live_market.computers.modal.clone();
        match current {
            Some(ComputersModal::PluginConsent(inspected)) => {
                if let Some(handle) = inspected.handle {
                    self.request_computers_plugin_discard(Some(handle), cx);
                }
            }
            Some(ComputersModal::McpOAuth {
                ask,
                oauth: Some(oauth),
                ..
            }) if matches!(oauth.phase.as_str(), "starting" | "waiting") => {
                self.request_computers_oauth_cancel(ask.host_id, ask.item_id, cx);
            }
            _ => {}
        }
    }

    pub(super) fn dismiss_computers_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cleanup_active_computers_modal(cx);
        self.live_market.computers.modal = None;
        self.live_market.computers.key_inputs.clear();
        self.live_market.computers.key_validation_error = None;
        self.live_market.computers.plugin_selected_hosts.clear();
        self.live_market.computers.plugin_accept_recall = false;
        self.live_market.computers.oauth_code_copied = false;
        self.advance_computers_ask_queue(window, cx);
        cx.notify();
    }

    fn send_computers_request(
        &mut self,
        kind: PendingKind,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        let row_id = self.active;
        if let Some(token) = self.send_service("market", row_id, payload, cx) {
            self.live_market
                .computers
                .pending
                .insert(token, PendingRequest { row_id, kind });
        }
    }

    pub(super) fn request_computers_overview(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let only_differences = self.live_market.computers.effective_only_differences();
        let mut payload = json!({
            "action": "computers.overview",
            "refresh": refresh,
            "onlyDifferences": only_differences,
        });
        if let Some(ids) = &self.live_market.computers.custom_compare_ids {
            payload["compareIds"] = json!(ids);
        }
        self.send_computers_request(PendingKind::Overview, payload, cx);
    }

    pub(super) fn request_computers_item_rail(
        &mut self,
        kind: String,
        id: String,
        title: Option<String>,
        listing_id: Option<String>,
        refresh: bool,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "computers.itemRail",
            "kind": kind,
            "id": id,
            "refresh": refresh,
        });
        if let Some(t) = title {
            payload["title"] = json!(t);
        }
        if let Some(lid) = listing_id {
            payload["listingId"] = json!(lid);
        }
        self.send_computers_request(PendingKind::ItemRail, payload, cx);
    }

    pub(super) fn request_computers_install_on(
        &mut self,
        thing_key: String,
        host_ids: Vec<Option<String>>,
        values: Option<BTreeMap<String, String>>,
        cx: &mut Context<Self>,
    ) {
        let expected_gens = self
            .live_market
            .computers
            .expected_generations_json(&host_ids);
        let mut payload = json!({
            "action": "computers.installOn",
            "thingKey": thing_key,
            "hostIds": host_ids,
            "expectedGenerations": expected_gens,
        });
        if let Some(vals) = values {
            payload["values"] = json!(vals);
        }
        self.send_computers_request(PendingKind::InstallOn { thing_key }, payload, cx);
    }

    pub(super) fn request_computers_install_item_descriptor(
        &mut self,
        kind: String,
        id: String,
        title: String,
        host_ids: Vec<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let expected_gens = self
            .live_market
            .computers
            .expected_generations_json(&host_ids);
        let thing_key = format!("{kind}:{id}");
        let payload = json!({
            "action": "computers.installOn",
            "item": {
                "kind": kind,
                "id": id,
                "title": title,
            },
            "hostIds": host_ids,
            "expectedGenerations": expected_gens,
        });
        self.send_computers_request(PendingKind::InstallOn { thing_key }, payload, cx);
    }

    pub(super) fn request_computers_setup_plan(
        &mut self,
        from_host_id: Option<String>,
        to_host_id: Option<String>,
        refresh: bool,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "computers.setupLikePlan",
            "refresh": refresh,
        });
        if from_host_id.is_some() || to_host_id.is_some() {
            payload["fromHostId"] = json!(from_host_id);
            payload["toHostId"] = json!(to_host_id);
        }
        self.send_computers_request(PendingKind::SetupLikePlan, payload, cx);
    }

    pub(super) fn request_computers_setup_run(
        &mut self,
        from_host_id: Option<String>,
        to_host_id: Option<String>,
        to_generation: Option<u64>,
        keys: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "computers.setupLikeRun",
            "fromHostId": from_host_id,
            "toHostId": to_host_id,
            "keys": keys,
        });
        if let Some(host_gen) = to_generation {
            payload["toGeneration"] = json!(host_gen);
        }
        self.send_computers_request(PendingKind::SetupLikeRun, payload, cx);
    }

    pub(super) fn request_computers_plugin_inspect(
        &mut self,
        host_id: Option<String>,
        thing_key: String,
        source: Option<Value>,
        expected_generation: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "computers.pluginInspect",
            "hostId": host_id,
            "thingKey": thing_key,
        });
        if let Some(src) = source {
            payload["source"] = src;
        }
        if let Some(host_gen) = expected_generation {
            payload["expectedGeneration"] = json!(host_gen);
        }
        self.send_computers_request(PendingKind::PluginInspect { thing_key }, payload, cx);
    }

    pub(super) fn request_computers_plugin_install(
        &mut self,
        handle: String,
        host_ids: Vec<Option<String>>,
        accept_recall: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let expected_gens = self
            .live_market
            .computers
            .expected_generations_json(&host_ids);
        let mut payload = json!({
            "action": "computers.pluginInstall",
            "handle": handle,
            "hostIds": host_ids,
            "expectedGenerations": expected_gens,
            "includeRequired": true,
        });
        if let Some(recall) = accept_recall {
            payload["acceptRecall"] = json!(recall);
        }
        self.send_computers_request(PendingKind::PluginInstall, payload, cx);
    }

    pub(super) fn request_computers_plugin_discard(
        &mut self,
        handle: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({ "action": "computers.pluginDiscard" });
        if let Some(h) = handle {
            payload["handle"] = json!(h);
        }
        self.send_computers_request(PendingKind::PluginDiscard, payload, cx);
    }

    pub(super) fn request_computers_oauth_connect(
        &mut self,
        host_id: Option<String>,
        server_id: String,
        thing_key: Option<String>,
        listing_id: Option<String>,
        expected_generation: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "computers.mcpOAuthConnect",
            "hostId": host_id,
            "serverId": server_id,
        });
        if let Some(tk) = thing_key {
            payload["thingKey"] = json!(tk);
        }
        if let Some(lid) = listing_id {
            payload["listingId"] = json!(lid);
        }
        if let Some(host_gen) = expected_generation {
            payload["expectedGeneration"] = json!(host_gen);
        }
        self.send_computers_request(
            PendingKind::McpOAuthConnect { host_id, server_id },
            payload,
            cx,
        );
    }

    pub(super) fn request_computers_oauth_reopen(
        &mut self,
        host_id: Option<String>,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        self.send_computers_request(
            PendingKind::McpOAuthReopen,
            json!({
                "action": "computers.mcpOAuthReopen",
                "hostId": host_id,
                "serverId": server_id,
            }),
            cx,
        );
    }

    pub(super) fn request_computers_oauth_cancel(
        &mut self,
        host_id: Option<String>,
        server_id: String,
        cx: &mut Context<Self>,
    ) {
        self.send_computers_request(
            PendingKind::McpOAuthCancel,
            json!({
                "action": "computers.mcpOAuthCancel",
                "hostId": host_id,
                "serverId": server_id,
            }),
            cx,
        );
    }

    pub(super) fn request_computers_update_item(
        &mut self,
        host_id: Option<String>,
        thing_key: String,
        cx: &mut Context<Self>,
    ) {
        let generation = self
            .live_market
            .computers
            .host_generation(host_id.as_deref());
        let mut payload = json!({
            "action": "computers.updateItem",
            "hostId": host_id,
            "thingKey": thing_key,
        });
        if let Some(host_gen) = generation {
            payload["expectedGeneration"] = json!(host_gen);
        }
        self.send_computers_request(PendingKind::UpdateItem { thing_key }, payload, cx);
    }

    pub(super) fn request_computers_remove_item(
        &mut self,
        target: &RemoveConfirmTarget,
        cx: &mut Context<Self>,
    ) {
        let mut payload = json!({
            "action": "computers.removeItem",
            "hostId": target.host_id,
            "thingKey": target.thing_key,
            "confirm": true,
        });
        if let Some(host_gen) = target.host_generation {
            payload["expectedGeneration"] = json!(host_gen);
        }
        self.send_computers_request(PendingKind::RemoveItem, payload, cx);
    }

    pub(super) fn request_computers_retry_attention(
        &mut self,
        host_id: Option<String>,
        thing_key: String,
        cx: &mut Context<Self>,
    ) {
        let generation = self
            .live_market
            .computers
            .host_generation(host_id.as_deref());
        let mut payload = json!({
            "action": "computers.retryAttention",
            "hostId": host_id,
            "thingKey": thing_key,
        });
        if let Some(host_gen) = generation {
            payload["expectedGeneration"] = json!(host_gen);
        }
        self.send_computers_request(PendingKind::RetryAttention, payload, cx);
    }

    pub(super) fn request_computers_dismiss_failure(
        &mut self,
        host_id: Option<String>,
        thing_key: String,
        cx: &mut Context<Self>,
    ) {
        self.send_computers_request(
            PendingKind::DismissFailure,
            json!({
                "action": "computers.dismissFailure",
                "hostId": host_id,
                "thingKey": thing_key,
            }),
            cx,
        );
    }

    pub(super) fn advance_computers_ask_queue(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_market.computers.modal.is_some() {
            return;
        }
        let Some(ask) = self.live_market.computers.ask_queue.pop_front() else {
            return;
        };
        match ask.ask_kind.as_str() {
            "plugin-consent" => {
                self.request_computers_plugin_inspect(
                    ask.host_id.clone(),
                    ask.thing_key.clone(),
                    ask.plugin_source.clone(),
                    ask.host_generation,
                    cx,
                );
            }
            "mcp-keys" => {
                self.live_market.computers.key_inputs.clear();
                self.live_market.computers.key_validation_error = None;
                for input in &ask.inputs {
                    let placeholder = input.label.clone();
                    let secret = input.secret;
                    let ent = cx.new(|cx| {
                        let st = InputState::new(window, cx).placeholder(placeholder);
                        if secret { st.masked(true) } else { st }
                    });
                    self.live_market
                        .computers
                        .key_inputs
                        .insert(input.name.clone(), ent);
                }
                self.live_market.computers.modal = Some(ComputersModal::McpKeys(ask));
            }
            "mcp-oauth" => {
                self.live_market.computers.oauth_code_copied = false;
                let host_id = ask.host_id.clone();
                let server_id = ask.item_id.clone();
                let tk = Some(ask.thing_key.clone());
                let lid = ask.listing_id.clone();
                let host_gen = ask.host_generation;
                self.live_market.computers.modal = Some(ComputersModal::McpOAuth {
                    ask,
                    oauth: None,
                    error: None,
                });
                self.request_computers_oauth_connect(host_id, server_id, tk, lid, host_gen, cx);
            }
            _ => {}
        }
    }

    /// Consumes responses for tokens pending in `self.live_market.computers` and `computers.*`
    /// push events (`token == 0`). Returns `false` for all other tokens/events.
    pub(crate) fn receive_market_computers(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            let Ok(value) = result else {
                return false;
            };
            let is_computers_event = value
                .get("event")
                .and_then(Value::as_str)
                .is_some_and(|e| e.starts_with("computers."));
            if !is_computers_event {
                return false;
            }
            if id != 0 {
                return true;
            }
            if let Ok(event) = serde_json::from_value::<ComputersPushEvent>(value.clone()) {
                match event {
                    ComputersPushEvent::Changed { .. } => {
                        if self.live_market.computers.overview.is_some() {
                            self.request_computers_overview(false, cx);
                        }
                    }
                    ComputersPushEvent::OAuth {
                        host_id,
                        server_id,
                        connection_state,
                        oauth,
                        removed_fresh,
                    } => {
                        let connected =
                            connection_state.as_deref() == Some("connected") && oauth.is_none();
                        let matches_modal = matches!(
                            &self.live_market.computers.modal,
                            Some(ComputersModal::McpOAuth { ask, .. })
                                if ask.host_id == host_id && ask.item_id == server_id
                        );
                        if matches_modal {
                            if connected {
                                let name = match &self.live_market.computers.modal {
                                    Some(ComputersModal::McpOAuth { ask, .. }) => {
                                        format!("{} ({})", ask.name, ask.host_name)
                                    }
                                    _ => server_id.clone(),
                                };
                                let msg = if self.theme.zh {
                                    format!("已完成 {name} 的登录授权。")
                                } else {
                                    format!("Signed in to {name}.")
                                };
                                self.notice(msg, cx);
                                self.live_market.computers.modal = None;
                                self.advance_computers_ask_queue(window, cx);
                                self.request_computers_overview(false, cx);
                            } else if let Some(ComputersModal::McpOAuth {
                                oauth: slot,
                                error,
                                ..
                            }) = &mut self.live_market.computers.modal
                            {
                                *slot = oauth.clone();
                                if let Some(code) =
                                    oauth.as_ref().and_then(|o| o.error_code.as_deref())
                                {
                                    *error =
                                        Some(mcp_oauth_error_label(code, self.theme).to_owned());
                                } else if removed_fresh {
                                    *error = Some(
                                        self.theme
                                            .tr(
                                                "Sign-in did not finish; changes were rolled back.",
                                                "登录未完成，已自动回滚未完成的安装。",
                                            )
                                            .to_owned(),
                                    );
                                }
                            }
                        } else if connected {
                            self.request_computers_overview(false, cx);
                        }
                    }
                }
            }
            cx.notify();
            return true;
        }

        let Some(pending) = self.live_market.computers.pending.remove(&token) else {
            return false;
        };
        if pending.row_id != id {
            return true;
        }

        match pending.kind {
            PendingKind::Overview => match result {
                Ok(value) => match serde_json::from_value::<WireComputersOverview>(value.clone()) {
                    Ok(ov) => {
                        self.live_market.computers.only_differences = ov.only_differences;
                        self.live_market.computers.only_differences_initialized = true;
                        self.live_market.computers.overview = Some(ov);
                        self.live_market.computers.overview_error = None;
                    }
                    Err(_) => {
                        self.live_market.computers.overview_error = Some(
                            self.theme
                                .tr(
                                    "Could not parse cross-computer state.",
                                    "无法解析跨电脑状态。",
                                )
                                .to_owned(),
                        );
                    }
                },
                Err(code) => {
                    self.live_market.computers.overview_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
            PendingKind::ItemRail => match result {
                Ok(value) => match serde_json::from_value::<WireItemRailResponse>(value.clone()) {
                    Ok(rail) => {
                        self.live_market.computers.rail_picks.clear();
                        for picked in &rail.default_picked {
                            self.live_market
                                .computers
                                .rail_picks
                                .insert(host_key(picked.as_deref()));
                        }
                        self.live_market.computers.item_rail = Some(rail);
                        self.live_market.computers.action_error = None;
                    }
                    Err(_) => {
                        self.live_market.computers.action_error = Some(
                            self.theme
                                .tr("Could not read computer list.", "无法读取电脑列表。")
                                .to_owned(),
                        );
                    }
                },
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
            PendingKind::InstallOn { .. } => match result {
                Ok(value) => match serde_json::from_value::<WireInstallOnResponse>(value.clone()) {
                    Ok(resp) => {
                        self.live_market.computers.action_error = None;
                        if !resp.queued_asks.is_empty() {
                            for ask in resp.queued_asks {
                                self.live_market.computers.ask_queue.push_back(ask);
                            }
                            if matches!(
                                self.live_market.computers.modal,
                                Some(ComputersModal::ItemRail)
                            ) {
                                self.live_market.computers.modal = None;
                            }
                            self.advance_computers_ask_queue(window, cx);
                        } else {
                            let ok_count = resp.results.iter().filter(|r| r.ok).count();
                            let fail_count = resp.results.iter().filter(|r| !r.ok).count();
                            if matches!(
                                self.live_market.computers.modal,
                                Some(ComputersModal::McpKeys(_))
                            ) && fail_count == 0
                            {
                                self.live_market.computers.modal = None;
                                self.live_market.computers.key_inputs.clear();
                                self.advance_computers_ask_queue(window, cx);
                            }
                            let msg = if fail_count == 0 {
                                if self.theme.zh {
                                    format!("已在 {ok_count} 台电脑上安装就绪。")
                                } else {
                                    format!("Ready on {ok_count} computer(s).")
                                }
                            } else if ok_count > 0 {
                                if self.theme.zh {
                                    format!("已在 {ok_count} 台电脑上安装，{fail_count} 台失败。")
                                } else {
                                    format!("Ready on {ok_count}; {fail_count} failed.")
                                }
                            } else {
                                self.theme
                                    .tr(
                                        "Could not install on selected computers.",
                                        "无法安装到所选电脑。",
                                    )
                                    .to_owned()
                            };
                            self.notice(msg, cx);
                            self.request_computers_overview(false, cx);
                            if matches!(
                                self.live_market.computers.modal,
                                Some(ComputersModal::ItemRail)
                            ) && let Some(rail) = self.live_market.computers.item_rail.clone()
                            {
                                let kind = match rail.kind.as_str() {
                                    "skills" => "skill",
                                    "workflows" => "workflow",
                                    "plugins" => "plugin",
                                    other => other,
                                };
                                self.request_computers_item_rail(
                                    kind.to_owned(),
                                    rail.id,
                                    Some(rail.title),
                                    None,
                                    false,
                                    cx,
                                );
                            }
                        }
                    }
                    Err(_) => {
                        self.live_market.computers.action_error = Some(
                            self.theme
                                .tr(
                                    "Install returned unexpected payload.",
                                    "安装返回了意外的数据。",
                                )
                                .to_owned(),
                        );
                    }
                },
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
            PendingKind::SetupLikePlan => match result {
                Ok(value) => {
                    match serde_json::from_value::<WireSetupLikePlanResponse>(value.clone()) {
                        Ok(plan) => {
                            self.live_market.computers.setup_picks =
                                plan.default_picks.iter().cloned().collect();
                            self.live_market.computers.setup_plan = Some(plan);
                            self.live_market.computers.action_error = None;
                        }
                        Err(_) => {
                            self.live_market.computers.action_error = Some(
                                self.theme
                                    .tr("Could not build setup plan.", "无法生成同步计划。")
                                    .to_owned(),
                            );
                        }
                    }
                }
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
            PendingKind::SetupLikeRun => match result {
                Ok(value) => {
                    match serde_json::from_value::<WireSetupLikeRunResponse>(value.clone()) {
                        Ok(run) => {
                            self.live_market.computers.modal = None;
                            self.live_market.computers.action_error = None;
                            for ask in run.queued_asks {
                                self.live_market.computers.ask_queue.push_back(ask);
                            }
                            let msg = if run.asks == 0 && run.failed == 0 {
                                if self.theme.zh {
                                    format!("{} 又多了 {} 项。", run.to_name, run.done)
                                } else {
                                    format!("{} now has {} more item(s).", run.to_name, run.done)
                                }
                            } else if self.theme.zh {
                                format!(
                                    "{}：已安装 {} 项，{} 项等你处理，{} 项失败。",
                                    run.to_name, run.done, run.asks, run.failed
                                )
                            } else {
                                format!(
                                    "{}: {} installed, {} waiting for you, {} failed.",
                                    run.to_name, run.done, run.asks, run.failed
                                )
                            };
                            self.notice(msg, cx);
                            self.request_computers_overview(false, cx);
                            self.advance_computers_ask_queue(window, cx);
                        }
                        Err(_) => {
                            self.live_market.computers.action_error = Some(
                                self.theme
                                    .tr(
                                        "Setup run returned unexpected payload.",
                                        "同步返回了意外的数据。",
                                    )
                                    .to_owned(),
                            );
                        }
                    }
                }
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
            PendingKind::PluginInspect { .. } => match result {
                Ok(value) => {
                    match serde_json::from_value::<WirePluginInspectResponse>(value.clone()) {
                        Ok(inspected) => {
                            self.live_market.computers.plugin_selected_hosts.clear();
                            self.live_market
                                .computers
                                .plugin_selected_hosts
                                .insert(host_key(inspected.host_id.as_deref()));
                            self.live_market.computers.plugin_accept_recall = false;
                            self.live_market.computers.action_error = None;
                            self.live_market.computers.modal =
                                Some(ComputersModal::PluginConsent(inspected));
                        }
                        Err(_) => {
                            self.live_market.computers.action_error = Some(
                                self.theme
                                    .tr(
                                        "Could not parse plugin inspection preview.",
                                        "无法解析插件权限预览。",
                                    )
                                    .to_owned(),
                            );
                            self.advance_computers_ask_queue(window, cx);
                        }
                    }
                }
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                    self.advance_computers_ask_queue(window, cx);
                }
            },
            PendingKind::PluginInstall => match result {
                Ok(value) => {
                    match serde_json::from_value::<WirePluginBatchInstallResponse>(value.clone()) {
                        Ok(resp) => {
                            let ok_count = resp.results.iter().filter(|r| r.ok).count();
                            let pkg_changed = resp
                                .results
                                .iter()
                                .any(|r| r.reason.as_deref() == Some("package_changed"));
                            if resp.should_close {
                                self.live_market.computers.modal = None;
                                self.live_market.computers.plugin_selected_hosts.clear();
                                self.live_market.computers.plugin_accept_recall = false;
                                self.advance_computers_ask_queue(window, cx);
                            }
                            if pkg_changed {
                                self.notice(
                                    self.theme.tr(
                                        "Another computer's copy asks for different permissions, so it wasn't installed there.",
                                        "另一台电脑上的版本需要的权限不同，因此未安装到那台电脑。",
                                    ),
                                    cx,
                                );
                            } else if ok_count > 0 {
                                let msg = if self.theme.zh {
                                    format!("插件已在 {ok_count} 台电脑上安装就绪。")
                                } else {
                                    format!("Plugin installed on {ok_count} computer(s).")
                                };
                                self.notice(msg, cx);
                            } else {
                                self.live_market.computers.action_error = Some(
                                    self.theme
                                        .tr(
                                            "Plugin install failed on all selected computers.",
                                            "所选电脑上的插件安装均未成功。",
                                        )
                                        .to_owned(),
                                );
                            }
                            self.request_computers_overview(false, cx);
                        }
                        Err(_) => {
                            self.live_market.computers.action_error = Some(
                                self.theme
                                    .tr(
                                        "Plugin install returned unexpected payload.",
                                        "插件安装返回了意外的数据。",
                                    )
                                    .to_owned(),
                            );
                        }
                    }
                }
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
            PendingKind::PluginDiscard => {}
            PendingKind::McpOAuthConnect { host_id, server_id } => match result {
                Ok(value) => {
                    match serde_json::from_value::<WireMcpOAuthConnectResponse>(value.clone()) {
                        Ok(resp) => {
                            if let Some(ComputersModal::McpOAuth { ask, oauth, error }) =
                                &mut self.live_market.computers.modal
                                && ask.host_id == host_id
                                && ask.item_id == server_id
                            {
                                *oauth = resp.oauth;
                                *error = None;
                            }
                        }
                        Err(_) => {
                            if let Some(ComputersModal::McpOAuth { error, .. }) =
                                &mut self.live_market.computers.modal
                            {
                                *error = Some(
                                    self.theme
                                        .tr("Could not start sign-in.", "无法开始登录授权。")
                                        .to_owned(),
                                );
                            }
                        }
                    }
                }
                Err(code) => {
                    if let Some(ComputersModal::McpOAuth { error, .. }) =
                        &mut self.live_market.computers.modal
                    {
                        *error = Some(mcp_oauth_error_label(code, self.theme).to_owned());
                    } else {
                        self.live_market.computers.action_error =
                            Some(market_error_label(code, self.theme).to_owned());
                    }
                }
            },
            PendingKind::McpOAuthReopen | PendingKind::McpOAuthCancel => {
                if let Err(code) = result {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            }
            PendingKind::UpdateItem { .. } => match result {
                Ok(value) => {
                    match serde_json::from_value::<WireUpdateItemResponse>(value.clone()) {
                        Ok(resp) => {
                            let msg = match resp.outcome.as_str() {
                                "updated" => self.theme.tr("Updated.", "已更新。"),
                                "deferred" => self.theme.tr(
                                    "Update deferred until active sessions finish.",
                                    "已延后更新，待活跃会话结束后生效。",
                                ),
                                _ => self.theme.tr(
                                    "This update requires review on its item page.",
                                    "此更新需要在对应详情页审核后应用。",
                                ),
                            };
                            self.notice(msg, cx);
                            self.request_computers_overview(false, cx);
                        }
                        Err(_) => {
                            self.live_market.computers.action_error =
                                Some(market_error_label("invalid_response", self.theme).to_owned());
                        }
                    }
                }
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
            PendingKind::RemoveItem => match result {
                Ok(_) => {
                    self.live_market.computers.modal = None;
                    self.live_market.computers.action_error = None;
                    self.notice(self.theme.tr("Removed.", "已移除。"), cx);
                    self.request_computers_overview(false, cx);
                }
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
            PendingKind::RetryAttention | PendingKind::DismissFailure => match result {
                Ok(_) => {
                    self.live_market.computers.action_error = None;
                    self.request_computers_overview(false, cx);
                }
                Err(code) => {
                    self.live_market.computers.action_error =
                        Some(market_error_label(code, self.theme).to_owned());
                }
            },
        }

        cx.notify();
        true
    }

    /// Renders the Compare Computers view and any active cross-computer modal/sheet.
    pub(crate) fn render_market_computers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.live_market.computers.overview.is_none()
            && self.live_market.computers.overview_error.is_none()
            && !self.live_market.computers.is_overview_loading()
        {
            self.request_computers_overview(false, cx);
        }
        self.render_computers_root(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_key_round_trips_local_and_remote() {
        assert_eq!(host_key(None), "__local__");
        assert_eq!(host_id_from_key("__local__"), None);
        assert_eq!(host_key(Some("mac-work")), "mac-work");
        assert_eq!(host_id_from_key("mac-work").as_deref(), Some("mac-work"));
    }

    #[test]
    fn default_state_has_only_differences_enabled() {
        let state = State::default();
        assert!(state.effective_only_differences());
        assert!(!state.is_overview_loading());
        assert!(!state.is_busy());
    }

    #[test]
    fn parses_overview_and_push_events() {
        let raw = json!({
            "action": "computers.overview",
            "chosenHostId": null,
            "computers": [
                {
                    "id": null,
                    "name": "My MacBook",
                    "platform": "darwin",
                    "thisComputer": true,
                    "online": true,
                    "connecting": false,
                    "desktop": true,
                    "owned": true,
                    "via": "local",
                    "generation": null,
                    "cachedOnly": false
                },
                {
                    "id": "mac-work",
                    "name": "Work Studio",
                    "platform": "darwin",
                    "thisComputer": false,
                    "online": true,
                    "connecting": false,
                    "desktop": true,
                    "owned": true,
                    "via": "direct",
                    "generation": 4,
                    "cachedOnly": false
                }
            ],
            "defaultCompareIds": [null, "mac-work"],
            "selectedCompareIds": [null, "mac-work"],
            "onlyDifferences": true,
            "matrix": [],
            "shownCount": 0,
            "hiddenCount": 2,
            "totalThings": 2,
            "updateCount": 0,
            "needsYou": [],
            "setupGap": {
                "from": null,
                "fromName": "My MacBook",
                "to": "mac-work",
                "toName": "Work Studio",
                "missingCount": 3
            },
            "onOtherComputers": [],
            "failures": []
        });
        let parsed: WireComputersOverview = serde_json::from_value(raw).expect("valid overview");
        assert_eq!(parsed.computers.len(), 2);
        assert_eq!(parsed.computers[1].generation, Some(4));
        assert_eq!(parsed.setup_gap.as_ref().map(|g| g.missing_count), Some(3));

        let push: ComputersPushEvent = serde_json::from_value(json!({
            "event": "computers.oauth",
            "hostId": "mac-work",
            "serverId": "io.github.github/github-mcp-server",
            "connectionState": "connected",
            "oauth": null,
            "removedFresh": false
        }))
        .expect("valid oauth push");
        match push {
            ComputersPushEvent::OAuth {
                host_id,
                server_id,
                connection_state,
                ..
            } => {
                assert_eq!(host_id.as_deref(), Some("mac-work"));
                assert_eq!(server_id, "io.github.github/github-mcp-server");
                assert_eq!(connection_state.as_deref(), Some("connected"));
            }
            _ => panic!("expected oauth push"),
        }
    }
}
