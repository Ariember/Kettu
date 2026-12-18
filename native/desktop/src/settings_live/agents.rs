//! Live state, wire models and persistence helpers for Settings > Agents:
//! CLI re-detection, environment reload, update status, pinned models and auto-compact.
use std::collections::HashMap;

use gpui::Context;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Theme, Workbench};

use super::LiveAgentsOverview;

pub(crate) const DEFAULT_MAX_PINNED_MODELS: usize = 4;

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

#[derive(Default)]
pub(crate) struct LiveAgentsExtra {
    pub(crate) action_target: Option<String>,
    pub(crate) auto_compact: HashMap<String, LiveAutoCompactLoad>,
    pub(crate) auto_compact_token: Option<(u32, String)>,
    pub(crate) auto_compact_saving: Option<(u32, String)>,
    pub(crate) auto_compact_error: HashMap<String, String>,
    pub(crate) pinned_unsupported: bool,
    pub(crate) pinned_error: HashMap<String, String>,
    pub(crate) last_env_error: Option<String>,
    pub(crate) last_updates_note: Option<String>,
    pub(crate) open_compact_menu: Option<String>,
    pub(crate) preview_pinned: HashMap<String, Vec<String>>,
}

impl LiveAgentsExtra {
    pub(crate) fn clear(&mut self) {
        self.action_target = None;
        self.auto_compact.clear();
        self.auto_compact_token = None;
        self.auto_compact_saving = None;
        self.auto_compact_error.clear();
        self.pinned_unsupported = false;
        self.pinned_error.clear();
        self.last_env_error = None;
        self.last_updates_note = None;
        self.open_compact_menu = None;
    }
}

pub(crate) fn format_compact_value(unit: &str, value: u64) -> String {
    if unit == "percent" {
        return format!("{value}%");
    }
    if value >= 1_000_000 {
        let tenths = (value + 50_000) / 100_000;
        if tenths.is_multiple_of(10) {
            return format!("{}M", tenths / 10);
        }
        return format!("{}.{}M", tenths / 10, tenths % 10);
    }
    if value >= 1_000 {
        let tenths = (value + 50) / 100;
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
                "At most 4 favorite models can be pinned.",
                "最多只能固定 4 个常用模型。",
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
}
