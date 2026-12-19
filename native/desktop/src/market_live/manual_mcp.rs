//! Local-only manual MCP import and management state machine for GPUI `--live` mode.
//!
//! Enforces strict one-shot clipboard submission (dropping plaintext drafts immediately),
//! read-only preview/discovery before explicit single-item confirmation, single-use host
//! handles bound to the active session row, and full isolation from remote/demo modes.

use gpui::Context;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Workbench, ui::Theme};

use super::ReceiveOutcome;

/// Maximum UTF-8 byte length accepted from clipboard before rejecting locally as `text_too_long`.
const MAX_CLIPBOARD_PREVIEW_BYTES: usize = 128 * 1024;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ManualMcpConfirm {
    Discover,
    Add {
        handle: String,
    },
    Manage {
        handle: String,
        operation: ManualMcpOperation,
    },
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

    pub(crate) fn selected_candidate(&self) -> Option<&ManualMcpRow> {
        let ManualMcpConfirm::Add { handle } = self.confirm.as_ref()? else {
            return None;
        };
        self.candidates
            .iter()
            .find(|row| row.is_actionable() && row.handle == *handle)
    }

    pub(crate) fn selected_managed(&self) -> Option<(&ManualMcpRow, ManualMcpOperation)> {
        let ManualMcpConfirm::Manage { handle, operation } = self.confirm.as_ref()? else {
            return None;
        };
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
        if matches!(self.confirm, Some(ManualMcpConfirm::Add { .. })) {
            self.confirm = None;
        }
    }

    pub(crate) fn invalidate_manual_handles(&mut self) {
        for row in &mut self.manual_rows {
            row.handle.clear();
        }
        if matches!(self.confirm, Some(ManualMcpConfirm::Manage { .. })) {
            self.confirm = None;
        }
    }

    pub(crate) fn clear_candidates(&mut self) {
        self.candidates_source = None;
        self.candidates.clear();
        self.candidates_errors = 0;
        if matches!(
            self.confirm,
            Some(ManualMcpConfirm::Add { .. } | ManualMcpConfirm::Discover)
        ) {
            self.confirm = None;
        }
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
                if matches!(self.confirm, Some(ManualMcpConfirm::Manage { .. })) {
                    self.confirm = None;
                }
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
            "Clipboard text is empty. Copy a URL, npx/uvx command, or mcpServers JSON first.",
            "剪贴板内容为空，请先复制安全的 HTTPS 网址、常用 npx/uvx 命令或 mcpServers JSON 配置。",
        ),
        "text_too_long" => t.tr(
            "Pasted configuration is too large to preview safely.",
            "粘贴的配置内容过长，无法安全预览。",
        ),
        "invalid_request" => t.tr(
            "Could not parse a supported MCP configuration. Paste a safe HTTPS URL, an npx/uvx command, or an mcpServers JSON block.",
            "未能解析出受支持的 MCP 配置。请粘贴安全的 HTTPS 网址、常用 npx/uvx 命令或 mcpServers JSON 配置。",
        ),
        "conflict" => t.tr(
            "This preview handle expired or the host MCP list changed. Refresh or preview again before continuing.",
            "当前预览句柄已过期或宿主机 MCP 配置已变化，请刷新列表或重新预览后再操作。",
        ),
        "not_found" => t.tr(
            "This manual MCP entry or one-time handle is no longer valid on the host. Refresh to reload.",
            "该手动 MCP 条目或一次性句柄在宿主机上已失效，请刷新后重试。",
        ),
        "operation_restricted" => t.tr(
            "Manual MCP import and management are only available on this computer's local host.",
            "手动 MCP 添加与管理仅在本机宿主模式下开放。",
        ),
        _ => t.tr(
            "Manual MCP request failed on the local host. Retry to try again.",
            "本机宿主执行手动 MCP 操作失败，请重试。",
        ),
    }
}

pub(crate) fn manual_mcp_draft_problem_label(
    problem: ManualMcpDraftProblem,
    t: Theme,
) -> &'static str {
    match problem {
        ManualMcpDraftProblem::ClipboardEmpty => t.tr(
            "Clipboard does not contain text. Copy a safe HTTPS URL, npx/uvx command, or mcpServers JSON, then click paste again.",
            "系统剪贴板不含可用文本。请先复制安全的 HTTPS 网址、常用 npx/uvx 命令或 mcpServers JSON，再点击粘贴送审。",
        ),
        ManualMcpDraftProblem::TooLong => t.tr(
            "Clipboard text exceeds the safe preview size limit and was discarded immediately.",
            "剪贴板文本超出安全预览长度上限，已立即丢弃。",
        ),
    }
}

pub(crate) fn manual_mcp_blocked_label(reason: ManualMcpBlocked, t: Theme) -> &'static str {
    match reason {
        ManualMcpBlocked::Conflict => t.tr("Name conflict", "名称冲突"),
        ManualMcpBlocked::Sensitive => t.tr("Sensitive data", "含敏感参数"),
        ManualMcpBlocked::Ambiguous => t.tr("Ambiguous source", "来源歧义"),
        ManualMcpBlocked::Unsupported => t.tr("Unsupported", "暂不支持"),
    }
}

pub(crate) fn manual_mcp_blocked_detail(reason: ManualMcpBlocked, t: Theme) -> &'static str {
    match reason {
        ManualMcpBlocked::Conflict => t.tr(
            "A server with this name already exists or uses a reserved name. No replacement is performed here.",
            "同名服务器已存在或使用了保留名称，此处不执行替换写入。",
        ),
        ManualMcpBlocked::Sensitive => t.tr(
            "Rejected because the configuration includes credentialed URLs, sensitive arguments, or dangerous environment fields.",
            "配置包含带凭据 URL、敏感参数或危险环境变量（如可劫持执行的字段），已拒绝。",
        ),
        ManualMcpBlocked::Ambiguous => t.tr(
            "Rejected because this entry is project-scoped or differs across multiple local client sources.",
            "该条目与特定项目路径绑定或在多个客户端配置间存在冲突，已拒绝。",
        ),
        ManualMcpBlocked::Unsupported => t.tr(
            "Rejected because this command or transport cannot be safely verified and displayed in full here.",
            "当前命令形态或传输方式无法在此安全校验并完整展示，已拒绝。",
        ),
    }
}

pub(crate) fn validate_preview_text(raw: &str) -> Result<(), ManualMcpDraftProblem> {
    if raw.trim().is_empty() {
        return Err(ManualMcpDraftProblem::ClipboardEmpty);
    }
    if raw.len() > MAX_CLIPBOARD_PREVIEW_BYTES {
        return Err(ManualMcpDraftProblem::TooLong);
    }
    Ok(())
}

impl Workbench {
    pub(crate) fn can_use_live_manual_mcp(&self) -> bool {
        self.live.is_some() && !self.is_remote_workspace()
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

    /// Closes the manual MCP panel, clears all local handles/confirmations, and tells the
    /// local host to release any staged one-time handles. Main-thread page navigation can
    /// also call this when leaving `Page::Marketplace`.
    pub(crate) fn close_live_manual_mcp(&mut self, cx: &mut Context<Self>) {
        self.discard_live_manual_mcp_quiet(cx);
        cx.notify();
    }

    /// Cleanup hook for main-thread navigation when leaving `Page::Marketplace`.
    /// Discards staged plugin install plans and staged manual MCP handles.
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

    /// Reads the system clipboard ONCE on explicit user click, submits the raw text to the
    /// local host for read-only safe preview, and immediately clears/drops the plaintext buffer.
    pub(crate) fn preview_live_manual_mcp_from_clipboard(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        if !self.live_market.manual_mcp.open || self.live_market.manual_mcp.is_busy() {
            return;
        }
        let Some(mut raw) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            self.live_market.manual_mcp.draft_problem = Some(ManualMcpDraftProblem::ClipboardEmpty);
            self.live_market.manual_mcp.error = None;
            cx.notify();
            return;
        };
        self.submit_live_manual_mcp_preview_text(&mut raw, cx);
        raw.clear();
        drop(raw);
    }

    fn submit_live_manual_mcp_preview_text(&mut self, raw: &mut String, cx: &mut Context<Self>) {
        if let Err(problem) = validate_preview_text(raw) {
            raw.clear();
            self.live_market.manual_mcp.draft_problem = Some(problem);
            self.live_market.manual_mcp.error = None;
            cx.notify();
            return;
        }
        let id = self.active;
        if self.live_market.bound_row != Some(id) {
            raw.clear();
            return;
        }
        let payload = json!({
            "action": "previewMcp",
            "text": raw.as_str(),
        });
        raw.clear();
        let sent = self.send_service("market", id, payload, cx);
        if let Some(token) = sent {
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

    pub(crate) fn stage_live_manual_mcp_discover_confirm(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp()
            || !self.live_market.manual_mcp.open
            || self.live_market.manual_mcp.is_busy()
        {
            return;
        }
        self.live_market.manual_mcp.confirm = Some(ManualMcpConfirm::Discover);
        self.live_market.manual_mcp.error = None;
        self.live_market.manual_mcp.draft_problem = None;
        cx.notify();
    }

    pub(crate) fn confirm_live_manual_mcp_discover(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_live_manual_mcp() || !self.services_ready() {
            return;
        }
        if !self.live_market.manual_mcp.open
            || self.live_market.manual_mcp.is_busy()
            || !matches!(
                self.live_market.manual_mcp.confirm,
                Some(ManualMcpConfirm::Discover)
            )
        {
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
            self.live_market.manual_mcp.error = None;
            self.live_market.manual_mcp.draft_problem = None;
            cx.notify();
        } else {
            self.live_market.manual_mcp.error = Some("request_failed".to_owned());
            cx.notify();
        }
    }

    pub(crate) fn select_live_manual_mcp_candidate(
        &mut self,
        handle: String,
        cx: &mut Context<Self>,
    ) {
        if !self.can_use_live_manual_mcp()
            || !self.live_market.manual_mcp.open
            || self.live_market.manual_mcp.is_busy()
        {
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
        self.live_market.manual_mcp.confirm = Some(ManualMcpConfirm::Add { handle });
        self.live_market.manual_mcp.error = None;
        self.live_market.manual_mcp.draft_problem = None;
        cx.notify();
    }

    pub(crate) fn confirm_live_manual_mcp_add(&mut self, cx: &mut Context<Self>) {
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
        let Some(handle) = self
            .live_market
            .manual_mcp
            .selected_candidate()
            .map(|row| row.handle.clone())
        else {
            self.live_market.manual_mcp.confirm = None;
            cx.notify();
            return;
        };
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
            self.live_market.manual_mcp.error = None;
            cx.notify();
        } else {
            self.live_market.manual_mcp.invalidate_candidate_handles();
            self.live_market.manual_mcp.error = Some("request_failed".to_owned());
            self.notice(manual_mcp_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
    }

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
        let valid = self
            .live_market
            .manual_mcp
            .manual_rows
            .iter()
            .any(|row| row.is_actionable() && row.handle == handle);
        if !valid {
            return;
        }
        self.live_market.manual_mcp.confirm = Some(ManualMcpConfirm::Manage { handle, operation });
        self.live_market.manual_mcp.error = None;
        self.live_market.manual_mcp.draft_problem = None;
        cx.notify();
    }

    pub(crate) fn confirm_live_manual_mcp_manage(&mut self, cx: &mut Context<Self>) {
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
            self.live_market.manual_mcp.error = None;
            cx.notify();
        } else {
            self.live_market.manual_mcp.invalidate_manual_handles();
            self.live_market.manual_mcp.error = Some("request_failed".to_owned());
            self.notice(manual_mcp_error_label("request_failed", self.theme), cx);
            cx.notify();
        }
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
    fn preview_and_discovery_populate_candidates_and_reject_blocked_rows() {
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
        assert!(state.manual_mcp.candidates[1].target.is_empty());
        // Empty handle is never actionable even without a blocked tag.
        assert!(!state.manual_mcp.candidates[2].is_actionable());

        // Selecting a blocked handle never yields a valid confirmation target.
        state.manual_mcp.confirm = Some(ManualMcpConfirm::Add {
            handle: "mh_blocked_02".to_owned(),
        });
        assert!(state.manual_mcp.selected_candidate().is_none());

        state.manual_mcp.confirm = Some(ManualMcpConfirm::Add {
            handle: "mh_valid_01".to_owned(),
        });
        assert_eq!(
            state
                .manual_mcp
                .selected_candidate()
                .map(|r| r.name.as_str()),
            Some("docs")
        );
    }

    #[test]
    fn add_and_manage_replace_manual_rows_and_invalidate_handles_on_error() {
        let mut state = State::default();
        state.rebind_row(1);
        state.manual_mcp.open = true;
        state.manual_mcp.candidates_source = Some(ManualMcpCandidateSource::Discovered);
        state.manual_mcp.candidates = vec![ManualMcpRow {
            handle: "mh_add_01".to_owned(),
            name: "filesystem".to_owned(),
            transport: ManualMcpTransport::Stdio,
            target: r#"["npx","-y","@modelcontextprotocol/server-everything"]"#.to_owned(),
            on: false,
            secret_count: 0,
            blocked: None,
        }];
        state.manual_mcp.confirm = Some(ManualMcpConfirm::Add {
            handle: "mh_add_01".to_owned(),
        });
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 1,
            token: 21,
            kind: ManualMcpRequestKind::Add,
        });

        // Wrong mode for Add must never claim success and must invalidate candidate handles.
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
        assert!(state.manual_mcp.confirm.is_none());

        // Valid Add response replaces manual list with fresh handles and clears candidates.
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 1,
            token: 22,
            kind: ManualMcpRequestKind::Add,
        });
        let installed = json!({
            "action": "mcpImport",
            "mode": "installed",
            "rows": [sample_row_json(
                "mh_live_01",
                "filesystem",
                "stdio",
                r#"["npx","-y","@modelcontextprotocol/server-everything"]"#,
                true,
                0,
                None,
            )],
            "errors": 0
        });
        assert!(matches!(
            state.apply_response_with_page(1, 22, 1, true, Ok(installed)),
            ReceiveOutcome::ManualMcpAdded
        ));
        assert!(state.manual_mcp.candidates.is_empty());
        assert!(state.manual_mcp.candidates_source.is_none());
        assert_eq!(state.manual_mcp.manual_rows.len(), 1);
        assert_eq!(state.manual_mcp.manual_rows[0].handle, "mh_live_01");

        // Conflict during Manage clears stale handles and requests manual list refresh.
        state.manual_mcp.confirm = Some(ManualMcpConfirm::Manage {
            handle: "mh_live_01".to_owned(),
            operation: ManualMcpOperation::Disable,
        });
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 1,
            token: 23,
            kind: ManualMcpRequestKind::Manage(ManualMcpOperation::Disable),
        });
        assert!(matches!(
            state.apply_response_with_page(1, 23, 1, true, Err("conflict".to_owned())),
            ReceiveOutcome::ManualMcpActionFailed {
                ref code,
                refresh_manual: true
            } if code == "conflict"
        ));
        assert!(state.manual_mcp.manual_rows[0].handle.is_empty());
        assert!(state.manual_mcp.confirm.is_none());

        // Valid Manage response updates full manual list.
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
        assert_eq!(state.manual_mcp.manual_rows[0].handle, "mh_live_02");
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

        // Wrong token is ignored without consuming pending.
        assert!(matches!(
            state.apply_response_with_page(0, 99, 0, true, Ok(discovered.clone())),
            ReceiveOutcome::Ignored
        ));
        assert!(state.manual_mcp.is_busy());
        assert!(state.manual_mcp.candidates.is_empty());

        // Panel closed before response lands -> discards staged handles on host.
        state.manual_mcp.open = false;
        assert!(matches!(
            state.apply_response_with_page(0, 30, 0, true, Ok(discovered.clone())),
            ReceiveOutcome::DiscardStaleManualMcp { row: 0 }
        ));
        assert!(state.manual_mcp.candidates.is_empty());

        // Leaving the Marketplace page while open closes the panel and discards staged handles.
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
        assert!(state.manual_mcp.candidates.is_empty());

        // Rebind clears all manual MCP state and rejects previous row replies.
        state.manual_mcp.open = true;
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 0,
            token: 32,
            kind: ManualMcpRequestKind::Preview,
        });
        state.rebind_row(2);
        assert!(!state.manual_mcp.open);
        assert!(!state.manual_mcp.has_host_handles());
        assert!(matches!(
            state.apply_response_with_page(0, 32, 2, true, Ok(discovered)),
            ReceiveOutcome::Ignored
        ));
    }

    #[test]
    fn draft_validation_rejects_empty_and_oversized_clipboard_text() {
        assert_eq!(
            validate_preview_text(""),
            Err(ManualMcpDraftProblem::ClipboardEmpty)
        );
        assert_eq!(
            validate_preview_text("   \r\n\t  "),
            Err(ManualMcpDraftProblem::ClipboardEmpty)
        );
        let huge = "a".repeat(MAX_CLIPBOARD_PREVIEW_BYTES + 1);
        assert_eq!(
            validate_preview_text(&huge),
            Err(ManualMcpDraftProblem::TooLong)
        );
        assert_eq!(validate_preview_text("https://mcp.example.com/mcp"), Ok(()));
    }

    #[test]
    fn closing_panel_is_idempotent_and_prevents_resurrection_of_handles_and_confirms() {
        let mut state = State::default();
        state.rebind_row(0);
        state.manual_mcp.open = true;
        state.manual_mcp.candidates_source = Some(ManualMcpCandidateSource::Preview);
        state.manual_mcp.candidates = vec![ManualMcpRow {
            handle: "mh_old_01".to_owned(),
            name: "docs".to_owned(),
            transport: ManualMcpTransport::Http,
            target: "https://mcp.example.com/mcp".to_owned(),
            on: false,
            secret_count: 1,
            blocked: None,
        }];
        state.manual_mcp.confirm = Some(ManualMcpConfirm::Add {
            handle: "mh_old_01".to_owned(),
        });
        state.manual_mcp.pending = Some(PendingManualMcp {
            id: 0,
            token: 77,
            kind: ManualMcpRequestKind::Preview,
        });

        // First close clears everything and reports that host discard is needed once.
        assert!(state.manual_mcp.close_and_clear());
        assert!(!state.manual_mcp.open);
        assert!(state.manual_mcp.confirm.is_none());
        assert!(state.manual_mcp.candidates.is_empty());
        assert!(state.manual_mcp.manual_rows.is_empty());
        assert!(!state.manual_mcp.has_host_handles());
        // Second close is a no-op and must not request another discard.
        assert!(!state.manual_mcp.close_and_clear());

        // Late reply for pre-close token cannot resurrect panel, handles, or confirmation.
        let late = json!({
            "action": "mcpImport",
            "mode": "preview",
            "rows": [sample_row_json(
                "mh_late_02",
                "docs",
                "http",
                "https://mcp.example.com/mcp",
                false,
                1,
                None,
            )],
            "errors": 0
        });
        assert!(matches!(
            state.apply_response_with_page(0, 77, 0, true, Ok(late)),
            ReceiveOutcome::Ignored
        ));
        assert!(!state.manual_mcp.open);
        assert!(state.manual_mcp.confirm.is_none());
        assert!(state.manual_mcp.candidates.is_empty());
        assert!(!state.manual_mcp.has_host_handles());
    }
}
