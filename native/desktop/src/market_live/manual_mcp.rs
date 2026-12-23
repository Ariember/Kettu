//! Manual MCP import, discovery, and management state machine for GPUI `--live` mode.
//!
//! Aligns directly with upstream `McpAddDialog`, `McpImportDialog`, and `McpServerPage`:
//! - Direct paste/edit preview & one-click local/remote client discovery (no extra scan confirmation)
//! - Direct one-click add from preview/discovered candidates (preview already displays the full run target)
//! - Instant enable/disable toggle without confirmation dialogs
//! - Single-step confirmation preserved strictly for server removal (matching upstream `UninstallDialog`)
//! - Links installed manual entries to full server configuration, endpoint editing, and OAuth sign-in.

use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

use super::ReceiveOutcome;

/// Maximum UTF-8 byte length accepted for manual MCP preview before rejecting locally as `text_too_long`.
const MAX_PREVIEW_BYTES: usize = 128 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ManualMcpMode {
    Preview,
    Discovered,
    Installed,
    Changed,
    Discarded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ManualMcpTransport {
    Http,
    Stdio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ManualMcpBlocked {
    Conflict,
    Sensitive,
    Ambiguous,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManualMcpRow {
    #[serde(default)]
    pub(crate) handle: String,
    #[serde(default)]
    pub(crate) server_id: Option<String>,
    pub(crate) name: String,
    pub(crate) transport: ManualMcpTransport,
    #[serde(default)]
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) on: bool,
    #[serde(default)]
    pub(crate) secret_count: usize,
    #[serde(default)]
    pub(crate) blocked: Option<ManualMcpBlocked>,
}

impl ManualMcpRow {
    pub(crate) fn is_actionable(&self) -> bool {
        self.blocked.is_none() && !self.handle.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManualMcpResponse {
    pub(crate) action: String,
    pub(crate) mode: ManualMcpMode,
    #[serde(default)]
    pub(crate) rows: Vec<ManualMcpRow>,
    #[serde(default)]
    pub(crate) errors: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManualMcpOperation {
    Enable,
    Disable,
    Remove,
}

impl ManualMcpOperation {
    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Enable => "enable",
            Self::Disable => "disable",
            Self::Remove => "remove",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManualMcpCandidateSource {
    Preview,
    Discovered,
}

/// Only destructive removal (`Remove`) opens an upstream-aligned confirmation step;
/// `Discover`, `Add`, `Enable`, and `Disable` execute directly without redundant confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ManualMcpConfirm {
    handle: String,
    operation: ManualMcpOperation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManualMcpRequestKind {
    List,
    Preview,
    Discover,
    Add,
    Manage(ManualMcpOperation),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingManualMcp {
    id: usize,
    token: u32,
    kind: ManualMcpRequestKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManualMcpDraftProblem {
    ClipboardEmpty,
    TooLong,
}

#[derive(Default)]
pub(crate) struct ManualMcpState {
    pub(crate) open: bool,
    pub(crate) manual_loaded: bool,
    pub(crate) manual_rows: Vec<ManualMcpRow>,
    pub(crate) candidates_source: Option<ManualMcpCandidateSource>,
    pub(crate) candidates: Vec<ManualMcpRow>,
    pub(crate) candidates_errors: usize,
    pub(crate) confirm: Option<ManualMcpConfirm>,
    pub(crate) error: Option<String>,
    pub(crate) draft_problem: Option<ManualMcpDraftProblem>,
    pub(crate) paste_input: Option<Entity<InputState>>,
    _paste_sub: Option<Subscription>,
    pending: Option<PendingManualMcp>,
}

impl ManualMcpState {
    pub(crate) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn matches_pending(&self, id: usize, token: u32) -> bool {
        self.pending.is_some_and(|p| p.id == id && p.token == token)
    }

    pub(crate) fn pending_kind(&self) -> Option<ManualMcpRequestKind> {
        self.pending.map(|p| p.kind)
    }

    pub(crate) fn has_host_handles(&self) -> bool {
        self.pending.is_some()
            || self.manual_rows.iter().any(|r| !r.handle.is_empty())
            || self.candidates.iter().any(|r| !r.handle.is_empty())
    }

    pub(crate) fn selected_managed(&self) -> Option<(&ManualMcpRow, ManualMcpOperation)> {
        let ManualMcpConfirm { handle, operation } = self.confirm.as_ref()?;
        let row = self
            .manual_rows
            .iter()
            .find(|row| row.is_actionable() && row.handle == *handle)?;
        Some((row, *operation))
    }

    pub(crate) fn invalidate_candidate_handles(&mut self) {
        for row in &mut self.candidates {
            row.handle.clear();
        }
    }

    pub(crate) fn invalidate_manual_handles(&mut self) {
        for row in &mut self.manual_rows {
            row.handle.clear();
        }
        self.confirm = None;
    }

    pub(crate) fn clear_candidates(&mut self) {
        self.candidates_source = None;
        self.candidates.clear();
        self.candidates_errors = 0;
    }

    pub(crate) fn close_and_clear(&mut self) -> bool {
        let had_handles = self.open || self.has_host_handles();
        *self = Self::default();
        had_handles
    }

    pub(super) fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        row_matches_active: bool,
        on_market_page: bool,
        result: Result<Value, String>,
    ) -> ReceiveOutcome {
        let Some(pending) = self.pending.take_if(|p| p.id == id && p.token == token) else {
            return ReceiveOutcome::Ignored;
        };

        if !row_matches_active || !on_market_page || !self.open {
            if !on_market_page {
                self.close_and_clear();
            }
            let should_discard = row_matches_active
                && !self.open
                && self.pending.is_none()
                && result
                    .ok()
                    .and_then(|v| serde_json::from_value::<ManualMcpResponse>(v).ok())
                    .is_some_and(|resp| {
                        resp.action == "mcpImport" && resp.mode != ManualMcpMode::Discarded
                    });
            return if should_discard {
                ReceiveOutcome::DiscardStaleManualMcp { row: id }
            } else {
                ReceiveOutcome::Ignored
            };
        }

        let parsed = match result {
            Ok(val) => match serde_json::from_value::<ManualMcpResponse>(val) {
                Ok(resp) if resp.action == "mcpImport" => Ok(resp),
                Ok(_) | Err(_) => Err("request_failed".to_owned()),
            },
            Err(code) => Err(code),
        };

        match (pending.kind, parsed) {
            (
                ManualMcpRequestKind::List,
                Ok(ManualMcpResponse {
                    mode: ManualMcpMode::Installed | ManualMcpMode::Changed,
                    rows,
                    ..
                }),
            ) => {
                self.manual_loaded = true;
                self.manual_rows = rows;
                self.error = None;
                self.draft_problem = None;
                self.confirm = None;
                ReceiveOutcome::Updated
            }
            (
                ManualMcpRequestKind::Preview,
                Ok(ManualMcpResponse {
                    mode: ManualMcpMode::Preview,
                    rows,
                    errors,
                    ..
                }),
            ) => {
                self.invalidate_manual_handles();
                self.candidates_source = Some(ManualMcpCandidateSource::Preview);
                self.candidates = rows;
                self.candidates_errors = errors;
                self.confirm = None;
                self.error = None;
                self.draft_problem = None;
                ReceiveOutcome::Updated
            }
            (
                ManualMcpRequestKind::Discover,
                Ok(ManualMcpResponse {
                    mode: ManualMcpMode::Discovered,
                    rows,
                    errors,
                    ..
                }),
            ) => {
                self.invalidate_manual_handles();
                self.candidates_source = Some(ManualMcpCandidateSource::Discovered);
                self.candidates = rows;
                self.candidates_errors = errors;
                self.confirm = None;
                self.error = None;
                self.draft_problem = None;
                ReceiveOutcome::Updated
            }
            (
                ManualMcpRequestKind::Add,
                Ok(ManualMcpResponse {
                    mode: ManualMcpMode::Installed,
                    rows,
                    ..
                }),
            ) => {
                self.manual_loaded = true;
                self.manual_rows = rows;
                self.clear_candidates();
                self.confirm = None;
                self.error = None;
                self.draft_problem = None;
                ReceiveOutcome::ManualMcpAdded
            }
            (
                ManualMcpRequestKind::Manage(operation),
                Ok(ManualMcpResponse {
                    mode: ManualMcpMode::Changed,
                    rows,
                    ..
                }),
            ) => {
                self.manual_loaded = true;
                self.manual_rows = rows;
                self.clear_candidates();
                self.confirm = None;
                self.error = None;
                self.draft_problem = None;
                ReceiveOutcome::ManualMcpChanged { operation }
            }
            (kind, Ok(_)) => {
                let code = "request_failed".to_owned();
                self.handle_request_error(kind, code)
            }
            (kind, Err(code)) => self.handle_request_error(kind, code),
        }
    }

    fn handle_request_error(&mut self, kind: ManualMcpRequestKind, code: String) -> ReceiveOutcome {
        self.error = Some(code.clone());
        match kind {
            ManualMcpRequestKind::List => {
                self.invalidate_manual_handles();
                ReceiveOutcome::Updated
            }
            ManualMcpRequestKind::Preview | ManualMcpRequestKind::Discover => {
                self.confirm = None;
                ReceiveOutcome::Updated
            }
            ManualMcpRequestKind::Add => {
                self.invalidate_candidate_handles();
                ReceiveOutcome::ManualMcpActionFailed {
                    code,
                    refresh_manual: false,
                }
            }
            ManualMcpRequestKind::Manage(_) => {
                self.invalidate_manual_handles();
                let refresh_manual = code == "conflict" || code == "not_found";
                ReceiveOutcome::ManualMcpActionFailed {
                    code,
                    refresh_manual,
                }
            }
        }
    }
}

pub(crate) fn manual_mcp_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "empty_text" | "missing_text" => t.tr(
            "Input is empty. Paste or enter an HTTP(S) URL, a command, or mcpServers JSON.",
            "内容为空，请粘贴或输入 HTTP(S) 网址、命令或 mcpServers JSON 配置。",
        ),
        "text_too_long" => t.tr(
            "Configuration text exceeds the safe preview size limit.",
            "配置文本超出安全预览长度上限。",
        ),
        "invalid_request" => t.tr(
            "Could not parse a supported MCP configuration. Enter an HTTP(S) URL, a command, or an mcpServers JSON block.",
            "未能解析出受支持的 MCP 配置。请输入 HTTP(S) 网址、命令或 mcpServers JSON 配置。",
        ),
        "conflict" => t.tr(
            "The preview handle expired or the MCP server list changed. Refresh or preview again.",
            "当前预览已过期或宿主机 MCP 配置已变化，请刷新列表或重新预览。",
        ),
        "not_found" => t.tr(
            "This manual MCP entry is no longer available on the host. Refresh to reload.",
            "该手动 MCP 条目在宿主机上已失效，请刷新后重试。",
        ),
        "operation_restricted" => t.tr(
            "Manual MCP changes are not permitted on this host right now.",
            "当前主机模式下暂不允许修改手动 MCP 配置。",
        ),
        _ => t.tr(
            "Manual MCP request failed on the host. Retry to try again.",
            "宿主执行手动 MCP 操作失败，请重试。",
        ),
    }
}

pub(crate) fn manual_mcp_draft_problem_label(
    problem: ManualMcpDraftProblem,
    t: Theme,
) -> &'static str {
    match problem {
        ManualMcpDraftProblem::ClipboardEmpty => t.tr(
            "No text found. Paste or copy an HTTP(S) URL, command, or mcpServers JSON first.",
            "未检测到可用文本。请先复制或输入 HTTP(S) 网址、命令或 mcpServers JSON。",
        ),
        ManualMcpDraftProblem::TooLong => t.tr(
            "Configuration text exceeds the 128 KB preview limit.",
            "配置文本超出 128 KB 预览长度上限。",
        ),
    }
}

pub(crate) fn manual_mcp_blocked_label(reason: ManualMcpBlocked, t: Theme) -> &'static str {
    match reason {
        ManualMcpBlocked::Conflict => t.tr("Name conflict", "名称冲突"),
        ManualMcpBlocked::Sensitive => t.tr("Sensitive data", "含敏感参数"),
        ManualMcpBlocked::Ambiguous => t.tr("Multiple sources", "多来源差异"),
        ManualMcpBlocked::Unsupported => t.tr("Unsupported", "暂不支持"),
    }
}

pub(crate) fn manual_mcp_blocked_detail(reason: ManualMcpBlocked, t: Theme) -> &'static str {
    match reason {
        ManualMcpBlocked::Conflict => t.tr(
            "A server with this name already exists or uses a reserved name.",
            "同名服务器已存在或使用了保留名称。",
        ),
        ManualMcpBlocked::Sensitive => t.tr(
            "Contains credentials embedded in a URL (user:pass@host).",
            "包含嵌入在 URL 中的凭据（user:pass@host）。",
        ),
        ManualMcpBlocked::Ambiguous => t.tr(
            "This entry is project-scoped or differs across multiple client configs.",
            "该条目与特定项目路径绑定或在多个客户端配置间存在差异。",
        ),
        ManualMcpBlocked::Unsupported => t.tr(
            "This command or transport format is not supported for quick manual import.",
            "当前命令形态或传输方式暂不支持快速导入。",
        ),
    }
}

pub(crate) fn validate_preview_text(raw: &str) -> Result<(), ManualMcpDraftProblem> {
    if raw.trim().is_empty() {
        return Err(ManualMcpDraftProblem::ClipboardEmpty);
    }
    if raw.len() > MAX_PREVIEW_BYTES {
        return Err(ManualMcpDraftProblem::TooLong);
    }
    Ok(())
}

impl Workbench {
    /// Available on both local and paired remote hosts (authorization is enforced by the host
    /// and `MarketMcpImport` / `remoteAdmin` rather than artificially read-only locked in GPUI).
    pub(crate) fn can_use_live_manual_mcp(&self) -> bool {
        self.live.is_some()
    }

    pub(crate) fn ensure_live_manual_mcp_paste_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = self.live_market.manual_mcp.paste_input.clone() {
            return existing;
        }
        let ph = self
            .theme
            .tr(
                "Paste an HTTP(S) URL, command, or mcpServers JSON…",
                "粘贴或输入 HTTP(S) 网址、命令或 mcpServers JSON…",
            )
            .to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, inp, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } if !inp.read(cx).is_composing() => {
                    let text = inp.read(cx).value().to_string();
                    if !text.trim().is_empty() {
                        this.submit_live_manual_mcp_text(text, cx);
                    }
                }
                InputEvent::Change => {
                    this.live_market.manual_mcp.draft_problem = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        self.live_market.manual_mcp.paste_input = Some(input.clone());
        self.live_market.manual_mcp._paste_sub = Some(sub);
        input
    }

    /// Resolves the installed host `server_id` corresponding to a managed manual MCP row
    /// so the UI can jump directly to endpoint/header editing, tools, and OAuth sign-in.
    pub(crate) fn resolve_manual_mcp_server_id(&self, row: &ManualMcpRow) -> Option<String> {
        if let Some(id) = row
            .server_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(id.to_owned());
        }
        let overview = self.live_market.overview.as_ref()?;
        if let Some(found) = overview
            .mcp
            .servers
            .iter()
            .find(|s| s.server_id == row.name)
        {
            return Some(found.server_id.clone());
        }
        let manual_ids: Vec<&str> = overview
            .mcp
            .servers
            .iter()
            .map(|s| s.server_id.as_str())
            .filter(|id| id.starts_with("manual:"))
            .collect();
        if manual_ids.len() == 1 && self.live_market.manual_mcp.manual_rows.len() == 1 {
            return Some(manual_ids[0].to_owned());
        }
        None
    }

    pub(crate) fn discard_live_manual_mcp_on_row(&mut self, row: usize, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        let _ = self.send_service("market", row, json!({ "action": "discardMcp" }), cx);
    }

    pub(super) fn discard_live_manual_mcp_quiet(&mut self, cx: &mut Context<Self>) {
        let old_row = self.live_market.bound_row;
        let had_handles = self.live_market.manual_mcp.close_and_clear();
        if had_handles && let Some(row) = old_row {
            self.discard_live_manual_mcp_on_row(row, cx);
        }
    }

    /// Closes the manual MCP panel, clears all local handles/confirmations, and releases
    /// any staged one-time handles on the host.
    pub(crate) fn close_live_manual_mcp(&mut self, cx: &mut Context<Self>) {
        self.discard_live_manual_mcp_quiet(cx);
        cx.notify();
    }

    /// Cleanup hook for main-thread navigation when leaving `Page::Marketplace`.
    pub(crate) fn leave_live_market(&mut self, cx: &mut Context<Self>) {
        self.dismiss_plugin_review(cx);
        self.discard_live_plugin_preview_quiet(cx);
        self.discard_live_manual_mcp_quiet(cx);
        cx.notify();
    }

    pub(crate) fn open_live_manual_mcp(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.rebind_live_market_row(id, cx);
        if self.live_market.manual_mcp.open {
            if !self.live_market.manual_mcp.is_busy()
                && self.live_market.manual_mcp.candidates_source.is_none()
            {
                self.request_live_manual_mcp_list(cx);
            }
            cx.notify();
            return;
        }
        self.live_market.manual_mcp.open = true;
        self.live_market.manual_mcp.error = None;
        self.live_market.manual_mcp.draft_problem = None;
        self.request_live_manual_mcp_list(cx);
        cx.notify();
    }

    pub(crate) fn request_live_manual_mcp_list(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        if !self.live_market.manual_mcp.open || self.live_market.manual_mcp.is_busy() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        if let Some(token) = self.send_service("market", id, json!({ "action": "manualMcp" }), cx) {
            self.live_market.manual_mcp.pending = Some(PendingManualMcp {
                id,
                token,
                kind: ManualMcpRequestKind::List,
            });
            self.live_market.manual_mcp.error = None;
            self.live_market.manual_mcp.draft_problem = None;
            cx.notify();
        } else {
            self.live_market.manual_mcp.error = Some("request_failed".to_owned());
            cx.notify();
        }
    }

    /// Reads the system clipboard and submits it directly for preview (and populates the
    /// editable input box when present so the user can inspect or adjust their config).
    pub(crate) fn preview_live_manual_mcp_from_clipboard(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        if !self.live_market.manual_mcp.open || self.live_market.manual_mcp.is_busy() {
            return;
        }
        let Some(raw) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.live_market.manual_mcp.draft_problem = Some(ManualMcpDraftProblem::ClipboardEmpty);
            self.live_market.manual_mcp.error = None;
            cx.notify();
            return;
        };
        self.submit_live_manual_mcp_text(raw, cx);
    }

    /// Submits user-entered or pasted configuration text directly to `previewMcp`.
    pub(crate) fn submit_live_manual_mcp_text(&mut self, raw: String, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        if !self.live_market.manual_mcp.open || self.live_market.manual_mcp.is_busy() {
            return;
        }
        if let Err(problem) = validate_preview_text(&raw) {
            self.live_market.manual_mcp.draft_problem = Some(problem);
            self.live_market.manual_mcp.error = None;
            cx.notify();
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "previewMcp",
            "text": raw,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.manual_mcp.pending = Some(PendingManualMcp {
                id,
                token,
                kind: ManualMcpRequestKind::Preview,
            });
            self.live_market.manual_mcp.confirm = None;
            self.live_market.manual_mcp.error = None;
            self.live_market.manual_mcp.draft_problem = None;
            cx.notify();
        } else {
            self.live_market.manual_mcp.error = Some("request_failed".to_owned());
            cx.notify();
        }
    }

    /// Starts read-only client MCP discovery immediately (matching upstream `McpImportDialog`,
    /// which scans directly without an extra scan-confirmation step).
    pub(crate) fn discover_live_manual_mcp(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        if !self.live_market.manual_mcp.open || self.live_market.manual_mcp.is_busy() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let payload = json!({
            "action": "discoverMcp",
            "confirmed": true,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.manual_mcp.pending = Some(PendingManualMcp {
                id,
                token,
                kind: ManualMcpRequestKind::Discover,
            });
            self.live_market.manual_mcp.confirm = None;
            self.live_market.manual_mcp.error = None;
            self.live_market.manual_mcp.draft_problem = None;
            cx.notify();
        } else {
            self.live_market.manual_mcp.error = Some("request_failed".to_owned());
            cx.notify();
        }
    }

    /// Adds a previewed/discovered MCP server directly on click (matching upstream `ReviewChoices`,
    /// where the preview row already shows the run target and clicking Add imports immediately).
    pub(crate) fn add_live_manual_mcp_candidate(&mut self, handle: String, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        if !self.live_market.manual_mcp.open || self.live_market.manual_mcp.is_busy() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let valid = self
            .live_market
            .manual_mcp
            .candidates
            .iter()
            .any(|row| row.is_actionable() && row.handle == handle);
        if !valid {
            return;
        }
        let payload = json!({
            "action": "addMcp",
            "handle": handle,
            "confirmed": true,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.manual_mcp.pending = Some(PendingManualMcp {
                id,
                token,
                kind: ManualMcpRequestKind::Add,
            });
            self.live_market.manual_mcp.confirm = None;
            self.live_market.manual_mcp.error = None;
            cx.notify();
        } else {
            self.live_market.manual_mcp.invalidate_candidate_handles();
            self.live_market.manual_mcp.error = Some("request_failed".to_owned());
            self.notice(manual_mcp_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    fn execute_live_manual_mcp_manage(
        &mut self,
        handle: String,
        operation: ManualMcpOperation,
        cx: &mut Context<Self>,
    ) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        if !self.live_market.manual_mcp.open || self.live_market.manual_mcp.is_busy() {
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            return;
        }
        let valid = self
            .live_market
            .manual_mcp
            .manual_rows
            .iter()
            .any(|row| row.is_actionable() && row.handle == handle);
        if !valid {
            self.live_market.manual_mcp.confirm = None;
            cx.notify();
            return;
        }
        let payload = json!({
            "action": "manageMcp",
            "handle": handle,
            "operation": operation.as_wire(),
            "confirmed": true,
        });
        if let Some(token) = self.send_service("market", id, payload, cx) {
            self.live_market.manual_mcp.pending = Some(PendingManualMcp {
                id,
                token,
                kind: ManualMcpRequestKind::Manage(operation),
            });
            self.live_market.manual_mcp.confirm = None;
            self.live_market.manual_mcp.error = None;
            cx.notify();
        } else {
            self.live_market.manual_mcp.invalidate_manual_handles();
            self.live_market.manual_mcp.error = Some("request_failed".to_owned());
            self.notice(manual_mcp_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

    /// Toggles a saved manual MCP server on or off immediately without a confirmation dialog
    /// (matching upstream `SettingSwitch` in `McpServerPage`).
    pub(crate) fn toggle_live_manual_mcp_enabled(
        &mut self,
        handle: String,
        enable: bool,
        cx: &mut Context<Self>,
    ) {
        let operation = if enable {
            ManualMcpOperation::Enable
        } else {
            ManualMcpOperation::Disable
        };
        self.execute_live_manual_mcp_manage(handle, operation, cx);
    }

    /// Upstream-aligned management entry point: `Enable`/`Disable` execute immediately;
    /// only `Remove` opens the single-step uninstall confirmation (matching upstream `UninstallDialog`).
    pub(crate) fn stage_live_manual_mcp_manage_confirm(
        &mut self,
        handle: String,
        operation: ManualMcpOperation,
        cx: &mut Context<Self>,
    ) {
        if !self.can_use_live_manual_mcp()
            || !self.live_market.manual_mcp.open
            || self.live_market.manual_mcp.is_busy()
        {
            return;
        }
        if operation != ManualMcpOperation::Remove {
            self.execute_live_manual_mcp_manage(handle, operation, cx);
            return;
        }
        let valid = self
            .live_market
            .manual_mcp
            .manual_rows
            .iter()
            .any(|row| row.is_actionable() && row.handle == handle);
        if !valid {
            return;
        }
        self.live_market.manual_mcp.confirm = Some(ManualMcpConfirm { handle, operation });
        self.live_market.manual_mcp.error = None;
        self.live_market.manual_mcp.draft_problem = None;
        cx.notify();
    }

    pub(crate) fn confirm_live_manual_mcp_manage(&mut self, cx: &mut Context<Self>) {
        let Some((handle, operation)) = self
            .live_market
            .manual_mcp
            .selected_managed()
            .map(|(row, op)| (row.handle.clone(), op))
        else {
            self.live_market.manual_mcp.confirm = None;
            cx.notify();
            return;
        };
        self.execute_live_manual_mcp_manage(handle, operation, cx);
    }

    pub(crate) fn cancel_live_manual_mcp_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_market.manual_mcp.is_busy() {
            return;
        }
        self.live_market.manual_mcp.confirm = None;
        self.live_market.manual_mcp.error = None;
        cx.notify();
    }

    /// Leaves candidate preview/discovery review, discards host preview handles, and
    /// reloads fresh management handles for currently saved manual MCP servers.
    pub(crate) fn discard_live_manual_mcp_candidates(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || self.live_market.manual_mcp.is_busy() {
            return;
        }
        self.live_market.manual_mcp.clear_candidates();
        self.live_market.manual_mcp.error = None;
        self.live_market.manual_mcp.draft_problem = None;
        if let Some(row) = self.live_market.bound_row {
            self.discard_live_manual_mcp_on_row(row, cx);
        }
        self.request_live_manual_mcp_list(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market_live::State;

    fn sample_row_json(
        handle: &str,
        name: &str,
        transport: &str,
        target: &str,
        on: bool,
        secret_count: usize,
        blocked: Option<&str>,
    ) -> Value {
        let mut obj = json!({
            "handle": handle,
            "name": name,
            "transport": transport,
            "target": target,
            "on": on,
            "secretCount": secret_count,
        });
        if let Some(reason) = blocked {
            obj["blocked"] = Value::String(reason.to_owned());
        }
        obj
    }

    #[test]
    fn preview_and_discovery_populate_candidates_and_mark_actionable_rows() {
        let mut state = State::default();
        state.rebind_row(0);
        state.manual_mcp.open = true;
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 0,
            token: 10,
            kind: ManualMcpRequestKind::Preview,
        });

        let payload = json!({
            "action": "mcpImport",
            "mode": "preview",
            "rows": [
                sample_row_json(
                    "mh_valid_01",
                    "docs",
                    "http",
                    "https://mcp.example.com/mcp",
                    true,
                    1,
                    None,
                ),
                sample_row_json(
                    "mh_blocked_02",
                    "bad-env",
                    "stdio",
                    "",
                    false,
                    2,
                    Some("sensitive"),
                ),
                sample_row_json(
                    "",
                    "no-handle",
                    "stdio",
                    "[\"npx\",\"-y\",\"@example/mcp\"]",
                    false,
                    0,
                    None,
                ),
            ],
            "errors": 1
        });

        assert!(matches!(
            state.apply_response_with_page(0, 10, 0, true, Ok(payload)),
            ReceiveOutcome::Updated
        ));
        assert_eq!(
            state.manual_mcp.candidates_source,
            Some(ManualMcpCandidateSource::Preview)
        );
        assert_eq!(state.manual_mcp.candidates.len(), 3);
        assert_eq!(state.manual_mcp.candidates_errors, 1);
        assert!(state.manual_mcp.candidates[0].is_actionable());
        assert_eq!(state.manual_mcp.candidates[0].secret_count, 1);
        assert!(!state.manual_mcp.candidates[1].is_actionable());
        assert_eq!(
            state.manual_mcp.candidates[1].blocked,
            Some(ManualMcpBlocked::Sensitive)
        );
        assert!(!state.manual_mcp.candidates[2].is_actionable());
    }

    #[test]
    fn add_and_manage_replace_manual_rows_and_support_optional_server_id() {
        let mut state = State::default();
        state.rebind_row(1);
        state.manual_mcp.open = true;
        state.manual_mcp.candidates_source = Some(ManualMcpCandidateSource::Discovered);
        state.manual_mcp.candidates = vec![ManualMcpRow {
            handle: "mh_add_01".to_owned(),
            server_id: None,
            name: "filesystem".to_owned(),
            transport: ManualMcpTransport::Stdio,
            target: r#"["npx","-y","@modelcontextprotocol/server-everything"]"#.to_owned(),
            on: false,
            secret_count: 0,
            blocked: None,
        }];
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 1,
            token: 21,
            kind: ManualMcpRequestKind::Add,
        });

        let wrong_mode = json!({
            "action": "mcpImport",
            "mode": "preview",
            "rows": [],
            "errors": 0
        });
        assert!(matches!(
            state.apply_response_with_page(1, 21, 1, true, Ok(wrong_mode)),
            ReceiveOutcome::ManualMcpActionFailed {
                ref code,
                refresh_manual: false
            } if code == "request_failed"
        ));
        assert!(state.manual_mcp.candidates[0].handle.is_empty());

        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 1,
            token: 22,
            kind: ManualMcpRequestKind::Add,
        });
        let mut installed_row = sample_row_json(
            "mh_live_01",
            "filesystem",
            "stdio",
            r#"["npx","-y","@modelcontextprotocol/server-everything"]"#,
            true,
            0,
            None,
        );
        installed_row["serverId"] = Value::String("manual:1111".to_owned());
        let installed = json!({
            "action": "mcpImport",
            "mode": "installed",
            "rows": [installed_row],
            "errors": 0
        });
        assert!(matches!(
            state.apply_response_with_page(1, 22, 1, true, Ok(installed)),
            ReceiveOutcome::ManualMcpAdded
        ));
        assert!(state.manual_mcp.candidates.is_empty());
        assert!(state.manual_mcp.candidates_source.is_none());
        assert_eq!(state.manual_mcp.manual_rows.len(), 1);
        assert_eq!(
            state.manual_mcp.manual_rows[0].server_id.as_deref(),
            Some("manual:1111")
        );

        // Immediate disable response updates manual list without confirm state.
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 1,
            token: 24,
            kind: ManualMcpRequestKind::Manage(ManualMcpOperation::Disable),
        });
        let changed = json!({
            "action": "mcpImport",
            "mode": "changed",
            "rows": [sample_row_json(
                "mh_live_02",
                "filesystem",
                "stdio",
                r#"["npx","-y","@modelcontextprotocol/server-everything"]"#,
                false,
                0,
                None,
            )],
            "errors": 0
        });
        assert!(matches!(
            state.apply_response_with_page(1, 24, 1, true, Ok(changed)),
            ReceiveOutcome::ManualMcpChanged {
                operation: ManualMcpOperation::Disable
            }
        ));
        assert!(!state.manual_mcp.manual_rows[0].on);
        assert!(state.manual_mcp.confirm.is_none());
    }

    #[test]
    fn late_or_wrong_row_or_closed_panel_responses_never_mutate_and_discard_stale_handles() {
        let mut state = State::default();
        state.rebind_row(0);
        state.manual_mcp.open = true;
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 0,
            token: 30,
            kind: ManualMcpRequestKind::Discover,
        });

        let discovered = json!({
            "action": "mcpImport",
            "mode": "discovered",
            "rows": [sample_row_json(
                "mh_disc_01",
                "docs",
                "http",
                "https://mcp.example.com/mcp",
                false,
                0,
                None,
            )],
            "errors": 0
        });

        assert!(matches!(
            state.apply_response_with_page(0, 99, 0, true, Ok(discovered.clone())),
            ReceiveOutcome::Ignored
        ));
        assert!(state.manual_mcp.is_busy());

        state.manual_mcp.open = false;
        assert!(matches!(
            state.apply_response_with_page(0, 30, 0, true, Ok(discovered.clone())),
            ReceiveOutcome::DiscardStaleManualMcp { row: 0 }
        ));
        assert!(state.manual_mcp.candidates.is_empty());

        state.manual_mcp.open = true;
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 0,
            token: 31,
            kind: ManualMcpRequestKind::Discover,
        });
        assert!(matches!(
            state.apply_response_with_page(0, 31, 0, false, Ok(discovered.clone())),
            ReceiveOutcome::DiscardStaleManualMcp { row: 0 }
        ));
        assert!(!state.manual_mcp.open);

        state.manual_mcp.open = true;
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 0,
            token: 32,
            kind: ManualMcpRequestKind::Preview,
        });
        state.rebind_row(2);
        assert!(!state.manual_mcp.open);
        assert!(matches!(
            state.apply_response_with_page(0, 32, 2, true, Ok(discovered)),
            ReceiveOutcome::Ignored
        ));
    }

    #[test]
    fn draft_validation_rejects_empty_and_oversized_text() {
        assert_eq!(
            validate_preview_text(""),
            Err(ManualMcpDraftProblem::ClipboardEmpty)
        );
        assert_eq!(
            validate_preview_text("   \r\n\t  "),
            Err(ManualMcpDraftProblem::ClipboardEmpty)
        );
        let huge = "a".repeat(MAX_PREVIEW_BYTES + 1);
        assert_eq!(
            validate_preview_text(&huge),
            Err(ManualMcpDraftProblem::TooLong)
        );
        assert_eq!(validate_preview_text("https://mcp.example.com/mcp"), Ok(()));
    }

    #[test]
    fn only_remove_confirm_is_selected_for_managed_rows() {
        let mut state = State::default();
        state.rebind_row(0);
        state.manual_mcp.open = true;
        state.manual_mcp.manual_rows = vec![ManualMcpRow {
            handle: "mh_m_01".to_owned(),
            server_id: Some("manual:abc".to_owned()),
            name: "docs".to_owned(),
            transport: ManualMcpTransport::Http,
            target: "https://mcp.example.com/mcp".to_owned(),
            on: true,
            secret_count: 1,
            blocked: None,
        }];
        state.manual_mcp.confirm = Some(ManualMcpConfirm {
            handle: "mh_m_01".to_owned(),
            operation: ManualMcpOperation::Remove,
        });
        let (row, op) = state
            .manual_mcp
            .selected_managed()
            .expect("selected remove target");
        assert_eq!(row.name, "docs");
        assert_eq!(op, ManualMcpOperation::Remove);

        assert!(state.manual_mcp.close_and_clear());
        assert!(!state.manual_mcp.close_and_clear());
    }
}
