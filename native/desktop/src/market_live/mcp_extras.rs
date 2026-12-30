//! Independent Marketplace MCP extras submodule (`crate::market_live::mcp_extras`).
//! Owns `market.dismissMcpNotice` discovery notice banner, `mcp.rotateExternalToken` +
//! `settings.update({ mcp: { kettu: { external } } })` external MCP controls (enable toggle,
//! HTTP endpoint toggle, port editor, stdio/HTTP config copy, and bearer token rotation),
//! and local `kettu agents` command-line access (`cli.agents.enabled`).

mod cli;

use std::collections::HashMap;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{ClipboardItem, Context, Div, Entity, FontWeight, Subscription, Window, div, px};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, PillTone, button_base, card_surface, kettu_input, status_pill,
        text_medium, toggle_switch,
    },
    market_live::market_error_label,
    ui::{col, icon, row},
};

const EXTERNAL_MCP_PORT_MIN: u16 = 1024;
const EXTERNAL_MCP_PORT_MAX: u16 = 65_535;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalMcpSettingsState {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default = "default_true")]
    pub(crate) http_enabled: bool,
    #[serde(default)]
    pub(crate) port: u16,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalMcpWireStatus {
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) http_enabled: bool,
    #[serde(default)]
    pub(crate) configured_port: u16,
    #[serde(default)]
    pub(crate) http_url: Option<String>,
    #[serde(default)]
    pub(crate) http_token: Option<String>,
    #[serde(default)]
    pub(crate) http_token_masked: Option<String>,
    #[serde(default)]
    pub(crate) http_error: Option<String>,
    #[serde(default)]
    pub(crate) bridge_command: Option<String>,
    #[serde(default)]
    pub(crate) bridge_args: Vec<String>,
    #[serde(default)]
    pub(crate) tool_count: usize,
    #[serde(default)]
    pub(crate) active_connections: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliAgentsSettingsState {
    #[serde(default)]
    pub(crate) enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliAgentsWireCommand {
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) args: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalMcpResponse {
    #[serde(default)]
    external: Option<ExternalMcpWireStatus>,
    #[serde(default)]
    settings: Option<ExternalMcpSettingsState>,
    #[serde(default)]
    can_edit: bool,
    #[serde(default)]
    cli: Option<CliAgentsWireCommand>,
    #[serde(default)]
    cli_settings: Option<CliAgentsSettingsState>,
    #[serde(default)]
    can_edit_cli: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpDiscoveryNoticeState {
    #[serde(default)]
    pub(crate) notice: Option<String>,
    #[serde(default)]
    pub(crate) new_count: usize,
    #[serde(default)]
    pub(crate) total_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingOp {
    ExternalStatus,
    UpdateExternal,
    UpdateCliAgents,
    RotateToken,
    DiscoveryNotice,
    DismissNotice(String),
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) bound_row: Option<usize>,
    pending: HashMap<(usize, u32), PendingOp>,
    external: Option<ExternalMcpWireStatus>,
    settings: ExternalMcpSettingsState,
    can_edit: bool,
    pub(super) external_loaded: bool,
    external_error: Option<String>,
    pub(super) cli: Option<CliAgentsWireCommand>,
    pub(super) cli_settings: CliAgentsSettingsState,
    pub(super) can_edit_cli: bool,
    pub(super) cli_error: Option<String>,
    pub(super) cli_more_open: bool,
    port_dirty: bool,
    port_input: Option<Entity<InputState>>,
    _port_sub: Option<Subscription>,
    show_token: bool,
    pub(super) copied_key: Option<&'static str>,
    discovery_notice: Option<McpDiscoveryNoticeState>,
    discovery_loaded: bool,
}

impl State {
    pub(super) fn reset_for_row(&mut self) {
        self.bound_row = None;
        self.pending.clear();
        self.external = None;
        self.settings = ExternalMcpSettingsState::default();
        self.can_edit = false;
        self.external_loaded = false;
        self.external_error = None;
        self.cli = None;
        self.cli_settings = CliAgentsSettingsState::default();
        self.can_edit_cli = false;
        self.cli_error = None;
        self.cli_more_open = false;
        self.port_dirty = false;
        self.show_token = false;
        self.copied_key = None;
        self.discovery_notice = None;
        self.discovery_loaded = false;
    }

    fn is_rotating(&self) -> bool {
        self.pending
            .values()
            .any(|op| matches!(op, PendingOp::RotateToken))
    }

    fn is_updating_external(&self) -> bool {
        self.pending
            .values()
            .any(|op| matches!(op, PendingOp::UpdateExternal))
    }

    pub(super) fn is_updating_cli(&self) -> bool {
        self.pending
            .values()
            .any(|op| matches!(op, PendingOp::UpdateCliAgents))
    }

    pub(super) fn is_loading_external(&self) -> bool {
        self.pending
            .values()
            .any(|op| matches!(op, PendingOp::ExternalStatus))
    }

    fn is_loading_notice(&self) -> bool {
        self.pending
            .values()
            .any(|op| matches!(op, PendingOp::DiscoveryNotice))
    }

    fn is_dismissing_notice(&self, id: &str) -> bool {
        self.pending
            .values()
            .any(|op| matches!(op, PendingOp::DismissNotice(target) if target == id))
    }

    fn saved_port_text(&self) -> String {
        if self.settings.port == 0 {
            String::new()
        } else {
            self.settings.port.to_string()
        }
    }

    fn apply_external_response(&mut self, parsed: ExternalMcpResponse) {
        if let Some(settings) = parsed.settings {
            self.settings = settings;
        } else if let Some(ext) = &parsed.external {
            self.settings = ExternalMcpSettingsState {
                enabled: ext.enabled,
                http_enabled: ext.http_enabled,
                port: ext.configured_port,
            };
        }
        self.external = parsed.external;
        self.can_edit = parsed.can_edit;
        self.cli = parsed.cli;
        if let Some(cli_settings) = parsed.cli_settings {
            self.cli_settings = cli_settings;
        }
        self.can_edit_cli = parsed.can_edit_cli;
        self.external_loaded = true;
        self.external_error = None;
        self.cli_error = None;
    }
}

fn parse_external_mcp_port(raw: &str) -> Result<u16, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0" {
        return Ok(0);
    }
    if !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err(());
    }
    let port = trimmed.parse::<u16>().map_err(|_| ())?;
    if (EXTERNAL_MCP_PORT_MIN..=EXTERNAL_MCP_PORT_MAX).contains(&port) {
        Ok(port)
    } else {
        Err(())
    }
}

fn shell_quote(arg: &str) -> String {
    if arg
        .chars()
        .any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
    {
        serde_json::to_string(arg).unwrap_or_else(|_| arg.to_owned())
    } else {
        arg.to_owned()
    }
}

fn build_stdio_command_line(command: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(shell_quote(command));
    for arg in args {
        parts.push(shell_quote(arg));
    }
    parts.join(" ")
}

fn build_stdio_config_json(command: &str, args: &[String]) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "kettu": {
                "command": command,
                "args": args,
            }
        }
    }))
    .unwrap_or_default()
}

fn build_http_config_json(url: &str, token: &str) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "kettu": {
                "type": "http",
                "url": url,
                "headers": {
                    "Authorization": format!("Bearer {token}"),
                }
            }
        }
    }))
    .unwrap_or_default()
}

fn mask_token_fallback(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() <= 16 {
        "••••••••••••••••".to_owned()
    } else {
        let head: String = chars[..12].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}••••••••••••{tail}")
    }
}

impl Workbench {
    fn ensure_external_mcp_port_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.mcp_extras.port_input.clone() {
            return existing;
        }
        let ph = self.theme.tr("Auto", "自动").to_owned();
        let initial = self.live_market.mcp_extras.saved_port_text();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        if !initial.is_empty() {
            input.update(cx, |state, cx| state.set_value(initial, window, cx));
        }
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, inp, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    let current = inp.read(cx).value().trim().to_owned();
                    let saved = this.live_market.mcp_extras.saved_port_text();
                    this.live_market.mcp_extras.port_dirty = current != saved;
                    cx.notify();
                }
                InputEvent::PressEnter { .. }
                    if !inp.read(cx).is_composing() && this.live_market.mcp_extras.port_dirty =>
                {
                    this.submit_external_mcp_port(inp.read(cx).value().to_string(), cx);
                }
                _ => {}
            },
        );
        self.live_market.mcp_extras.port_input = Some(input.clone());
        self.live_market.mcp_extras._port_sub = Some(sub);
        input
    }

    fn send_mcp_extras_request(
        &mut self,
        op: PendingOp,
        payload: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || !self.services_ready() {
            return false;
        }
        let id = self.active;
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.mcp_extras.bound_row = Some(id);
            self.live_market.mcp_extras.pending.insert((id, token), op);
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Loads the latest external MCP runtime status and persisted settings (`mcp.status`).
    pub(crate) fn refresh_external_mcp_status(&mut self, cx: &mut Context<Self>) {
        if self.live_market.mcp_extras.is_loading_external() {
            return;
        }
        self.live_market.mcp_extras.external_error = None;
        self.send_mcp_extras_request(
            PendingOp::ExternalStatus,
            json!({ "action": "externalMcpStatus" }),
            cx,
        );
    }

    /// Updates `settings.mcp.kettu.external` (`enabled`, `httpEnabled`, or `port`) via
    /// `updateExternalMcp` and refreshes the synchronized MCP status.
    pub(crate) fn update_external_mcp(
        &mut self,
        patch: serde_json::Map<String, Value>,
        cx: &mut Context<Self>,
    ) {
        if patch.is_empty() || self.live_market.mcp_extras.is_updating_external() {
            return;
        }
        self.live_market.mcp_extras.external_error = None;
        let mut payload = patch;
        payload.insert("action".into(), json!("updateExternalMcp"));
        self.send_mcp_extras_request(PendingOp::UpdateExternal, Value::Object(payload), cx);
    }

    /// Updates `settings.cli.agents.enabled` on the local host via `updateCliAgents`.
    pub(crate) fn update_cli_agents(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || self.live_market.mcp_extras.is_updating_cli() {
            return;
        }
        self.live_market.mcp_extras.cli_error = None;
        self.send_mcp_extras_request(
            PendingOp::UpdateCliAgents,
            json!({ "action": "updateCliAgents", "enabled": enabled }),
            cx,
        );
    }

    fn submit_external_mcp_port(&mut self, raw: String, cx: &mut Context<Self>) {
        let t = self.theme;
        match parse_external_mcp_port(&raw) {
            Ok(port) => {
                let mut patch = serde_json::Map::new();
                patch.insert("port".into(), json!(port));
                self.update_external_mcp(patch, cx);
            }
            Err(()) => {
                self.live_market.mcp_extras.external_error = Some(if t.zh {
                    format!(
                        "端口需留空（自动）或填写 {EXTERNAL_MCP_PORT_MIN} 到 {EXTERNAL_MCP_PORT_MAX} 之间的整数。"
                    )
                } else {
                    format!(
                        "Port must be blank (auto) or an integer from {EXTERNAL_MCP_PORT_MIN} to {EXTERNAL_MCP_PORT_MAX}."
                    )
                });
                cx.notify();
            }
        }
    }

    /// Rotates the local external MCP HTTP bearer token via `mcp.rotateExternalToken`,
    /// immediately disconnecting old bearer-token clients and updating the displayed token.
    pub(crate) fn rotate_external_mcp_token(&mut self, cx: &mut Context<Self>) {
        if self.live_market.mcp_extras.is_rotating() {
            return;
        }
        self.live_market.mcp_extras.external_error = None;
        self.send_mcp_extras_request(
            PendingOp::RotateToken,
            json!({ "action": "rotateExternalToken" }),
            cx,
        );
    }

    /// Loads the active MCP discovery notice summary (`market.discoverMcp`).
    pub(crate) fn refresh_mcp_discovery_notice(&mut self, cx: &mut Context<Self>) {
        if self.live_market.mcp_extras.is_loading_notice() {
            return;
        }
        self.send_mcp_extras_request(
            PendingOp::DiscoveryNotice,
            json!({ "action": "mcpDiscoveryNotice" }),
            cx,
        );
    }

    /// Persists dismissal of a discovered-MCP notice banner via `market.dismissMcpNotice`.
    pub(crate) fn dismiss_mcp_discovery_notice(
        &mut self,
        notice_id: String,
        cx: &mut Context<Self>,
    ) {
        if notice_id.is_empty() || self.live_market.mcp_extras.is_dismissing_notice(&notice_id) {
            return;
        }
        self.send_mcp_extras_request(
            PendingOp::DismissNotice(notice_id.clone()),
            json!({ "action": "dismissMcpNotice", "id": notice_id }),
            cx,
        );
    }

    pub(super) fn copy_external_mcp_text(
        &mut self,
        key: &'static str,
        value: String,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(value));
        self.live_market.mcp_extras.copied_key = Some(key);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.live_market.mcp_extras.copied_key == Some(key) {
                    this.live_market.mcp_extras.copied_key = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Receives service responses belonging strictly to `self.live_market.mcp_extras.pending`.
    /// Returns `false` for all tokens owned by other Marketplace submodules.
    pub(crate) fn receive_market_mcp_extras(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(op) = self.live_market.mcp_extras.pending.remove(&(id, token)) else {
            return false;
        };

        let t = self.theme;
        match op {
            PendingOp::ExternalStatus => {
                self.live_market.mcp_extras.external_loaded = true;
                match result {
                    Ok(val) => match serde_json::from_value::<ExternalMcpResponse>(val.clone()) {
                        Ok(parsed) => {
                            self.live_market.mcp_extras.apply_external_response(parsed);
                        }
                        Err(_) => {
                            self.live_market.mcp_extras.external_error =
                                Some(market_error_label("request_failed", t).to_owned());
                        }
                    },
                    Err(code) => {
                        self.live_market.mcp_extras.external_error =
                            Some(market_error_label(code, t).to_owned());
                    }
                }
            }
            PendingOp::UpdateExternal => match result {
                Ok(val) => match serde_json::from_value::<ExternalMcpResponse>(val.clone()) {
                    Ok(parsed) => {
                        self.live_market.mcp_extras.apply_external_response(parsed);
                        self.live_market.mcp_extras.port_dirty = false;
                        // Follow-up refresh mirrors upstream external-mcp.tsx (250ms) so an
                        // asynchronous host port rebind shows its final endpoint & token.
                        cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(250))
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                this.refresh_external_mcp_status(cx);
                            });
                        })
                        .detach();
                    }
                    Err(_) => {
                        self.live_market.mcp_extras.external_error =
                            Some(market_error_label("request_failed", t).to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.mcp_extras.external_error =
                        Some(market_error_label(code, t).to_owned());
                }
            },
            PendingOp::UpdateCliAgents => match result {
                Ok(val) => match serde_json::from_value::<ExternalMcpResponse>(val.clone()) {
                    Ok(parsed) => {
                        self.live_market.mcp_extras.apply_external_response(parsed);
                    }
                    Err(_) => {
                        self.live_market.mcp_extras.cli_error =
                            Some(market_error_label("request_failed", t).to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.mcp_extras.cli_error =
                        Some(market_error_label(code, t).to_owned());
                }
            },
            PendingOp::RotateToken => match result {
                Ok(val) => match serde_json::from_value::<ExternalMcpResponse>(val.clone()) {
                    Ok(parsed) => {
                        self.live_market.mcp_extras.apply_external_response(parsed);
                        self.notice(
                            t.tr(
                                "Rotated external MCP bearer token. Previous token sessions were disconnected.",
                                "已轮换外部 MCP 访问令牌，使用旧令牌的连接已断开。",
                            ),
                            cx,
                        );
                    }
                    Err(_) => {
                        self.live_market.mcp_extras.external_error =
                            Some(market_error_label("request_failed", t).to_owned());
                    }
                },
                Err(code) => {
                    self.live_market.mcp_extras.external_error =
                        Some(market_error_label(code, t).to_owned());
                }
            },
            PendingOp::DiscoveryNotice => {
                self.live_market.mcp_extras.discovery_loaded = true;
                if let Ok(val) = result
                    && let Ok(parsed) =
                        serde_json::from_value::<McpDiscoveryNoticeState>(val.clone())
                {
                    self.live_market.mcp_extras.discovery_notice = Some(parsed);
                }
            }
            PendingOp::DismissNotice(dismissed_id) => match result {
                Ok(_) => {
                    if let Some(state) = &mut self.live_market.mcp_extras.discovery_notice
                        && state.notice.as_deref() == Some(dismissed_id.as_str())
                    {
                        state.notice = None;
                        state.new_count = 0;
                    }
                }
                Err(code) => {
                    self.notice(market_error_label(code, t), cx);
                }
            },
        }

        cx.notify();
        true
    }

    /// Renders a dismissible banner when new external MCP configurations were discovered
    /// on this computer. Clicking dismiss calls `market.dismissMcpNotice`.
    pub(crate) fn render_mcp_discovery_notice_banner(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.live.is_none() || !self.services_ready() {
            return None;
        }
        if self
            .live_market
            .mcp_extras
            .bound_row
            .is_some_and(|r| r != self.active)
        {
            self.live_market.mcp_extras.reset_for_row();
        }
        if !self.live_market.mcp_extras.discovery_loaded
            && !self.live_market.mcp_extras.is_loading_notice()
        {
            self.refresh_mcp_discovery_notice(cx);
        }

        let notice_state = self.live_market.mcp_extras.discovery_notice.clone()?;
        let notice_id = notice_state.notice.clone()?;
        if notice_state.new_count == 0 {
            return None;
        }

        let t = self.theme;
        let dismissing = self.live_market.mcp_extras.is_dismissing_notice(&notice_id);
        let msg = if t.zh {
            format!(
                "在本机其他工具中发现了 {} 个新的 MCP 服务器配置（共发现 {} 个）。",
                notice_state.new_count, notice_state.total_count
            )
        } else if notice_state.new_count == 1 {
            format!(
                "Found 1 new MCP server configuration in other tools on this computer ({} total).",
                notice_state.total_count
            )
        } else {
            format!(
                "Found {} new MCP server configurations in other tools on this computer ({} total).",
                notice_state.new_count, notice_state.total_count
            )
        };

        let nid_dismiss = notice_id.clone();
        Some(
            row()
                .w_full()
                .flex_wrap()
                .justify_between()
                .gap(px(10.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(10.))
                .bg(t.c("info-tint"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(8.))
                        .child(icon("InformationCircleIcon", 15., t.c("info")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .child(msg),
                        ),
                )
                .child(
                    button_base(
                        "market-mcp-notice-dismiss",
                        if dismissing {
                            t.tr("Dismissing…", "正在关闭…")
                        } else {
                            t.tr("Dismiss", "忽略提示")
                        },
                        Some("Cancel01Icon"),
                        BtnVariant::Ghost,
                        BtnSize::Xs,
                        t,
                    )
                    .when(dismissing, |el| el.opacity(0.6))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dismiss_mcp_discovery_notice(nid_dismiss.clone(), cx);
                    })),
                ),
        )
    }

    /// Renders the compact upstream `OtherAppsShelf` ("Other apps on this computer") tray for
    /// Marketplace > Installed > Built in: two rows inside a quiet rounded tray
    /// with inset divider, plus inline expandable details for external MCP connection
    /// settings and CLI command examples.
    pub(crate) fn render_other_apps_shelf(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self
            .live_market
            .mcp_extras
            .bound_row
            .is_some_and(|r| r != self.active)
        {
            self.live_market.mcp_extras.reset_for_row();
        }
        if !self.live_market.mcp_extras.external_loaded
            && !self.live_market.mcp_extras.is_loading_external()
            && self.live.is_some()
            && self.services_ready()
        {
            self.refresh_external_mcp_status(cx);
        }

        let t = self.theme;
        let scale = t.ui_scale();
        let remote = self.is_remote_workspace();
        let ext_enabled = self.live_market.mcp_extras.settings.enabled;
        let ext_busy = self.live_market.mcp_extras.is_updating_external()
            || self.live_market.mcp_extras.is_rotating();
        let can_edit_ext = self.live_market.mcp_extras.can_edit;
        let ext_error = self.live_market.mcp_extras.external_error.clone();
        let details_open = self.live_market.builtin_external_details_open;
        let copied_key = self.live_market.mcp_extras.copied_key;

        let (cmd, args) = match self.live_market.mcp_extras.external.as_ref().and_then(|s| {
            s.bridge_command
                .as_deref()
                .map(|c| (c, s.bridge_args.clone()))
        }) {
            Some((c, a)) => (c, a),
            None => (
                "kettu",
                vec!["mcp".to_owned(), "connect".to_owned(), "kettu".to_owned()],
            ),
        };
        let stdio_json = build_stdio_config_json(cmd, &args);

        let cli_loaded = self.live_market.mcp_extras.external_loaded;
        let cli_enabled = self.live_market.mcp_extras.cli_settings.enabled;
        let cli_updating = self.live_market.mcp_extras.is_updating_cli();
        let can_edit_cli = self.live_market.mcp_extras.can_edit_cli;
        let cli_cmd = self.live_market.mcp_extras.cli.clone();
        let cli_error = self.live_market.mcp_extras.cli_error.clone();
        let cli_more_open = self.live_market.mcp_extras.cli_more_open;
        let cli_disabled = !can_edit_cli || cli_updating || (cli_cmd.is_none() && !cli_enabled);

        let ext_title = t.tr("Let other apps use these tools", "允许其他应用使用这些工具");
        let ext_desc = t.tr(
            "Claude Desktop, Cursor and other MCP clients could then drive your sessions and artifacts.",
            "开启后，Claude Desktop、Cursor 等本机 MCP 客户端即可驱动你的会话与产物。",
        );

        let ext_row = row()
            .w_full()
            .min_h(px(40. * scale))
            .px(px(14.))
            .py(px(9.))
            .gap(px(12.))
            .child(row().flex_none().w(px(17.)).justify_center().child(icon(
                "Share01Icon",
                17.,
                t.c("text-tertiary"),
            )))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(13. * scale))
                            .line_height(px(18. * scale))
                            .font_weight(text_medium(ext_title))
                            .text_color(t.c("text-primary"))
                            .child(ext_title),
                    )
                    .child(
                        div()
                            .text_size(px(12.5 * scale))
                            .line_height(px(17. * scale))
                            .text_color(t.c("text-secondary"))
                            .child(ext_desc),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(8.))
                    .when(ext_enabled, |el| {
                        el.child(
                            button_base(
                                "builtin-ext-mcp-details",
                                t.tr("Connection details", "连接详情"),
                                None,
                                BtnVariant::Ghost,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_market.builtin_external_details_open =
                                    !this.live_market.builtin_external_details_open;
                                cx.notify();
                            })),
                        )
                        .child(
                            button_base(
                                "builtin-ext-mcp-copy-json",
                                if copied_key == Some("stdio-json") {
                                    t.tr("Copied", "已复制")
                                } else {
                                    t.tr("Copy JSON", "复制 JSON 配置")
                                },
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Sm,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.copy_external_mcp_text(
                                        "stdio-json",
                                        stdio_json.clone(),
                                        cx,
                                    );
                                },
                            )),
                        )
                    })
                    .child(
                        toggle_switch("builtin-ext-mcp-switch", ext_enabled, t)
                            .aria_label(ext_title)
                            .when(!can_edit_ext || ext_busy, |s| {
                                s.opacity(0.5).cursor_default()
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if can_edit_ext
                                    && !this.live_market.mcp_extras.is_updating_external()
                                {
                                    let mut patch = serde_json::Map::new();
                                    patch.insert("enabled".into(), json!(!ext_enabled));
                                    this.update_external_mcp(patch, cx);
                                }
                            })),
                    ),
            );

        let mut tray = col()
            .w_full()
            .py(px(4.))
            .rounded(px(14.))
            .bg(t.c("bg-subtle").opacity(if t.dark { 0.62 } else { 0.72 }))
            .child(ext_row);

        if !remote {
            let cli_title = t.tr("Command line", "命令行");
            let cli_line: String = if let Some(err) = cli_error {
                err
            } else if cli_loaded && cli_cmd.is_none() {
                t.tr(
                    "This build of Oinas has no command line.",
                    "这个版本的 Oinas 不带命令行。",
                )
                .to_owned()
            } else {
                t.tr(
                    "Scripts and other tools on this computer could start sessions in your projects with a command.",
                    "开启后，本机的脚本和其他工具可以用命令在你的项目里新建会话。",
                )
                .to_owned()
            };

            let cli_row = row()
                .w_full()
                .min_h(px(40. * scale))
                .px(px(14.))
                .py(px(9.))
                .gap(px(12.))
                .child(row().flex_none().w(px(17.)).justify_center().child(icon(
                    "CommandLineIcon",
                    17.,
                    t.c("text-tertiary"),
                )))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(px(13. * scale))
                                .line_height(px(18. * scale))
                                .font_weight(text_medium(cli_title))
                                .text_color(t.c("text-primary"))
                                .child(cli_title),
                        )
                        .child(
                            div()
                                .text_size(px(12.5 * scale))
                                .line_height(px(17. * scale))
                                .text_color(t.c("text-secondary"))
                                .child(cli_line),
                        ),
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(8.))
                        .when(cli_enabled && cli_cmd.is_some(), |el| {
                            el.child(
                                button_base(
                                    "builtin-cli-more",
                                    t.tr("More commands", "更多命令"),
                                    None,
                                    BtnVariant::Ghost,
                                    BtnSize::Sm,
                                    t,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.live_market.mcp_extras.cli_more_open =
                                            !this.live_market.mcp_extras.cli_more_open;
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .child(
                            toggle_switch("builtin-cli-switch", cli_enabled, t)
                                .aria_label(cli_title)
                                .when(cli_disabled, |s| s.opacity(0.5).cursor_default())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !cli_disabled
                                        && !this.live_market.mcp_extras.is_updating_cli()
                                    {
                                        this.update_cli_agents(!cli_enabled, cx);
                                    }
                                })),
                        ),
                );

            tray = tray
                .child(
                    div()
                        .ml(px(43.))
                        .mr(px(14.))
                        .h(px(1.))
                        .bg(t.c("border-subtle")),
                )
                .child(cli_row);
        }

        let heading = t.tr("Other apps on this computer", "本机其他应用");
        col()
            .w_full()
            .mt(px(34.))
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(16. * scale))
                    .line_height(px(22. * scale))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("fill-ink"))
                    .child(heading),
            )
            .child(tray)
            .when_some(ext_error, |el, err| {
                el.child(
                    div()
                        .text_size(px(12.5 * scale))
                        .text_color(t.c("warning"))
                        .child(err),
                )
            })
            .when(ext_enabled && details_open, |el| {
                el.child(self.render_external_mcp_section(window, cx))
            })
            .when(!remote && cli_enabled && cli_more_open, |el| {
                el.children(self.render_command_line_section(window, cx))
            })
    }

    /// Renders the External Agents MCP section inside Built-in Kettu MCP detail,
    /// mirroring upstream `ExternalMcpSection`: master switch, HTTP endpoint switch,
    /// port editor, stdio/HTTP config copy, bearer token reveal/copy, and
    /// real `mcp.rotateExternalToken`.
    pub(crate) fn render_external_mcp_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self
            .live_market
            .mcp_extras
            .bound_row
            .is_some_and(|r| r != self.active)
        {
            self.live_market.mcp_extras.reset_for_row();
        }
        if !self.live_market.mcp_extras.external_loaded
            && !self.live_market.mcp_extras.is_loading_external()
            && self.live.is_some()
            && self.services_ready()
        {
            self.refresh_external_mcp_status(cx);
        }

        let port_input = self.ensure_external_mcp_port_input(window, cx);
        if !self.live_market.mcp_extras.port_dirty {
            let expected = self.live_market.mcp_extras.saved_port_text();
            let current = port_input.read(cx).value().to_string();
            if current != expected {
                port_input.update(cx, |state, cx| state.set_value(expected, window, cx));
            }
        }

        let t = self.theme;
        let narrow = window.viewport_size().width <= px(760.);
        let rotating = self.live_market.mcp_extras.is_rotating();
        let updating = self.live_market.mcp_extras.is_updating_external();
        let loading = self.live_market.mcp_extras.is_loading_external();
        let can_edit = self.live_market.mcp_extras.can_edit;
        let port_dirty = self.live_market.mcp_extras.port_dirty;
        let show_token = self.live_market.mcp_extras.show_token;
        let copied_key = self.live_market.mcp_extras.copied_key;
        let error = self.live_market.mcp_extras.external_error.clone();
        let settings = self.live_market.mcp_extras.settings;
        let status = self.live_market.mcp_extras.external.clone();
        let enabled = settings.enabled;
        let http_enabled = settings.http_enabled;
        let busy = updating || rotating;

        let mut card = card_surface(t)
            .w_full()
            .p(px(14.))
            .gap(px(12.))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr(
                                                "Expose Oinas MCP to external local agents",
                                                "对外开放 Oinas 内置 MCP",
                                            )),
                                    )
                                    .child(status_pill(
                                        t,
                                        if enabled {
                                            t.tr("Enabled", "已开启")
                                        } else {
                                            t.tr("Off", "未开启")
                                        },
                                        if enabled {
                                            PillTone::Ok
                                        } else {
                                            PillTone::Neutral
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr(
                                        "Let external MCP clients on this computer orchestrate Oinas sessions, artifacts, memory, browser, devices, and terminals.",
                                        "允许本机其他 MCP 客户端（如 Claude Desktop、Cursor 或终端助手）编排 Oinas 会话、产物、记忆、浏览器、设备与终端。",
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                button_base(
                                    "market-ext-mcp-refresh",
                                    t.tr("Refresh", "刷新"),
                                    Some("RefreshIcon"),
                                    BtnVariant::Ghost,
                                    BtnSize::Xs,
                                    t,
                                )
                                .when(loading, |el| el.opacity(0.6))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_external_mcp_status(cx);
                                })),
                            )
                            .when(can_edit, |el| {
                                el.child(
                                    toggle_switch("market-ext-mcp-enable", enabled, t)
                                        .when(busy, |s| s.opacity(0.55))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !this.live_market.mcp_extras.is_updating_external() {
                                                let mut patch = serde_json::Map::new();
                                                patch.insert("enabled".into(), json!(!enabled));
                                                this.update_external_mcp(patch, cx);
                                            }
                                        })),
                                )
                            }),
                    ),
            );

        if let Some(err) = error {
            card = card.child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("tone-red-fill"))
                    .border_1()
                    .border_color(t.c("tone-red-edge"))
                    .child(icon("Alert02Icon", 14., t.c("tone-red")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(t.c("tone-red"))
                            .child(err),
                    ),
            );
        }

        if !enabled {
            return card.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(if loading && !self.live_market.mcp_extras.external_loaded {
                        t.tr("Loading external MCP status…", "正在加载外部 MCP 状态…")
                    } else {
                        t.tr(
                            "Security boundary: off by default, loopback only. Enable above to expose stdio bridge and loopback HTTP.",
                            "安全边界：默认关闭、仅限本机回环访问。开启上方开关后将生成 Stdio 桥接命令、本地 HTTP 端点与访问令牌。",
                        )
                    }),
            );
        }

        if let Some(st) = &status {
            let stats = if t.zh {
                format!(
                    "已开放 {} 个工具 · 当前连接 {} 个",
                    st.tool_count, st.active_connections
                )
            } else {
                format!(
                    "{} tools exposed · {} active connections",
                    st.tool_count, st.active_connections
                )
            };
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(stats),
            );
        }

        // Stdio bridge block: only fall back to default command/args when host status omits them.
        let (cmd, args) = match status.as_ref().and_then(|s| {
            s.bridge_command
                .as_deref()
                .map(|c| (c, s.bridge_args.clone()))
        }) {
            Some((c, a)) => (c, a),
            None => (
                "kettu",
                vec!["mcp".to_owned(), "connect".to_owned(), "kettu".to_owned()],
            ),
        };
        let bridge_line = build_stdio_command_line(cmd, &args);
        let stdio_json = build_stdio_config_json(cmd, &args);
        let bridge_line_copy = bridge_line.clone();

        card = card.child(
            col()
                .w_full()
                .gap(px(6.))
                .p(px(10.))
                .rounded(px(9.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(text_medium(
                                    t.tr("Stdio bridge (recommended)", "Stdio 桥接（推荐）"),
                                ))
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Stdio bridge (recommended)", "Stdio 桥接（推荐）")),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    button_base(
                                        "market-ext-mcp-copy-cmd",
                                        if copied_key == Some("stdio-cmd") {
                                            t.tr("Copied", "已复制")
                                        } else {
                                            t.tr("Copy command", "复制命令")
                                        },
                                        Some("Copy01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.copy_external_mcp_text(
                                                "stdio-cmd",
                                                bridge_line_copy.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        "market-ext-mcp-copy-stdio-json",
                                        if copied_key == Some("stdio-json") {
                                            t.tr("Copied", "已复制")
                                        } else {
                                            t.tr("Copy JSON", "复制 JSON 配置")
                                        },
                                        Some("Copy01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.copy_external_mcp_text(
                                                "stdio-json",
                                                stdio_json.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(t.c("bg-app"))
                        .font_family("JetBrains Mono")
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(bridge_line),
                ),
        );

        // Loopback HTTP endpoint toggle, port editor & token rotation block
        let mut http_box = col()
            .w_full()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(9.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(text_medium(t.tr(
                                        "Local Streamable HTTP endpoint",
                                        "本地 Streamable HTTP 端点",
                                    )))
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Local Streamable HTTP endpoint",
                                        "本地 Streamable HTTP 端点",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr(
                                        "Loopback HTTP endpoint on 127.0.0.1 protected by a private bearer token.",
                                        "仅监听 127.0.0.1 的本地 HTTP 端点，使用独立 Bearer 令牌鉴权。",
                                    )),
                            ),
                    )
                    .when(can_edit, |el| {
                        el.child(
                            toggle_switch("market-ext-mcp-http-enable", http_enabled, t)
                                .when(busy, |s| s.opacity(0.55))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.live_market.mcp_extras.is_updating_external() {
                                        let mut patch = serde_json::Map::new();
                                        patch.insert("httpEnabled".into(), json!(!http_enabled));
                                        this.update_external_mcp(patch, cx);
                                    }
                                })),
                        )
                    }),
            );

        if http_enabled {
            if can_edit {
                let port_input_save = port_input.clone();
                http_box = http_box.child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Port", "端口")),
                        )
                        .child(div().w(px(128.)).child(kettu_input(
                            &port_input,
                            None,
                            false,
                            28.,
                            t,
                        )))
                        .child(
                            button_base(
                                "market-ext-mcp-save-port",
                                if updating {
                                    t.tr("Applying…", "应用中…")
                                } else {
                                    t.tr("Apply", "应用")
                                },
                                None,
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .when(busy || !port_dirty, |el| el.opacity(0.55))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if this.live_market.mcp_extras.port_dirty
                                        && !this.live_market.mcp_extras.is_updating_external()
                                    {
                                        let raw = port_input_save.read(cx).value().to_string();
                                        this.submit_external_mcp_port(raw, cx);
                                    }
                                },
                            )),
                        ),
                );
            }

            if let Some(http_err) = status.as_ref().and_then(|s| s.http_error.clone()) {
                http_box = http_box.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("tone-red"))
                        .child(http_err),
                );
            }

            if let Some(url) = status.as_ref().and_then(|s| s.http_url.clone()) {
                let url_copy = url.clone();
                http_box = http_box.child(
                    div()
                        .w_full()
                        .flex()
                        .when(narrow, |el| el.flex_col().gap(px(6.)))
                        .when(!narrow, |el| {
                            el.flex_row().items_center().justify_between().gap(px(8.))
                        })
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("Endpoint", "端点地址")),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.))
                                        .text_color(t.c("text-primary"))
                                        .child(url),
                                ),
                        )
                        .child(
                            button_base(
                                "market-ext-mcp-copy-url",
                                if copied_key == Some("http-url") {
                                    t.tr("Copied", "已复制")
                                } else {
                                    t.tr("Copy", "复制")
                                },
                                Some("Copy01Icon"),
                                BtnVariant::Secondary,
                                BtnSize::Xs,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.copy_external_mcp_text("http-url", url_copy.clone(), cx);
                                },
                            )),
                        ),
                );
            }

            if let Some(token) = status.as_ref().and_then(|s| s.http_token.clone()) {
                let display_token = if show_token {
                    token.clone()
                } else {
                    status
                        .as_ref()
                        .and_then(|s| s.http_token_masked.clone())
                        .unwrap_or_else(|| mask_token_fallback(&token))
                };
                let token_copy = token.clone();
                http_box = http_box.child(
                    div()
                        .w_full()
                        .flex()
                        .when(narrow, |el| el.flex_col().gap(px(6.)))
                        .when(!narrow, |el| {
                            el.flex_row().items_center().justify_between().gap(px(8.))
                        })
                        .child(
                            row()
                                .flex_1()
                                .min_w_0()
                                .gap(px(6.))
                                .child(icon("Key01Icon", 13., t.c("text-tertiary")))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("Bearer token", "访问令牌")),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.))
                                        .text_color(t.c("text-primary"))
                                        .when(!show_token, |el| el.truncate())
                                        .child(display_token),
                                ),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    button_base(
                                        "market-ext-mcp-toggle-token",
                                        if show_token {
                                            t.tr("Hide", "隐藏")
                                        } else {
                                            t.tr("Show", "显示")
                                        },
                                        Some(if show_token {
                                            "ViewOffIcon"
                                        } else {
                                            "ViewIcon"
                                        }),
                                        BtnVariant::Ghost,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.live_market.mcp_extras.show_token =
                                                !this.live_market.mcp_extras.show_token;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        "market-ext-mcp-copy-token",
                                        if copied_key == Some("http-token") {
                                            t.tr("Copied", "已复制")
                                        } else {
                                            t.tr("Copy", "复制")
                                        },
                                        Some("Copy01Icon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.copy_external_mcp_text(
                                                "http-token",
                                                token_copy.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    button_base(
                                        "market-ext-mcp-rotate-token",
                                        if rotating {
                                            t.tr("Rotating…", "轮换中…")
                                        } else {
                                            t.tr("Rotate", "轮换")
                                        },
                                        Some("RefreshIcon"),
                                        BtnVariant::Secondary,
                                        BtnSize::Xs,
                                        t,
                                    )
                                    .when(busy, |el| el.opacity(0.6))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.rotate_external_mcp_token(cx);
                                        },
                                    )),
                                ),
                        ),
                );
            }

            if let (Some(url), Some(token)) = (
                status.as_ref().and_then(|s| s.http_url.as_deref()),
                status.as_ref().and_then(|s| s.http_token.as_deref()),
            ) {
                let http_json = build_http_config_json(url, token);
                http_box = http_box.child(
                    row().w_full().justify_end().child(
                        button_base(
                            "market-ext-mcp-copy-http-json",
                            if copied_key == Some("http-json") {
                                t.tr("Copied", "已复制")
                            } else {
                                t.tr("Copy HTTP JSON", "复制 HTTP JSON 配置")
                            },
                            Some("Copy01Icon"),
                            BtnVariant::Secondary,
                            BtnSize::Xs,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_external_mcp_text("http-json", http_json.clone(), cx);
                        })),
                    ),
                );
            }
        }

        card.child(http_box).child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Security boundary: off by default, loopback only. External agents can only operate on sessions they created.",
                    "安全边界：默认关闭、仅限本机回环访问。外部智能体仅允许操作自己创建的会话，无法修改已有主会话。",
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_tokens_are_strictly_scoped_and_isolated() {
        let mut state = State::default();
        state.pending.insert((1, 10), PendingOp::RotateToken);
        assert!(state.is_rotating());
        assert!(state.pending.remove(&(2, 10)).is_none());
        assert!(state.pending.remove(&(1, 11)).is_none());
        assert_eq!(state.pending.remove(&(1, 10)), Some(PendingOp::RotateToken));
        assert!(!state.is_rotating());
    }

    #[test]
    fn parse_external_mcp_port_validates_auto_and_bounds() {
        assert_eq!(parse_external_mcp_port(""), Ok(0));
        assert_eq!(parse_external_mcp_port("  0 "), Ok(0));
        assert_eq!(parse_external_mcp_port("1024"), Ok(1024));
        assert_eq!(parse_external_mcp_port("4568"), Ok(4568));
        assert_eq!(parse_external_mcp_port("65535"), Ok(65535));
        assert!(parse_external_mcp_port("80").is_err());
        assert!(parse_external_mcp_port("1023").is_err());
        assert!(parse_external_mcp_port("65536").is_err());
        assert!(parse_external_mcp_port("abc").is_err());
        assert!(parse_external_mcp_port("-1").is_err());
    }

    #[test]
    fn helpers_quote_mask_and_format_configs_cleanly() {
        assert_eq!(
            build_stdio_command_line("kettu", &["mcp".into(), "connect".into(), "kettu".into()]),
            "kettu mcp connect kettu"
        );
        assert_eq!(
            build_stdio_command_line("/path with space/kettu", &["mcp".into()]),
            "\"/path with space/kettu\" mcp"
        );
        assert_eq!(mask_token_fallback("short"), "••••••••••••••••");
        assert_eq!(
            mask_token_fallback("kettu_ext_1234567890abcd"),
            "kettu_ext_12••••••••••••abcd"
        );
        let http_json = build_http_config_json("http://127.0.0.1:4568/mcp", "tok-123");
        assert!(http_json.contains("Bearer tok-123"));
        assert!(http_json.contains("http://127.0.0.1:4568/mcp"));

        // Long paths and >16 bridge args must round-trip cleanly without truncation.
        let long_cmd = format!("/opt/{}/kettu-bridge", "nested-dir/".repeat(40));
        let many_args: Vec<String> = (0..22).map(|i| format!("--flag-{i}=val-{i}")).collect();
        let line = build_stdio_command_line(&long_cmd, &many_args);
        assert!(line.contains(&long_cmd));
        assert!(line.contains("--flag-21=val-21"));
        assert!(!line.contains('…'));
        let parsed_json: Value =
            serde_json::from_str(&build_stdio_config_json(&long_cmd, &many_args))
                .expect("valid stdio json");
        assert_eq!(parsed_json["mcpServers"]["kettu"]["command"], long_cmd);
        assert_eq!(
            parsed_json["mcpServers"]["kettu"]["args"]
                .as_array()
                .map(Vec::len),
            Some(22)
        );
    }

    #[test]
    fn deserializes_external_status_settings_and_discovery_notice() {
        let ext: ExternalMcpResponse = serde_json::from_value(json!({
            "external": {
                "enabled": true,
                "httpEnabled": true,
                "configuredPort": 4568,
                "httpUrl": "http://127.0.0.1:4568/mcp",
                "httpToken": "kettu_ext_1234567890abcd",
                "httpTokenMasked": "kettu_ext_12••••••••••••abcd",
                "bridgeCommand": "kettu",
                "bridgeArgs": ["mcp", "connect", "kettu"],
                "toolCount": 14,
                "activeConnections": 1
            },
            "settings": {
                "enabled": true,
                "httpEnabled": true,
                "port": 4568
            },
            "canEdit": true,
            "cli": {
                "command": "kettu",
                "args": ["agents"]
            },
            "cliSettings": {
                "enabled": true
            },
            "canEditCli": true
        }))
        .expect("valid external mcp response");
        let mut state = State::default();
        state.apply_external_response(ext);
        assert!(state.can_edit);
        assert_eq!(state.settings.port, 4568);
        assert_eq!(state.saved_port_text(), "4568");
        assert!(state.external.as_ref().is_some_and(|e| e.enabled));
        assert!(state.can_edit_cli);
        assert!(state.cli_settings.enabled);
        assert_eq!(
            state.cli,
            Some(CliAgentsWireCommand {
                command: "kettu".to_owned(),
                args: vec!["agents".to_owned()],
            })
        );

        let notice: McpDiscoveryNoticeState = serde_json::from_value(json!({
            "notice": "uuid-1",
            "newCount": 2,
            "totalCount": 5
        }))
        .expect("valid notice");
        assert_eq!(notice.notice.as_deref(), Some("uuid-1"));
        assert_eq!(notice.new_count, 2);
    }
}
