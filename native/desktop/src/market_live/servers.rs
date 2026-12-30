//! Live Marketplace MCP servers module (`crate::market_live::servers`).
//! Owns official catalog & Kettu community server detail/install/update, installed server
//! management (agents, tools, run settings, projects, endpoint, encrypted keys, OAuth,
//! uninstall), runtime diagnostics (instances + stop, reconnect, recent calls, stderr logs),
//! and terminal/external-app MCP takeover with upstream confirmation plans.

mod bundle;
mod dialogs;
mod model;
mod render;
mod terminal;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gpui::{AnyElement, AppContext, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

use crate::Workbench;

use self::model::{
    ActivePanel, ActiveTarget, BundlePlan, BundlePrepareResponse, CallRange, CheckUpdateResponse,
    CommunityServerDetail, DetectSignInResponse, OAuthReopenResponse, PendingKind, PendingRequest,
    ServerCallRow, ServerCallsResponse, ServerDetail, ServerLogEntry, ServerLogsResponse,
    ServerPushEvent, TerminalBackupsResponse, TerminalDriftResponse, TerminalListResponse,
    TerminalModal, TerminalOffPlan, TerminalPlan, TerminalRow, ToolFilter,
};
use super::{market_error_label, now_unix_ms};

#[derive(Default)]
pub(crate) struct State {
    pub(crate) target: Option<ActiveTarget>,
    pub(crate) detail: Option<ServerDetail>,
    pub(crate) community: Option<CommunityServerDetail>,
    pub(crate) error: Option<String>,
    pub(crate) action_error: Option<String>,
    pub(crate) update_notice: Option<String>,

    pub(crate) active_panel: Option<ActivePanel>,
    pub(crate) show_all_tools: bool,
    pub(crate) tool_filter: ToolFilter,
    pub(crate) tool_search: Option<Entity<InputState>>,
    _tool_search_sub: Option<Subscription>,
    pub(crate) diff_selected: BTreeSet<String>,

    // Install & Keys form state (`InputState` per declared input name).
    pub(crate) install_agents_all: bool,
    pub(crate) install_agents_selected: BTreeSet<String>,
    pub(crate) key_inputs: BTreeMap<String, Entity<InputState>>,
    pub(crate) key_cleared: BTreeSet<String>,
    pub(crate) form_validation_error: Option<String>,

    // Staged `.mcpb` bundle install/update form state.
    pub(crate) bundle_plan: Option<BundlePlan>,
    pub(crate) bundle_inputs: BTreeMap<String, Entity<InputState>>,
    pub(crate) bundle_list_inputs: BTreeMap<String, Vec<Entity<InputState>>>,
    pub(crate) bundle_bool_values: BTreeMap<String, bool>,
    pub(crate) bundle_error: Option<String>,

    // Endpoint editor inputs.
    pub(crate) endpoint_input: Option<Entity<InputState>>,
    pub(crate) header_inputs: Vec<(Entity<InputState>, Entity<InputState>)>,
    pub(crate) endpoint_loaded_for: Option<String>,

    // Calls diagnostics state.
    pub(crate) calls: Vec<ServerCallRow>,
    pub(crate) calls_loaded: bool,
    pub(crate) calls_error: Option<String>,
    pub(crate) calls_failed_only: bool,
    pub(crate) calls_range: CallRange,
    pub(crate) calls_search: Option<Entity<InputState>>,
    pub(crate) expanded_call: Option<usize>,

    // Logs diagnostics state.
    pub(crate) logs: Vec<ServerLogEntry>,
    pub(crate) logs_loaded: bool,
    pub(crate) logs_error: Option<String>,
    pub(crate) selected_log_index: usize,

    // Terminal & external apps takeover state.
    pub(crate) terminal_rows: Vec<TerminalRow>,
    pub(crate) terminal_loaded: bool,
    pub(crate) terminal_error: Option<String>,
    pub(crate) terminal_modal: Option<TerminalModal>,

    pub(crate) oauth_code_copied: Option<String>,
    pending: HashMap<u32, PendingRequest>,
}

impl State {
    pub(crate) fn is_open(&self) -> bool {
        self.target.is_some()
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.pending.values().any(|p| {
            matches!(
                p.kind,
                PendingKind::Detail
                    | PendingKind::Community
                    | PendingKind::TerminalList
                    | PendingKind::BundlePrepare
            )
        })
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.pending.values().any(|p| {
            !matches!(
                p.kind,
                PendingKind::Detail
                    | PendingKind::Community
                    | PendingKind::Calls
                    | PendingKind::Logs
                    | PendingKind::TerminalList
                    | PendingKind::BundleCancel
            )
        })
    }

    pub(crate) fn is_calls_loading(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p.kind, PendingKind::Calls))
    }

    pub(crate) fn is_logs_loading(&self) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p.kind, PendingKind::Logs))
    }

    pub(crate) fn active_server_detail(&self) -> Option<&ServerDetail> {
        if let Some(detail) = self.detail.as_ref() {
            return Some(detail);
        }
        self.community
            .as_ref()
            .and_then(|c| c.server_detail.as_deref())
    }

    pub(crate) fn active_server_id(&self) -> Option<&str> {
        self.active_server_detail()
            .map(|d| d.server_id.as_str())
            .or_else(|| match self.target.as_ref()? {
                ActiveTarget::Server(id) => Some(id.as_str()),
                _ => None,
            })
    }

    pub(crate) fn clear_bundle_state(&mut self) {
        self.bundle_plan = None;
        self.bundle_inputs.clear();
        self.bundle_list_inputs.clear();
        self.bundle_bool_values.clear();
        self.bundle_error = None;
    }

    fn reset_transient(&mut self) {
        self.error = None;
        self.action_error = None;
        self.update_notice = None;
        self.active_panel = None;
        self.show_all_tools = false;
        self.tool_filter = ToolFilter::All;
        self.diff_selected.clear();
        self.install_agents_all = true;
        self.install_agents_selected.clear();
        self.key_inputs.clear();
        self.key_cleared.clear();
        self.form_validation_error = None;
        self.clear_bundle_state();
        self.endpoint_input = None;
        self.header_inputs.clear();
        self.endpoint_loaded_for = None;
        self.calls.clear();
        self.calls_loaded = false;
        self.calls_error = None;
        self.expanded_call = None;
        self.logs.clear();
        self.logs_loaded = false;
        self.logs_error = None;
        self.selected_log_index = 0;
        self.terminal_modal = None;
        self.oauth_code_copied = None;
    }

    fn seed_diff_selection(&mut self) {
        self.diff_selected.clear();
        let names: Vec<String> = self
            .active_server_detail()
            .and_then(|d| d.tool_changes.as_ref())
            .map(|changes| {
                changes
                    .diffs
                    .iter()
                    .filter(|diff| diff.kind == "added" || diff.kind == "changed")
                    .map(|diff| diff.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        self.diff_selected.extend(names);
    }

    fn apply_detail(&mut self, detail: ServerDetail) {
        if let Some(comm) = self.community.as_mut()
            && comm
                .server_detail
                .as_ref()
                .is_some_and(|s| s.server_id == detail.server_id)
        {
            comm.server_detail = Some(Box::new(detail.clone()));
        }
        let same_server = self
            .detail
            .as_ref()
            .is_some_and(|prev| prev.server_id == detail.server_id);
        self.detail = Some(detail);
        self.error = None;
        if !same_server {
            self.endpoint_loaded_for = None;
        }
        self.seed_diff_selection();
    }

    fn apply_oauth_push(
        &mut self,
        server_id: &str,
        connection_state: Option<String>,
        oauth: Option<model::ServerOAuthState>,
    ) {
        let update_one = |detail: &mut ServerDetail| {
            if detail.server_id != server_id {
                return;
            }
            if let Some(conn) = connection_state.as_ref()
                && let Some(status) = detail.status.as_mut()
            {
                status.connection_state = Some(conn.clone());
            }
            detail.oauth = oauth.clone();
        };
        if let Some(detail) = self.detail.as_mut() {
            update_one(detail);
        }
        if let Some(comm) = self.community.as_mut()
            && let Some(detail) = comm.server_detail.as_deref_mut()
        {
            update_one(detail);
        }
        if oauth
            .as_ref()
            .is_none_or(|o| o.active_user_code(now_unix_ms()).is_none())
            && self.oauth_code_copied.as_deref() == Some(server_id)
        {
            self.oauth_code_copied = None;
        }
    }
}

impl Workbench {
    /// Entry point: open an official catalog or installed MCP server page by `server_id`.
    #[allow(dead_code)]
    pub(crate) fn open_market_servers(
        &mut self,
        server_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_staged_bundle(cx);
        self.live_market.servers.reset_transient();
        self.live_market.servers.target = Some(ActiveTarget::Server(server_id.clone()));
        self.live_market.servers.detail = None;
        self.live_market.servers.community = None;
        self.ensure_server_search_inputs(window, cx);
        self.request_server_detail(server_id, false, cx);
        cx.notify();
    }

    /// Entry point: open a Kettu community MCP server listing by `listing_id`.
    #[allow(dead_code)]
    pub(crate) fn open_market_servers_community(
        &mut self,
        listing_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_staged_bundle(cx);
        self.live_market.servers.reset_transient();
        self.live_market.servers.target = Some(ActiveTarget::Community(listing_id.clone()));
        self.live_market.servers.detail = None;
        self.live_market.servers.community = None;
        self.ensure_server_search_inputs(window, cx);
        self.request_server_community(listing_id, true, cx);
        cx.notify();
    }

    /// Entry point: open the Terminal & External Apps MCP takeover view directly.
    #[allow(dead_code)]
    pub(crate) fn open_market_servers_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_staged_bundle(cx);
        self.live_market.servers.reset_transient();
        self.live_market.servers.target = Some(ActiveTarget::Terminal);
        self.live_market.servers.detail = None;
        self.live_market.servers.community = None;
        self.live_market.servers.active_panel = Some(ActivePanel::Terminal);
        self.ensure_server_search_inputs(window, cx);
        self.request_server_terminal_list(cx);
        cx.notify();
    }

    /// Entry point: stage and review a local `.mcpb` archive for two-step installation.
    #[allow(dead_code)]
    pub(crate) fn open_market_servers_local_bundle(
        &mut self,
        file_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_staged_bundle(cx);
        self.live_market.servers.reset_transient();
        self.live_market.servers.target = Some(ActiveTarget::LocalBundle);
        self.live_market.servers.detail = None;
        self.live_market.servers.community = None;
        self.live_market.servers.active_panel = Some(ActivePanel::BundleInstall);
        self.ensure_server_search_inputs(window, cx);
        self.send_servers_action(
            json!({
                "action": "servers.bundlePrepare",
                "source": "local",
                "path": file_path,
            }),
            PendingKind::BundlePrepare,
            cx,
        );
        cx.notify();
    }

    /// Close the servers detail view and clear transient form inputs/secrets from memory.
    #[allow(dead_code)]
    pub(crate) fn close_market_servers(&mut self, cx: &mut Context<Self>) {
        self.cancel_staged_bundle(cx);
        self.live_market.servers.target = None;
        self.live_market.servers.detail = None;
        self.live_market.servers.community = None;
        self.live_market.servers.reset_transient();
        cx.notify();
    }

    #[allow(dead_code)]
    pub(crate) fn is_market_servers_open(&self) -> bool {
        self.live_market.servers.is_open()
    }

    fn ensure_server_search_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        if self.live_market.servers.tool_search.is_none() {
            let ph = t.tr("Filter tools…", "筛选工具…");
            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(&ent, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_market.servers.tool_search = Some(ent);
            self.live_market.servers._tool_search_sub = Some(sub);
        }
        if self.live_market.servers.calls_search.is_none() {
            let ph = t.tr("Filter by tool name…", "按工具名称筛选…");
            self.live_market.servers.calls_search =
                Some(cx.new(|cx| InputState::new(window, cx).placeholder(ph)));
        }
    }

    pub(super) fn send_servers_action(
        &mut self,
        payload: Value,
        kind: PendingKind,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || !self.services_ready() {
            self.live_market.servers.action_error = Some("request_failed".to_owned());
            return false;
        }
        let id = self.active;
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market
                .servers
                .pending
                .insert(token, PendingRequest { id, kind });
            self.live_market.servers.action_error = None;
            true
        } else {
            self.live_market.servers.action_error = Some("request_failed".to_owned());
            false
        }
    }

    pub(super) fn request_server_detail(
        &mut self,
        server_id: String,
        refresh_catalog: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_servers_action(
            json!({
                "action": "servers.detail",
                "serverId": server_id,
                "refreshCatalog": refresh_catalog,
            }),
            PendingKind::Detail,
            cx,
        );
    }

    pub(super) fn request_server_community(
        &mut self,
        listing_id: String,
        refresh: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_servers_action(
            json!({
                "action": "servers.community",
                "listingId": listing_id,
                "refresh": refresh,
            }),
            PendingKind::Community,
            cx,
        );
    }

    pub(super) fn request_server_calls(&mut self, server_id: String, cx: &mut Context<Self>) {
        let query = self
            .live_market
            .servers
            .calls_search
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let failed = self.live_market.servers.calls_failed_only;
        let range = self.live_market.servers.calls_range.as_wire();
        self.send_servers_action(
            json!({
                "action": "servers.calls",
                "serverId": server_id,
                "failed": failed,
                "range": range,
                "query": query,
            }),
            PendingKind::Calls,
            cx,
        );
    }

    pub(super) fn request_server_logs(&mut self, server_id: String, cx: &mut Context<Self>) {
        self.send_servers_action(
            json!({
                "action": "servers.logs",
                "serverId": server_id,
            }),
            PendingKind::Logs,
            cx,
        );
    }

    pub(super) fn request_server_terminal_list(&mut self, cx: &mut Context<Self>) {
        self.send_servers_action(
            json!({ "action": "servers.terminalList" }),
            PendingKind::TerminalList,
            cx,
        );
    }

    pub(super) fn prepare_key_inputs(
        &mut self,
        inputs: &[model::ServerInputSpec],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        self.live_market.servers.key_inputs.clear();
        self.live_market.servers.key_cleared.clear();
        self.live_market.servers.form_validation_error = None;
        for spec in inputs {
            let ph = if spec.is_set {
                t.tr("Enter new value to replace…", "输入新值以替换…")
            } else if spec.secret {
                t.tr("Enter secret value…", "输入密钥值…")
            } else {
                t.tr("Enter value…", "输入配置值…")
            };
            let masked = spec.secret;
            let entity = cx.new(|cx| {
                let state = InputState::new(window, cx).placeholder(ph);
                if masked { state.masked(true) } else { state }
            });
            self.live_market
                .servers
                .key_inputs
                .insert(spec.name.clone(), entity);
        }
    }

    pub(super) fn prepare_endpoint_inputs(
        &mut self,
        detail: &ServerDetail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let Some(spec) = detail.spec.as_ref() else {
            return;
        };
        let initial = if spec.spec_type == "stdio" {
            spec.command_line.clone().unwrap_or_default()
        } else {
            spec.url.clone().unwrap_or_default()
        };
        let ph = if spec.spec_type == "stdio" {
            t.tr("Command and arguments…", "命令及参数…")
        } else {
            t.tr("https://mcp.example.com/mcp", "https://mcp.example.com/mcp")
        };
        let endpoint = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(ph);
            state.set_value(initial, window, cx);
            state
        });
        let mut headers = Vec::new();
        for h in &spec.static_headers {
            let name_val = h.name.clone();
            let value_val = h.value.clone();
            let name_in = cx.new(|cx| {
                let mut s =
                    InputState::new(window, cx).placeholder(t.tr("Header name", "请求头名称"));
                s.set_value(name_val, window, cx);
                s
            });
            let val_in = cx.new(|cx| {
                let mut s =
                    InputState::new(window, cx).placeholder(t.tr("Header value", "请求头值"));
                s.set_value(value_val, window, cx);
                s
            });
            headers.push((name_in, val_in));
        }
        self.live_market.servers.endpoint_input = Some(endpoint);
        self.live_market.servers.header_inputs = headers;
        self.live_market.servers.endpoint_loaded_for = Some(detail.server_id.clone());
    }

    /// Consumes responses for tokens pending in `self.live_market.servers` and `servers.*` push
    /// events (`token == 0`). Returns `false` for all other tokens/events so the host router
    /// delivers them to other market submodules.
    #[allow(dead_code)]
    pub(crate) fn receive_market_servers(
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
            let is_servers_event = value
                .get("event")
                .and_then(Value::as_str)
                .is_some_and(|e| e.starts_with("servers."));
            if !is_servers_event {
                return false;
            }
            if id != 0 {
                return true;
            }
            if let Ok(event) = serde_json::from_value::<ServerPushEvent>(value.clone()) {
                match event {
                    ServerPushEvent::OAuth {
                        server_id,
                        connection_state,
                        oauth,
                        removed_fresh,
                    } => {
                        let connected =
                            connection_state.as_deref() == Some("connected") && oauth.is_none();
                        self.live_market.servers.apply_oauth_push(
                            &server_id,
                            connection_state,
                            oauth,
                        );
                        if connected {
                            self.notice(
                                self.theme
                                    .tr("Connected MCP server.", "已完成 MCP 服务器登录授权。"),
                                cx,
                            );
                            if self.live_market.servers.active_server_id()
                                == Some(server_id.as_str())
                            {
                                self.request_server_detail(server_id, false, cx);
                            }
                        } else if removed_fresh
                            && self.live_market.servers.active_server_id()
                                == Some(server_id.as_str())
                        {
                            self.request_server_detail(server_id, false, cx);
                        }
                        cx.notify();
                    }
                    ServerPushEvent::Changed { scope } => {
                        if !self.live_market.servers.is_open() {
                            return true;
                        }
                        if scope == "terminal"
                            && self.live_market.servers.active_panel == Some(ActivePanel::Terminal)
                        {
                            self.request_server_terminal_list(cx);
                        } else if let Some(sid) = self
                            .live_market
                            .servers
                            .active_server_id()
                            .map(str::to_owned)
                            && !self.live_market.servers.is_mutating()
                        {
                            self.request_server_detail(sid, false, cx);
                        }
                        cx.notify();
                    }
                }
            }
            return true;
        }

        let Some(pending) = self.live_market.servers.pending.remove(&token) else {
            return false;
        };
        if pending.id != id || id != self.active {
            return true;
        }

        self.apply_server_response(pending.kind, result, window, cx);
        cx.notify();
        true
    }

    fn apply_server_response(
        &mut self,
        kind: PendingKind,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        match (kind, result) {
            (PendingKind::Detail, Ok(val)) => {
                if let Ok(detail) = serde_json::from_value::<ServerDetail>(val.clone()) {
                    let needs_endpoint = self.live_market.servers.active_panel
                        == Some(ActivePanel::Settings)
                        && self.live_market.servers.endpoint_loaded_for.as_deref()
                            != Some(detail.server_id.as_str());
                    if needs_endpoint {
                        self.prepare_endpoint_inputs(&detail, window, cx);
                    }
                    self.live_market.servers.apply_detail(detail);
                } else {
                    self.live_market.servers.error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::Detail, Err(code)) => {
                self.live_market.servers.error = Some(code.clone());
            }
            (PendingKind::Community, Ok(val)) => {
                if let Ok(comm) = serde_json::from_value::<CommunityServerDetail>(val.clone()) {
                    if let Some(srv) = comm.server_detail.as_deref() {
                        self.live_market.servers.detail = Some(srv.clone());
                    }
                    self.live_market.servers.community = Some(comm);
                    self.live_market.servers.error = None;
                    self.live_market.servers.seed_diff_selection();
                } else {
                    self.live_market.servers.error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::Community, Err(code)) => {
                self.live_market.servers.error = Some(code.clone());
            }
            (PendingKind::Install | PendingKind::InstallCommunity, Ok(val)) => {
                if let Ok(detail) = serde_json::from_value::<ServerDetail>(val.clone()) {
                    let title = detail.title.clone();
                    let missing_required_inputs = matches!(kind, PendingKind::InstallCommunity)
                        && detail
                            .spec
                            .as_ref()
                            .is_some_and(|s| s.inputs.iter().any(|i| i.required && !i.is_set));
                    let inputs_for_keys = detail
                        .spec
                        .as_ref()
                        .map(|s| s.inputs.clone())
                        .unwrap_or_default();
                    self.live_market.servers.apply_detail(detail);
                    self.live_market.servers.key_inputs.clear();
                    self.live_market.servers.key_cleared.clear();
                    if missing_required_inputs {
                        self.prepare_key_inputs(&inputs_for_keys, window, cx);
                        self.live_market.servers.active_panel = Some(ActivePanel::Keys);
                    } else {
                        self.live_market.servers.active_panel = None;
                    }
                    self.notice(
                        if t.zh {
                            format!("已安装 MCP 服务器：{title}")
                        } else {
                            format!("Installed MCP server: {title}")
                        },
                        cx,
                    );
                } else {
                    self.live_market.servers.action_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::DetectSignIn, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<DetectSignInResponse>(val.clone()) {
                    if let Some(detail) = resp.detail {
                        self.live_market.servers.apply_detail(detail);
                    }
                    if resp.detected {
                        self.live_market.servers.active_panel = None;
                        self.notice(
                            t.tr(
                                "Detected OAuth sign-in, starting login…",
                                "已探测到 OAuth 登录方式，正在启动授权…",
                            ),
                            cx,
                        );
                    } else {
                        self.notice(
                            t.tr(
                                "This server does not advertise an OAuth flow supported by Oinas — configure headers/keys or sign in through an agent.",
                                "该服务器未声明 Oinas 支持的 OAuth 登录方式，请配置请求头/密钥或在智能体中登录。",
                            ),
                            cx,
                        );
                    }
                } else {
                    self.live_market.servers.action_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::BundlePrepare, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<BundlePrepareResponse>(val.clone()) {
                    if resp.auto_committed {
                        if let Some(detail) = resp.detail {
                            let title = detail.title.clone();
                            let sid = detail.server_id.clone();
                            self.live_market.servers.clear_bundle_state();
                            self.live_market.servers.active_panel = None;
                            self.live_market.servers.target = Some(ActiveTarget::Server(sid));
                            self.live_market.servers.apply_detail(detail);
                            self.notice(
                                if t.zh {
                                    format!("已更新 MCP 扩展包：{title}")
                                } else {
                                    format!("Updated MCP bundle: {title}")
                                },
                                cx,
                            );
                        } else {
                            self.live_market.servers.action_error =
                                Some("request_failed".to_owned());
                        }
                    } else if let Some(plan) = resp.plan {
                        self.prepare_bundle_form_inputs(&plan, window, cx);
                        self.live_market.servers.bundle_plan = Some(plan);
                        self.live_market.servers.active_panel = Some(ActivePanel::BundleInstall);
                        self.live_market.servers.action_error = None;
                    } else {
                        self.live_market.servers.action_error = Some("request_failed".to_owned());
                    }
                } else {
                    self.live_market.servers.action_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::BundleCommit, Ok(val)) => {
                let was_update = self
                    .live_market
                    .servers
                    .bundle_plan
                    .as_ref()
                    .is_some_and(|p| p.update);
                if let Ok(detail) = serde_json::from_value::<ServerDetail>(val.clone()) {
                    let title = detail.title.clone();
                    let sid = detail.server_id.clone();
                    self.live_market.servers.clear_bundle_state();
                    self.live_market.servers.active_panel = None;
                    self.live_market.servers.target = Some(ActiveTarget::Server(sid));
                    self.live_market.servers.apply_detail(detail);
                    self.notice(
                        if was_update {
                            if t.zh {
                                format!("已更新 MCP 扩展包：{title}")
                            } else {
                                format!("Updated MCP bundle: {title}")
                            }
                        } else if t.zh {
                            format!("已安装 MCP 扩展包：{title}")
                        } else {
                            format!("Installed MCP bundle: {title}")
                        },
                        cx,
                    );
                } else {
                    self.live_market.servers.action_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::BundleCancel, Ok(_) | Err(_)) => {}
            (PendingKind::CheckUpdate, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<CheckUpdateResponse>(val.clone()) {
                    let msg = if resp.has_update {
                        let ver = resp.latest_version.as_deref().unwrap_or("");
                        if t.zh {
                            format!("发现新版本：{ver}")
                        } else {
                            format!("Update available: {ver}")
                        }
                    } else {
                        t.tr("Already up to date.", "当前已是最新版本。").to_owned()
                    };
                    self.live_market.servers.update_notice = Some(msg.clone());
                    self.notice(msg, cx);
                }
            }
            (
                PendingKind::Mutate
                | PendingKind::SetKeys
                | PendingKind::AcceptTools
                | PendingKind::Check
                | PendingKind::Reconnect
                | PendingKind::StopInstance
                | PendingKind::OAuthConnect
                | PendingKind::OAuthCancel
                | PendingKind::OAuthDisconnect,
                Ok(val),
            ) => {
                let kind_was_keys = matches!(
                    self.live_market.servers.active_panel,
                    Some(ActivePanel::Keys)
                );
                let kind_was_diffs = matches!(
                    self.live_market.servers.active_panel,
                    Some(ActivePanel::ToolDiffs)
                );
                let kind_was_disc = matches!(
                    self.live_market.servers.active_panel,
                    Some(ActivePanel::OAuthDisconnectConfirm)
                );
                if let Ok(detail) = serde_json::from_value::<ServerDetail>(val.clone()) {
                    self.live_market.servers.apply_detail(detail);
                    if kind_was_keys {
                        self.live_market.servers.active_panel = None;
                        self.live_market.servers.key_inputs.clear();
                        self.live_market.servers.key_cleared.clear();
                        self.notice(t.tr("Keys saved.", "密钥已保存。"), cx);
                    } else if kind_was_diffs
                        && self
                            .live_market
                            .servers
                            .active_server_detail()
                            .and_then(|d| d.tool_changes.as_ref())
                            .is_none()
                    {
                        self.live_market.servers.active_panel = None;
                        self.notice(t.tr("Tool changes accepted.", "已接受工具变更。"), cx);
                    } else if kind_was_disc {
                        self.live_market.servers.active_panel = None;
                        self.notice(t.tr("Signed out of MCP server.", "已断开授权。"), cx);
                    }
                } else {
                    self.live_market.servers.action_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::OAuthReopen, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<OAuthReopenResponse>(val.clone()) {
                    self.live_market
                        .servers
                        .apply_oauth_push(&resp.server_id, None, resp.oauth);
                    if resp.opened {
                        self.notice(
                            t.tr(
                                "Reopened sign-in page in browser.",
                                "已重新在浏览器打开授权页。",
                            ),
                            cx,
                        );
                    }
                }
            }
            (PendingKind::Uninstall, Ok(_)) => {
                self.notice(t.tr("MCP server uninstalled.", "已卸载 MCP 服务器。"), cx);
                self.close_market_servers(cx);
            }
            (PendingKind::Calls, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<ServerCallsResponse>(val.clone()) {
                    self.live_market.servers.calls = resp.calls;
                    self.live_market.servers.calls_loaded = true;
                    self.live_market.servers.calls_error = None;
                    self.live_market.servers.expanded_call = None;
                } else {
                    self.live_market.servers.calls_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::Calls, Err(code)) => {
                self.live_market.servers.calls_error = Some(code.clone());
            }
            (PendingKind::Logs, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<ServerLogsResponse>(val.clone()) {
                    self.live_market.servers.logs = resp.logs;
                    self.live_market.servers.logs_loaded = true;
                    self.live_market.servers.logs_error = None;
                    if let Some(detail) = self.live_market.servers.detail.as_mut() {
                        detail.instances = resp.instances;
                    }
                    if self.live_market.servers.selected_log_index
                        >= self.live_market.servers.logs.len()
                    {
                        self.live_market.servers.selected_log_index = 0;
                    }
                } else {
                    self.live_market.servers.logs_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::Logs, Err(code)) => {
                self.live_market.servers.logs_error = Some(code.clone());
            }
            (
                PendingKind::TerminalList
                | PendingKind::TerminalOn
                | PendingKind::TerminalOff
                | PendingKind::TerminalResolve
                | PendingKind::TerminalRestore,
                Ok(val),
            ) => {
                if let Ok(resp) = serde_json::from_value::<TerminalListResponse>(val.clone()) {
                    self.live_market.servers.terminal_rows = resp.rows;
                    self.live_market.servers.terminal_loaded = true;
                    self.live_market.servers.terminal_error = None;
                    self.live_market.servers.terminal_modal = None;
                } else {
                    self.live_market.servers.terminal_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::TerminalPlan, Ok(val)) => {
                if let Ok(plan) = serde_json::from_value::<TerminalPlan>(val.clone()) {
                    self.live_market.servers.terminal_modal = Some(TerminalModal::TurnOn {
                        plan,
                        show_diff: false,
                    });
                    self.live_market.servers.terminal_error = None;
                } else {
                    self.live_market.servers.terminal_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::TerminalOffPlan, Ok(val)) => {
                if let Ok(plan) = serde_json::from_value::<TerminalOffPlan>(val.clone()) {
                    self.live_market.servers.terminal_modal = Some(TerminalModal::TurnOff(plan));
                    self.live_market.servers.terminal_error = None;
                } else {
                    self.live_market.servers.terminal_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::TerminalDrift, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<TerminalDriftResponse>(val.clone()) {
                    let choices = resp.drifts.iter().map(|d| (d.name.clone(), true)).collect();
                    self.live_market.servers.terminal_modal = Some(TerminalModal::Drift {
                        target: resp.target,
                        rows: resp.drifts,
                        choices,
                    });
                    self.live_market.servers.terminal_error = None;
                } else {
                    self.live_market.servers.terminal_error = Some("request_failed".to_owned());
                }
            }
            (PendingKind::TerminalBackups, Ok(val)) => {
                if let Ok(resp) = serde_json::from_value::<TerminalBackupsResponse>(val.clone()) {
                    self.live_market.servers.terminal_modal = Some(TerminalModal::Backups {
                        target: resp.target,
                        rows: resp.backups,
                    });
                    self.live_market.servers.terminal_error = None;
                } else {
                    self.live_market.servers.terminal_error = Some("request_failed".to_owned());
                }
            }
            (
                PendingKind::TerminalList
                | PendingKind::TerminalPlan
                | PendingKind::TerminalOn
                | PendingKind::TerminalOffPlan
                | PendingKind::TerminalOff
                | PendingKind::TerminalDrift
                | PendingKind::TerminalResolve
                | PendingKind::TerminalBackups
                | PendingKind::TerminalRestore,
                Err(code),
            ) => {
                self.live_market.servers.terminal_error = Some(code.clone());
            }
            (_, Err(code)) => {
                self.live_market.servers.action_error = Some(code.clone());
                self.notice(market_error_label(code, t), cx);
            }
        }
    }

    /// Renders the active MCP server detail, community server listing, or terminal takeover page.
    #[allow(dead_code)]
    pub(crate) fn render_market_servers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_market_servers_root(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_only_tracks_own_pending_tokens_and_updates_oauth_push() {
        let mut state = State::default();
        assert!(!state.is_open());
        state.target = Some(ActiveTarget::Server("io.github.example/ctx7".into()));
        assert!(state.is_open());

        state.pending.insert(
            42,
            PendingRequest {
                id: 1,
                kind: PendingKind::Detail,
            },
        );
        assert!(state.is_loading());
        assert!(!state.pending.contains_key(&99));
        assert!(state.pending.remove(&42).is_some());
        assert!(!state.is_loading());

        let raw = json!({
            "kind": "installed",
            "serverId": "io.github.example/ctx7",
            "title": "Context7",
            "publisher": "Upstash",
            "official": true,
            "description": "Docs MCP",
            "installed": {
                "id": "io.github.example/ctx7",
                "name": "context7",
                "title": "Context7",
                "source": "registry",
                "version": "1.0.0",
                "on": true,
                "agents": "all",
                "run": { "mode": "session", "idleMinutes": 10, "startSeconds": 30 },
                "toolsOff": [],
                "projects": { "mode": "all", "selectedHandles": [] },
                "terminal": true,
                "fromPlugin": false,
                "canEditEndpoint": true,
                "canUninstall": true,
                "keysSet": [],
                "updateVersion": null
            },
            "status": {
                "runState": "running",
                "instances": 1,
                "connectionState": "disconnected"
            },
            "toolChanges": {
                "guard": "hold",
                "added": ["search"],
                "changed": [],
                "removed": [],
                "diffs": [{ "name": "search", "kind": "added" }],
                "truncated": false,
                "diffReviewHandle": "srvdiff_0123456789abcdef0123456789abcdef"
            }
        });
        let detail: ServerDetail = serde_json::from_value(raw).expect("valid server detail");
        state.apply_detail(detail);
        assert!(state.diff_selected.contains("search"));

        state.apply_oauth_push("io.github.example/ctx7", Some("connected".into()), None);
        assert_eq!(
            state
                .detail
                .as_ref()
                .and_then(|d| d.status.as_ref())
                .and_then(|s| s.connection_state.as_deref()),
            Some("connected")
        );
    }

    #[test]
    fn oauth_expiry_and_push_event_deserialization() {
        let oauth = model::ServerOAuthState {
            phase: "waiting".into(),
            kind: Some("device".into()),
            opened_on_host: false,
            user_code: Some("ABCD-1234".into()),
            verification_location: Some("github.com/login/device".into()),
            expires_at: Some(2_000),
            error_code: None,
        };
        assert_eq!(oauth.active_user_code(1_000), Some("ABCD-1234"));
        assert_eq!(oauth.active_user_code(2_000), None);
        assert!(oauth.is_expired_at(2_000));

        let push: ServerPushEvent = serde_json::from_value(json!({
            "event": "servers.changed",
            "scope": "terminal"
        }))
        .expect("parse push event");
        assert!(matches!(push, ServerPushEvent::Changed { scope } if scope == "terminal"));
    }

    #[test]
    fn bundle_plan_deserialization_and_local_target() {
        let raw = json!({
            "action": "servers.bundlePrepare",
            "autoCommitted": false,
            "plan": {
                "handle": "srvbun_0123456789abcdef0123456789abcdef",
                "source": "local",
                "listingId": null,
                "update": false,
                "name": "Local Docs",
                "version": "1.2.0",
                "type": "node",
                "runs": "node server/index.js <Folder>",
                "blocked": null,
                "inputs": [
                    {
                        "key": "folder",
                        "title": "Folder",
                        "description": "Docs root",
                        "type": "directory",
                        "secret": false,
                        "required": true,
                        "multiple": false,
                        "defaultValue": null,
                        "previousValue": null,
                        "min": null,
                        "max": null,
                        "env": null,
                        "args": true,
                        "keptInStore": false
                    },
                    {
                        "key": "token",
                        "title": "API Token",
                        "description": "",
                        "type": "string",
                        "secret": true,
                        "required": true,
                        "multiple": false,
                        "defaultValue": null,
                        "previousValue": null,
                        "min": null,
                        "max": null,
                        "env": "DOCS_TOKEN",
                        "args": false,
                        "keptInStore": false
                    }
                ],
                "availableAgents": [{ "id": "claude-code", "name": "Claude Code" }],
                "canMutate": true
            }
        });
        let resp: BundlePrepareResponse =
            serde_json::from_value(raw).expect("valid bundle prepare response");
        assert!(!resp.auto_committed);
        let plan = resp.plan.expect("bundle plan present");
        assert_eq!(plan.bundle_type, "node");
        assert_eq!(plan.inputs.len(), 2);
        assert!(plan.inputs[0].args);
        assert!(plan.inputs[1].secret);

        let mut state = State {
            target: Some(ActiveTarget::LocalBundle),
            bundle_plan: Some(plan),
            ..Default::default()
        };
        assert!(state.is_open());
        state.clear_bundle_state();
        assert!(state.bundle_plan.is_none());
    }

    #[test]
    fn detect_sign_in_and_removed_fresh_oauth_push_deserialize() {
        let detect: DetectSignInResponse = serde_json::from_value(json!({
            "action": "servers.detectSignIn",
            "serverId": "io.github.example/remote",
            "detected": true,
            "oauthFlow": "browser",
            "detail": null
        }))
        .expect("valid detectSignIn response");
        assert!(detect.detected);
        assert_eq!(detect.oauth_flow.as_deref(), Some("browser"));

        let push: ServerPushEvent = serde_json::from_value(json!({
            "event": "servers.oauth",
            "serverId": "io.github.example/remote",
            "connectionState": "error",
            "oauth": { "phase": "failed", "errorCode": "oauth_denied" },
            "removedFresh": true
        }))
        .expect("parse oauth push event");
        assert!(matches!(
            push,
            ServerPushEvent::OAuth {
                removed_fresh: true,
                ..
            }
        ));
    }
}
