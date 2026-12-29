//! Live state, wire models and persistence helpers for Settings > Agents:
//! CLI re-detection, environment reload, update status, pinned models and auto-compact.
use std::collections::HashMap;

use gpui::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Theme, Workbench};

use super::LiveAgentsOverview;

#[path = "agents_controls.rs"]
mod controls;
pub(crate) use controls::*;

pub(crate) const DEFAULT_MAX_PINNED_MODELS: usize = 8;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IdleCompactPolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compact_min_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compact_lead_minutes: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) compact_short_cache: Option<bool>,
}

pub(crate) type AtLimitSettings = std::collections::BTreeMap<String, AtLimitRule>;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AtLimitMode {
    Wait,
    Swap,
    Stop,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct AtLimitRule {
    pub(crate) mode: AtLimitMode,
    pub(crate) to: Vec<AtLimitStep>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct AtLimitStep {
    pub(crate) agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) effort: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AgentSignInMethod {
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) key: Option<String>,
    pub(crate) variables: Vec<AgentEnvironmentVariable>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AgentEnvironmentVariable {
    pub(crate) name: String,
    pub(crate) optional: bool,
    pub(crate) set: bool,
}

pub(super) fn default_max_pinned_models() -> usize {
    DEFAULT_MAX_PINNED_MODELS
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveEnvironmentInfo {
    pub(crate) source: String,
    pub(crate) resolved_at: Option<i64>,
    pub(crate) node_version: Option<String>,
    #[serde(default)]
    pub(crate) npm_available: bool,
    pub(crate) warning: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAutoCompactRow {
    pub(crate) model: String,
    pub(crate) name: Option<String>,
    pub(crate) value: Option<u64>,
    pub(crate) other: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAutoCompactSettings {
    pub(crate) unit: String,
    pub(crate) min: u64,
    pub(crate) max: u64,
    #[serde(default)]
    pub(crate) steps: Vec<u64>,
    pub(crate) all: Option<u64>,
    pub(crate) all_other: Option<String>,
    pub(crate) models: Option<Vec<LiveAutoCompactRow>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveAutoCompactLoad {
    Loading,
    Ready(LiveAutoCompactSettings),
    Unsupported,
    Failed(String),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireAutoCompactResponse {
    pub(crate) agent_id: String,
    pub(crate) status: String,
    pub(crate) unit: Option<String>,
    pub(crate) min: Option<u64>,
    pub(crate) max: Option<u64>,
    #[serde(default)]
    pub(crate) steps: Vec<u64>,
    pub(crate) all: Option<u64>,
    pub(crate) all_other: Option<String>,
    pub(crate) models: Option<Vec<LiveAutoCompactRow>>,
}

impl WireAutoCompactResponse {
    pub(crate) fn into_load(self) -> Option<(String, LiveAutoCompactLoad)> {
        match self.status.as_str() {
            "unsupported" => Some((self.agent_id, LiveAutoCompactLoad::Unsupported)),
            "ready" => {
                let unit = self.unit?;
                let min = self.min?;
                let max = self.max?;
                Some((
                    self.agent_id,
                    LiveAutoCompactLoad::Ready(LiveAutoCompactSettings {
                        unit,
                        min,
                        max,
                        steps: self.steps,
                        all: self.all,
                        all_other: self.all_other,
                        models: self.models,
                    }),
                ))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveInstallNeed {
    pub(crate) kind: String,
    pub(crate) minimum: Option<String>,
    pub(crate) found: Option<String>,
    pub(crate) ok: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveInstallRoute {
    pub(crate) id: String,
    pub(crate) managed_by_kettu: bool,
    pub(crate) available: bool,
    pub(crate) first_start: bool,
    pub(crate) installable: bool,
    pub(crate) target_kind: String,
    pub(crate) target_name: Option<String>,
    pub(crate) version: Option<String>,
    pub(crate) source_kind: String,
    pub(crate) size_bytes: Option<u64>,
    #[serde(default)]
    pub(crate) size_package_only: bool,
    #[serde(default)]
    pub(crate) needs: Vec<LiveInstallNeed>,
    pub(crate) fingerprint: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveInstallOffer {
    pub(crate) agent_id: String,
    pub(crate) agent_name: String,
    pub(crate) harness_name: String,
    pub(crate) eligible: bool,
    pub(crate) busy: bool,
    #[serde(default)]
    pub(crate) routes: Vec<LiveInstallRoute>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveUpdatePlan {
    pub(crate) agent_id: String,
    pub(crate) agent_name: String,
    pub(crate) harness_name: String,
    pub(crate) eligible: bool,
    pub(crate) busy: bool,
    pub(crate) current_version: Option<String>,
    pub(crate) target_version: Option<String>,
    pub(crate) adapter_version: Option<String>,
    pub(crate) package_name: Option<String>,
    #[serde(default)]
    pub(crate) is_sdk: bool,
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) downgrade: bool,
    #[serde(default)]
    pub(crate) skipped: bool,
    pub(crate) fingerprint: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LiveAgentTaskConfirm {
    LoadingInstall(String),
    InstallReady {
        offer: LiveInstallOffer,
        selected_route: usize,
    },
    LoadingUpdate(String),
    UpdateReady(LiveUpdatePlan),
    Error {
        agent_id: String,
        is_update: bool,
        message: String,
    },
}

impl LiveAgentTaskConfirm {
    pub(crate) fn agent_id(&self) -> &str {
        match self {
            Self::LoadingInstall(id)
            | Self::LoadingUpdate(id)
            | Self::Error { agent_id: id, .. } => id,
            Self::InstallReady { offer, .. } => &offer.agent_id,
            Self::UpdateReady(plan) => &plan.agent_id,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LiveAgentTaskRun {
    pub(crate) token: u32,
    pub(crate) agent_id: String,
    pub(crate) is_update: bool,
    pub(crate) cancel_requested: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LiveAgentTaskCancel {
    pub(crate) token: u32,
    pub(crate) agent_id: String,
    pub(crate) expected_state: &'static str,
    pub(crate) expected_kind: &'static str,
}

#[derive(Deserialize)]
pub(crate) struct UserCommand {
    pub(crate) name: String,
    pub(crate) description: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct LightModelChoice {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) group: Option<String>,
    pub(crate) provider: bool,
    pub(crate) upstream: Option<String>,
    #[serde(default)]
    pub(crate) aliases: Vec<String>,
}

impl LightModelChoice {
    pub(crate) fn matches(&self, id: &str) -> bool {
        self.id == id || self.aliases.iter().any(|value| value == id)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct LightAgentModels {
    pub(crate) id: String,
    pub(crate) models: Vec<LightModelChoice>,
    pub(crate) failed: bool,
}

#[derive(Default)]
pub(crate) struct LightModelMenu {
    pub(crate) menu: Option<&'static str>,
    pub(crate) agent: Option<String>,
    pub(crate) items: Vec<gpui::FocusHandle>,
    pub(crate) owner: Option<gpui::FocusHandle>,
    pub(crate) scroll: gpui::ScrollHandle,
    pub(crate) sources: Option<Vec<LightAgentModels>>,
    pub(crate) pending: Option<u32>,
    pub(crate) error: Option<String>,
}

#[derive(Default)]
pub(crate) struct LiveAgentsExtra {
    pub(crate) light: LightModelMenu,
    pub(crate) google: Option<super::GoogleDialog>,
    pub(crate) google_seq: u32,
    pub(crate) google_cancel: Option<u32>,
    pub(crate) auth_cancel: Option<u32>,
    pub(crate) confirm_logout: Option<String>,
    pub(crate) commands: Option<Vec<UserCommand>>,
    pub(crate) commands_pending: Option<u32>,
    pub(crate) commands_expanded: bool,
    pub(crate) commands_error: Option<String>,
    pub(crate) action_target: Option<String>,
    pub(crate) auto_compact: HashMap<String, LiveAutoCompactLoad>,
    pub(crate) auto_compact_token: Option<(u32, String)>,
    pub(crate) auto_compact_saving: Option<(u32, String)>,
    pub(crate) auto_compact_error: HashMap<String, String>,
    pub(crate) pinned_unsupported: bool,
    pub(crate) pinned_error: HashMap<String, String>,
    pub(crate) last_env_error: Option<String>,
    pub(crate) last_updates_note: Option<String>,
    pub(crate) preview_pinned: HashMap<String, Vec<String>>,
    pub(crate) shared_preview: HashMap<String, bool>,
    pub(crate) preview_proxy: HashMap<String, super::system::network::Proxy>,
    pub(crate) task_confirm: Option<LiveAgentTaskConfirm>,
    pub(crate) task_confirm_token: Option<(u32, String, bool)>,
    pub(crate) task_run: Option<LiveAgentTaskRun>,
    pub(crate) task_cancel: Option<LiveAgentTaskCancel>,
    pub(crate) controls: LiveAgentControlsState,
}

impl LiveAgentsExtra {
    pub(crate) fn clear(&mut self) {
        self.light = LightModelMenu::default();
        self.google = None;
        self.google_cancel = None;
        self.auth_cancel = None;
        self.confirm_logout = None;
        self.action_target = None;
        self.commands = None;
        self.commands_pending = None;
        self.commands_expanded = false;
        self.commands_error = None;
        self.auto_compact.clear();
        self.auto_compact_token = None;
        self.auto_compact_saving = None;
        self.auto_compact_error.clear();
        self.pinned_unsupported = false;
        self.pinned_error.clear();
        self.last_env_error = None;
        self.last_updates_note = None;
        self.task_confirm = None;
        self.task_confirm_token = None;
        self.task_run = None;
        self.task_cancel = None;
        self.controls.clear();
    }

    pub(crate) fn has_running_task(&self) -> bool {
        self.task_run.is_some()
    }

    pub(crate) fn running_task_for(&self, agent_id: &str) -> Option<&LiveAgentTaskRun> {
        self.task_run
            .as_ref()
            .filter(|run| run.agent_id == agent_id)
    }

    pub(crate) fn cancelling_for(&self, agent_id: &str) -> bool {
        self.task_cancel
            .as_ref()
            .is_some_and(|cancel| cancel.agent_id == agent_id)
            || self
                .task_run
                .as_ref()
                .is_some_and(|run| run.agent_id == agent_id && run.cancel_requested)
    }

    pub(crate) fn begin_task_run(&mut self, token: u32, agent_id: String, is_update: bool) -> bool {
        if self.task_run.is_some() {
            return false;
        }
        self.task_run = Some(LiveAgentTaskRun {
            token,
            agent_id,
            is_update,
            cancel_requested: false,
        });
        true
    }

    pub(crate) fn begin_task_cancel(
        &mut self,
        token: u32,
        agent_id: String,
        expected_state: &'static str,
        expected_kind: &'static str,
    ) -> bool {
        if self.task_cancel.is_some() {
            return false;
        }
        if expected_state == "running"
            && let Some(run) = &mut self.task_run
            && run.agent_id == agent_id
            && run.is_update == (expected_kind == "update")
        {
            run.cancel_requested = true;
        }
        self.task_cancel = Some(LiveAgentTaskCancel {
            token,
            agent_id,
            expected_state,
            expected_kind,
        });
        true
    }

    fn clear_confirm_for(&mut self, agent_id: &str) {
        if self
            .task_confirm
            .as_ref()
            .is_some_and(|confirm| confirm.agent_id() == agent_id)
        {
            self.task_confirm = None;
        }
    }

    pub(crate) fn finish_task_run(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        t: Theme,
    ) -> Option<(Option<LiveAgentsOverview>, bool)> {
        let run = self.task_run.take_if(|r| r.token == token)?;
        let kind = if run.is_update { "update" } else { "install" };
        match result {
            Ok(data) => {
                let overview = data
                    .get("overview")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v).ok());
                let outcome = data
                    .get("outcome")
                    .and_then(Value::as_str)
                    .unwrap_or("failed");
                match outcome {
                    "succeeded" => {
                        self.clear_confirm_for(&run.agent_id);
                        self.last_env_error = None;
                        self.last_updates_note = Some(if run.is_update {
                            t.tr(
                                "Update installed and verified.",
                                "更新已完成并通过回读校验。",
                            )
                            .to_owned()
                        } else {
                            t.tr(
                                "Install completed and verified.",
                                "安装已完成并通过回读校验。",
                            )
                            .to_owned()
                        });
                        Some((overview, false))
                    }
                    "cancelled" => {
                        self.clear_confirm_for(&run.agent_id);
                        self.last_env_error = None;
                        self.last_updates_note = Some(if run.is_update {
                            t.tr(
                                "Update cancelled. Previous version kept.",
                                "已取消更新，已保留原版本。",
                            )
                            .to_owned()
                        } else {
                            t.tr("Install cancelled.", "已取消安装。").to_owned()
                        });
                        Some((overview, false))
                    }
                    "running" => {
                        self.clear_confirm_for(&run.agent_id);
                        Some((overview, false))
                    }
                    _ => {
                        self.task_confirm = Some(LiveAgentTaskConfirm::Error {
                            agent_id: run.agent_id,
                            is_update: run.is_update,
                            message: localize_agent_error("request_failed", Some(kind), t),
                        });
                        Some((overview, false))
                    }
                }
            }
            Err(code) => {
                self.task_confirm = Some(LiveAgentTaskConfirm::Error {
                    agent_id: run.agent_id,
                    is_update: run.is_update,
                    message: localize_agent_error(code, Some(kind), t),
                });
                Some((None, true))
            }
        }
    }

    pub(crate) fn finish_task_cancel(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        t: Theme,
    ) -> Option<(Option<LiveAgentsOverview>, bool)> {
        let cancel = self.task_cancel.take_if(|c| c.token == token)?;
        match result {
            Ok(data) => {
                let overview = data
                    .get("overview")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<LiveAgentsOverview>(v).ok());
                let status = data
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                match status {
                    "cancelled" => {
                        self.clear_confirm_for(&cancel.agent_id);
                        self.last_env_error = None;
                        self.last_updates_note = Some(
                            if cancel.expected_kind == "update" {
                                t.tr(
                                    "Update cancelled. Previous version kept.",
                                    "已取消更新，已保留原版本。",
                                )
                            } else {
                                t.tr("Install cancelled.", "已取消安装。")
                            }
                            .to_owned(),
                        );
                        Some((overview, false))
                    }
                    "not_started" => {
                        self.clear_confirm_for(&cancel.agent_id);
                        self.last_env_error = None;
                        self.last_updates_note = Some(
                            t.tr(
                                "Cancelled before the host started the task.",
                                "主机尚未开始执行，已取消该任务。",
                            )
                            .to_owned(),
                        );
                        Some((overview, false))
                    }
                    "already_ended" => {
                        self.clear_confirm_for(&cancel.agent_id);
                        self.last_env_error = None;
                        self.last_updates_note = Some(
                            if cancel.expected_state == "failed" {
                                t.tr(
                                    "Failed task notice was already cleared.",
                                    "失败任务状态此前已清除。",
                                )
                            } else {
                                t.tr(
                                    "Task had already ended on the host.",
                                    "该任务已在主机上结束。",
                                )
                            }
                            .to_owned(),
                        );
                        Some((overview, false))
                    }
                    "cleared" => {
                        self.last_env_error = None;
                        self.last_updates_note = Some(
                            t.tr("Cleared failed task status.", "已清除失败任务状态。")
                                .to_owned(),
                        );
                        Some((overview, false))
                    }
                    "mismatch" => {
                        self.last_env_error = Some(
                            t.tr(
                                "Task state changed before cancel arrived; no other task was cancelled.",
                                "取消到达时任务状态已变化，未取消其他任务。",
                            )
                            .to_owned(),
                        );
                        Some((overview, false))
                    }
                    _ => {
                        self.last_env_error = Some(localize_agent_error(
                            "request_failed",
                            Some("cancelTask"),
                            t,
                        ));
                        Some((overview, true))
                    }
                }
            }
            Err(code) => {
                self.last_env_error = Some(localize_agent_error(code, Some("cancelTask"), t));
                Some((None, true))
            }
        }
    }
}

pub(crate) fn format_size_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        let tenths = (bytes + 50_000) / 100_000;
        if tenths.is_multiple_of(10) {
            format!("{} MB", tenths / 10)
        } else {
            format!("{}.{} MB", tenths / 10, tenths % 10)
        }
    } else if bytes >= 1_000 {
        format!("{} KB", (bytes + 500) / 1_000)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) fn format_compact_value(unit: &str, value: u64) -> String {
    if unit == "percent" {
        return format!("{value}%");
    }
    if value >= 1_000_000 && value.is_multiple_of(100_000) {
        let tenths = value / 100_000;
        if tenths.is_multiple_of(10) {
            return format!("{}M", tenths / 10);
        }
        return format!("{}.{}M", tenths / 10, tenths % 10);
    }
    if (1_000..1_000_000).contains(&value) && value.is_multiple_of(100) {
        let tenths = value / 100;
        if tenths.is_multiple_of(10) {
            return format!("{}K", tenths / 10);
        }
        return format!("{}.{}K", tenths / 10, tenths % 10);
    }
    value.to_string()
}

pub(crate) fn toggle_pinned_model(
    current: &[String],
    model: &str,
    max_pins: usize,
) -> Result<Vec<String>, ()> {
    if let Some(pos) = current.iter().position(|id| id == model) {
        let mut next = current.to_vec();
        next.remove(pos);
        return Ok(next);
    }
    if current.len() >= max_pins {
        return Err(());
    }
    let mut next = current.to_vec();
    next.push(model.to_owned());
    Ok(next)
}

pub(crate) fn move_pinned_model(
    current: &[String],
    index: usize,
    delta: isize,
) -> Option<Vec<String>> {
    let target = index.checked_add_signed(delta)?;
    if index >= current.len() || target >= current.len() || index == target {
        return None;
    }
    let mut next = current.to_vec();
    next.swap(index, target);
    Some(next)
}

pub(crate) fn localize_agent_error(code: &str, kind: Option<&str>, t: Theme) -> String {
    match code {
        "unsupported_op" => t
            .tr(
                "This host does not support this capability.",
                "当前主机不支持此能力。",
            )
            .to_owned(),
        "agent_unavailable" if kind == Some("checkUpdates") => t
            .tr(
                "No checkable CLI or package manager was found on this computer.",
                "本机未找到可检查更新的 CLI 或包管理器。",
            )
            .to_owned(),
        "agent_unavailable" => t
            .tr(
                "This agent is currently unavailable.",
                "该智能体当前不可用。",
            )
            .to_owned(),
        "conflict" if kind == Some("setPinned") => t
            .tr(
                "Maximum number of favorite models reached.",
                "常用固定模型数量已达上限。",
            )
            .to_owned(),
        "conflict" if kind == Some("useFoundBinary") => t
            .tr(
                "The program found on PATH changed. Refresh and try again.",
                "PATH 中找到的程序已变化，请刷新后重试。",
            )
            .to_owned(),
        "conflict" if matches!(kind, Some("install" | "update" | "skipUpdate")) => t
            .tr(
                "Version or host status changed before confirmation. Refresh and review again.",
                "确认前目标版本或主机状态已变化，请重新检查并确认。",
            )
            .to_owned(),
        "session_busy" => t
            .tr(
                "Another install or update task is already running for this agent.",
                "该智能体已有正在运行的安装或更新任务。",
            )
            .to_owned(),
        "not_found" => t
            .tr(
                "This agent is no longer available on the host.",
                "主机上已找不到该智能体。",
            )
            .to_owned(),
        "agent_check_failed" => match kind {
            Some("reloadEnv") => t
                .tr(
                    "Could not reload environment and re-detect CLIs.",
                    "重载环境并重新检测 CLI 失败。",
                )
                .to_owned(),
            _ => t
                .tr(
                    "Could not re-detect installed CLIs.",
                    "重新检测已安装的 CLI 失败。",
                )
                .to_owned(),
        },
        "invalid_path" => t
            .tr(
                "Selected file is not a runnable program or supported Node script, or points to a desktop app.",
                "所选文件不是可运行的程序或受支持的 Node 脚本，或指向了桌面应用。",
            )
            .to_owned(),
        "operation_restricted"
            if matches!(kind, Some("setBinary" | "resetBinary" | "useFoundBinary")) =>
        {
            t.tr(
                "This harness does not take a custom program.",
                "该 Harness 不支持自定义程序路径。",
            )
            .to_owned()
        }
        "invalid_request" => t
            .tr(
                "Invalid agent configuration parameter.",
                "智能体配置参数无效。",
            )
            .to_owned(),
        _ => match kind {
            Some("checkUpdates") => t
                .tr(
                    "Could not check for CLI updates.",
                    "检查 CLI 更新状态失败。",
                )
                .to_owned(),
            Some("setPinned") => t
                .tr(
                    "Could not save pinned models and confirm readback.",
                    "保存固定模型或回读校验失败。",
                )
                .to_owned(),
            Some("autoCompact") => t
                .tr(
                    "Could not read auto-compact configuration.",
                    "无法读取自动压缩配置。",
                )
                .to_owned(),
            Some("setAutoCompact") => t
                .tr(
                    "Could not save auto-compact configuration.",
                    "无法保存自动压缩配置。",
                )
                .to_owned(),
            Some("installOffer") => t
                .tr(
                    "Could not read install options from this computer.",
                    "无法从本机读取安装方案。",
                )
                .to_owned(),
            Some("install") => t
                .tr(
                    "Install did not complete. Check the details and retry.",
                    "安装未能完成，请检查后重试。",
                )
                .to_owned(),
            Some("updatePlan") => t
                .tr(
                    "Could not read update details from this computer.",
                    "无法从本机读取更新详情。",
                )
                .to_owned(),
            Some("update") => t
                .tr(
                    "Update did not complete. Your previous version is kept.",
                    "更新未能完成，已保留当前版本。",
                )
                .to_owned(),
            Some("cancelTask") => t
                .tr(
                    "Could not cancel or clear the running task.",
                    "无法取消或清除当前任务。",
                )
                .to_owned(),
            Some("skipUpdate" | "unskipUpdate") => t
                .tr(
                    "Could not change the skipped update state.",
                    "无法更改当前更新的跳过状态。",
                )
                .to_owned(),
            Some("proxyTest") => t
                .tr("Could not test proxy connection.", "无法测试代理连接。")
                .to_owned(),
            Some("clearCredentials") => t
                .tr(
                    "Could not clear local expired credentials.",
                    "无法清除本地过期凭据。",
                )
                .to_owned(),
            Some("checkSharedAccount") => t
                .tr(
                    "Could not check shared account state.",
                    "无法检测共享账号状态。",
                )
                .to_owned(),
            Some("providerAction") => t
                .tr(
                    "Could not update provider credentials.",
                    "无法更新提供商凭据。",
                )
                .to_owned(),
            Some("spendReset") => t
                .tr("Could not spend reset credit.", "无法使用重置额度。")
                .to_owned(),
            Some("claudeSettings") => t
                .tr(
                    "Could not read Claude Code settings.",
                    "无法读取 Claude Code 设置。",
                )
                .to_owned(),
            Some("setClaudeSetting") => t
                .tr(
                    "Could not save Claude Code setting.",
                    "无法保存 Claude Code 设置。",
                )
                .to_owned(),
            Some("codebuddySettings") => t
                .tr(
                    "Could not read Codebuddy settings.",
                    "无法读取 Codebuddy 设置。",
                )
                .to_owned(),
            Some("setCodebuddySite") => t
                .tr(
                    "Could not save Codebuddy site.",
                    "无法保存 Codebuddy 站点。",
                )
                .to_owned(),
            Some("listSessions") => t
                .tr("Could not list agent sessions.", "无法读取智能体会话列表。")
                .to_owned(),
            Some("agentProgram") => t
                .tr("Could not read program details.", "无法读取程序详情。")
                .to_owned(),
            Some("setBinary") => t
                .tr("Could not save the selected program.", "无法保存所选程序。")
                .to_owned(),
            Some("resetBinary") => t
                .tr(
                    "Could not reset the program to default.",
                    "无法恢复默认程序。",
                )
                .to_owned(),
            Some("useFoundBinary") => t
                .tr(
                    "Could not switch to the program found on PATH.",
                    "无法改用 PATH 中的程序。",
                )
                .to_owned(),
            Some("draftReport") => t
                .tr("Could not draft problem report.", "无法生成问题报告草稿。")
                .to_owned(),
            Some("revealPlace") => t
                .tr("Could not open this location.", "无法打开该位置。")
                .to_owned(),
            Some("setAgentEnv") => t
                .tr(
                    "Could not save the environment variable.",
                    "无法保存环境变量。",
                )
                .to_owned(),
            Some("piPermissionModes") => t
                .tr(
                    "Could not update Pi permission modes.",
                    "无法更新 Pi 权限模式设置。",
                )
                .to_owned(),
            _ => t
                .tr(
                    "Could not complete the agent action.",
                    "智能体操作未能完成。",
                )
                .to_owned(),
        },
    }
}

pub(crate) fn summarize_update_check(overview: &LiveAgentsOverview, t: Theme) -> String {
    let count = overview
        .agents
        .iter()
        .filter(|a| a.update_available && !a.update_skipped)
        .count();
    if count == 0 {
        t.tr(
            "All checked CLIs are up to date.",
            "已检查的 CLI 均为最新版本。",
        )
        .to_owned()
    } else if t.zh {
        format!("发现 {count} 个 CLI 更新（仅检查状态，未执行安装或升级）。")
    } else if count == 1 {
        "1 CLI update available (status check only; nothing was installed).".to_owned()
    } else {
        format!("{count} CLI updates available (status check only; nothing was installed).")
    }
}

impl Workbench {
    pub(crate) fn run_live_agent_action_for(
        &mut self,
        kind: &'static str,
        target: Option<String>,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.live_settings.agents_action_token.is_some() {
            return;
        }
        self.live_settings.agents_extra.action_target = target;
        self.run_live_agent_action(kind, payload, cx);
        if self.live_settings.agents_action_token.is_none() {
            self.live_settings.agents_extra.action_target = None;
        }
    }

    pub(crate) fn set_live_agent_pinned_models(
        &mut self,
        agent_id: &str,
        models: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.live_settings
            .agents_extra
            .pinned_error
            .remove(agent_id);
        self.run_live_agent_action_for(
            "setPinned",
            Some(agent_id.to_owned()),
            json!({
                "action": "agentSetPinnedModels",
                "agentId": agent_id,
                "models": models
            }),
            cx,
        );
    }

    pub(crate) fn read_light_models(&mut self, read: bool, cx: &mut Context<Self>) {
        let data = json!({"action":"agentLightModels","read":read});
        let token = self.send_service("settings", self.active, data, cx);
        let menu = &mut self.live_settings.agents_extra.light;
        menu.pending = token;
        menu.error = token
            .is_none()
            .then(|| localize_agent_error("request_failed", None, self.theme));
        cx.notify();
    }

    pub(crate) fn read_user_commands(
        &mut self,
        reveal: bool,
        name: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.live_settings.agents_extra.commands_pending.is_some() {
            return;
        }
        let mut payload = json!({"action":if reveal {"agentShowCommand"} else {"agentCommands"}});
        if let Some(name) = name {
            payload["name"] = json!(name);
        }
        let token = self.send_service("settings", self.active, payload, cx);
        let extra = &mut self.live_settings.agents_extra;
        extra.commands_pending = token;
        extra.commands_error = token
            .is_none()
            .then(|| localize_agent_error("request_failed", None, self.theme));
        cx.notify();
    }

    pub(crate) fn load_live_agent_auto_compact(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        if self
            .live_settings
            .agents_extra
            .auto_compact_token
            .as_ref()
            .is_some_and(|(_, id)| id == agent_id)
        {
            return;
        }
        self.live_settings
            .agents_extra
            .auto_compact
            .insert(agent_id.to_owned(), LiveAutoCompactLoad::Loading);
        self.live_settings
            .agents_extra
            .auto_compact_error
            .remove(agent_id);
        let payload = json!({"action": "agentAutoCompact", "agentId": agent_id});
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.auto_compact_token = Some((token, agent_id.to_owned()));
        } else {
            let msg = localize_agent_error("request_failed", Some("autoCompact"), self.theme);
            self.live_settings
                .agents_extra
                .auto_compact
                .insert(agent_id.to_owned(), LiveAutoCompactLoad::Failed(msg));
        }
        cx.notify();
    }

    pub(crate) fn save_live_agent_auto_compact(
        &mut self,
        agent_id: &str,
        model: Option<String>,
        value: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self
            .live_settings
            .agents_extra
            .auto_compact_saving
            .is_some()
        {
            return;
        }
        self.live_settings
            .agents_extra
            .auto_compact_error
            .remove(agent_id);
        let payload = json!({
            "action": "agentSetAutoCompact",
            "agentId": agent_id,
            "model": model,
            "value": value
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.auto_compact_saving =
                Some((token, agent_id.to_owned()));
        } else {
            let msg = localize_agent_error("request_failed", Some("setAutoCompact"), self.theme);
            self.live_settings
                .agents_extra
                .auto_compact_error
                .insert(agent_id.to_owned(), msg);
        }
        cx.notify();
    }

    pub(super) fn handle_agents_extra_response(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.handle_agent_controls_response(token, result, cx) {
            return true;
        }
        let extra = &mut self.live_settings.agents_extra;
        if extra.auth_cancel == Some(token) {
            extra.auth_cancel = None;
            if result.is_err() {
                self.notice(
                    self.theme.tr("Could not cancel sign-in.", "取消登录失败。"),
                    cx,
                );
            }
            cx.notify();
            return true;
        }
        if extra.light.pending == Some(token) {
            extra.light.pending = None;
            extra.light.sources = result
                .as_ref()
                .ok()
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            extra.light.error = extra.light.sources.is_none().then(|| {
                let code = result
                    .as_ref()
                    .err()
                    .map_or("request_failed", String::as_str);
                localize_agent_error(code, None, self.theme)
            });
            cx.notify();
            return true;
        }
        if extra.commands_pending == Some(token) {
            extra.commands_pending = None;
            if let Ok(data) = result
                && let Some(items) = data
                    .get("commands")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
            {
                extra.commands = Some(items);
                extra.commands_error = None;
            } else {
                let code = result
                    .as_ref()
                    .err()
                    .map_or("request_failed", String::as_str);
                extra.commands_error = Some(localize_agent_error(code, None, self.theme));
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = self
            .live_settings
            .agents_extra
            .auto_compact_token
            .take_if(|(id, _)| *id == token)
        {
            match result {
                Ok(val) => {
                    if let Ok(wire) = serde_json::from_value::<WireAutoCompactResponse>(val.clone())
                        && let Some((id, load)) = wire.into_load()
                    {
                        self.live_settings
                            .agents_extra
                            .auto_compact
                            .insert(id, load);
                    } else {
                        let msg =
                            localize_agent_error("request_failed", Some("autoCompact"), self.theme);
                        self.live_settings
                            .agents_extra
                            .auto_compact
                            .insert(agent_id, LiveAutoCompactLoad::Failed(msg));
                    }
                }
                Err(code) => {
                    let state = if code == "unsupported_op" {
                        LiveAutoCompactLoad::Unsupported
                    } else {
                        LiveAutoCompactLoad::Failed(localize_agent_error(
                            code,
                            Some("autoCompact"),
                            self.theme,
                        ))
                    };
                    self.live_settings
                        .agents_extra
                        .auto_compact
                        .insert(agent_id, state);
                }
            }
            cx.notify();
            return true;
        }
        if let Some((_, agent_id)) = self
            .live_settings
            .agents_extra
            .auto_compact_saving
            .take_if(|(id, _)| *id == token)
        {
            match result {
                Ok(val) => {
                    if let Ok(wire) = serde_json::from_value::<WireAutoCompactResponse>(val.clone())
                        && let Some((id, load)) = wire.into_load()
                    {
                        self.live_settings
                            .agents_extra
                            .auto_compact_error
                            .remove(&id);
                        self.live_settings
                            .agents_extra
                            .auto_compact
                            .insert(id, load);
                    } else {
                        let msg = localize_agent_error(
                            "request_failed",
                            Some("setAutoCompact"),
                            self.theme,
                        );
                        self.live_settings
                            .agents_extra
                            .auto_compact_error
                            .insert(agent_id, msg);
                    }
                }
                Err(code) => {
                    if code == "unsupported_op" {
                        self.live_settings
                            .agents_extra
                            .auto_compact_error
                            .remove(&agent_id);
                        self.live_settings
                            .agents_extra
                            .auto_compact
                            .insert(agent_id, LiveAutoCompactLoad::Unsupported);
                    } else {
                        let msg = localize_agent_error(code, Some("setAutoCompact"), self.theme);
                        self.live_settings
                            .agents_extra
                            .auto_compact_error
                            .insert(agent_id, msg);
                    }
                }
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn open_live_agent_install_confirm(
        &mut self,
        agent_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.live_settings.agents_extra.task_confirm =
            Some(LiveAgentTaskConfirm::LoadingInstall(agent_id.to_owned()));
        let payload = json!({"action": "agentInstallOffer", "agentId": agent_id});
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.task_confirm_token =
                Some((token, agent_id.to_owned(), false));
        } else {
            self.live_settings.agents_extra.task_confirm = Some(LiveAgentTaskConfirm::Error {
                agent_id: agent_id.to_owned(),
                is_update: false,
                message: localize_agent_error("request_failed", Some("installOffer"), self.theme),
            });
        }
        cx.notify();
    }

    pub(crate) fn open_live_agent_update_confirm(
        &mut self,
        agent_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.live_settings.agents_extra.task_confirm =
            Some(LiveAgentTaskConfirm::LoadingUpdate(agent_id.to_owned()));
        let payload = json!({"action": "agentUpdatePlan", "agentId": agent_id});
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.task_confirm_token =
                Some((token, agent_id.to_owned(), true));
        } else {
            self.live_settings.agents_extra.task_confirm = Some(LiveAgentTaskConfirm::Error {
                agent_id: agent_id.to_owned(),
                is_update: true,
                message: localize_agent_error("request_failed", Some("updatePlan"), self.theme),
            });
        }
        cx.notify();
    }

    pub(crate) fn confirm_live_agent_install(
        &mut self,
        agent_id: &str,
        route_id: &str,
        fingerprint: &str,
        cx: &mut Context<Self>,
    ) {
        if self.live_settings.agents_extra.has_running_task() {
            return;
        }
        let payload = json!({
            "action": "agentInstall",
            "agentId": agent_id,
            "routeId": route_id,
            "fingerprint": fingerprint,
            "confirmed": true
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            if self
                .live_settings
                .agents_extra
                .begin_task_run(token, agent_id.to_owned(), false)
            {
                self.live_settings.agents_extra.task_confirm = None;
                self.live_settings.agents_extra.task_confirm_token = None;
            }
        } else {
            self.live_settings.agents_extra.task_confirm = Some(LiveAgentTaskConfirm::Error {
                agent_id: agent_id.to_owned(),
                is_update: false,
                message: localize_agent_error("request_failed", Some("install"), self.theme),
            });
        }
        cx.notify();
    }

    pub(crate) fn confirm_live_agent_update(
        &mut self,
        agent_id: &str,
        fingerprint: &str,
        cx: &mut Context<Self>,
    ) {
        if self.live_settings.agents_extra.has_running_task() {
            return;
        }
        let payload = json!({
            "action": "agentUpdate",
            "agentId": agent_id,
            "fingerprint": fingerprint,
            "confirmed": true
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            if self
                .live_settings
                .agents_extra
                .begin_task_run(token, agent_id.to_owned(), true)
            {
                self.live_settings.agents_extra.task_confirm = None;
                self.live_settings.agents_extra.task_confirm_token = None;
            }
        } else {
            self.live_settings.agents_extra.task_confirm = Some(LiveAgentTaskConfirm::Error {
                agent_id: agent_id.to_owned(),
                is_update: true,
                message: localize_agent_error("request_failed", Some("update"), self.theme),
            });
        }
        cx.notify();
    }

    pub(crate) fn cancel_live_agent_task(
        &mut self,
        agent_id: &str,
        expected_state: &'static str,
        is_update: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_settings.agents_extra.task_cancel.is_some()
            || (expected_state == "running"
                && self
                    .live_settings
                    .agents_extra
                    .running_task_for(agent_id)
                    .is_some_and(|run| run.cancel_requested))
        {
            return;
        }
        let expected_kind = if is_update { "update" } else { "install" };
        let payload = json!({
            "action": "agentCancelTask",
            "agentId": agent_id,
            "expectedState": expected_state,
            "expectedKind": expected_kind
        });
        if let Some(token) = self.send_service("settings", self.active, payload, cx) {
            self.live_settings.agents_extra.begin_task_cancel(
                token,
                agent_id.to_owned(),
                expected_state,
                expected_kind,
            );
        } else {
            self.live_settings.agents_extra.last_env_error = Some(localize_agent_error(
                "request_failed",
                Some("cancelTask"),
                self.theme,
            ));
        }
        cx.notify();
    }

    pub(crate) fn skip_live_agent_update(
        &mut self,
        agent_id: &str,
        fingerprint: &str,
        cx: &mut Context<Self>,
    ) {
        self.run_live_agent_action_for(
            "skipUpdate",
            Some(agent_id.to_owned()),
            json!({
                "action": "agentSkipUpdate",
                "agentId": agent_id,
                "fingerprint": fingerprint
            }),
            cx,
        );
    }

    pub(crate) fn unskip_live_agent_update(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.run_live_agent_action_for(
            "unskipUpdate",
            Some(agent_id.to_owned()),
            json!({"action": "agentUnskipUpdate", "agentId": agent_id}),
            cx,
        );
    }

    pub(super) fn handle_task_confirm_response(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, agent_id, is_update)) = self
            .live_settings
            .agents_extra
            .task_confirm_token
            .take_if(|(id, _, _)| *id == token)
        else {
            return false;
        };
        let kind = if is_update {
            Some("updatePlan")
        } else {
            Some("installOffer")
        };
        match result {
            Ok(val) => {
                if is_update {
                    if let Ok(plan) = serde_json::from_value::<LiveUpdatePlan>(val.clone()) {
                        self.live_settings.agents_extra.task_confirm =
                            Some(LiveAgentTaskConfirm::UpdateReady(plan));
                    } else {
                        self.live_settings.agents_extra.task_confirm =
                            Some(LiveAgentTaskConfirm::Error {
                                agent_id,
                                is_update: true,
                                message: localize_agent_error("request_failed", kind, self.theme),
                            });
                    }
                } else if let Ok(offer) = serde_json::from_value::<LiveInstallOffer>(val.clone()) {
                    let selected_route =
                        offer.routes.iter().position(|r| r.installable).unwrap_or(0);
                    self.live_settings.agents_extra.task_confirm =
                        Some(LiveAgentTaskConfirm::InstallReady {
                            offer,
                            selected_route,
                        });
                } else {
                    self.live_settings.agents_extra.task_confirm =
                        Some(LiveAgentTaskConfirm::Error {
                            agent_id,
                            is_update: false,
                            message: localize_agent_error("request_failed", kind, self.theme),
                        });
                }
            }
            Err(code) => {
                self.live_settings.agents_extra.task_confirm = Some(LiveAgentTaskConfirm::Error {
                    agent_id,
                    is_update,
                    message: localize_agent_error(code, kind, self.theme),
                });
            }
        }
        cx.notify();
        true
    }

    pub(super) fn handle_task_lifecycle_response(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((overview, should_refresh)) = self
            .live_settings
            .agents_extra
            .finish_task_run(token, result, self.theme)
        {
            if let Some(overview) = overview {
                self.live_settings.agents_overview = Some(overview);
                self.live_settings.agents_overview_failed = false;
            }
            if should_refresh {
                self.refresh_live_agents_overview(cx);
            }
            cx.notify();
            return true;
        }
        if let Some((overview, should_refresh)) = self
            .live_settings
            .agents_extra
            .finish_task_cancel(token, result, self.theme)
        {
            if let Some(overview) = overview {
                self.live_settings.agents_overview = Some(overview);
                self.live_settings.agents_overview_failed = false;
            }
            if should_refresh {
                self.refresh_live_agents_overview(cx);
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn handle_agent_task_action_result(
        &mut self,
        kind: &'static str,
        target: Option<String>,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let agent_id = target.unwrap_or_default();
        match result {
            Ok(data) => {
                if let Ok(overview) = serde_json::from_value::<LiveAgentsOverview>(data) {
                    self.live_settings.agents_overview = Some(overview);
                    self.live_settings.agents_overview_failed = false;
                    self.live_settings.agents_extra.last_env_error = None;
                    if kind == "skipUpdate" {
                        self.live_settings.agents_extra.clear_confirm_for(&agent_id);
                    }
                } else {
                    self.live_settings.agents_extra.last_env_error = Some(localize_agent_error(
                        "request_failed",
                        Some(kind),
                        self.theme,
                    ));
                }
            }
            Err(code) => {
                let msg = localize_agent_error(&code, Some(kind), self.theme);
                if kind == "skipUpdate" {
                    self.live_settings.agents_extra.task_confirm =
                        Some(LiveAgentTaskConfirm::Error {
                            agent_id,
                            is_update: true,
                            message: msg,
                        });
                    self.refresh_live_agents_overview(cx);
                } else {
                    self.live_settings.agents_extra.last_env_error = Some(msg);
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_value_formats_percent_k_and_m() {
        assert_eq!(format_compact_value("percent", 85), "85%");
        assert_eq!(format_compact_value("window", 200_000), "200K");
        assert_eq!(format_compact_value("trigger", 272_000), "272K");
        assert_eq!(format_compact_value("window", 1_000_000), "1M");
        assert_eq!(format_compact_value("window", 1_500_000), "1.5M");
        assert_eq!(format_compact_value("reserve", 512), "512");
        assert_eq!(format_compact_value("window", 128_001), "128001");
        assert_eq!(format_compact_value("window", 1_400_001), "1400001");
    }

    #[test]
    fn pinned_model_toggle_and_reorder_enforce_limit() {
        let mut pins: Vec<String> = Vec::new();
        for name in ["m1", "m2", "m3", "m4"] {
            pins = toggle_pinned_model(&pins, name, 4).unwrap();
        }
        assert!(toggle_pinned_model(&pins, "m5", 4).is_err());
        let moved = move_pinned_model(&pins, 2, -1).unwrap();
        assert_eq!(moved, vec!["m1", "m3", "m2", "m4"]);
        assert!(move_pinned_model(&moved, 0, -1).is_none());
        assert!(move_pinned_model(&moved, 3, 1).is_none());
        let unpinned = toggle_pinned_model(&moved, "m3", 4).unwrap();
        assert_eq!(unpinned, vec!["m1", "m2", "m4"]);
    }

    #[test]
    fn auto_compact_wire_distinguishes_ready_unsupported_and_invalid() {
        let unsupported: WireAutoCompactResponse =
            serde_json::from_value(json!({"agentId": "antigravity", "status": "unsupported"}))
                .unwrap();
        assert_eq!(
            unsupported.into_load(),
            Some(("antigravity".into(), LiveAutoCompactLoad::Unsupported))
        );

        let ready: WireAutoCompactResponse = serde_json::from_value(json!({
            "agentId": "claude-code",
            "status": "ready",
            "unit": "window",
            "min": 100_000,
            "max": 1_000_000,
            "steps": [100_000, 200_000],
            "all": 200_000,
            "allOther": null,
            "models": [{"model": "claude-sonnet-4-6", "name": "Claude Sonnet 4.6", "value": 256_000, "other": null}]
        }))
        .unwrap();
        let (id, load) = ready.into_load().unwrap();
        assert_eq!(id, "claude-code");
        assert!(matches!(load, LiveAutoCompactLoad::Ready(cfg) if cfg.all == Some(200_000)));

        let malformed: WireAutoCompactResponse =
            serde_json::from_value(json!({"agentId": "claude-code", "status": "ready"})).unwrap();
        assert!(malformed.into_load().is_none());
    }

    #[test]
    fn size_formatting_and_install_update_wire_models_parse() {
        assert_eq!(format_size_bytes(512), "512 B");
        assert_eq!(format_size_bytes(42_000), "42 KB");
        assert_eq!(format_size_bytes(4_200_000), "4.2 MB");
        assert_eq!(format_size_bytes(2_000_000), "2 MB");

        let offer: LiveInstallOffer = serde_json::from_value(json!({
            "agentId": "codex",
            "agentName": "Codex",
            "harnessName": "Codex",
            "eligible": true,
            "busy": false,
            "routes": [{
                "id": "copy",
                "managedByKettu": true,
                "available": true,
                "firstStart": false,
                "installable": true,
                "targetKind": "npm",
                "targetName": "@kettu/adapter-codex",
                "version": "1.4.0",
                "sourceKind": "npm",
                "sizeBytes": 4_200_000,
                "sizePackageOnly": false,
                "needs": [{"kind": "node", "minimum": "20.0.0", "found": "22.12.0", "ok": true}],
                "fingerprint": "0123456789abcdef"
            }]
        }))
        .unwrap();
        assert_eq!(offer.routes.len(), 1);
        assert!(offer.routes[0].managed_by_kettu);

        let plan: LiveUpdatePlan = serde_json::from_value(json!({
            "agentId": "codex",
            "agentName": "Codex",
            "harnessName": "Codex",
            "eligible": true,
            "busy": false,
            "currentVersion": "1.4.0",
            "targetVersion": "1.5.0",
            "adapterVersion": "1.5.0",
            "packageName": "@kettu/adapter-codex",
            "isSdk": false,
            "sourceKind": "kettu",
            "downgrade": false,
            "skipped": false,
            "fingerprint": "fedcba9876543210"
        }))
        .unwrap();
        assert!(plan.eligible);
        assert_eq!(LiveAgentTaskConfirm::UpdateReady(plan).agent_id(), "codex");
    }

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn task_run_and_cancel_use_independent_tokens_and_prevent_duplicates() {
        let mut extra = LiveAgentsExtra::default();
        assert!(extra.begin_task_run(10, "codex".into(), false));
        // Duplicate task run is rejected while in flight.
        assert!(!extra.begin_task_run(11, "claude-code".into(), true));
        // Independent cancel for the running agent succeeds without being blocked by task_run.
        assert!(extra.begin_task_cancel(12, "codex".into(), "running", "install"));
        assert!(extra.running_task_for("codex").unwrap().cancel_requested);
        // Duplicate cancel is rejected while cancel is in flight.
        assert!(!extra.begin_task_cancel(13, "codex".into(), "running", "install"));
    }

    #[test]
    fn out_of_order_cancel_and_run_responses_do_not_misreport_or_clobber_other_agent() {
        let t = test_theme(false);
        let mut extra = LiveAgentsExtra::default();
        assert!(extra.begin_task_run(20, "codex".into(), true));
        assert!(extra.begin_task_cancel(21, "codex".into(), "running", "update"));
        // User opens confirmation for another agent while codex is cancelling.
        extra.task_confirm = Some(LiveAgentTaskConfirm::LoadingInstall("claude-code".into()));

        // Cancel returns first, then update resolves with cancelled outcome.
        let cancel_res = extra.finish_task_cancel(
            21,
            &Ok(json!({"agentId": "codex", "status": "cancelled"})),
            t,
        );
        assert!(cancel_res.is_some());
        assert_eq!(
            extra
                .task_confirm
                .as_ref()
                .map(LiveAgentTaskConfirm::agent_id),
            Some("claude-code")
        );

        let run_res = extra.finish_task_run(
            20,
            &Ok(json!({"agentId": "codex", "outcome": "cancelled"})),
            t,
        );
        assert!(run_res.is_some());
        assert!(!extra.has_running_task());
        assert_eq!(
            extra
                .task_confirm
                .as_ref()
                .map(LiveAgentTaskConfirm::agent_id),
            Some("claude-code")
        );
        assert!(
            extra
                .last_updates_note
                .as_deref()
                .is_some_and(|s| s.contains("cancelled"))
        );

        // Reverse order: run succeeds first, then late cancel sees already_ended.
        assert!(extra.begin_task_run(30, "codex".into(), false));
        assert!(extra.begin_task_cancel(31, "codex".into(), "running", "install"));
        assert!(
            extra
                .finish_task_run(
                    30,
                    &Ok(json!({"agentId": "codex", "outcome": "succeeded"})),
                    t
                )
                .is_some()
        );
        assert!(
            extra
                .finish_task_cancel(
                    31,
                    &Ok(json!({"agentId": "codex", "status": "already_ended"})),
                    t,
                )
                .is_some()
        );
        assert!(
            extra
                .last_updates_note
                .as_deref()
                .is_some_and(|s| s.contains("already ended"))
        );
    }

    #[test]
    fn disconnect_clears_tokens_and_ignores_stale_responses() {
        let t = test_theme(false);
        let mut extra = LiveAgentsExtra::default();
        assert!(extra.begin_task_run(40, "codex".into(), false));
        assert!(extra.begin_task_cancel(41, "codex".into(), "running", "install"));
        extra.clear();
        assert!(!extra.has_running_task());
        assert!(!extra.cancelling_for("codex"));
        assert!(
            extra
                .finish_task_run(
                    40,
                    &Ok(json!({"agentId": "codex", "outcome": "succeeded"})),
                    t
                )
                .is_none()
        );
        assert!(
            extra
                .finish_task_cancel(
                    41,
                    &Ok(json!({"agentId": "codex", "status": "cancelled"})),
                    t
                )
                .is_none()
        );
        assert!(extra.last_updates_note.is_none());
    }

    #[test]
    fn cancel_status_distinguishes_not_started_cleared_and_mismatch() {
        let t = test_theme(false);
        let mut extra = LiveAgentsExtra::default();

        assert!(extra.begin_task_cancel(50, "codex".into(), "running", "install"));
        extra.finish_task_cancel(
            50,
            &Ok(json!({"agentId": "codex", "status": "not_started"})),
            t,
        );
        assert!(
            extra
                .last_updates_note
                .as_deref()
                .is_some_and(|s| s.contains("before the host started"))
        );

        assert!(extra.begin_task_cancel(51, "codex".into(), "failed", "install"));
        extra.finish_task_cancel(51, &Ok(json!({"agentId": "codex", "status": "cleared"})), t);
        assert!(
            extra
                .last_updates_note
                .as_deref()
                .is_some_and(|s| s.contains("Cleared failed"))
        );

        assert!(extra.begin_task_cancel(52, "codex".into(), "failed", "install"));
        extra.finish_task_cancel(
            52,
            &Ok(json!({"agentId": "codex", "status": "mismatch"})),
            t,
        );
        assert!(
            extra
                .last_env_error
                .as_deref()
                .is_some_and(|s| s.contains("no other task was cancelled"))
        );
    }
}
