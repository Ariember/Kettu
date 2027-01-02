//! Live Bots state, host service responses, and pure validation helpers for GPUI `--live`.
pub(crate) mod avatar;
mod channels;
pub(crate) mod external;
pub(crate) mod groups;
pub(crate) mod space;
mod terminal;

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui::{
    AnyElement, App, ClipboardEntry, ClipboardItem, Context, Div, Entity, Image, ImageFormat,
    PathPromptOptions, Subscription, Window,
};
use gpui_component::input::{InputState, TextareaState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Page, Workbench, base64::encode_base64, pages::kit::BotPalette, ui::Theme};

use self::avatar::{
    AvatarCrop, AvatarCropHost, AvatarCropModalState, AvatarReadTarget, AvatarRuntime,
    AvatarStatePreviewHost, BotAvatarExpressionState, BotPreset, compress_avatar_file_with_crop,
    decode_avatar_data_url_with_options, load_crop_preview_image, palette_tint_hex,
    render_avatar_crop_modal, render_bot_avatar_with_state,
};

const MAX_NAME_CHARS: usize = 60;
const MAX_DESCRIPTION_CHARS: usize = 240;
const MAX_ROLE_CHARS: usize = 20_000;
const MAX_CHAT_CHARS: usize = 32_768;
const MAX_CHAT_TITLE_CHARS: usize = 120;
const MAX_CHAT_ATTACHMENTS: usize = 8;
const MAX_CHAT_IMAGE_BYTES: usize = 3_932_160;
const MAX_CHAT_STASHES: usize = 12;
const DEFAULT_CHAT_DRAFT_KEY: &str = "__default__";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BotLevel {
    #[default]
    Read,
    Write,
    Commands,
    Full,
}

impl BotLevel {
    pub(crate) const ALL: [Self; 4] = [Self::Read, Self::Write, Self::Commands, Self::Full];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Commands => "commands",
            Self::Full => "full",
        }
    }

    pub(crate) fn try_from_wire(raw: &str) -> Option<Self> {
        match raw {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "commands" => Some(Self::Commands),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Read => Self::Write,
            Self::Write => Self::Commands,
            Self::Commands => Self::Full,
            Self::Full => Self::Read,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        grant_level_label(self.as_wire(), t)
    }

    pub(crate) fn short_label(self, t: Theme) -> &'static str {
        match self {
            Self::Read => t.tr("Read", "只读"),
            Self::Write => t.tr("Write", "读写"),
            Self::Commands => t.tr("Commands", "命令"),
            Self::Full => t.tr("Full", "完全"),
        }
    }
}

pub(crate) fn grant_level_label(level: &str, t: Theme) -> &'static str {
    match level {
        "read" => t.tr("Read only", "只读"),
        "write" => t.tr("Read-write files", "读写文件"),
        "commands" => t.tr("Read-write + commands", "读写 + 命令"),
        "full" => t.tr("Full access", "完全访问"),
        _ => t.tr("Read only", "只读"),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BotAvatarMode {
    #[default]
    Preset,
    Monogram,
}

pub(crate) fn palette_from_wire(raw: &str) -> BotPalette {
    match raw {
        "slate" => BotPalette::Slate,
        "sage" => BotPalette::Sage,
        "indigo" => BotPalette::Indigo,
        "amber" => BotPalette::Amber,
        "rose" => BotPalette::Rose,
        "cyan" => BotPalette::Cyan,
        "plum" => BotPalette::Plum,
        _ => BotPalette::Fox,
    }
}

pub(crate) fn palette_as_wire(palette: BotPalette) -> &'static str {
    match palette {
        BotPalette::Fox => "fox",
        BotPalette::Slate => "slate",
        BotPalette::Sage => "sage",
        BotPalette::Indigo => "indigo",
        BotPalette::Amber => "amber",
        BotPalette::Rose => "rose",
        BotPalette::Cyan => "cyan",
        BotPalette::Plum => "plum",
    }
}

pub(crate) fn slugify_bot_handle(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace()) && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 32 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub(crate) fn is_valid_bot_handle(handle: &str) -> bool {
    if handle.is_empty() || handle.len() > 32 {
        return false;
    }
    let mut chars = handle.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotAvatar {
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) preset: Option<String>,
    #[serde(default)]
    pub(crate) palette: String,
    #[serde(default)]
    pub(crate) text: Option<String>,
    #[serde(default)]
    pub(crate) pack_id: Option<String>,
    #[serde(default)]
    pub(crate) avatar_id: Option<String>,
    #[serde(default)]
    pub(crate) mode: Option<String>,
    #[serde(default)]
    pub(crate) file: Option<String>,
    #[serde(default)]
    pub(crate) states: Vec<String>,
    #[serde(default)]
    pub(crate) crop: Option<AvatarCrop>,
    #[serde(default)]
    pub(crate) is_image: bool,
}

impl LiveBotAvatar {
    pub(crate) fn palette(&self) -> BotPalette {
        palette_from_wire(&self.palette)
    }

    pub(crate) fn preset(&self) -> BotPreset {
        self.preset
            .as_deref()
            .map(BotPreset::from_wire)
            .unwrap_or_default()
    }

    pub(crate) fn badge_name<'a>(&'a self, fallback_name: &'a str) -> &'a str {
        self.text
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_name)
    }

    pub(crate) fn available_expression_states(&self) -> Vec<BotAvatarExpressionState> {
        if self.kind == "preset" {
            return BotAvatarExpressionState::ALL.to_vec();
        }
        let mut out: Vec<BotAvatarExpressionState> = self
            .states
            .iter()
            .map(|s| BotAvatarExpressionState::from_wire(s))
            .collect();
        if out.is_empty() {
            out.push(BotAvatarExpressionState::Idle);
        }
        out
    }

    pub(crate) fn cache_key(&self, bot_id: &str) -> String {
        let crop_tag = self
            .crop
            .map(|c| {
                let c = c.clamped();
                format!("{:.2},{:.2},{:.2}", c.x, c.y, c.scale)
            })
            .unwrap_or_default();
        format!(
            "{bot_id}:{}:{}:{}:{}:{}:{}",
            self.kind,
            self.pack_id.as_deref().unwrap_or(""),
            self.avatar_id.as_deref().unwrap_or(""),
            self.mode.as_deref().unwrap_or(""),
            self.palette,
            crop_tag,
        )
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotProjectGrant {
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    #[serde(default)]
    pub(crate) host_name: String,
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) level: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotComputerGrant {
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    #[serde(default)]
    pub(crate) host_name: String,
    pub(crate) level: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotSshGrant {
    pub(crate) server_id: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) level: String,
    #[serde(default)]
    pub(crate) held: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotMcpToolGrant {
    pub(crate) server: String,
    pub(crate) tool: String,
    #[serde(default)]
    pub(crate) granted_at: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceHostProject {
    pub(crate) path: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceHostTarget {
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) platform: String,
    #[serde(default)]
    pub(crate) online: bool,
    #[serde(default, rename = "self")]
    pub(crate) self_host: bool,
    #[serde(default)]
    pub(crate) projects: Vec<ResourceHostProject>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceSshServer {
    pub(crate) id: String,
    pub(crate) alias: String,
    #[serde(default)]
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) port: u16,
    #[serde(default)]
    pub(crate) username: String,
    #[serde(default)]
    pub(crate) tier: String,
    #[serde(default)]
    pub(crate) remote_os: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceMcpTool {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) read_only: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceMcpServer {
    pub(crate) server: String,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) built_in: bool,
    #[serde(default)]
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) tools: Vec<ResourceMcpTool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveSlashCommand {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MoveHomeConfirm {
    pub(crate) bot_id: String,
    pub(crate) host_id: String,
    pub(crate) host_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotTakeoverConfirm {
    pub(crate) bot_id: String,
    pub(crate) host_name: String,
}

/// Prepared local takeover payload matching upstream `configSync.takeoverBot(rawId, fallback)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotTakeoverRequest {
    pub(crate) bot_id: String,
    pub(crate) raw_bot_id: String,
    pub(crate) handle: String,
    pub(crate) name: String,
    pub(crate) fallback: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum BotRoutineView {
    #[default]
    List,
    New,
    Detail(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BotRoutineConfirm {
    Delete {
        routine_id: String,
        name: String,
        sessions: usize,
    },
    TrimKept {
        routine_id: String,
        kept: u32,
        removing: usize,
    },
}

/// Strips optional `hostId::` prefix from a scoped Bot key (matching `@shared/bot-sidebar-dedupe`).
pub(crate) fn raw_bot_id_from_key(id: &str) -> &str {
    id.split_once("::").map(|(_, raw)| raw).unwrap_or(id)
}

fn is_safe_takeover_avatar_file(file: &str) -> bool {
    !file.is_empty()
        && file.len() <= 80
        && !file.contains("..")
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Builds the upstream `ConfigSyncBotTakeoverFallback` payload from a cached `LiveBot`.
/// Replaces custom `image` avatars with the safe default `fox` preset, matching `bot-state-banner.tsx`,
/// and serializes `pack` avatars with valid `mode` and `file` so `isBotAvatar` preserves them.
pub(crate) fn build_bot_takeover_request(bot: &LiveBot) -> BotTakeoverRequest {
    let raw_id = raw_bot_id_from_key(&bot.id).to_owned();
    let safe_avatar = match bot.avatar.kind.as_str() {
        "monogram" => {
            let text = bot.avatar.badge_name(&bot.name);
            json!({
                "kind": "monogram",
                "text": text,
                "palette": palette_as_wire(bot.avatar.palette()),
            })
        }
        "pack" => match (&bot.avatar.pack_id, &bot.avatar.avatar_id) {
            (Some(pack_id), Some(avatar_id)) if !pack_id.is_empty() && !avatar_id.is_empty() => {
                let mode = match bot.avatar.mode.as_deref() {
                    Some("tinted") => "tinted",
                    _ => "fullBleed",
                };
                let file = bot
                    .avatar
                    .file
                    .as_deref()
                    .filter(|f| is_safe_takeover_avatar_file(f))
                    .unwrap_or("avatar-idle.svg");
                let mut obj = serde_json::Map::new();
                obj.insert("kind".into(), json!("pack"));
                obj.insert("packId".into(), json!(pack_id));
                obj.insert("avatarId".into(), json!(avatar_id));
                obj.insert("mode".into(), json!(mode));
                obj.insert("file".into(), json!(file));
                if !bot.avatar.palette.is_empty() {
                    obj.insert(
                        "palette".into(),
                        json!(palette_as_wire(bot.avatar.palette())),
                    );
                }
                Value::Object(obj)
            }
            _ => json!({ "kind": "preset", "preset": "fox", "palette": "fox" }),
        },
        "image" => json!({ "kind": "preset", "preset": "fox", "palette": "fox" }),
        _ => json!({
            "kind": "preset",
            "preset": bot.avatar.preset().as_wire(),
            "palette": palette_as_wire(bot.avatar.palette()),
        }),
    };
    let agent_harness = bot
        .agent_id
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(bot.agent_id.as_str());
    let fallback = json!({
        "name": bot.name,
        "handle": bot.handle,
        "description": bot.description,
        "avatar": safe_avatar,
        "agentId": agent_harness,
        "model": bot.model,
        "effort": bot.effort,
        "roleMarkdown": bot.role_markdown,
        "limits": {
            "maxConcurrent": bot.limits.max_concurrent,
            "maxDaily": bot.limits.max_daily,
            "timeLimitMinutes": bot.limits.time_limit_minutes,
            "maxUnattendedRounds": bot.limits.max_unattended_rounds,
            "inactivityLimitMinutes": bot.limits.inactivity_limit_minutes,
        },
    });
    BotTakeoverRequest {
        bot_id: bot.id.clone(),
        raw_bot_id: raw_id,
        handle: bot.handle.clone(),
        name: bot.name.clone(),
        fallback,
    }
}

/// Computes the effective local grant level a Bot holds for a routine workspace,
/// matching upstream `@shared/bot-routine-workspace::botRoutineGrantLevel`.
pub(crate) fn bot_routine_grant_level(
    bot: &LiveBot,
    project_path: Option<&str>,
) -> Option<BotLevel> {
    let Some(target) = project_path.map(str::trim).filter(|p| !p.is_empty()) else {
        // Bot's own workspace has full access within its sandbox.
        return Some(BotLevel::Full);
    };
    let path_eq = |a: &str, b: &str| {
        let a = a.trim_end_matches(['/', '\\']);
        let b = b.trim_end_matches(['/', '\\']);
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let mut best: Option<BotLevel> = None;
    let rank = |lvl: BotLevel| match lvl {
        BotLevel::Read => 0u8,
        BotLevel::Write => 1,
        BotLevel::Commands => 2,
        BotLevel::Full => 3,
    };
    let mut bump = |lvl: BotLevel| {
        if best.is_none_or(|cur| rank(lvl) > rank(cur)) {
            best = Some(lvl);
        }
    };
    for g in bot
        .project_grants
        .iter()
        .chain(bot.folder_grants.iter())
        .filter(|g| g.host_id.is_none() && path_eq(&g.path, target))
    {
        if let Some(lvl) = BotLevel::try_from_wire(&g.level) {
            bump(lvl);
        }
    }
    if let Some(lvl) = bot
        .computer_grants
        .iter()
        .find(|g| g.host_id.is_none())
        .and_then(|g| BotLevel::try_from_wire(&g.level))
        .or_else(|| {
            bot.computer_grant_level
                .as_deref()
                .and_then(BotLevel::try_from_wire)
        })
    {
        bump(lvl);
    }
    best
}

/// Maps a Bot grant level to the highest workflow permission mode allowed for a Bot routine,
/// matching `@shared/bot-grants::workflowPermissionOfGrantLevel`.
pub(crate) fn workflow_permission_of_grant_level(level: BotLevel) -> &'static str {
    match level {
        BotLevel::Read => "ask",
        BotLevel::Write => "accept-edits",
        BotLevel::Commands => "auto",
        BotLevel::Full => "full-access",
    }
}

fn workflow_permission_rank(mode: &str) -> Option<u8> {
    match mode {
        "ask" => Some(0),
        "accept-edits" => Some(1),
        "auto" => Some(2),
        "full-access" => Some(3),
        _ => None,
    }
}

/// Whether `mode` is permitted under the Bot's grant level on the target workspace.
pub(crate) fn bot_routine_permission_allowed(mode: &str, grant: Option<BotLevel>) -> bool {
    let Some(grant) = grant else {
        return false;
    };
    let Some(req_rank) = workflow_permission_rank(mode) else {
        return false;
    };
    let max_rank = workflow_permission_rank(workflow_permission_of_grant_level(grant)).unwrap_or(0);
    req_rank <= max_rank
}

/// Caps a configured routine permission mode against the Bot's grant level.
pub(crate) fn cap_bot_routine_permission_mode(
    mode: Option<&str>,
    grant: Option<BotLevel>,
) -> Option<&'static str> {
    let mode = mode?;
    let grant = grant?;
    let req_rank = workflow_permission_rank(mode)?;
    let max_mode = workflow_permission_of_grant_level(grant);
    let max_rank = workflow_permission_rank(max_mode)?;
    if req_rank <= max_rank {
        match mode {
            "ask" => Some("ask"),
            "accept-edits" => Some("accept-edits"),
            "auto" => Some("auto"),
            "full-access" => Some("full-access"),
            _ => None,
        }
    } else {
        Some(max_mode)
    }
}

/// Pure selector matching upstream `selectIdleBots`: excludes Bots that own a routine and sorts
/// oldest-idle first (`last_activity_at.unwrap_or(created_at)`, then `name`).
pub(crate) fn select_idle_live_bots<'a>(
    bots: &'a [LiveBot],
    routine_bot_ids: &HashSet<&str>,
) -> Vec<&'a LiveBot> {
    let mut eligible: Vec<&LiveBot> = bots
        .iter()
        .filter(|b| b.idle_eligible && !routine_bot_ids.contains(b.id.as_str()))
        .collect();
    eligible.sort_by(|a, b| {
        let a_ref = a.last_activity_at.unwrap_or(a.created_at);
        let b_ref = b.last_activity_at.unwrap_or(b.created_at);
        a_ref.cmp(&b_ref).then_with(|| a.name.cmp(&b.name))
    });
    eligible
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotLimits {
    pub(crate) max_concurrent: Option<u64>,
    pub(crate) max_daily: Option<u64>,
    pub(crate) time_limit_minutes: Option<u64>,
    pub(crate) max_unattended_rounds: Option<u64>,
    #[serde(default)]
    pub(crate) inactivity_limit_minutes: Option<u64>,
}

impl LiveBotLimits {
    pub(crate) fn summary(&self, t: Theme) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(n) = self.max_concurrent {
            parts.push(if t.zh {
                format!("同时 {n}")
            } else {
                format!("{n} at once")
            });
        }
        if let Some(n) = self.max_daily {
            parts.push(if t.zh {
                format!("每天 {n}")
            } else {
                format!("{n} a day")
            });
        }
        if let Some(n) = self.time_limit_minutes {
            parts.push(if t.zh {
                format!("单次 {n} 分钟")
            } else {
                format!("{n} min each")
            });
        }
        if let Some(n) = self.max_unattended_rounds {
            parts.push(if t.zh {
                format!("无人值守 {n} 轮")
            } else {
                format!("{n} unattended rounds")
            });
        }
        if let Some(n) = self.inactivity_limit_minutes {
            parts.push(if t.zh {
                format!("静默超时 {n} 分钟")
            } else {
                format!("{n} min idle timeout")
            });
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub(crate) fn to_wire_json(&self) -> Value {
        json!({
            "maxConcurrent": self.max_concurrent,
            "maxDaily": self.max_daily,
            "timeLimitMinutes": self.time_limit_minutes,
            "maxUnattendedRounds": self.max_unattended_rounds,
            "inactivityLimitMinutes": self.inactivity_limit_minutes,
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotNotify {
    #[serde(default = "default_true")]
    pub(crate) waiting: bool,
    #[serde(default = "default_true")]
    pub(crate) done: bool,
    #[serde(default = "default_true")]
    pub(crate) failed: bool,
}

impl Default for LiveBotNotify {
    fn default() -> Self {
        Self {
            waiting: true,
            done: true,
            failed: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotCollab {
    #[serde(default = "default_true")]
    pub(crate) accept_handoffs: bool,
    #[serde(default)]
    pub(crate) private: bool,
    #[serde(default)]
    pub(crate) exceptions: Vec<String>,
}

impl Default for LiveBotCollab {
    fn default() -> Self {
        Self {
            accept_handoffs: true,
            private: false,
            exceptions: Vec::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_sync_mode() -> String {
    "single_host".to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PageCursor {
    pub(crate) at: u64,
    pub(crate) id: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotChatPage {
    #[serde(default)]
    pub(crate) open_total: usize,
    #[serde(default)]
    pub(crate) open_before: Option<PageCursor>,
    #[serde(default)]
    pub(crate) archived_total: usize,
    #[serde(default)]
    pub(crate) archived_before: Option<PageCursor>,
    #[serde(default)]
    pub(crate) removed: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotGrantHold {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) was: Option<String>,
    #[serde(default)]
    pub(crate) target_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotGrantAsk {
    pub(crate) session_id: String,
    pub(crate) entry_id: String,
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) project_name: Option<String>,
    #[serde(default)]
    pub(crate) host_id: Option<String>,
    #[serde(default)]
    pub(crate) host_name: String,
    #[serde(default)]
    pub(crate) level: String,
    #[serde(default)]
    pub(crate) expires_at: u64,
    #[serde(default)]
    pub(crate) register_project_only: bool,
    #[serde(default)]
    pub(crate) unregister_project_only: bool,
    #[serde(default)]
    pub(crate) unregister_project_count: Option<usize>,
    #[serde(default)]
    pub(crate) existing_folder_grant_level: Option<String>,
    #[serde(default)]
    pub(crate) handoff_handle: Option<String>,
    #[serde(default)]
    pub(crate) ssh_alias: Option<String>,
    #[serde(default)]
    pub(crate) ssh_level: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotHandoff {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) from_bot_id: Option<String>,
    pub(crate) to_bot_id: String,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) created_at: u64,
    #[serde(default)]
    pub(crate) ended_at: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotRelocation {
    pub(crate) host_id: Option<String>,
    #[serde(default)]
    pub(crate) host_name: Option<String>,
    #[serde(default)]
    pub(crate) moved_at: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotCreatedBy {
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) at: Option<u64>,
    #[serde(default)]
    pub(crate) bot_id: Option<String>,
    #[serde(default)]
    pub(crate) bot_name: Option<String>,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    #[serde(default)]
    pub(crate) session_title: Option<String>,
    #[serde(default)]
    pub(crate) request: Option<String>,
}

impl LiveBotCreatedBy {
    pub(crate) fn to_wire_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("kind".into(), json!(self.kind));
        if let Some(at) = self.at {
            map.insert("at".into(), json!(at));
        }
        if let Some(bot_id) = self.bot_id.as_deref().filter(|s| !s.trim().is_empty()) {
            map.insert("botId".into(), json!(bot_id));
        }
        if let Some(bot_name) = self.bot_name.as_deref().filter(|s| !s.trim().is_empty()) {
            map.insert("botName".into(), json!(bot_name));
        }
        if let Some(session_id) = self.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
            map.insert("sessionId".into(), json!(session_id));
        }
        if let Some(session_title) = self
            .session_title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            map.insert("sessionTitle".into(), json!(session_title));
        }
        if let Some(request) = self.request.as_deref().filter(|s| !s.trim().is_empty()) {
            map.insert("request".into(), json!(request));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotChat {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) session_id: Option<String>,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) is_default: bool,
    #[serde(default)]
    pub(crate) archived: bool,
    pub(crate) level: Option<String>,
    #[serde(default)]
    pub(crate) created_at: u64,
    #[serde(default)]
    pub(crate) updated_at: u64,
    #[serde(default)]
    pub(crate) channel_title: Option<String>,
    #[serde(default)]
    pub(crate) channel_direct: bool,
    #[serde(default)]
    pub(crate) ceiling: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotChannelStatus {
    pub(crate) short_label: String,
    pub(crate) title: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) conflict: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBot {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) handle: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) avatar: LiveBotAvatar,
    pub(crate) agent_id: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    #[serde(default)]
    pub(crate) paused: bool,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) unread: bool,
    #[serde(default)]
    pub(crate) idle_eligible: bool,
    #[serde(default)]
    pub(crate) role_markdown: String,
    pub(crate) role_hash: Option<String>,
    pub(crate) chat_level: Option<String>,
    #[serde(default)]
    pub(crate) computer_grant_level: Option<String>,
    #[serde(default)]
    pub(crate) computer_grants: Vec<LiveBotComputerGrant>,
    #[serde(default)]
    pub(crate) project_grants: Vec<LiveBotProjectGrant>,
    #[serde(default)]
    pub(crate) folder_grants: Vec<LiveBotProjectGrant>,
    #[serde(default)]
    pub(crate) ssh_grants: Vec<LiveBotSshGrant>,
    #[serde(default)]
    pub(crate) mcp_tool_grants: Vec<LiveBotMcpToolGrant>,
    #[serde(default)]
    pub(crate) other_grant_count: usize,
    pub(crate) main_session_id: Option<String>,
    pub(crate) default_chat_id: Option<String>,
    #[serde(default)]
    pub(crate) chats: Vec<LiveBotChat>,
    #[serde(default)]
    pub(crate) chat_page: Option<LiveBotChatPage>,
    #[serde(default)]
    pub(crate) grant_holds: Vec<LiveBotGrantHold>,
    #[serde(default)]
    pub(crate) grant_asks: Vec<LiveBotGrantAsk>,
    #[serde(default)]
    pub(crate) handoffs: Vec<LiveBotHandoff>,
    #[serde(default)]
    pub(crate) relocated_to: Option<LiveBotRelocation>,
    #[serde(default)]
    pub(crate) created_by: Option<LiveBotCreatedBy>,
    #[serde(default)]
    pub(crate) channels: Vec<LiveBotChannelStatus>,
    #[serde(default)]
    pub(crate) active_count: usize,
    #[serde(default)]
    pub(crate) needs_you_count: usize,
    #[serde(default)]
    pub(crate) pending_host_count: usize,
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) today_count: usize,
    #[serde(default)]
    pub(crate) memory_count: usize,
    #[serde(default)]
    pub(crate) limits: LiveBotLimits,
    #[serde(default)]
    pub(crate) notify: LiveBotNotify,
    #[serde(default)]
    pub(crate) collab: LiveBotCollab,
    #[serde(default = "default_true")]
    pub(crate) show_work_in_projects: bool,
    #[serde(default = "default_sync_mode")]
    pub(crate) sync_mode: String,
    #[serde(default)]
    pub(crate) external: Option<external::LiveBotExternalSummary>,
    #[serde(default)]
    pub(crate) external_state: Option<external::LiveBotExternalState>,
    #[serde(default)]
    last_activity_at: Option<u64>,
    #[serde(default)]
    created_at: u64,
}

impl LiveBot {
    pub(crate) fn is_external(&self) -> bool {
        self.external.is_some()
    }

    pub(crate) fn external_provider(&self) -> Option<external::ExternalProvider> {
        self.external.as_ref().and_then(|e| e.provider())
    }

    pub(crate) fn external_away(&self) -> bool {
        self.external_state.as_ref().is_some_and(|st| {
            matches!(
                st.state.as_str(),
                "signed_out" | "unreachable" | "disconnected" | "needs_sign_in" | "error"
            )
        })
    }

    pub(crate) fn external_needs_sign_in(&self) -> bool {
        self.external_state
            .as_ref()
            .is_some_and(|st| matches!(st.state.as_str(), "signed_out" | "needs_sign_in"))
    }

    pub(crate) fn external_can_start_chat(&self) -> bool {
        self.external_provider()
            .is_none_or(external::ExternalProvider::can_start_chat)
    }

    pub(crate) fn active_chats(&self) -> impl Iterator<Item = &LiveBotChat> {
        self.chats.iter().filter(|c| !c.archived)
    }

    pub(crate) fn archived_chats(&self) -> impl Iterator<Item = &LiveBotChat> {
        self.chats.iter().filter(|c| c.archived)
    }

    pub(crate) fn active_chat<'a>(
        &'a self,
        selected_chat_id: Option<&str>,
    ) -> Option<&'a LiveBotChat> {
        if let Some(cid) = selected_chat_id
            && let Some(found) = self.chats.iter().find(|c| c.id == cid)
        {
            return Some(found);
        }
        if let Some(def) = self.default_chat_id.as_deref()
            && let Some(found) = self.chats.iter().find(|c| !c.archived && c.id == def)
        {
            return Some(found);
        }
        self.active_chats()
            .find(|c| c.is_default || c.kind == "main")
            .or_else(|| self.active_chats().next())
    }

    pub(crate) fn active_chat_session_id(&self, selected_chat_id: Option<&str>) -> Option<&str> {
        match self.active_chat(selected_chat_id) {
            Some(chat) => chat.session_id.as_deref(),
            None => self.main_session_id.as_deref(),
        }
    }

    pub(crate) fn has_more_chats(&self) -> bool {
        self.chat_page
            .as_ref()
            .is_some_and(|p| p.open_before.is_some() || p.archived_before.is_some())
    }
}

fn compare_bot_cursors(a: &PageCursor, b: &PageCursor) -> Ordering {
    b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id))
}

fn is_past_cursor(cursor: &PageCursor, before: &PageCursor) -> bool {
    compare_bot_cursors(before, cursor) == Ordering::Less
}

fn chat_cursor(chat: &LiveBotChat) -> PageCursor {
    PageCursor {
        at: chat.updated_at,
        id: chat.id.clone(),
    }
}

fn is_bot_chat_left_out(chat: &LiveBotChat, page: Option<&LiveBotChatPage>) -> bool {
    let Some(page) = page else {
        return false;
    };
    if page.removed.iter().any(|id| id == &chat.id) {
        return false;
    }
    let before = if chat.archived {
        page.archived_before.as_ref()
    } else {
        page.open_before.as_ref()
    };
    before.is_some_and(|b| is_past_cursor(&chat_cursor(chat), b))
}

fn further_chat_mark(
    loaded: &[&LiveBotChat],
    prev: Option<&PageCursor>,
    next: Option<&PageCursor>,
) -> Option<PageCursor> {
    let next = next?;
    if let Some(p) = prev
        && !is_past_cursor(p, next)
    {
        return Some(next.clone());
    }
    if loaded
        .iter()
        .any(|chat| !is_past_cursor(&chat_cursor(chat), next))
    {
        prev.cloned()
    } else {
        Some(next.clone())
    }
}

fn in_bot_chat_order(mut chats: Vec<LiveBotChat>) -> Vec<LiveBotChat> {
    if chats.len() <= 1 {
        return chats;
    }
    let first = chats.remove(0);
    chats.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut out = Vec::with_capacity(chats.len() + 1);
    out.push(first);
    out.extend(chats);
    out
}

fn merge_bot_chat_pages(prev: Option<&LiveBot>, mut next: LiveBot) -> LiveBot {
    let (Some(prev), Some(prev_page), Some(next_page)) = (
        prev,
        prev.and_then(|b| b.chat_page.as_ref()),
        next.chat_page.as_ref(),
    ) else {
        return next;
    };
    let sent: HashSet<&str> = next.chats.iter().map(|c| c.id.as_str()).collect();
    let older: Vec<LiveBotChat> = prev
        .chats
        .iter()
        .filter(|chat| {
            !sent.contains(chat.id.as_str()) && is_bot_chat_left_out(chat, Some(next_page))
        })
        .cloned()
        .collect();
    let prev_open: Vec<&LiveBotChat> = prev.chats.iter().filter(|c| !c.archived).collect();
    let prev_archived: Vec<&LiveBotChat> = prev.chats.iter().filter(|c| c.archived).collect();
    let merged_open_before = further_chat_mark(
        &prev_open,
        prev_page.open_before.as_ref(),
        next_page.open_before.as_ref(),
    );
    let merged_archived_before = further_chat_mark(
        &prev_archived,
        prev_page.archived_before.as_ref(),
        next_page.archived_before.as_ref(),
    );
    if !older.is_empty() {
        let mut combined = next.chats;
        combined.extend(older);
        next.chats = in_bot_chat_order(combined);
    }
    if let Some(page) = next.chat_page.as_mut() {
        page.open_before = merged_open_before;
        page.archived_before = merged_archived_before;
    }
    next
}

fn keep_shown_bot_chat(
    prev: Option<&LiveBot>,
    mut next: LiveBot,
    shown_chat_id: Option<&str>,
) -> LiveBot {
    let (Some(prev), Some(cid)) = (prev, shown_chat_id) else {
        return next;
    };
    if next.chats.iter().any(|c| c.id == cid) {
        return next;
    }
    if let Some(shown) = prev.chats.iter().find(|c| c.id == cid)
        && is_bot_chat_left_out(shown, next.chat_page.as_ref())
    {
        next.chats.push(shown.clone());
    }
    next
}

fn add_bot_chats(
    bot: &mut LiveBot,
    incoming: Vec<LiveBotChat>,
    end: Option<(bool, PageCursor, Option<PageCursor>)>,
    locate_chat_id: Option<&str>,
) {
    if incoming.is_empty() {
        if let Some(cid) = locate_chat_id {
            bot.chats.retain(|c| c.id != cid);
        }
    } else {
        let mut answered: HashMap<String, LiveBotChat> =
            incoming.into_iter().map(|c| (c.id.clone(), c)).collect();
        let mut merged = Vec::with_capacity(bot.chats.len() + answered.len());
        for existing in bot.chats.drain(..) {
            if let Some(fresh) = answered.remove(&existing.id) {
                merged.push(fresh);
            } else {
                merged.push(existing);
            }
        }
        let added = !answered.is_empty();
        merged.extend(answered.into_values());
        bot.chats = if added {
            in_bot_chat_order(merged)
        } else {
            merged
        };
    }
    if let Some((archived, from, next_before)) = end
        && let Some(page) = bot.chat_page.as_mut()
    {
        let current = if archived {
            &mut page.archived_before
        } else {
            &mut page.open_before
        };
        if current
            .as_ref()
            .is_some_and(|cur| compare_bot_cursors(cur, &from) == Ordering::Equal)
        {
            *current = next_before;
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotRequest {
    pub(crate) id: String,
    pub(crate) bot_id: String,
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) source_kind: String,
    #[serde(default)]
    pub(crate) project_name: String,
    #[serde(default)]
    pub(crate) workspace: bool,
    #[serde(default)]
    pub(crate) extra_folder: bool,
    #[serde(default)]
    pub(crate) remote_host: bool,
    pub(crate) agent_id: String,
    pub(crate) level: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) summary: Option<String>,
    pub(crate) error_kind: Option<String>,
    #[serde(default)]
    pub(crate) archived: bool,
}

impl LiveBotRequest {
    pub(crate) fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "received" | "queued" | "waiting_host" | "running" | "waiting_user"
        )
    }

    pub(crate) fn can_cancel(&self) -> bool {
        matches!(
            self.status.as_str(),
            "received" | "queued" | "waiting_host" | "running" | "waiting_user"
        )
    }

    pub(crate) fn can_delete(&self) -> bool {
        matches!(
            self.status.as_str(),
            "delivered" | "failed" | "cancelled" | "expired" | "approval_timeout"
        )
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptAttachment {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptDiff {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) added: usize,
    #[serde(default)]
    pub(crate) removed: usize,
    #[serde(default)]
    pub(crate) patch: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptPermissionOption {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) preferred: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptPermission {
    pub(crate) request_id: String,
    #[serde(default)]
    pub(crate) risky: bool,
    #[serde(default)]
    pub(crate) risk: Option<String>,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) options: Vec<LiveTranscriptPermissionOption>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptDeliveryCheck {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) ok: bool,
    #[serde(default)]
    pub(crate) count: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptDeliveryStep {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) pr: Option<u64>,
    #[serde(default)]
    pub(crate) into: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptDelivery {
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) rule: Option<String>,
    #[serde(default)]
    pub(crate) base: Option<String>,
    #[serde(default)]
    pub(crate) added: Option<usize>,
    #[serde(default)]
    pub(crate) removed: Option<usize>,
    #[serde(default)]
    pub(crate) files: Option<usize>,
    #[serde(default)]
    pub(crate) held: bool,
    #[serde(default)]
    pub(crate) choice: Option<String>,
    #[serde(default)]
    pub(crate) empty: bool,
    #[serde(default)]
    pub(crate) passed: bool,
    #[serde(default)]
    pub(crate) stopped: bool,
    #[serde(default)]
    pub(crate) checks: Vec<LiveTranscriptDeliveryCheck>,
    #[serde(default)]
    pub(crate) steps: Vec<LiveTranscriptDeliveryStep>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct GrantProject {
    pub(crate) name: String,
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) existing: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GrantDraft {
    pub(crate) whole: bool,
    pub(crate) read_only: bool,
    pub(crate) projects: std::collections::BTreeSet<usize>,
}

impl GrantDraft {
    pub(crate) fn new(ask: &LiveTranscriptGrantAsk) -> Self {
        Self {
            read_only: ask.level == "read",
            projects: if ask.unregister_project_only {
                (0..ask.available_projects.len()).collect()
            } else {
                Default::default()
            },
            ..Default::default()
        }
    }

    pub(crate) fn mode(&self, ask: &LiveTranscriptGrantAsk) -> Option<&'static str> {
        if !ask.needs_scope_selection {
            None
        } else if self.whole && !ask.unregister_project_only {
            Some("all_projects")
        } else {
            Some("selected_projects")
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptGrantAsk {
    pub(crate) ask_kind: String,
    pub(crate) target_name: String,
    #[serde(default)]
    pub(crate) host_name: String,
    #[serde(default)]
    pub(crate) level: String,
    #[serde(default)]
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) production: bool,
    #[serde(default)]
    pub(crate) current: Option<String>,
    #[serde(default)]
    pub(crate) register_project_only: bool,
    #[serde(default)]
    pub(crate) unregister_project_only: bool,
    #[serde(default)]
    pub(crate) needs_scope_selection: bool,
    #[serde(default)]
    pub(crate) available_projects: Vec<GrantProject>,
    #[serde(default)]
    pub(crate) requested_folder: bool,
    #[serde(default)]
    pub(crate) unregister_project_count: Option<usize>,
    #[serde(default)]
    pub(crate) existing_folder_grant_level: Option<String>,
    #[serde(default)]
    pub(crate) handoff_handle: Option<String>,
    #[serde(default)]
    pub(crate) outcome: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptReceiptJob {
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) project_name: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptBotChange {
    pub(crate) op: String,
    pub(crate) bot_name: String,
    #[serde(default)]
    pub(crate) handle: Option<String>,
    #[serde(default)]
    pub(crate) summary: Option<String>,
    #[serde(default)]
    pub(crate) outcome: Option<String>,
    #[serde(default)]
    pub(crate) can_edit_create: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptEntry {
    pub(crate) kind: String,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) detail: Option<String>,
    #[serde(default)]
    pub(crate) cause: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) streaming: bool,
    #[serde(default)]
    pub(crate) tool_kind: Option<String>,
    #[serde(default)]
    pub(crate) locations: Vec<String>,
    #[serde(default)]
    pub(crate) output_summary: Option<String>,
    #[serde(default)]
    pub(crate) diffs: Vec<LiveTranscriptDiff>,
    #[serde(default)]
    pub(crate) attachments: Vec<LiveTranscriptAttachment>,
    #[serde(default)]
    pub(crate) permission: Option<LiveTranscriptPermission>,
    #[serde(default)]
    pub(crate) permission_outcome: Option<String>,
    #[serde(default)]
    pub(crate) needs_full_session: bool,
    #[serde(default)]
    pub(crate) interactive_kind: Option<String>,
    #[serde(default)]
    pub(crate) request_id: Option<String>,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    #[serde(default)]
    pub(crate) project_name: Option<String>,
    #[serde(default)]
    pub(crate) branch: Option<String>,
    #[serde(default)]
    pub(crate) delivery: Option<LiveTranscriptDelivery>,
    #[serde(default)]
    pub(crate) grant_ask: Option<LiveTranscriptGrantAsk>,
    #[serde(default)]
    pub(crate) handoff_bot_name: Option<String>,
    #[serde(default)]
    pub(crate) handoff_bot_handle: Option<String>,
    #[serde(default)]
    pub(crate) jobs: Vec<LiveTranscriptReceiptJob>,
    #[serde(default)]
    pub(crate) bot_change: Option<LiveTranscriptBotChange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BotChatAttachmentKind {
    File,
    Folder,
    Picture,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotChatAttachment {
    pub(crate) id: u64,
    pub(crate) kind: BotChatAttachmentKind,
    pub(crate) name: String,
    pub(crate) path: Option<String>,
    pub(crate) mime_type: Option<String>,
    pub(crate) data_base64: Option<String>,
}

impl BotChatAttachment {
    fn to_wire_json(&self) -> Value {
        match self.kind {
            BotChatAttachmentKind::File => json!({
                "kind": "file",
                "path": self.path.as_deref().unwrap_or(""),
            }),
            BotChatAttachmentKind::Folder => json!({
                "kind": "folder",
                "path": self.path.as_deref().unwrap_or(""),
            }),
            BotChatAttachmentKind::Picture => json!({
                "kind": "picture",
                "name": self.name,
                "mimeType": self.mime_type.as_deref().unwrap_or("image/png"),
                "dataBase64": self.data_base64.as_deref().unwrap_or(""),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotStashedPrompt {
    pub(crate) id: u64,
    pub(crate) text: String,
    pub(crate) attachments: Vec<BotChatAttachment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotDiffPreview {
    pub(crate) entry_id: String,
    pub(crate) path: String,
    pub(crate) added: usize,
    pub(crate) removed: usize,
    pub(crate) patch: String,
}

pub(crate) fn is_bot_session_active(status: Option<&str>) -> bool {
    matches!(status, Some("running" | "starting" | "awaiting_permission"))
}

pub(crate) fn bot_chat_ceiling(chat: Option<&LiveBotChat>) -> BotLevel {
    chat.and_then(|c| c.ceiling.as_deref())
        .and_then(BotLevel::try_from_wire)
        .unwrap_or(BotLevel::Full)
}

fn harness_of_agent_id(agent_id: &str) -> &str {
    agent_id.split(':').next().unwrap_or(agent_id)
}

fn is_full_access_mode_id(mode: &str) -> bool {
    matches!(
        mode,
        "bypassPermissions"
            | "agent-full-access"
            | "danger-full-access"
            | "full-access"
            | "always-approve"
    )
}

fn mode_rank_for_harness(harness: &str, mode: &str) -> Option<u8> {
    match harness {
        "claude-code" => match mode {
            "plan" | "default" | "dontAsk" => Some(1),
            "acceptEdits" => Some(2),
            "auto" => Some(3),
            "bypassPermissions" => Some(4),
            _ => None,
        },
        "codex" => match mode {
            "read-only" => Some(1),
            "workspace-write" => Some(2),
            "agent" | "danger-full-access-ask" => Some(3),
            "agent-full-access" => Some(4),
            _ => None,
        },
        "deepseek" => match mode {
            "plan" | "read-only" => Some(1),
            "workspace-write" => Some(2),
            "danger-full-access" => Some(4),
            _ => None,
        },
        "antigravity" => match mode {
            "default" | "plan" => Some(1),
            "accept-edits" => Some(2),
            "auto" => Some(3),
            "always-approve" | "full-access" => Some(4),
            _ => None,
        },
        "grok" => match mode {
            "plan" | "default" => Some(1),
            "auto" => Some(3),
            "bypassPermissions" => Some(4),
            _ => None,
        },
        "pi" => match mode {
            "default" | "plan" => Some(1),
            "accept-edits" => Some(2),
            "auto" => Some(3),
            "full-access" => Some(4),
            _ => None,
        },
        "omp" => match mode {
            "default" | "plan" => Some(1),
            "auto" => Some(3),
            "full-access" => Some(4),
            _ => None,
        },
        _ => None,
    }
}

/// Mirrors `@shared/permission-modes::botModeAllowedByCeiling` for GPUI blank-chat mode picking.
pub(crate) fn bot_mode_allowed_by_ceiling(agent_id: &str, mode: &str, ceiling: BotLevel) -> bool {
    if ceiling == BotLevel::Full {
        return true;
    }
    if is_full_access_mode_id(mode) {
        return false;
    }
    let harness = harness_of_agent_id(agent_id);
    let is_ranked = matches!(
        harness,
        "claude-code" | "codex" | "deepseek" | "antigravity" | "grok" | "pi" | "omp"
    );
    if is_ranked {
        let max_rank = match ceiling {
            BotLevel::Read => 1,
            BotLevel::Write => 2,
            BotLevel::Commands => 3,
            BotLevel::Full => 4,
        };
        return match mode_rank_for_harness(harness, mode) {
            Some(rank) => rank <= max_rank,
            None => ceiling != BotLevel::Read,
        };
    }
    if ceiling == BotLevel::Read {
        return matches!(mode, "plan" | "read-only" | "ask" | "default");
    }
    true
}

fn decode_bot_clipboard_image(image: Image) -> Option<(&'static str, &'static str, Vec<u8>)> {
    match image.format {
        ImageFormat::Png => {
            (image.bytes.len() <= MAX_CHAT_IMAGE_BYTES).then_some(("image/png", "png", image.bytes))
        }
        ImageFormat::Jpeg => (image.bytes.len() <= MAX_CHAT_IMAGE_BYTES).then_some((
            "image/jpeg",
            "jpg",
            image.bytes,
        )),
        ImageFormat::Gif => {
            (image.bytes.len() <= MAX_CHAT_IMAGE_BYTES).then_some(("image/gif", "gif", image.bytes))
        }
        ImageFormat::Webp => (image.bytes.len() <= MAX_CHAT_IMAGE_BYTES).then_some((
            "image/webp",
            "webp",
            image.bytes,
        )),
        #[cfg(windows)]
        ImageFormat::Bmp => {
            let mut reader = image::ImageReader::with_format(
                std::io::Cursor::new(image.bytes),
                image::ImageFormat::Bmp,
            );
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            let decoded = reader.decode().ok()?;
            let mut bytes = vec![0u8; MAX_CHAT_IMAGE_BYTES];
            let mut cursor = std::io::Cursor::new(bytes.as_mut_slice());
            decoded
                .write_to(&mut cursor, image::ImageFormat::Png)
                .ok()?;
            let len = cursor.position() as usize;
            if len == 0 || len > MAX_CHAT_IMAGE_BYTES {
                return None;
            }
            bytes.truncate(len);
            Some(("image/png", "png", bytes))
        }
        _ => None,
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OptionChoice {
    pub(crate) value: String,
    pub(crate) name: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentOptionsEntry {
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) models: Vec<OptionChoice>,
    #[serde(default)]
    pub(crate) efforts_by_model: HashMap<String, Vec<OptionChoice>>,
    #[serde(default)]
    pub(crate) default_efforts: Vec<OptionChoice>,
    #[serde(default)]
    pub(crate) modes: Vec<OptionChoice>,
}

impl AgentOptionsEntry {
    pub(crate) fn efforts_for(&self, model: Option<&str>) -> &[OptionChoice] {
        if let Some(m) = model
            && let Some(list) = self.efforts_by_model.get(m)
            && !list.is_empty()
        {
            return list;
        }
        &self.default_efforts
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AvatarPackItem {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) mode: String,
    #[serde(default)]
    pub(crate) default_palette: Option<String>,
    #[serde(default)]
    pub(crate) states: Vec<String>,
    #[serde(default)]
    pub(crate) preview_data_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AvatarPackEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) source_host_id: Option<String>,
    #[serde(default)]
    pub(crate) avatars: Vec<AvatarPackItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeptWorkSummary {
    pub(crate) bot_id: String,
    pub(crate) sessions: usize,
    pub(crate) projects: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeleteBotConfirm {
    pub(crate) bot_id: String,
    pub(crate) keep_sessions: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveBotMode {
    #[default]
    Browse,
    Create,
    ConnectExternal(external::NewBotConnectStep),
    Edit(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveDetailTab {
    #[default]
    Chat,
    Work,
    Space,
    Overview,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkFilter {
    #[default]
    All,
    NeedsYou,
    Active,
    Ended,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkSourceFilter {
    #[default]
    All,
    Main,
    Channel,
    Routine,
    Webhook,
    Handoff,
}

impl WorkSourceFilter {
    pub(crate) const ALL: [Self; 6] = [
        Self::All,
        Self::Main,
        Self::Channel,
        Self::Routine,
        Self::Webhook,
        Self::Handoff,
    ];

    pub(crate) fn matches(self, source_kind: &str) -> bool {
        match self {
            Self::All => true,
            Self::Main => matches!(source_kind, "main" | "mention"),
            Self::Channel => source_kind == "channel",
            Self::Routine => source_kind == "routine",
            Self::Webhook => source_kind == "webhook",
            Self::Handoff => source_kind == "handoff",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::All => t.tr("All sources", "全部来源"),
            Self::Main => t.tr("Chat", "对话"),
            Self::Channel => t.tr("Channel", "渠道"),
            Self::Routine => t.tr("Routine", "定时"),
            Self::Webhook => t.tr("Webhook", "Webhook"),
            Self::Handoff => t.tr("Handoff", "交接"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ChatComposerTrigger<'a> {
    Slash(&'a str),
    Mention { start: usize, query: &'a str },
}

/// Detects an active `/` slash command (at text start) or `@`/`＠` mention token at the tail
/// of the Bot chat composer input. Pure UTF-8 byte-safe helper.
pub(crate) fn active_bot_chat_trigger(text: &str) -> Option<ChatComposerTrigger<'_>> {
    let trimmed_start = text.trim_start();
    if let Some(rest) = trimmed_start.strip_prefix('/')
        && !rest.contains(char::is_whitespace)
    {
        return Some(ChatComposerTrigger::Slash(rest));
    }
    for (idx, ch) in text.char_indices().rev() {
        if ch.is_whitespace() {
            return None;
        }
        if matches!(ch, '@' | '\u{FF20}') {
            let starts_word = idx == 0
                || text[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|prev| prev.is_whitespace() || !prev.is_ascii());
            if starts_word {
                let query = &text[idx + ch.len_utf8()..];
                return Some(ChatComposerTrigger::Mention { start: idx, query });
            }
            return None;
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkGroup {
    NeedsYou,
    WorkingQueued,
    Completed,
    NotDone,
}

impl WorkGroup {
    pub(crate) const ALL: [Self; 4] = [
        Self::NeedsYou,
        Self::WorkingQueued,
        Self::Completed,
        Self::NotDone,
    ];

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::NeedsYou => t.tr("Needs you", "待你处理"),
            Self::WorkingQueued => t.tr("Working & queued", "进行中与排队"),
            Self::Completed => t.tr("Completed", "已完成"),
            Self::NotDone => t.tr("Not done", "未完成"),
        }
    }
}

pub(crate) fn work_group_of(status: &str) -> WorkGroup {
    match status {
        "waiting_user" | "approval_timeout" => WorkGroup::NeedsYou,
        "received" | "queued" | "waiting_host" | "running" => WorkGroup::WorkingQueued,
        "delivered" => WorkGroup::Completed,
        _ => WorkGroup::NotDone,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EditBaseline {
    pub(crate) name: String,
    pub(crate) handle: String,
    pub(crate) description: String,
    pub(crate) avatar_mode: BotAvatarMode,
    pub(crate) preset: BotPreset,
    pub(crate) palette: BotPalette,
    pub(crate) monogram_text: String,
    pub(crate) has_image_avatar: bool,
    pub(crate) agent_id: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) chat_level: Option<String>,
    pub(crate) role_markdown: String,
    pub(crate) role_hash: Option<String>,
    pub(crate) computer_grant_level: Option<BotLevel>,
    pub(crate) project_grants: Vec<(String, String)>,
    pub(crate) folder_grants: Vec<(String, String)>,
    pub(crate) remote_computer_grants: Vec<(String, String)>,
    pub(crate) remote_project_grants: Vec<(String, String, String)>,
    pub(crate) remote_folder_grants: Vec<(String, String, String)>,
    pub(crate) ssh_grants: Vec<String>,
    pub(crate) mcp_tool_grants: Vec<(String, String)>,
    pub(crate) limits: LiveBotLimits,
    pub(crate) show_work_in_projects: bool,
    pub(crate) sync_mode: String,
}

/// Proposal context attached when New Bot is opened via "Edit first" on a `bot_change` card,
/// matching upstream `BotPrefillDraft.proposal`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotCreateProposal {
    pub(crate) session_id: String,
    pub(crate) entry_id: String,
    pub(crate) host_id: Option<String>,
}

/// Recorded once a Bot created from a pre-filled `bot_change` proposal succeeds on the host,
/// allowing the caller (`review_live` / main thread) to settle `bots.answerChange`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotProposalCreated {
    pub(crate) bot_id: String,
    pub(crate) proposal: BotCreateProposal,
}

/// Pre-filled New Bot form payload for `bot_change` ("Edit first before creating"),
/// matching upstream `BotPrefillDraft`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct BotCreatePrefill {
    pub(crate) name: String,
    pub(crate) handle: String,
    pub(crate) description: String,
    pub(crate) avatar: Option<LiveBotAvatar>,
    pub(crate) agent_id: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) chat_level: Option<BotLevel>,
    pub(crate) computer_grant_level: Option<BotLevel>,
    pub(crate) project_grants: Vec<(String, BotLevel)>,
    pub(crate) folder_grants: Vec<(String, String, BotLevel)>,
    pub(crate) remote_computer_grants: Vec<(String, String, BotLevel)>,
    pub(crate) remote_project_grants: Vec<(String, String, String, String, BotLevel)>,
    pub(crate) remote_folder_grants: Vec<(String, String, String, String, BotLevel)>,
    pub(crate) ssh_grants: Vec<(String, String)>,
    pub(crate) mcp_tool_grants: Vec<(String, String)>,
    pub(crate) limits: Option<LiveBotLimits>,
    pub(crate) role_markdown: String,
    pub(crate) show_work_in_projects: Option<bool>,
    pub(crate) sync_mode: Option<String>,
    pub(crate) created_by: Option<LiveBotCreatedBy>,
    pub(crate) proposal: Option<BotCreateProposal>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireBotCreateProposalAvatar {
    kind: String,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    palette: Option<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireBotCreateProposalGrant {
    kind: String,
    #[serde(default)]
    host_id: Option<String>,
    #[serde(default)]
    host_name: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    tool: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireBotCreateProposalPrefill {
    session_id: String,
    entry_id: String,
    name: String,
    handle: String,
    #[serde(default)]
    description: String,
    avatar: WireBotCreateProposalAvatar,
    #[serde(default)]
    agent_id: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    role_markdown: String,
    #[serde(default)]
    grants: Vec<WireBotCreateProposalGrant>,
    #[serde(default)]
    limits: LiveBotLimits,
    #[serde(default)]
    show_work_in_projects: bool,
    #[serde(default)]
    created_by: Option<LiveBotCreatedBy>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditBotCreateProposalResponse {
    prefill: WireBotCreateProposalPrefill,
}

impl WireBotCreateProposalPrefill {
    fn into_prefill(self) -> BotCreatePrefill {
        let mut computer_grant_level = None;
        let mut project_grants = Vec::new();
        let mut folder_grants = Vec::new();
        let mut remote_computer_grants = Vec::new();
        let mut remote_project_grants = Vec::new();
        let mut remote_folder_grants = Vec::new();
        let mut ssh_grants = Vec::new();
        let mut mcp_tool_grants = Vec::new();

        for grant in self.grants {
            let level = grant
                .level
                .as_deref()
                .and_then(BotLevel::try_from_wire)
                .unwrap_or(BotLevel::Read);
            match grant.kind.as_str() {
                "computer" => {
                    if let Some(host_id) = grant.host_id.filter(|s| !s.is_empty()) {
                        let host_name = grant.host_name.unwrap_or_else(|| host_id.clone());
                        remote_computer_grants.push((host_id, host_name, level));
                    } else {
                        computer_grant_level = Some(level);
                    }
                }
                "project" => {
                    if let Some(path) = grant.path.filter(|s| !s.is_empty()) {
                        if let Some(host_id) = grant.host_id.filter(|s| !s.is_empty()) {
                            let host_name = grant.host_name.unwrap_or_else(|| host_id.clone());
                            let name = grant.name.unwrap_or_else(|| path.clone());
                            remote_project_grants.push((host_id, host_name, path, name, level));
                        } else {
                            project_grants.push((path, level));
                        }
                    }
                }
                "folder" => {
                    if let Some(path) = grant.path.filter(|s| !s.is_empty()) {
                        let name = grant.name.unwrap_or_else(|| path.clone());
                        if let Some(host_id) = grant.host_id.filter(|s| !s.is_empty()) {
                            let host_name = grant.host_name.unwrap_or_else(|| host_id.clone());
                            remote_folder_grants.push((host_id, host_name, path, name, level));
                        } else {
                            folder_grants.push((path, name, level));
                        }
                    }
                }
                "ssh" => {
                    if let Some(server_id) = grant.server_id.filter(|s| !s.is_empty()) {
                        let name = grant.name.unwrap_or_else(|| server_id.clone());
                        ssh_grants.push((server_id, name));
                    }
                }
                "mcp_tool" => {
                    if let (Some(server), Some(tool)) = (
                        grant.server.filter(|s| !s.is_empty()),
                        grant.tool.filter(|s| !s.is_empty()),
                    ) {
                        mcp_tool_grants.push((server, tool));
                    }
                }
                _ => {}
            }
        }

        let avatar = Some(LiveBotAvatar {
            kind: self.avatar.kind,
            preset: self.avatar.preset,
            palette: self.avatar.palette.unwrap_or_else(|| "fox".into()),
            text: self.avatar.text,
            ..LiveBotAvatar::default()
        });
        let agent_id = (!self.agent_id.trim().is_empty()).then_some(self.agent_id);

        BotCreatePrefill {
            name: self.name,
            handle: self.handle,
            description: self.description,
            avatar,
            agent_id,
            model: self.model,
            effort: self.effort,
            chat_level: None,
            computer_grant_level,
            project_grants,
            folder_grants,
            remote_computer_grants,
            remote_project_grants,
            remote_folder_grants,
            ssh_grants,
            mcp_tool_grants,
            limits: Some(self.limits),
            role_markdown: self.role_markdown,
            show_work_in_projects: Some(self.show_work_in_projects),
            sync_mode: None,
            created_by: self.created_by,
            proposal: Some(BotCreateProposal {
                session_id: self.session_id,
                entry_id: self.entry_id,
                host_id: None,
            }),
        }
    }
}

/// Pure conversion from `BotCreatePrefill` into `(BotFormDraft, name, handle, description, monogram, role)`.
pub(crate) fn form_draft_from_prefill(
    prefill: &BotCreatePrefill,
    default_agent_id: String,
) -> (BotFormDraft, String, String, String, String, String) {
    let name = prefill.name.trim().to_owned();
    let raw_handle = prefill.handle.trim();
    let handle = if raw_handle.is_empty() {
        slugify_bot_handle(&name)
    } else {
        let lower = raw_handle.to_ascii_lowercase();
        if is_valid_bot_handle(&lower) {
            lower
        } else {
            slugify_bot_handle(&lower)
        }
    };
    let description = prefill.description.trim().to_owned();
    let (avatar_mode, preset, palette, monogram_text, palette_touched) =
        if let Some(av) = &prefill.avatar {
            match av.kind.as_str() {
                "monogram" => (
                    BotAvatarMode::Monogram,
                    BotPreset::Fox,
                    av.palette(),
                    av.text.clone().unwrap_or_default(),
                    true,
                ),
                "image" => (
                    BotAvatarMode::Preset,
                    BotPreset::Fox,
                    BotPalette::Fox,
                    String::new(),
                    false,
                ),
                _ => (
                    BotAvatarMode::Preset,
                    av.preset(),
                    av.palette(),
                    String::new(),
                    true,
                ),
            }
        } else {
            (
                BotAvatarMode::Preset,
                BotPreset::Fox,
                BotPalette::Fox,
                String::new(),
                false,
            )
        };
    let agent_id = prefill
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "fake-agent")
        .map(str::to_owned)
        .unwrap_or(default_agent_id);
    let sync_mode = match prefill.sync_mode.as_deref() {
        Some("replica") => "replica".to_owned(),
        _ => "single_host".to_owned(),
    };
    let draft = BotFormDraft {
        draft_avatar: None,
        description: description.clone(),
        avatar_mode,
        preset,
        palette,
        monogram_text: monogram_text.clone(),
        palette_open: false,
        palette_touched,
        handle_touched: !handle.is_empty(),
        agent_id,
        model: prefill.model.clone(),
        effort: prefill.effort.clone(),
        chat_level: prefill.chat_level,
        chat_level_touched: prefill.chat_level.is_some(),
        computer_grant_level: prefill.computer_grant_level,
        project_grants: prefill.project_grants.clone(),
        folder_grants: prefill.folder_grants.clone(),
        remote_computer_grants: prefill.remote_computer_grants.clone(),
        remote_project_grants: prefill.remote_project_grants.clone(),
        remote_folder_grants: prefill.remote_folder_grants.clone(),
        ssh_grants: prefill.ssh_grants.clone(),
        mcp_tool_grants: prefill.mcp_tool_grants.clone(),
        limits: prefill.limits.clone().unwrap_or_default(),
        show_work_in_projects: prefill.show_work_in_projects.unwrap_or(false),
        sync_mode,
        created_by: prefill.created_by.clone(),
        proposal: prefill.proposal.clone(),
        baseline: None,
    };
    (
        draft,
        name,
        handle,
        description,
        monogram_text,
        prefill.role_markdown.clone(),
    )
}

#[derive(Clone, Debug)]
pub(crate) enum DraftAvatar {
    Upload {
        mime: &'static str,
        data: String,
        preview: Arc<Image>,
    },
    Pack {
        pack: String,
        avatar: String,
        palette: Option<BotPalette>,
        host: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct BotFormDraft {
    pub(crate) draft_avatar: Option<DraftAvatar>,
    pub(crate) description: String,
    pub(crate) avatar_mode: BotAvatarMode,
    pub(crate) preset: BotPreset,
    pub(crate) palette: BotPalette,
    pub(crate) monogram_text: String,
    pub(crate) palette_open: bool,
    pub(crate) palette_touched: bool,
    pub(crate) handle_touched: bool,
    pub(crate) agent_id: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    /// `None` means follow agent default; `Some(level)` pins a Bot chat permission level.
    pub(crate) chat_level: Option<BotLevel>,
    pub(crate) chat_level_touched: bool,
    pub(crate) computer_grant_level: Option<BotLevel>,
    pub(crate) project_grants: Vec<(String, BotLevel)>,
    pub(crate) folder_grants: Vec<(String, String, BotLevel)>,
    pub(crate) remote_computer_grants: Vec<(String, String, BotLevel)>,
    pub(crate) remote_project_grants: Vec<(String, String, String, String, BotLevel)>,
    pub(crate) remote_folder_grants: Vec<(String, String, String, String, BotLevel)>,
    pub(crate) ssh_grants: Vec<(String, String)>,
    pub(crate) mcp_tool_grants: Vec<(String, String)>,
    pub(crate) limits: LiveBotLimits,
    pub(crate) show_work_in_projects: bool,
    pub(crate) sync_mode: String,
    pub(crate) created_by: Option<LiveBotCreatedBy>,
    pub(crate) proposal: Option<BotCreateProposal>,
    pub(crate) baseline: Option<EditBaseline>,
}

impl Default for BotFormDraft {
    fn default() -> Self {
        Self {
            draft_avatar: None,
            description: String::new(),
            avatar_mode: BotAvatarMode::Preset,
            preset: BotPreset::Fox,
            palette: BotPalette::Fox,
            monogram_text: String::new(),
            palette_open: false,
            palette_touched: false,
            handle_touched: false,
            agent_id: String::new(),
            model: None,
            effort: None,
            chat_level: None,
            chat_level_touched: false,
            computer_grant_level: None,
            project_grants: Vec::new(),
            folder_grants: Vec::new(),
            remote_computer_grants: Vec::new(),
            remote_project_grants: Vec::new(),
            remote_folder_grants: Vec::new(),
            ssh_grants: Vec::new(),
            mcp_tool_grants: Vec::new(),
            limits: LiveBotLimits::default(),
            show_work_in_projects: false,
            sync_mode: "single_host".to_string(),
            created_by: None,
            proposal: None,
            baseline: None,
        }
    }
}

/// Computes minimal partial update payload against `baseline`.
/// Signature kept stable for `search/resources.rs` unsaved-draft detection.
pub(crate) fn build_edit_payload(
    bot_id: &str,
    baseline: &EditBaseline,
    form: &BotFormDraft,
    name: &str,
    handle: &str,
    role: &str,
) -> Result<Option<Value>, &'static str> {
    let mut map = serde_json::Map::new();
    map.insert("action".into(), json!("update"));
    map.insert("botId".into(), json!(bot_id));
    let mut changed = false;

    if name != baseline.name {
        map.insert("name".into(), json!(name));
        changed = true;
    }
    if handle != baseline.handle {
        map.insert("handle".into(), json!(handle));
        changed = true;
    }
    let desc = form.description.trim();
    if desc != baseline.description {
        map.insert("description".into(), json!(desc));
        changed = true;
    }
    if form.palette_touched {
        let avatar_changed = baseline.has_image_avatar
            || form.avatar_mode != baseline.avatar_mode
            || form.palette != baseline.palette
            || (form.avatar_mode == BotAvatarMode::Preset && form.preset != baseline.preset)
            || (form.avatar_mode == BotAvatarMode::Monogram
                && form.monogram_text.trim() != baseline.monogram_text);
        if avatar_changed {
            match form.avatar_mode {
                BotAvatarMode::Preset => {
                    map.insert("avatarKind".into(), json!("preset"));
                    map.insert("preset".into(), json!(form.preset.as_wire()));
                    map.insert("palette".into(), json!(palette_as_wire(form.palette)));
                }
                BotAvatarMode::Monogram => {
                    let mono: String = form.monogram_text.trim().chars().take(2).collect();
                    let mono = if mono.is_empty() {
                        name.trim()
                            .chars()
                            .next()
                            .map(|c| c.to_uppercase().to_string())
                            .unwrap_or_else(|| "B".to_string())
                    } else {
                        mono
                    };
                    map.insert("avatarKind".into(), json!("monogram"));
                    map.insert("monogramText".into(), json!(mono));
                    map.insert("palette".into(), json!(palette_as_wire(form.palette)));
                }
            }
            changed = true;
        }
    }
    if form.agent_id != baseline.agent_id {
        map.insert("agentId".into(), json!(form.agent_id));
        changed = true;
    }
    if form.model != baseline.model {
        map.insert("model".into(), json!(form.model));
        changed = true;
    }
    if form.effort != baseline.effort {
        map.insert("effort".into(), json!(form.effort));
        changed = true;
    }
    if role != baseline.role_markdown {
        let Some(hash) = baseline.role_hash.as_deref().filter(|h| !h.is_empty()) else {
            return Err("conflict");
        };
        map.insert("roleMarkdown".into(), json!(role));
        map.insert("expectedRoleHash".into(), json!(hash));
        changed = true;
    }
    if form.chat_level_touched {
        let next_lvl = form.chat_level.map(BotLevel::as_wire);
        if baseline.chat_level.as_deref() != next_lvl {
            map.insert("chatLevel".into(), json!(next_lvl));
            changed = true;
        }
    }

    let mut set_grants = Vec::new();
    for (path, level) in &form.project_grants {
        let initial = baseline
            .project_grants
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, l)| l.as_str());
        if initial != Some(level.as_wire()) {
            set_grants.push(json!({ "path": path, "level": level.as_wire() }));
        }
    }
    let mut remove_grants = Vec::new();
    for (path, _) in &baseline.project_grants {
        if !form.project_grants.iter().any(|(p, _)| p == path) {
            remove_grants.push(json!(path));
        }
    }
    let mut set_folders = Vec::new();
    for (path, _, level) in &form.folder_grants {
        let initial = baseline
            .folder_grants
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, l)| l.as_str());
        if initial != Some(level.as_wire()) {
            set_folders.push(json!({ "path": path, "level": level.as_wire() }));
        }
    }
    let mut remove_folders = Vec::new();
    for (path, _) in &baseline.folder_grants {
        if !form.folder_grants.iter().any(|(p, _, _)| p == path) {
            remove_folders.push(json!(path));
        }
    }
    for (host_id, host_name, path, proj_name, level) in &form.remote_project_grants {
        let initial = baseline
            .remote_project_grants
            .iter()
            .find(|(h, p, _)| h == host_id && p == path)
            .map(|(_, _, l)| l.as_str());
        if initial != Some(level.as_wire()) {
            set_grants.push(json!({
                "hostId": host_id,
                "hostName": host_name,
                "path": path,
                "name": proj_name,
                "level": level.as_wire(),
            }));
        }
    }
    for (host_id, path, _) in &baseline.remote_project_grants {
        if !form
            .remote_project_grants
            .iter()
            .any(|(h, _, p, _, _)| h == host_id && p == path)
        {
            remove_grants.push(json!({ "hostId": host_id, "path": path }));
        }
    }
    for (host_id, host_name, path, fld_name, level) in &form.remote_folder_grants {
        let initial = baseline
            .remote_folder_grants
            .iter()
            .find(|(h, p, _)| h == host_id && p == path)
            .map(|(_, _, l)| l.as_str());
        if initial != Some(level.as_wire()) {
            set_folders.push(json!({
                "hostId": host_id,
                "hostName": host_name,
                "path": path,
                "name": fld_name,
                "level": level.as_wire(),
            }));
        }
    }
    for (host_id, path, _) in &baseline.remote_folder_grants {
        if !form
            .remote_folder_grants
            .iter()
            .any(|(h, _, p, _, _)| h == host_id && p == path)
        {
            remove_folders.push(json!({ "hostId": host_id, "path": path }));
        }
    }
    let mut set_computers = Vec::new();
    for (host_id, host_name, level) in &form.remote_computer_grants {
        let initial = baseline
            .remote_computer_grants
            .iter()
            .find(|(h, _)| h == host_id)
            .map(|(_, l)| l.as_str());
        if initial != Some(level.as_wire()) {
            set_computers.push(json!({
                "hostId": host_id,
                "hostName": host_name,
                "level": level.as_wire(),
            }));
        }
    }
    let mut remove_computers = Vec::new();
    for (host_id, _) in &baseline.remote_computer_grants {
        if !form
            .remote_computer_grants
            .iter()
            .any(|(h, _, _)| h == host_id)
        {
            remove_computers.push(json!(host_id));
        }
    }
    let mut set_ssh = Vec::new();
    for (server_id, srv_name) in &form.ssh_grants {
        if !baseline.ssh_grants.iter().any(|id| id == server_id) {
            set_ssh.push(json!({ "serverId": server_id, "name": srv_name, "level": "exec" }));
        }
    }
    let mut remove_ssh = Vec::new();
    for server_id in &baseline.ssh_grants {
        if !form.ssh_grants.iter().any(|(id, _)| id == server_id) {
            remove_ssh.push(json!(server_id));
        }
    }
    let mut set_mcp = Vec::new();
    for (server, tool) in &form.mcp_tool_grants {
        if !baseline
            .mcp_tool_grants
            .iter()
            .any(|(s, t)| s == server && t == tool)
        {
            set_mcp.push(json!({ "server": server, "tool": tool }));
        }
    }
    let mut remove_mcp = Vec::new();
    for (server, tool) in &baseline.mcp_tool_grants {
        if !form
            .mcp_tool_grants
            .iter()
            .any(|(s, t)| s == server && t == tool)
        {
            remove_mcp.push(json!({ "server": server, "tool": tool }));
        }
    }
    let computer_changed = form.computer_grant_level != baseline.computer_grant_level;
    if !set_grants.is_empty()
        || !remove_grants.is_empty()
        || !set_folders.is_empty()
        || !remove_folders.is_empty()
        || !set_computers.is_empty()
        || !remove_computers.is_empty()
        || !set_ssh.is_empty()
        || !remove_ssh.is_empty()
        || !set_mcp.is_empty()
        || !remove_mcp.is_empty()
        || computer_changed
    {
        let mut grant_changes = serde_json::Map::new();
        if !set_grants.is_empty() {
            grant_changes.insert("set".into(), Value::Array(set_grants));
        }
        if !remove_grants.is_empty() {
            grant_changes.insert("remove".into(), Value::Array(remove_grants));
        }
        if !set_folders.is_empty() {
            grant_changes.insert("setFolders".into(), Value::Array(set_folders));
        }
        if !remove_folders.is_empty() {
            grant_changes.insert("removeFolders".into(), Value::Array(remove_folders));
        }
        if !set_computers.is_empty() {
            grant_changes.insert("setComputers".into(), Value::Array(set_computers));
        }
        if !remove_computers.is_empty() {
            grant_changes.insert("removeComputers".into(), Value::Array(remove_computers));
        }
        if !set_ssh.is_empty() {
            grant_changes.insert("setSsh".into(), Value::Array(set_ssh));
        }
        if !remove_ssh.is_empty() {
            grant_changes.insert("removeSsh".into(), Value::Array(remove_ssh));
        }
        if !set_mcp.is_empty() {
            grant_changes.insert("setMcpTools".into(), Value::Array(set_mcp));
        }
        if !remove_mcp.is_empty() {
            grant_changes.insert("removeMcpTools".into(), Value::Array(remove_mcp));
        }
        if computer_changed {
            grant_changes.insert(
                "computerLevel".into(),
                json!(form.computer_grant_level.map(BotLevel::as_wire)),
            );
        }
        map.insert("grantChanges".into(), Value::Object(grant_changes));
        changed = true;
    }

    if form.limits != baseline.limits {
        map.insert("limits".into(), form.limits.to_wire_json());
        changed = true;
    }
    if form.show_work_in_projects != baseline.show_work_in_projects {
        map.insert(
            "showWorkInProjects".into(),
            json!(form.show_work_in_projects),
        );
        changed = true;
    }
    if form.sync_mode != baseline.sync_mode {
        map.insert("syncMode".into(), json!(form.sync_mode));
        changed = true;
    }

    if !changed {
        return Ok(None);
    }
    Ok(Some(Value::Object(map)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingSlot {
    token: u32,
    id: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DetailPending {
    token: u32,
    id: usize,
    bot_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HistoryPending {
    token: u32,
    id: usize,
    bot_id: String,
    session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChatsPagePending {
    token: u32,
    id: usize,
    bot_id: String,
    archived: bool,
    from: Option<PageCursor>,
    locate_chat_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RequestsPagePending {
    token: u32,
    id: usize,
    bot_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct KeptWorkPending {
    token: u32,
    id: usize,
    bot_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreparePending {
    token: u32,
    id: usize,
    bot_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CommandsPending {
    token: u32,
    id: usize,
    bot_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MutationKind {
    Create,
    Update(String),
    QuickPatch(String),
    Delete(String),
    SetPaused(String),
    NewChat(String),
    RenameChat {
        bot_id: String,
        chat_id: String,
    },
    ArchiveChat {
        bot_id: String,
        chat_id: String,
    },
    RestoreChat {
        bot_id: String,
        chat_id: String,
    },
    DeleteChat {
        bot_id: String,
        chat_id: String,
    },
    SetDefaultChat {
        bot_id: String,
        chat_id: String,
    },
    SetChatLevel {
        bot_id: String,
        chat_id: String,
    },
    SendChat {
        bot_id: String,
        chat_key: String,
    },
    CancelChat {
        bot_id: String,
        session_id: String,
    },
    RespondPermission {
        bot_id: String,
        session_id: String,
    },
    DeliveryAction {
        bot_id: String,
        request_id: String,
    },
    AnswerBotChange {
        bot_id: String,
        session_id: String,
    },
    CancelRequest(String),
    UploadAvatar(String),
    ApplyPackAvatar(String),
    GrantConfirm(String),
    CheckFolderForForm {
        host_id: Option<String>,
        host_name: String,
    },
    RevealWorkspace(String),
    MoveHome {
        bot_id: String,
        host_name: String,
    },
    ResetMain(String),
    Dispatch(String),
    DismissIdle(Vec<String>),
    AnswerGrantAsk(String),
    ExportBot(String),
    RetryPending(String),
    MoveToFront(String),
    ArchiveDone(String),
    ArchiveRequests {
        bot_id: String,
        request_ids: Vec<String>,
    },
    UnarchiveRequests(String),
    DeleteRequests(String),
    CopyAsMySession(String),
    ExternalRetry(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MutationPending {
    token: u32,
    id: usize,
    kind: MutationKind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListResponse {
    #[serde(default)]
    bots: Vec<LiveBot>,
    #[serde(default)]
    requests: Vec<LiveBotRequest>,
    #[serde(default)]
    requests_before: HashMap<String, Option<PageCursor>>,
    #[serde(default)]
    bot_groups: Option<groups::BotGroupsSnapshot>,
    #[serde(default)]
    bot_groups_supported: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotResponse {
    bot: LiveBot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteResponse {
    bot_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewChatResponse {
    chat_id: String,
    bot: LiveBot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendChatResponse {
    bot_id: String,
    chat_id: Option<String>,
    session_id: String,
    bot: LiveBot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryResponse {
    bot_id: String,
    session_id: String,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    status: String,
    #[serde(default)]
    entries: Vec<LiveTranscriptEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestResponse {
    request: LiveBotRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentOptionsResponse {
    #[serde(default)]
    options: Vec<AgentOptionsEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AvatarPacksResponse {
    #[serde(default)]
    packs: Vec<AvatarPackEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadAvatarResponse {
    bot_id: String,
    #[serde(default)]
    data_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckFolderResponse {
    ok: bool,
    #[serde(default)]
    host_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourcesResponse {
    #[serde(default)]
    targets: Vec<ResourceHostTarget>,
    #[serde(default)]
    ssh_servers: Vec<ResourceSshServer>,
    #[serde(default)]
    mcp_servers: Vec<ResourceMcpServer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareChatResponse {
    bot_id: String,
    #[serde(default)]
    prepared_id: Option<String>,
    #[serde(default)]
    commands: Vec<LiveSlashCommand>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListCommandsResponse {
    bot_id: String,
    #[serde(default)]
    commands: Vec<LiveSlashCommand>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListChatsResponse {
    bot_id: String,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    chats: Vec<LiveBotChat>,
    #[serde(default)]
    before: Option<PageCursor>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListRequestsResponse {
    bot_id: String,
    #[serde(default)]
    requests: Vec<LiveBotRequest>,
    #[serde(default)]
    before: Option<PageCursor>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptWorkResponse {
    bot_id: String,
    #[serde(default)]
    sessions: usize,
    #[serde(default)]
    projects: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportBotResponse {
    file_name: String,
    base64: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveDoneResponse {
    bot_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestsBatchResponse {
    #[serde(default)]
    requests: Vec<LiveBotRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteRequestsResponse {
    #[serde(default)]
    deleted_request_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CopyWorkSessionResponse {
    session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalOptionsResponse {
    options: external::ExternalConnectOptions,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalConnectResponse {
    connect_id: String,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    MentionTargets {
        bots: Vec<LiveBot>,
    },
    BotChanged {
        bot: Box<LiveBot>,
    },
    BotRemoved {
        #[serde(rename = "botId")]
        bot_id: String,
    },
    RequestChanged {
        request: Box<LiveBotRequest>,
    },
    RequestsRemoved {
        #[serde(rename = "botId")]
        bot_id: String,
        #[serde(rename = "requestIds", default)]
        request_ids: Vec<String>,
    },
    ChatUpdated {
        #[serde(rename = "botId")]
        bot_id: String,
        #[serde(rename = "sessionId")]
        session_id: String,
        #[serde(default)]
        status: String,
    },
    ChannelStates {
        #[serde(rename = "byBot", default)]
        by_bot: HashMap<String, Vec<LiveBotChannelStatus>>,
    },
    BotGroupsChanged {
        state: groups::BotGroupsSnapshot,
    },
    ExternalConnect {
        state: external::ExternalConnectState,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ApplyOutcome {
    Ignored,
    Updated,
    DecodeAvatar {
        cache_key: String,
        data_url: String,
        crop: Option<AvatarCrop>,
        tint_hex: Option<String>,
    },
    DecodePackPreviews,
    SentChat {
        bot_id: String,
        chat_key: String,
        resolved_chat_id: Option<String>,
        session_id: String,
        still_active: bool,
    },
    ReloadHistory {
        bot_id: String,
        session_id: String,
    },
    Dispatched,
    ExportedBot {
        file_name: String,
        base64: String,
    },
    CopiedWorkSession {
        session_id: String,
    },
    DeletedBotContinueIdle,
    ProposalSettled(Result<(), String>),
    OpenCreatePrefill(Box<BotCreatePrefill>),
    OpenExternalSignIn,
    CancelExternalSignIn {
        connect_id: String,
    },
    ExternalConnected {
        bot_id: String,
    },
}

#[derive(Default)]
pub(crate) struct State {
    channel_settings: channels::State,
    pub(crate) space: space::State,
    pub(crate) bot_groups: groups::BotGroupsState,
    pub(crate) bots: Vec<LiveBot>,
    pub(crate) mention_targets: Vec<LiveBot>,
    pub(crate) requests: Vec<LiveBotRequest>,
    pub(crate) requests_before: HashMap<String, Option<PageCursor>>,
    pub(crate) agent_options: Vec<AgentOptionsEntry>,
    pub(crate) agent_options_loaded: bool,
    pub(crate) resources_targets: Vec<ResourceHostTarget>,
    pub(crate) resources_ssh: Vec<ResourceSshServer>,
    pub(crate) resources_mcp: Vec<ResourceMcpServer>,
    pub(crate) resources_loaded: bool,
    pub(crate) avatar_packs: Vec<AvatarPackEntry>,
    pub(crate) avatar_packs_loaded: bool,
    pub(crate) avatar: AvatarRuntime,
    pub(crate) avatar_theme_dark: bool,
    pub(crate) pack_preview_images: HashMap<String, Arc<Image>>,
    pub(crate) selected_bot_id: Option<String>,
    pub(crate) selected_chat_id: Option<String>,
    pub(crate) show_archived_chats: bool,
    pub(crate) renaming_chat: Option<(String, String)>,
    pub(crate) confirm_delete_bot: Option<DeleteBotConfirm>,
    pub(crate) confirm_move_home: Option<MoveHomeConfirm>,
    pub(crate) confirm_takeover_bot: Option<BotTakeoverConfirm>,
    created_bot_avatar: Option<(String, DraftAvatar)>,
    pub(crate) created_bot_proposal: Option<BotProposalCreated>,
    pub(crate) routine_view: BotRoutineView,
    pub(crate) routine_draft: crate::routines_live::LiveDraft,
    pub(crate) routine_confirm: Option<BotRoutineConfirm>,
    pub(crate) routine_error: Option<String>,
    pub(crate) routine_validation_error: Option<crate::routines_live::DraftError>,
    pub(crate) routine_expanded_failed_run_id: Option<String>,
    pub(crate) routine_name_input: Option<Entity<InputState>>,
    pub(crate) routine_prompt_input: Option<Entity<TextareaState>>,
    pub(crate) routine_time_input: Option<Entity<InputState>>,
    pub(crate) routine_date_input: Option<Entity<InputState>>,
    pub(crate) routine_cron_input: Option<Entity<InputState>>,
    pub(crate) syncing_routine_inputs: bool,
    pub(crate) kept_work: Option<KeptWorkSummary>,
    pub(crate) confirm_delete_chat: Option<(String, String)>,
    pub(crate) overview_avatar_open: bool,
    pub(crate) overview_add_project_open: bool,
    pub(crate) overview_add_ssh_open: bool,
    pub(crate) overview_add_mcp_open: bool,
    pub(crate) overview_add_exception_open: bool,
    pub(crate) overview_folder_host_id: Option<String>,
    pub(crate) chat_start_agent: Option<String>,
    pub(crate) chat_start_model: Option<String>,
    pub(crate) chat_start_effort: Option<String>,
    pub(crate) chat_start_mode: Option<String>,
    pub(crate) chat_start_open: bool,
    pub(crate) prepared_bot_id: Option<String>,
    pub(crate) prepared_id: Option<String>,
    pub(crate) prepared_commands: Vec<LiveSlashCommand>,
    pub(crate) auto_prepared_key: Option<String>,
    pub(crate) chat_attachments: HashMap<(String, String), Vec<BotChatAttachment>>,
    pub(crate) chat_stashes: HashMap<(String, String), Vec<BotStashedPrompt>>,
    pub(crate) chat_stash_open: bool,
    pub(crate) expanded_tool_ids: HashSet<String>,
    pub(crate) diff_preview: Option<BotDiffPreview>,
    next_chat_item_id: u64,
    pub(crate) dispatch_open: bool,
    pub(crate) dispatch_target_host: Option<String>,
    pub(crate) dispatch_project_path: Option<String>,
    pub(crate) dispatch_worktree: bool,
    pub(crate) dispatch_agent_id: Option<String>,
    pub(crate) dispatch_model: Option<String>,
    pub(crate) detail_tab: LiveDetailTab,
    pub(crate) work_filter: WorkFilter,
    pub(crate) work_source_filter: WorkSourceFilter,
    pub(crate) confirm_delete_request: Option<(String, String)>,
    pub(crate) confirm_copy_work_session: Option<(String, String, String)>,
    pub(crate) last_archived_requests: Option<(String, Vec<String>)>,
    pub(crate) idle_review_open: bool,
    pub(crate) idle_review_selected: HashSet<String>,
    pub(crate) idle_delete_queue: Vec<String>,
    pub(crate) idle_dismiss_after_delete: Vec<String>,
    pub(crate) mode: LiveBotMode,
    pub(crate) form: BotFormDraft,
    pub(crate) new_bot_ui: external::NewBotUiState,
    pub(crate) external_connect: external::ExternalConnectRuntime,
    pub(crate) inspect_work_session_id: Option<String>,
    pub(crate) history_session_id: Option<String>,
    pub(crate) history_read_only: bool,
    terminal: terminal::BotTerminal,
    pub(crate) history_status: Option<String>,
    pub(crate) history_entries: Vec<LiveTranscriptEntry>,
    pub(crate) grant_drafts: HashMap<String, GrantDraft>,
    pub(crate) history_error: Option<String>,
    pub(crate) history_dirty: bool,
    pub(crate) error: Option<String>,
    pub(crate) action_error: Option<String>,
    pub(crate) dirty: bool,
    pub(crate) narrow_detail_open: bool,
    pub(crate) chat_drafts: HashMap<(String, String), String>,
    pub(crate) draft_target: Option<(String, String)>,
    pub(crate) syncing_chat_input: bool,
    pub(crate) sidebar_expanded_bots: HashSet<String>,
    pub(crate) sidebar_menu_bot: Option<String>,
    pub(crate) sidebar_menu_chat: Option<(String, String)>,
    active_row: Option<usize>,
    loaded: bool,
    pub(crate) load_failed: bool,
    list_pending: Option<PendingSlot>,
    options_pending: Option<PendingSlot>,
    resources_pending: Option<PendingSlot>,
    packs_pending: Option<PendingSlot>,
    prepare_pending: Option<PreparePending>,
    commands_pending: Option<CommandsPending>,
    detail_pending: Option<DetailPending>,
    history_pending: Option<HistoryPending>,
    chats_page_pending: Option<ChatsPagePending>,
    requests_page_pending: Option<RequestsPagePending>,
    kept_work_pending: Option<KeptWorkPending>,
    mutation_pending: Option<MutationPending>,
    proposal_settle_pending: Option<PendingSlot>,
    edit_create_pending: Option<PendingSlot>,
    last_shown_key: Option<(Option<String>, Option<String>)>,
    pub(crate) name_input: Option<Entity<InputState>>,
    pub(crate) handle_input: Option<Entity<InputState>>,
    pub(crate) description_input: Option<Entity<InputState>>,
    pub(crate) monogram_input: Option<Entity<InputState>>,
    pub(crate) folder_path_input: Option<Entity<InputState>>,
    pub(crate) mcp_server_input: Option<Entity<InputState>>,
    pub(crate) mcp_tool_input: Option<Entity<InputState>>,
    pub(crate) dispatch_title_input: Option<Entity<InputState>>,
    pub(crate) dispatch_prompt_input: Option<Entity<TextareaState>>,
    pub(crate) role_input: Option<Entity<TextareaState>>,
    pub(crate) chat_input: Option<Entity<InputState>>,
    pub(crate) rename_chat_input: Option<Entity<InputState>>,
    pub(crate) work_search_input: Option<Entity<InputState>>,
    pub(crate) subscriptions: Vec<Subscription>,
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn priority(status: &str, activity: Option<u64>, created: u64) -> (u8, std::cmp::Reverse<u64>) {
    let rank = match status {
        "needs_you" => 0,
        "running" => 1,
        "paused" => 3,
        _ => 2,
    };
    (rank, std::cmp::Reverse(activity.unwrap_or(created)))
}

impl State {
    pub(crate) fn sorted_bots(&self) -> Vec<&LiveBot> {
        let mut bots: Vec<_> = self.bots.iter().collect();
        bots.sort_by_key(|b| priority(&b.status, b.last_activity_at, b.created_at));
        bots
    }

    pub(crate) fn agent_options_for(&self, agent_id: &str) -> Option<&AgentOptionsEntry> {
        self.agent_options.iter().find(|o| o.agent_id == agent_id)
    }

    pub(crate) fn bot_expression_state(
        &self,
        bot: &LiveBot,
        allow_preview: bool,
    ) -> BotAvatarExpressionState {
        self.avatar
            .effective_expression(&bot.id, &bot.status, allow_preview, now_unix_ms())
    }

    pub(crate) fn avatar_image_for_state(
        &self,
        bot: &LiveBot,
        state: BotAvatarExpressionState,
        dark: bool,
    ) -> Option<&Arc<Image>> {
        if !bot.avatar.is_image {
            return None;
        }
        let primary_key = AvatarRuntime::cache_key_for(
            &bot.id,
            &bot.avatar,
            bot.avatar.mode.as_deref(),
            state,
            None,
            dark,
        );
        let idle_key = (state != BotAvatarExpressionState::Idle).then(|| {
            AvatarRuntime::cache_key_for(
                &bot.id,
                &bot.avatar,
                bot.avatar.mode.as_deref(),
                BotAvatarExpressionState::Idle,
                None,
                dark,
            )
        });
        self.avatar
            .cached_image_for(&primary_key, idle_key.as_deref())
    }

    pub(crate) fn avatar_image_for(&self, bot: &LiveBot) -> Option<&Arc<Image>> {
        let allow_preview = self.selected_bot_id.as_deref() == Some(bot.id.as_str());
        let state = self.bot_expression_state(bot, allow_preview);
        self.avatar_image_for_state(bot, state, self.avatar_theme_dark)
    }

    pub(crate) fn needs_sidebar_load(&self) -> bool {
        self.list_pending.is_none() && (self.dirty || (!self.loaded && !self.load_failed))
    }

    pub(crate) fn is_loaded_for(&self, _row: usize) -> bool {
        self.loaded
    }

    pub(crate) fn has_state(&self) -> bool {
        self.loaded
            || self.load_failed
            || self.active_row.is_some()
            || !self.bots.is_empty()
            || !self.requests.is_empty()
            || !self.chat_drafts.is_empty()
            || self.draft_target.is_some()
            || self.mode != LiveBotMode::Browse
            || self.selected_bot_id.is_some()
            || self.selected_chat_id.is_some()
            || self.history_session_id.is_some()
            || !self.history_entries.is_empty()
            || self.list_pending.is_some()
            || self.detail_pending.is_some()
            || self.history_pending.is_some()
            || self.mutation_pending.is_some()
            || self.name_input.is_some()
            || self.handle_input.is_some()
            || self.description_input.is_some()
            || self.monogram_input.is_some()
            || self.folder_path_input.is_some()
            || self.role_input.is_some()
            || self.chat_input.is_some()
            || self.rename_chat_input.is_some()
            || self.work_search_input.is_some()
            || self.bot_groups.has_state()
    }

    /// Wipes cached bots, transcripts, unsent drafts, decoded avatars, form state, inputs, and
    /// pending slots on host disconnect so private data never lingers across disconnects.
    pub(crate) fn clear_for_disconnect(&mut self) {
        *self = Self::default();
    }

    /// Clears only in-flight RPC slots when a remote workspace temporarily goes offline so the
    /// cached Bot list stays inspectable for `BotStateBanner` (`Reconnect` / `Take over here`)
    /// and immediately refreshes once the remote connection returns.
    pub(crate) fn clear_pending_for_offline(&mut self) {
        self.mention_targets.clear();
        self.list_pending = None;
        self.options_pending = None;
        self.resources_pending = None;
        self.packs_pending = None;
        self.prepare_pending = None;
        self.commands_pending = None;
        self.detail_pending = None;
        self.history_pending = None;
        self.avatar.clear_pending_for_offline();
        self.chats_page_pending = None;
        self.requests_page_pending = None;
        self.kept_work_pending = None;
        self.mutation_pending = None;
        self.proposal_settle_pending = None;
        self.edit_create_pending = None;
        self.external_connect.clear_pending_for_offline();
        self.bot_groups.clear_pending_for_offline();
        self.dirty = true;
    }

    pub(crate) fn is_draft_key_valid(&self, (bot_id, chat_key): &(String, String)) -> bool {
        let Some(bot) = self.bots.iter().find(|b| &b.id == bot_id) else {
            return false;
        };
        if chat_key == DEFAULT_CHAT_DRAFT_KEY {
            return bot.active_chats().next().is_none();
        }
        bot.chats.iter().any(|c| &c.id == chat_key && !c.archived)
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.list_pending.is_some()
    }

    pub(crate) fn is_detail_loading(&self) -> bool {
        self.detail_pending.is_some()
    }

    pub(crate) fn is_history_loading(&self) -> bool {
        self.history_pending.is_some()
    }

    pub(crate) fn is_loading_more_chats(&self) -> bool {
        self.chats_page_pending.is_some()
    }

    pub(crate) fn is_loading_more_requests(&self) -> bool {
        self.requests_page_pending.is_some()
    }

    pub(crate) fn mutation_kind(&self) -> Option<&MutationKind> {
        self.mutation_pending.as_ref().map(|m| &m.kind)
    }

    pub(crate) fn is_mutating(&self) -> bool {
        self.mutation_pending.is_some()
    }

    pub(crate) fn selected_bot(&self) -> Option<&LiveBot> {
        let id = self.selected_bot_id.as_deref()?;
        self.bots.iter().find(|b| b.id == id)
    }

    pub(crate) fn current_chat_draft_key(&self) -> Option<(String, String)> {
        let bot = self.selected_bot()?;
        match bot.active_chat(self.selected_chat_id.as_deref()) {
            Some(chat) if chat.archived => None,
            Some(chat) => Some((bot.id.clone(), chat.id.clone())),
            None => Some((bot.id.clone(), DEFAULT_CHAT_DRAFT_KEY.to_string())),
        }
    }

    pub(crate) fn save_chat_draft(&mut self, key: (String, String), text: String) {
        if text.is_empty() {
            self.chat_drafts.remove(&key);
        } else {
            self.chat_drafts.insert(key, text);
        }
    }

    pub(crate) fn draft_for(&self, key: &(String, String)) -> String {
        self.chat_drafts.get(key).cloned().unwrap_or_default()
    }

    pub(crate) fn next_chat_item_id(&mut self) -> u64 {
        self.next_chat_item_id = self.next_chat_item_id.saturating_add(1);
        self.next_chat_item_id
    }

    pub(crate) fn current_chat_attachments(&self) -> &[BotChatAttachment] {
        self.current_chat_draft_key()
            .and_then(|key| self.chat_attachments.get(&key))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(crate) fn current_chat_stashes(&self) -> &[BotStashedPrompt] {
        self.current_chat_draft_key()
            .and_then(|key| self.chat_stashes.get(&key))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(crate) fn stash_draft_for(
        &mut self,
        key: (String, String),
        text: String,
        attachments: Vec<BotChatAttachment>,
    ) -> bool {
        if text.trim().is_empty() && attachments.is_empty() {
            return false;
        }
        let id = self.next_chat_item_id();
        let entry = BotStashedPrompt {
            id,
            text,
            attachments,
        };
        let list = self.chat_stashes.entry(key).or_default();
        list.insert(0, entry);
        if list.len() > MAX_CHAT_STASHES {
            list.truncate(MAX_CHAT_STASHES);
        }
        true
    }

    pub(crate) fn restore_stash_for(
        &mut self,
        key: &(String, String),
        stash_id: u64,
        cur_text: String,
        cur_attachments: Vec<BotChatAttachment>,
    ) -> Option<BotStashedPrompt> {
        let pos = self
            .chat_stashes
            .get(key)?
            .iter()
            .position(|item| item.id == stash_id)?;
        let restored = self.chat_stashes.get_mut(key)?.remove(pos);
        if !cur_text.trim().is_empty() || !cur_attachments.is_empty() {
            let swap_id = self.next_chat_item_id();
            let list = self.chat_stashes.entry(key.clone()).or_default();
            list.insert(
                0,
                BotStashedPrompt {
                    id: swap_id,
                    text: cur_text,
                    attachments: cur_attachments,
                },
            );
            if list.len() > MAX_CHAT_STASHES {
                list.truncate(MAX_CHAT_STASHES);
            }
        }
        if self.chat_stashes.get(key).is_some_and(Vec::is_empty) {
            self.chat_stashes.remove(key);
        }
        Some(restored)
    }

    pub(crate) fn watched_session_id(&self) -> Option<(String, String)> {
        let bot = self.selected_bot()?;
        match self.detail_tab {
            LiveDetailTab::Chat => bot
                .active_chat_session_id(self.selected_chat_id.as_deref())
                .map(|sid| (bot.id.clone(), sid.to_string())),
            LiveDetailTab::Work => self
                .inspect_work_session_id
                .as_ref()
                .map(|sid| (bot.id.clone(), sid.clone())),
            LiveDetailTab::Space | LiveDetailTab::Overview => None,
        }
    }

    pub(crate) fn clear_history_view(&mut self) {
        self.history_pending = None;
        self.terminal = Default::default();
        self.history_session_id = None;
        self.history_read_only = false;
        self.history_status = None;
        self.history_entries.clear();
        self.grant_drafts.clear();
        self.history_error = None;
        self.history_dirty = false;
        self.expanded_tool_ids.clear();
        self.diff_preview = None;
    }

    pub(crate) fn switch_row(&mut self, row: usize) {
        if self.active_row == Some(row) {
            return;
        }
        let had_prev = self.active_row.is_some();
        self.active_row = Some(row);
        if had_prev {
            self.space = space::State::default();
            self.confirm_delete_bot = None;
            self.confirm_move_home = None;
            self.confirm_takeover_bot = None;
            self.created_bot_proposal = None;
            self.routine_view = BotRoutineView::List;
            self.routine_confirm = None;
            self.routine_error = None;
            self.routine_validation_error = None;
            self.routine_expanded_failed_run_id = None;
            self.confirm_delete_chat = None;
            self.confirm_delete_request = None;
            self.confirm_copy_work_session = None;
            self.last_archived_requests = None;
            self.idle_review_open = false;
            self.idle_review_selected.clear();
            self.idle_delete_queue.clear();
            self.idle_dismiss_after_delete.clear();
            self.sidebar_menu_chat = None;
            self.chat_start_mode = None;
            self.auto_prepared_key = None;
            self.chat_attachments.clear();
            self.chat_stashes.clear();
            self.chat_stash_open = false;
            self.expanded_tool_ids.clear();
            self.diff_preview = None;
            self.resources_loaded = false;
            self.load_failed = false;
            self.dirty = true;
        }
    }

    fn upsert_bot(&mut self, bot: LiveBot) {
        let now = now_unix_ms();
        let _ = self.avatar.sync_bot_status(&bot.id, &bot.status, now);
        if let Some(slot) = self.bots.iter_mut().find(|b| b.id == bot.id) {
            let merged = merge_bot_chat_pages(Some(slot), bot);
            *slot = merged;
        } else {
            self.bots.push(bot);
        }
        self.reconcile_selection();
    }

    fn remove_bot(&mut self, bot_id: &str) {
        self.bots.retain(|b| b.id != bot_id);
        self.bot_groups.remove_bot(bot_id);
        self.avatar.invalidate_bot(bot_id);
        self.avatar.expressions.remove(bot_id);
        if self
            .avatar
            .crop_modal
            .as_ref()
            .is_some_and(|m| m.bot_id == bot_id)
        {
            self.avatar.crop_modal = None;
        }
        self.requests.retain(|r| r.bot_id != bot_id);
        self.requests_before.remove(bot_id);
        self.sidebar_expanded_bots.remove(bot_id);
        if self.sidebar_menu_bot.as_deref() == Some(bot_id) {
            self.sidebar_menu_bot = None;
        }
        if self
            .sidebar_menu_chat
            .as_ref()
            .is_some_and(|(b, _)| b == bot_id)
        {
            self.sidebar_menu_chat = None;
        }
        self.idle_review_selected.remove(bot_id);
        if self
            .confirm_delete_request
            .as_ref()
            .is_some_and(|(b, _)| b == bot_id)
        {
            self.confirm_delete_request = None;
        }
        if self
            .confirm_copy_work_session
            .as_ref()
            .is_some_and(|(b, _, _)| b == bot_id)
        {
            self.confirm_copy_work_session = None;
        }
        if self
            .last_archived_requests
            .as_ref()
            .is_some_and(|(b, _)| b == bot_id)
        {
            self.last_archived_requests = None;
        }
        if self
            .confirm_delete_bot
            .as_ref()
            .is_some_and(|c| c.bot_id == bot_id)
        {
            self.confirm_delete_bot = None;
        }
        if self
            .confirm_move_home
            .as_ref()
            .is_some_and(|c| c.bot_id == bot_id)
        {
            self.confirm_move_home = None;
        }
        if self
            .confirm_takeover_bot
            .as_ref()
            .is_some_and(|c| c.bot_id == bot_id)
        {
            self.confirm_takeover_bot = None;
        }
        if self.prepared_bot_id.as_deref() == Some(bot_id) {
            self.prepared_bot_id = None;
            self.prepared_id = None;
            self.prepared_commands.clear();
            self.auto_prepared_key = None;
        }
        self.chat_attachments.retain(|(b, _), _| b != bot_id);
        self.chat_stashes.retain(|(b, _), _| b != bot_id);
        if self.kept_work.as_ref().is_some_and(|k| k.bot_id == bot_id) {
            self.kept_work = None;
        }
        if self
            .confirm_delete_chat
            .as_ref()
            .is_some_and(|(b, _)| b == bot_id)
        {
            self.confirm_delete_chat = None;
        }
        if matches!(&self.mode, LiveBotMode::Edit(id) if id == bot_id) {
            self.mode = LiveBotMode::Browse;
            self.form = BotFormDraft::default();
        }
        self.reconcile_selection();
    }

    fn upsert_request(&mut self, req: LiveBotRequest) {
        if let Some(slot) = self.requests.iter_mut().find(|r| r.id == req.id) {
            *slot = req;
        } else {
            self.requests.insert(0, req);
        }
    }

    fn reconcile_selection(&mut self) {
        let valid_keys: Vec<(String, String)> = self
            .chat_drafts
            .keys()
            .filter(|key| self.is_draft_key_valid(key))
            .cloned()
            .collect();
        self.chat_drafts.retain(|k, _| valid_keys.contains(k));
        if self
            .draft_target
            .as_ref()
            .is_some_and(|k| !self.is_draft_key_valid(k))
        {
            self.draft_target = None;
        }

        if matches!(&self.mode, LiveBotMode::Edit(id) if !self.bots.iter().any(|b| &b.id == id)) {
            self.mode = LiveBotMode::Browse;
            self.form = BotFormDraft::default();
            self.action_error = Some("not_found".into());
        }

        if self
            .selected_bot_id
            .as_deref()
            .is_some_and(|sel| !self.bots.iter().any(|b| b.id == sel))
        {
            self.selected_bot_id = None;
            self.selected_chat_id = None;
            self.show_archived_chats = false;
            self.renaming_chat = None;
            self.confirm_delete_bot = None;
            self.confirm_delete_chat = None;
            self.inspect_work_session_id = None;
            self.clear_history_view();
            self.narrow_detail_open = false;
        }
        if self.selected_bot_id.is_none()
            && let Some(first) = self.sorted_bots().first()
        {
            self.selected_bot_id = Some(first.id.clone());
        }

        if self.selected_chat_id.as_deref().is_some_and(|cid| {
            let locating_this = self.chats_page_pending.as_ref().is_some_and(|p| {
                self.selected_bot_id.as_deref() == Some(p.bot_id.as_str())
                    && p.locate_chat_id.as_deref() == Some(cid)
            });
            !locating_this
                && self
                    .selected_bot()
                    .is_none_or(|b| !b.chats.iter().any(|c| c.id == cid))
        }) {
            self.selected_chat_id = None;
            self.clear_history_view();
        }

        if self.renaming_chat.as_ref().is_some_and(|(bid, cid)| {
            !self
                .bots
                .iter()
                .any(|b| &b.id == bid && b.chats.iter().any(|c| &c.id == cid))
        }) {
            self.renaming_chat = None;
        }

        if self.confirm_delete_chat.as_ref().is_some_and(|(bid, cid)| {
            !self
                .bots
                .iter()
                .any(|b| &b.id == bid && b.chats.iter().any(|c| &c.id == cid))
        }) {
            self.confirm_delete_chat = None;
        }

        if self.inspect_work_session_id.as_deref().is_some_and(|sid| {
            self.selected_bot_id.as_deref().is_none_or(|bid| {
                !self
                    .requests
                    .iter()
                    .any(|r| r.bot_id == bid && r.session_id.as_deref() == Some(sid))
            })
        }) {
            self.inspect_work_session_id = None;
        }

        if self.history_session_id.is_some()
            && self.watched_session_id().map(|(_, s)| s) != self.history_session_id
        {
            self.clear_history_view();
        }
    }

    fn apply_push_event(&mut self, value: Value) -> ApplyOutcome {
        let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
            return ApplyOutcome::Ignored;
        };
        match event {
            PushEvent::MentionTargets { bots } => {
                self.mention_targets = bots;
                ApplyOutcome::Updated
            }
            PushEvent::BotChanged { bot } => {
                self.upsert_bot(*bot);
                ApplyOutcome::Updated
            }
            PushEvent::BotRemoved { bot_id } => {
                let was_editing = matches!(&self.mode, LiveBotMode::Edit(id) if id == &bot_id);
                self.remove_bot(&bot_id);
                if was_editing {
                    self.action_error = Some("not_found".into());
                }
                ApplyOutcome::Updated
            }
            PushEvent::RequestChanged { request } => {
                if self.bots.iter().any(|b| b.id == request.bot_id) {
                    self.upsert_request(*request);
                    ApplyOutcome::Updated
                } else {
                    ApplyOutcome::Ignored
                }
            }
            PushEvent::RequestsRemoved {
                bot_id,
                request_ids,
            } => {
                self.requests
                    .retain(|r| !(r.bot_id == bot_id && request_ids.iter().any(|id| id == &r.id)));
                ApplyOutcome::Updated
            }
            PushEvent::ChatUpdated {
                bot_id,
                session_id,
                status,
            } => {
                if self.history_session_id.as_deref() == Some(session_id.as_str()) {
                    self.history_status = Some(status);
                    self.history_dirty = true;
                    return ApplyOutcome::ReloadHistory { bot_id, session_id };
                }
                if self.watched_session_id() == Some((bot_id.clone(), session_id.clone())) {
                    self.history_dirty = true;
                    return ApplyOutcome::ReloadHistory { bot_id, session_id };
                }
                ApplyOutcome::Ignored
            }
            PushEvent::ChannelStates { by_bot } => {
                let mut changed = false;
                for (bot_id, channels) in by_bot {
                    if let Some(bot) = self.bots.iter_mut().find(|b| b.id == bot_id)
                        && bot.channels != channels
                    {
                        bot.channels = channels;
                        changed = true;
                    }
                }
                if changed {
                    ApplyOutcome::Updated
                } else {
                    ApplyOutcome::Ignored
                }
            }
            PushEvent::BotGroupsChanged { state } => {
                self.bot_groups.apply_snapshot(state, true);
                ApplyOutcome::Updated
            }
            PushEvent::ExternalConnect { state } => self.external_connect.receive(state),
        }
    }

    #[cfg(test)]
    pub(super) fn set_list_pending_for_test(&mut self, id: usize, token: u32) {
        self.list_pending = Some(PendingSlot { token, id });
    }

    #[cfg(test)]
    pub(super) fn apply_response_for_test(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> ApplyOutcome {
        self.apply_response(id, token, result)
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> ApplyOutcome {
        if token == 0 {
            if id != 0 || (!self.loaded && self.list_pending.is_none()) {
                return ApplyOutcome::Ignored;
            }
            let Ok(value) = result else {
                return ApplyOutcome::Ignored;
            };
            return self.apply_push_event(value);
        }

        if self.list_pending == Some(PendingSlot { token, id }) {
            self.list_pending = None;
            match result {
                Ok(value) => match serde_json::from_value::<ListResponse>(value) {
                    Ok(parsed) => {
                        let prev_by_id: HashMap<String, LiveBot> = self
                            .bots
                            .drain(..)
                            .map(|bot| (bot.id.clone(), bot))
                            .collect();
                        let selected_bot_id = self.selected_bot_id.clone();
                        let selected_chat_id = self.selected_chat_id.clone();
                        self.bots = parsed
                            .bots
                            .into_iter()
                            .map(|bot| {
                                let shown = if selected_bot_id.as_deref() == Some(bot.id.as_str()) {
                                    selected_chat_id.as_deref()
                                } else {
                                    None
                                };
                                keep_shown_bot_chat(prev_by_id.get(&bot.id), bot, shown)
                            })
                            .collect();
                        let now = now_unix_ms();
                        for bot in &self.bots {
                            let _ = self.avatar.sync_bot_status(&bot.id, &bot.status, now);
                        }
                        self.requests = parsed.requests;
                        self.requests_before = parsed.requests_before;
                        if let Some(supported) = parsed.bot_groups_supported {
                            self.bot_groups
                                .apply_snapshot(parsed.bot_groups.unwrap_or_default(), supported);
                        } else if let Some(snapshot) = parsed.bot_groups {
                            self.bot_groups.apply_snapshot(snapshot, true);
                        }
                        self.loaded = true;
                        self.load_failed = false;
                        self.error = None;
                        self.dirty = false;
                        self.reconcile_selection();
                        return ApplyOutcome::Updated;
                    }
                    Err(_) => {
                        if !self.loaded {
                            self.load_failed = true;
                        }
                        self.error = Some("invalid_response".into());
                        return ApplyOutcome::Updated;
                    }
                },
                Err(code) => {
                    if !self.loaded {
                        self.load_failed = true;
                    }
                    self.error = Some(code);
                    return ApplyOutcome::Updated;
                }
            }
        }

        if self.options_pending == Some(PendingSlot { token, id }) {
            self.options_pending = None;
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<AgentOptionsResponse>(value)
            {
                self.agent_options = parsed.options;
                self.agent_options_loaded = true;
                return ApplyOutcome::Updated;
            }
            self.agent_options_loaded = true;
            return ApplyOutcome::Ignored;
        }

        if self.resources_pending == Some(PendingSlot { token, id }) {
            self.resources_pending = None;
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<ResourcesResponse>(value)
            {
                self.resources_targets = parsed.targets;
                self.resources_ssh = parsed.ssh_servers;
                self.resources_mcp = parsed.mcp_servers;
                self.resources_loaded = true;
                return ApplyOutcome::Updated;
            }
            self.resources_loaded = true;
            return ApplyOutcome::Ignored;
        }

        if let Some(pending) = self
            .prepare_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<PrepareChatResponse>(value)
                && parsed.bot_id == pending.bot_id
                && self.selected_bot_id.as_deref() == Some(pending.bot_id.as_str())
            {
                self.prepared_bot_id = Some(parsed.bot_id);
                self.prepared_id = parsed.prepared_id;
                if !parsed.commands.is_empty() {
                    self.prepared_commands = parsed.commands;
                }
                return ApplyOutcome::Updated;
            }
            return ApplyOutcome::Ignored;
        }

        if let Some(pending) = self
            .commands_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<ListCommandsResponse>(value)
                && parsed.bot_id == pending.bot_id
                && self.selected_bot_id.as_deref() == Some(pending.bot_id.as_str())
            {
                self.prepared_commands = parsed.commands;
                return ApplyOutcome::Updated;
            }
            return ApplyOutcome::Ignored;
        }

        if self.packs_pending == Some(PendingSlot { token, id }) {
            self.packs_pending = None;
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<AvatarPacksResponse>(value)
            {
                self.avatar_packs = parsed.packs;
                self.avatar_packs_loaded = true;
                return ApplyOutcome::DecodePackPreviews;
            }
            self.avatar_packs_loaded = true;
            return ApplyOutcome::Ignored;
        }

        if let Some(pending) = self.avatar.take_read_response(id, token) {
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<ReadAvatarResponse>(value)
                && parsed.bot_id == pending.bot_id
            {
                if let Some(data_url) = parsed.data_url {
                    return ApplyOutcome::DecodeAvatar {
                        cache_key: pending.cache_key,
                        data_url,
                        crop: pending.crop,
                        tint_hex: pending.tint_hex,
                    };
                }
                self.avatar.record_decoded(pending.cache_key, None);
                return ApplyOutcome::Updated;
            }
            self.avatar.record_decoded(pending.cache_key, None);
            return ApplyOutcome::Ignored;
        }

        if let Some(pending) = self
            .chats_page_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<ListChatsResponse>(value)
                && parsed.bot_id == pending.bot_id
                && (pending.locate_chat_id.is_some() || parsed.archived == pending.archived)
                && let Some(bot) = self.bots.iter_mut().find(|b| b.id == pending.bot_id)
            {
                add_bot_chats(
                    bot,
                    parsed.chats,
                    pending
                        .from
                        .map(|from| (pending.archived, from, parsed.before)),
                    pending.locate_chat_id.as_deref(),
                );
                self.reconcile_selection();
                return ApplyOutcome::Updated;
            }
            if pending.locate_chat_id.is_some() {
                self.reconcile_selection();
                return ApplyOutcome::Updated;
            }
            return ApplyOutcome::Ignored;
        }

        if let Some(pending) = self
            .requests_page_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<ListRequestsResponse>(value)
                && parsed.bot_id == pending.bot_id
            {
                for req in parsed.requests {
                    if !self.requests.iter().any(|r| r.id == req.id) {
                        self.requests.push(req);
                    }
                }
                self.requests_before.insert(pending.bot_id, parsed.before);
                return ApplyOutcome::Updated;
            }
            return ApplyOutcome::Ignored;
        }

        if let Some(pending) = self
            .kept_work_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<KeptWorkResponse>(value)
                && parsed.bot_id == pending.bot_id
            {
                self.kept_work = Some(KeptWorkSummary {
                    bot_id: parsed.bot_id,
                    sessions: parsed.sessions,
                    projects: parsed.projects,
                });
                return ApplyOutcome::Updated;
            }
            return ApplyOutcome::Ignored;
        }

        if let Some(pending) = self
            .detail_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            let still_selected = self.selected_bot_id.as_deref() == Some(pending.bot_id.as_str());
            let still_editing =
                matches!(&self.mode, LiveBotMode::Edit(eid) if eid == &pending.bot_id);
            match result {
                Ok(value) => {
                    if let Ok(parsed) = serde_json::from_value::<BotResponse>(value)
                        && parsed.bot.id == pending.bot_id
                        && self.bots.iter().any(|b| b.id == pending.bot_id)
                    {
                        self.upsert_bot(parsed.bot);
                        if still_selected {
                            self.action_error = None;
                        }
                        return ApplyOutcome::Updated;
                    }
                    return ApplyOutcome::Ignored;
                }
                Err(code) => {
                    if code == "not_found" {
                        self.remove_bot(&pending.bot_id);
                        if still_selected || still_editing {
                            self.action_error = Some(code);
                        }
                        return ApplyOutcome::Updated;
                    }
                    if still_selected {
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
                    }
                    return ApplyOutcome::Ignored;
                }
            }
        }

        if let Some(pending) = self
            .history_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            if self.watched_session_id()
                != Some((pending.bot_id.clone(), pending.session_id.clone()))
            {
                return ApplyOutcome::Ignored;
            }
            match result {
                Ok(value) => match serde_json::from_value::<HistoryResponse>(value) {
                    Ok(parsed)
                        if parsed.bot_id == pending.bot_id
                            && parsed.session_id == pending.session_id =>
                    {
                        if self.history_session_id.as_deref() != Some(parsed.session_id.as_str()) {
                            self.grant_drafts.clear();
                        } else if !self.grant_drafts.is_empty() {
                            self.grant_drafts.retain(|key, _| {
                                let previous = self
                                    .history_entries
                                    .iter()
                                    .find(|e| e.id == *key)
                                    .and_then(|e| e.grant_ask.as_ref());
                                let next = parsed
                                    .entries
                                    .iter()
                                    .find(|e| e.id == *key)
                                    .and_then(|e| e.grant_ask.as_ref());
                                previous.is_some() && next == previous
                            });
                        }
                        self.history_session_id = Some(parsed.session_id);
                        self.history_read_only = parsed.read_only;
                        self.history_status = Some(parsed.status);
                        for entry in &parsed.entries {
                            if let Some(ask) = entry.grant_ask.as_ref()
                                && ask.ask_kind == "target"
                                && ask.outcome.is_none()
                            {
                                self.grant_drafts
                                    .entry(entry.id.clone())
                                    .or_insert_with(|| GrantDraft::new(ask));
                            }
                        }
                        self.history_entries = parsed.entries;
                        self.history_error = None;
                        self.history_dirty = false;
                        return ApplyOutcome::Updated;
                    }
                    _ => {
                        self.history_session_id = None;
                        self.history_status = None;
                        self.history_entries.clear();
                        self.history_error = Some("invalid_response".into());
                        self.history_dirty = false;
                        return ApplyOutcome::Updated;
                    }
                },
                Err(code) => {
                    self.history_session_id = None;
                    self.history_status = None;
                    self.history_entries.clear();
                    self.history_error = Some(code);
                    self.history_dirty = false;
                    return ApplyOutcome::Updated;
                }
            }
        }

        if self.proposal_settle_pending == Some(PendingSlot { token, id }) {
            self.proposal_settle_pending = None;
            return ApplyOutcome::ProposalSettled(result.map(|_| ()));
        }

        if self.edit_create_pending == Some(PendingSlot { token, id }) {
            self.edit_create_pending = None;
            return match result {
                Ok(value) => match serde_json::from_value::<EditBotCreateProposalResponse>(value) {
                    Ok(parsed) => {
                        ApplyOutcome::OpenCreatePrefill(Box::new(parsed.prefill.into_prefill()))
                    }
                    Err(_) => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            };
        }

        if let Some((slot, provider)) = self
            .external_connect
            .options_pending
            .take_if(|(s, _)| s.token == token && s.id == id)
        {
            let _ = slot;
            if self.external_connect.options_provider == Some(provider) {
                match result {
                    Ok(value) => match serde_json::from_value::<ExternalOptionsResponse>(value) {
                        Ok(parsed)
                            if match provider {
                                external::ExternalProvider::Muse => parsed.options.muse.is_some(),
                                external::ExternalProvider::Dots => {
                                    parsed.options.dots.as_ref().is_some_and(|d| {
                                        matches!(
                                            d.codex.as_str(),
                                            "signed_in" | "signed_out" | "missing"
                                        )
                                    })
                                }
                                external::ExternalProvider::Cue => false,
                            } =>
                        {
                            self.external_connect.options = Some(parsed.options);
                            self.external_connect.options_error = None;
                        }
                        _ => {
                            self.external_connect.options_error = Some("invalid_response".into());
                        }
                    },
                    Err(code) => {
                        self.external_connect.options_error = Some(code);
                    }
                }
                return ApplyOutcome::Updated;
            }
            return ApplyOutcome::Ignored;
        }

        let rt = &mut self.external_connect;
        let slot = PendingSlot { token, id };
        let cancelled = rt.cancelled_starts.iter().position(|s| *s == slot);
        if cancelled.is_some() || rt.connect_pending == Some(slot) {
            let response = result.and_then(|value| {
                serde_json::from_value::<ExternalConnectResponse>(value)
                    .ok()
                    .filter(|r| !r.connect_id.is_empty())
                    .ok_or_else(|| "invalid_response".to_owned())
            });
            if let Some(index) = cancelled {
                rt.cancelled_starts.swap_remove(index);
                return match response {
                    Ok(parsed) => ApplyOutcome::CancelExternalSignIn {
                        connect_id: parsed.connect_id,
                    },
                    Err(_) => ApplyOutcome::Ignored,
                };
            }
            rt.connect_pending = None;
            return match response {
                Ok(parsed) => rt.started(parsed.connect_id),
                Err(code) => {
                    rt.reset_flow();
                    rt.error = Some(code);
                    ApplyOutcome::Updated
                }
            };
        }

        if self.bot_groups.apply_pending_response(id, token, &result) {
            return ApplyOutcome::Updated;
        }

        if let Some(pending) = self
            .mutation_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            return self.apply_mutation_response(pending.kind, result);
        }

        ApplyOutcome::Ignored
    }

    fn apply_mutation_response(
        &mut self,
        kind: MutationKind,
        result: Result<Value, String>,
    ) -> ApplyOutcome {
        match kind {
            MutationKind::Create => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) => {
                        let new_id = parsed.bot.id.clone();
                        let proposal = self.form.proposal.take();
                        self.created_bot_avatar = self
                            .form
                            .draft_avatar
                            .take()
                            .map(|draft| (new_id.clone(), draft));
                        self.upsert_bot(parsed.bot);
                        self.selected_bot_id = Some(new_id.clone());
                        self.selected_chat_id = None;
                        self.detail_tab = LiveDetailTab::Chat;
                        self.mode = LiveBotMode::Browse;
                        self.form = BotFormDraft::default();
                        self.created_bot_proposal = proposal.map(|proposal| BotProposalCreated {
                            bot_id: new_id,
                            proposal,
                        });
                        self.narrow_detail_open = true;
                        self.clear_history_view();
                        self.new_bot_ui = external::NewBotUiState::default();
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    Err(_) => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if code == "conflict" {
                        self.new_bot_ui.server_handle_error =
                            Some((String::new(), "conflict".into()));
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::Update(bot_id) => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        self.avatar.invalidate_bot(&bot_id);
                        self.upsert_bot(parsed.bot);
                        if matches!(&self.mode, LiveBotMode::Edit(id) if id == &bot_id) {
                            self.mode = LiveBotMode::Browse;
                            self.form = BotFormDraft::default();
                        }
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if code == "not_found" {
                        self.remove_bot(&bot_id);
                    } else if code == "conflict" {
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::QuickPatch(bot_id)
            | MutationKind::SetPaused(bot_id)
            | MutationKind::UploadAvatar(bot_id)
            | MutationKind::ApplyPackAvatar(bot_id)
            | MutationKind::GrantConfirm(bot_id) => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        self.avatar.invalidate_bot(&bot_id);
                        if self
                            .avatar
                            .crop_modal
                            .as_ref()
                            .is_some_and(|m| m.bot_id == bot_id && m.submitting)
                        {
                            self.avatar.crop_modal = None;
                        }
                        self.upsert_bot(parsed.bot);
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        if let Some(modal) = self.avatar.crop_modal.as_mut()
                            && modal.bot_id == bot_id
                            && modal.submitting
                        {
                            modal.submitting = false;
                            modal.error = Some("invalid_response".into());
                        }
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if let Some(modal) = self.avatar.crop_modal.as_mut()
                        && modal.bot_id == bot_id
                        && modal.submitting
                    {
                        modal.submitting = false;
                        modal.error = Some(code.clone());
                    }
                    if code == "not_found" {
                        self.remove_bot(&bot_id);
                    } else if code == "conflict" {
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::Delete(bot_id) => match result {
                Ok(value) => match serde_json::from_value::<DeleteResponse>(value) {
                    Ok(parsed) if parsed.bot_id == bot_id => {
                        self.remove_bot(&bot_id);
                        self.action_error = None;
                        if !self.idle_delete_queue.is_empty()
                            || !self.idle_dismiss_after_delete.is_empty()
                        {
                            ApplyOutcome::DeletedBotContinueIdle
                        } else {
                            ApplyOutcome::Updated
                        }
                    }
                    _ => {
                        self.remove_bot(&bot_id);
                        self.action_error = None;
                        if !self.idle_delete_queue.is_empty()
                            || !self.idle_dismiss_after_delete.is_empty()
                        {
                            ApplyOutcome::DeletedBotContinueIdle
                        } else {
                            ApplyOutcome::Updated
                        }
                    }
                },
                Err(code) => {
                    if code == "not_found" {
                        self.remove_bot(&bot_id);
                    }
                    self.idle_delete_queue.clear();
                    self.idle_dismiss_after_delete.clear();
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::NewChat(bot_id) => match result {
                Ok(value) => match serde_json::from_value::<NewChatResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        let still_browsing_bot = self.mode == LiveBotMode::Browse
                            && self.selected_bot_id.as_deref() == Some(bot_id.as_str());
                        self.upsert_bot(parsed.bot);
                        if still_browsing_bot {
                            self.selected_chat_id = Some(parsed.chat_id);
                            self.renaming_chat = None;
                            self.confirm_delete_chat = None;
                            self.detail_tab = LiveDetailTab::Chat;
                            self.clear_history_view();
                        }
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if code == "not_found" {
                        self.remove_bot(&bot_id);
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::RenameChat { bot_id, chat_id } => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        self.upsert_bot(parsed.bot);
                        if self
                            .renaming_chat
                            .as_ref()
                            .is_some_and(|(b, c)| b == &bot_id && c == &chat_id)
                        {
                            self.renaming_chat = None;
                        }
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        if self
                            .renaming_chat
                            .as_ref()
                            .is_some_and(|(b, c)| b == &bot_id && c == &chat_id)
                        {
                            self.renaming_chat = None;
                        }
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::ArchiveChat { bot_id, chat_id }
            | MutationKind::DeleteChat { bot_id, chat_id } => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        let was_active = self.selected_bot_id.as_deref() == Some(bot_id.as_str())
                            && self
                                .selected_bot()
                                .and_then(|b| b.active_chat(self.selected_chat_id.as_deref()))
                                .is_some_and(|c| c.id == chat_id);
                        self.chat_drafts.remove(&(bot_id.clone(), chat_id.clone()));
                        self.chat_attachments
                            .remove(&(bot_id.clone(), chat_id.clone()));
                        self.chat_stashes.remove(&(bot_id.clone(), chat_id.clone()));
                        if self
                            .draft_target
                            .as_ref()
                            .is_some_and(|(b, c)| b == &bot_id && c == &chat_id)
                        {
                            self.draft_target = None;
                        }
                        self.upsert_bot(parsed.bot);
                        if was_active {
                            self.selected_chat_id = None;
                            self.clear_history_view();
                        }
                        if self
                            .renaming_chat
                            .as_ref()
                            .is_some_and(|(b, c)| b == &bot_id && c == &chat_id)
                        {
                            self.renaming_chat = None;
                        }
                        if self
                            .confirm_delete_chat
                            .as_ref()
                            .is_some_and(|(b, c)| b == &bot_id && c == &chat_id)
                        {
                            self.confirm_delete_chat = None;
                        }
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        self.confirm_delete_chat = None;
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::RestoreChat { bot_id, chat_id } => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        let still_browsing_bot = self.mode == LiveBotMode::Browse
                            && self.selected_bot_id.as_deref() == Some(bot_id.as_str());
                        self.upsert_bot(parsed.bot);
                        if still_browsing_bot {
                            self.selected_chat_id = Some(chat_id);
                            self.clear_history_view();
                        }
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::SetDefaultChat { bot_id, .. }
            | MutationKind::SetChatLevel { bot_id, .. } => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        self.upsert_bot(parsed.bot);
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::SendChat { bot_id, chat_key } => match result {
                Ok(value) => match serde_json::from_value::<SendChatResponse>(value) {
                    Ok(parsed) if parsed.bot_id == bot_id && parsed.bot.id == bot_id => {
                        let session_id = parsed.session_id.clone();
                        let resolved_chat_id = parsed.chat_id.clone();
                        let still_active = self.mode == LiveBotMode::Browse
                            && self.selected_bot_id.as_deref() == Some(bot_id.as_str())
                            && (self.selected_chat_id.as_deref() == Some(chat_key.as_str())
                                || (self.selected_chat_id.is_none()
                                    && (chat_key == DEFAULT_CHAT_DRAFT_KEY
                                        || parsed.bot.default_chat_id.as_deref()
                                            == Some(chat_key.as_str())
                                        || resolved_chat_id.as_deref()
                                            == Some(chat_key.as_str()))));
                        self.chat_drafts.remove(&(bot_id.clone(), chat_key.clone()));
                        self.chat_attachments
                            .remove(&(bot_id.clone(), chat_key.clone()));
                        if let Some(cid) = &resolved_chat_id {
                            self.chat_drafts.remove(&(bot_id.clone(), cid.clone()));
                            self.chat_attachments.remove(&(bot_id.clone(), cid.clone()));
                        }
                        self.upsert_bot(parsed.bot);
                        if still_active {
                            if let Some(cid) = &resolved_chat_id {
                                self.selected_chat_id = Some(cid.clone());
                            }
                            self.chat_start_agent = None;
                            self.chat_start_model = None;
                            self.chat_start_effort = None;
                            self.chat_start_mode = None;
                            self.chat_start_open = false;
                            self.auto_prepared_key = None;
                            self.history_dirty = true;
                        }
                        self.action_error = None;
                        ApplyOutcome::SentChat {
                            bot_id,
                            chat_key,
                            resolved_chat_id,
                            session_id,
                            still_active,
                        }
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::CancelChat { bot_id, session_id }
            | MutationKind::RespondPermission { bot_id, session_id }
            | MutationKind::AnswerBotChange { bot_id, session_id } => match result {
                Ok(_) => {
                    self.history_dirty = true;
                    self.action_error = None;
                    ApplyOutcome::ReloadHistory { bot_id, session_id }
                }
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        self.dirty = true;
                        self.history_dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::DeliveryAction { bot_id, request_id } => match result {
                Ok(value) => match serde_json::from_value::<RequestResponse>(value) {
                    Ok(parsed) if parsed.request.id == request_id => {
                        self.upsert_request(parsed.request);
                        self.history_dirty = true;
                        self.action_error = None;
                        if let Some((watched_bot, session_id)) = self.watched_session_id()
                            && watched_bot == bot_id
                        {
                            ApplyOutcome::ReloadHistory {
                                bot_id: watched_bot,
                                session_id,
                            }
                        } else {
                            ApplyOutcome::Updated
                        }
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::CancelRequest(request_id) => match result {
                Ok(value) => match serde_json::from_value::<RequestResponse>(value) {
                    Ok(parsed) if parsed.request.id == request_id => {
                        self.upsert_request(parsed.request);
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::CheckFolderForForm { host_id, host_name } => match result {
                Ok(value) => match serde_json::from_value::<CheckFolderResponse>(value) {
                    Ok(parsed) if parsed.ok => {
                        if let Some(path) = parsed.path {
                            let name = parsed.name.unwrap_or_else(|| path.clone());
                            let eff_host = parsed.host_id.or(host_id);
                            if let Some(hid) = eff_host {
                                if !self
                                    .form
                                    .remote_folder_grants
                                    .iter()
                                    .any(|(h, _, p, _, _)| h == &hid && p == &path)
                                {
                                    self.form.remote_folder_grants.push((
                                        hid,
                                        host_name,
                                        path,
                                        name,
                                        BotLevel::Read,
                                    ));
                                }
                            } else if !self.form.folder_grants.iter().any(|(p, _, _)| p == &path) {
                                self.form.folder_grants.push((path, name, BotLevel::Read));
                            }
                            self.action_error = None;
                        }
                        ApplyOutcome::Updated
                    }
                    Ok(parsed) => {
                        self.action_error =
                            Some(parsed.code.unwrap_or_else(|| "invalid_path".into()));
                        ApplyOutcome::Updated
                    }
                    Err(_) => {
                        self.action_error = Some("invalid_path".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::RevealWorkspace(_) => match result {
                Ok(_) => {
                    self.action_error = None;
                    ApplyOutcome::Updated
                }
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::MoveHome { bot_id, .. } => match result {
                Ok(_) => {
                    self.remove_bot(&bot_id);
                    self.action_error = None;
                    self.dirty = true;
                    ApplyOutcome::Updated
                }
                Err(code) => {
                    self.confirm_move_home = None;
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::ResetMain(bot_id) => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        self.upsert_bot(parsed.bot);
                        self.clear_history_view();
                        self.prepared_id = None;
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::Dispatch(_) => match result {
                Ok(value) => match serde_json::from_value::<RequestResponse>(value) {
                    Ok(parsed) => {
                        self.upsert_request(parsed.request);
                        self.dispatch_open = false;
                        self.action_error = None;
                        ApplyOutcome::Dispatched
                    }
                    Err(_) => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::DismissIdle(bot_ids) => match result {
                Ok(_) => {
                    for bot in &mut self.bots {
                        if bot_ids.iter().any(|id| id == &bot.id) {
                            bot.idle_eligible = false;
                        }
                    }
                    self.idle_review_open = false;
                    self.idle_review_selected.clear();
                    self.action_error = None;
                    ApplyOutcome::Updated
                }
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::AnswerGrantAsk(bot_id) => match result {
                Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                    Ok(parsed) if parsed.bot.id == bot_id => {
                        self.upsert_bot(parsed.bot);
                        self.history_dirty = true;
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    if matches!(code.as_str(), "not_found" | "conflict") {
                        self.dirty = true;
                    }
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::ExportBot(_) => match result {
                Ok(value) => match serde_json::from_value::<ExportBotResponse>(value) {
                    Ok(parsed) => {
                        self.action_error = None;
                        ApplyOutcome::ExportedBot {
                            file_name: parsed.file_name,
                            base64: parsed.base64,
                        }
                    }
                    Err(_) => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::RetryPending(request_id) | MutationKind::MoveToFront(request_id) => {
                match result {
                    Ok(value) => match serde_json::from_value::<RequestResponse>(value) {
                        Ok(parsed) if parsed.request.id == request_id => {
                            self.upsert_request(parsed.request);
                            self.action_error = None;
                            ApplyOutcome::Updated
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            ApplyOutcome::Updated
                        }
                    },
                    Err(code) => {
                        if matches!(code.as_str(), "not_found" | "conflict") {
                            self.dirty = true;
                        }
                        self.action_error = Some(code);
                        ApplyOutcome::Updated
                    }
                }
            }
            MutationKind::ArchiveDone(bot_id) => match result {
                Ok(value) => match serde_json::from_value::<ArchiveDoneResponse>(value) {
                    Ok(parsed) if parsed.bot_id == bot_id => {
                        for req in &mut self.requests {
                            if req.bot_id == bot_id && !req.archived && req.can_delete() {
                                req.archived = true;
                            }
                        }
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    _ => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::ArchiveRequests {
                bot_id,
                request_ids,
            } => match result {
                Ok(value) => match serde_json::from_value::<RequestsBatchResponse>(value) {
                    Ok(parsed) => {
                        for req in parsed.requests {
                            self.upsert_request(req);
                        }
                        for req in &mut self.requests {
                            if req.bot_id == bot_id && request_ids.iter().any(|id| id == &req.id) {
                                req.archived = true;
                            }
                        }
                        if !request_ids.is_empty() {
                            self.last_archived_requests = Some((bot_id, request_ids));
                        }
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    Err(_) => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::UnarchiveRequests(_) => match result {
                Ok(value) => match serde_json::from_value::<RequestsBatchResponse>(value) {
                    Ok(parsed) => {
                        for req in parsed.requests {
                            self.upsert_request(req);
                        }
                        self.last_archived_requests = None;
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    Err(_) => {
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::DeleteRequests(bot_id) => match result {
                Ok(value) => match serde_json::from_value::<DeleteRequestsResponse>(value) {
                    Ok(parsed) => {
                        let deleted_ids = parsed.deleted_request_ids;
                        self.requests
                            .retain(|r| !(r.bot_id == bot_id && deleted_ids.contains(&r.id)));
                        self.confirm_delete_request = None;
                        self.action_error = None;
                        ApplyOutcome::Updated
                    }
                    Err(_) => {
                        self.confirm_delete_request = None;
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.confirm_delete_request = None;
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::CopyAsMySession(_) => match result {
                Ok(value) => match serde_json::from_value::<CopyWorkSessionResponse>(value) {
                    Ok(parsed) => {
                        self.confirm_copy_work_session = None;
                        self.action_error = None;
                        ApplyOutcome::CopiedWorkSession {
                            session_id: parsed.session_id,
                        }
                    }
                    Err(_) => {
                        self.confirm_copy_work_session = None;
                        self.action_error = Some("invalid_response".into());
                        ApplyOutcome::Updated
                    }
                },
                Err(code) => {
                    self.confirm_copy_work_session = None;
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
            MutationKind::ExternalRetry(_) => match result {
                Ok(_) => {
                    self.action_error = None;
                    self.dirty = true;
                    ApplyOutcome::Updated
                }
                Err(code) => {
                    self.action_error = Some(code);
                    ApplyOutcome::Updated
                }
            },
        }
    }
}

pub(crate) fn bots_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "Conflict: the handle is already taken or ROLE.md was modified externally. Refresh and retry.",
            "发生冲突：代号已被占用或 ROLE.md 已被外部修改，请刷新后重试。",
        ),
        "external_host_required" if !cfg!(feature = "bundled-host") => t.tr(
            "The local account service is missing. Check Node.js and your desktop source files.",
            "找不到本机账号服务，请检查 Node.js 和桌面端源码是否完整。",
        ),
        "external_host_required" => t.tr(
            "External accounts require the Oinas compatibility package (-compat) with the account service.",
            "连接外部账号需要带账号服务的 Oinas 兼容版（-compat）。",
        ),
        "session_busy" => t.tr(
            "A local task is running. Try again when it finishes.",
            "本机任务正在运行，请在任务结束后重试。",
        ),
        "agent_unavailable" => t.tr(
            "The selected agent cannot run a Bot right now. Check its installation and sign-in.",
            "所选智能体当前不可用于运行 Bot，请检查安装和登录状态。",
        ),
        "operation_restricted" => t.tr(
            "This action is restricted right now (for example, the Bot is paused or the chat is archived).",
            "该操作当前受限（例如 Bot 已暂停或对话已归档）。",
        ),
        "not_found" => t.tr(
            "This Bot or work item is no longer available. Refresh the list.",
            "该 Bot 或工作记录已不存在，请刷新列表。",
        ),
        "project_unavailable"
        | "invalid_path"
        | "not_absolute"
        | "root_directory"
        | "system_directory"
        | "home_directory"
        | "secret_directory"
        | "kettu_data_directory"
        | "not_directory" => t.tr(
            "That folder cannot be granted (missing, system/home/secret directory, or unavailable on this computer).",
            "无法授权该目录（目录不存在、属于系统/主目录/敏感目录，或在当前电脑上不可用）。",
        ),
        "empty_text" | "missing_text" => t.tr("Enter a message first.", "请先输入消息内容。"),
        "text_too_long" => t.tr("Input or image is too large.", "输入内容或图片过大。"),
        "invalid_request" => t.tr(
            "Check the Bot name, handle, and fields before trying again.",
            "请检查 Bot 名称、代号和参数后重试。",
        ),
        "create_failed" => t.tr("Could not create the Bot.", "未能创建 Bot。"),
        "prompt_failed" => t.tr(
            "Could not send the message to this Bot.",
            "未能向该 Bot 发送消息。",
        ),
        "cancel_failed" => t.tr("Could not cancel this work item.", "未能取消该工作任务。"),
        "snapshot_failed" => t.tr(
            "Could not read the conversation transcript.",
            "无法读取该会话记录。",
        ),
        "invalid_response" => t.tr(
            "Received an unexpected response from the local host.",
            "本机服务返回了异常数据。",
        ),
        _ => t.tr(
            "Could not complete the Bot request. Check the local host and retry.",
            "Bot 请求失败，请检查本机服务后重试。",
        ),
    }
}

pub(crate) fn bot_status_label(status: &str, paused: bool, t: Theme) -> &'static str {
    if paused || status == "paused" {
        return t.tr("Paused", "已暂停");
    }
    match status {
        "needs_you" => t.tr("Needs you", "等你处理"),
        "running" => t.tr("Working", "处理中"),
        _ => t.tr("Idle", "空闲"),
    }
}

pub(crate) fn request_status_label(status: &str, t: Theme) -> &'static str {
    match status {
        "received" => t.tr("Received", "已收下"),
        "queued" => t.tr("Queued", "排队中"),
        "waiting_host" => t.tr("Waiting for computer", "等待电脑上线"),
        "running" => t.tr("Working", "执行中"),
        "waiting_user" => t.tr("Needs approval", "待你审批"),
        "approval_timeout" => t.tr("Approval timed out", "审批超时"),
        "delivered" => t.tr("Done", "已完成"),
        "failed" => t.tr("Failed", "执行失败"),
        "cancelled" => t.tr("Cancelled", "已取消"),
        "expired" => t.tr("Expired", "已过期"),
        _ => t.tr("Unknown", "未知"),
    }
}

pub(crate) fn request_source_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "channel" => t.tr("Channel", "渠道"),
        "routine" => t.tr("Routine", "定时"),
        "mention" => t.tr("Mention", "提及"),
        "handoff" => t.tr("Handoff", "交接"),
        "webhook" => t.tr("Webhook", "Webhook"),
        _ => t.tr("Main", "主对话"),
    }
}

pub(crate) fn request_error_kind_label(kind: &str, t: Theme) -> &'static str {
    match kind {
        "usage_limit" => t.tr("Plan or rate limit reached", "触发额度或频率限制"),
        "worktree" => t.tr("Git worktree conflict", "Git 工作树冲突"),
        "auth" => t.tr("Agent authentication required", "需要智能体登录鉴权"),
        "api" => t.tr("Model provider error", "模型服务请求出错"),
        "timeout" => t.tr("Timed out waiting for response", "等待响应超时"),
        "session_lost" => t.tr("Work session is no longer available", "底层工作会话已失效"),
        "expired" => t.tr("Expired before running", "任务在执行前已过期"),
        _ => t.tr("Work run failed", "任务执行失败"),
    }
}

impl Workbench {
    pub(crate) fn ensure_live_bots_list(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            if self.live_bots.has_state() {
                if self.live.is_some() && self.is_remote_workspace() {
                    self.live_bots.clear_pending_for_offline();
                } else {
                    self.live_bots.clear_for_disconnect();
                }
            }
            return;
        }
        let id = self.active;
        self.live_bots.switch_row(id);

        if self.live_bots.list_pending.is_none()
            && (self.live_bots.dirty
                || (!self.live_bots.is_loaded_for(id) && !self.live_bots.load_failed))
        {
            self.live_bots.dirty = false;
            if let Some(token) = self.send_service("bots", id, json!({ "action": "list" }), cx) {
                self.live_bots.list_pending = Some(PendingSlot { token, id });
            } else {
                self.live_bots.load_failed = true;
            }
        }
    }

    pub(crate) fn ensure_live_bots_loaded(&mut self, cx: &mut Context<Self>) {
        self.ensure_live_bots_list(cx);
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;

        // Fetch per-agent model & effort choices lazily once per connection.
        if !self.live_bots.agent_options_loaded
            && self.live_bots.options_pending.is_none()
            && let Some(token) =
                self.send_service("bots", id, json!({ "action": "agentOptions" }), cx)
        {
            self.live_bots.options_pending = Some(PendingSlot { token, id });
        }

        // Fetch remote computers, SSH servers, and MCP tools lazily once per connection.
        if !self.live_bots.resources_loaded && self.live_bots.resources_pending.is_none() {
            let bot_id = self.live_bots.selected_bot_id.clone();
            let mut payload = serde_json::Map::new();
            payload.insert("action".into(), json!("listResources"));
            if let Some(bid) = bot_id {
                payload.insert("botId".into(), json!(bid));
            }
            if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
                self.live_bots.resources_pending = Some(PendingSlot { token, id });
            }
        }

        // Keep theme flag synced so existing `avatar_image_for(bot)` callers resolve tinted SVGs.
        self.live_bots.avatar_theme_dark = self.theme.dark;

        // Lazy-load image/pack avatar states concurrently (active expression + idle fallback).
        let max_inflight_avatar_reads = 4usize;
        if self.live_bots.avatar.pending_reads.len() < max_inflight_avatar_reads {
            let selected_bot_id = self.live_bots.selected_bot_id.clone();
            let mut plans = Vec::new();
            let remaining = max_inflight_avatar_reads - self.live_bots.avatar.pending_reads.len();
            for bot in &self.live_bots.bots {
                if plans.len() >= remaining {
                    break;
                }
                if !bot.avatar.is_image {
                    continue;
                }
                let allow_preview = selected_bot_id.as_deref() == Some(bot.id.as_str());
                let active_state = self.live_bots.bot_expression_state(bot, allow_preview);
                if let Some(plan) = self.live_bots.avatar.plan_read(
                    AvatarReadTarget {
                        bot_id: &bot.id,
                        avatar: &bot.avatar,
                        mode: bot.avatar.mode.as_deref(),
                        state: active_state,
                        resolved_file: None,
                        crop: bot.avatar.crop,
                    },
                    self.theme,
                ) {
                    plans.push(plan);
                    if plans.len() >= remaining {
                        break;
                    }
                }
                if active_state != BotAvatarExpressionState::Idle
                    && let Some(plan) = self.live_bots.avatar.plan_read(
                        AvatarReadTarget {
                            bot_id: &bot.id,
                            avatar: &bot.avatar,
                            mode: bot.avatar.mode.as_deref(),
                            state: BotAvatarExpressionState::Idle,
                            resolved_file: None,
                            crop: bot.avatar.crop,
                        },
                        self.theme,
                    )
                {
                    plans.push(plan);
                }
            }
            for plan in plans {
                if let Some(token) = self.send_service("bots", id, plan.payload.clone(), cx) {
                    self.live_bots.avatar.track_read(token, id, plan);
                }
            }
        }

        // Report currently viewed Bot/chat so unread indicator clears on host,
        // and clear it whenever Browse mode or Page::Bots is no longer in front.
        if self.live_bots.is_loaded_for(id)
            && self.live_bots.mode == LiveBotMode::Browse
            && self.page == Page::Bots
            && self.overlay != Some(crate::actions::Overlay::Settings)
            && let Some(bot) = self.live_bots.selected_bot()
        {
            let shown_key = (
                Some(bot.id.clone()),
                bot.active_chat_session_id(self.live_bots.selected_chat_id.as_deref())
                    .map(str::to_owned),
            );
            if self.live_bots.last_shown_key.as_ref() != Some(&shown_key) {
                self.live_bots.last_shown_key = Some(shown_key.clone());
                let _ = self.send_service(
                    "bots",
                    id,
                    json!({
                        "action": "show",
                        "botId": shown_key.0,
                        "chatSessionId": shown_key.1,
                        "opened": true,
                    }),
                    cx,
                );
            }
        } else if self.live_bots.last_shown_key.is_some() {
            self.clear_live_bot_shown(cx);
        }

        // Load transcript lazily for the currently viewed chat or inspected work session.
        if self.live_bots.is_loaded_for(id)
            && self.live_bots.mode == LiveBotMode::Browse
            && self.live_bots.history_pending.is_none()
            && let Some((bot_id, session_id)) = self.live_bots.watched_session_id()
            && (self.live_bots.history_dirty
                || (self.live_bots.history_session_id.as_deref() != Some(session_id.as_str())
                    && self.live_bots.history_error.is_none()))
        {
            self.request_live_bot_history(bot_id, session_id, cx);
        }
    }

    pub(crate) fn clear_live_bot_shown(&mut self, cx: &mut Context<Self>) {
        if self.live_bots.last_shown_key.take().is_none() {
            return;
        }
        if self.live.is_some() && self.services_ready() {
            let id = self.active;
            let _ = self.send_service(
                "bots",
                id,
                json!({
                    "action": "show",
                    "botId": Value::Null,
                }),
                cx,
            );
        }
    }

    pub(crate) fn refresh_live_bot_avatar_packs(&mut self, cx: &mut Context<Self>) {
        // Supersede any listing sent before the host confirmed the install.
        self.live_bots.packs_pending = None;
        self.live_bots.avatar_packs_loaded = false;
        self.ensure_live_bot_avatar_packs(cx);
    }

    pub(crate) fn ensure_live_bot_avatar_packs(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.avatar_packs_loaded
            || self.live_bots.packs_pending.is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) =
            self.send_service("bots", id, json!({ "action": "listAvatarPacks" }), cx)
        {
            self.live_bots.packs_pending = Some(PendingSlot { token, id });
        }
    }

    pub(crate) fn refresh_live_bot_resources(
        &mut self,
        bot_id: Option<String>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("listResources"));
        if let Some(bid) = bot_id {
            payload.insert("botId".into(), json!(bid));
        }
        if force {
            payload.insert("force".into(), json!(true));
        }
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.resources_pending = Some(PendingSlot { token, id });
            cx.notify();
        }
    }

    pub(crate) fn refresh_live_bots(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_bots.active_row = Some(id);
        self.live_bots.dirty = false;
        self.live_bots.load_failed = false;
        self.live_bots.error = None;
        self.live_bots.agent_options_loaded = false;
        if let Some(token) = self.send_service("bots", id, json!({ "action": "list" }), cx) {
            self.live_bots.list_pending = Some(PendingSlot { token, id });
            if let Some((bot_id, session_id)) = self.live_bots.watched_session_id() {
                self.live_bots.history_dirty = true;
                self.request_live_bot_history(bot_id, session_id, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn sync_live_bot_chat_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.live_bots.current_chat_draft_key();
        if self.live_bots.draft_target == target {
            if target.is_none()
                && let Some(inp) = self.live_bots.chat_input.clone()
                && !inp.read(cx).value().is_empty()
            {
                self.live_bots.syncing_chat_input = true;
                inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                self.live_bots.syncing_chat_input = false;
            }
            return;
        }
        if let Some(prev) = self.live_bots.draft_target.take()
            && self.live_bots.is_draft_key_valid(&prev)
            && let Some(inp) = self.live_bots.chat_input.as_ref()
        {
            let val = inp.read(cx).value().to_string();
            self.live_bots.save_chat_draft(prev, val);
        }
        self.live_bots.draft_target = target.clone();
        let next_val = target
            .as_ref()
            .map(|key| self.live_bots.draft_for(key))
            .unwrap_or_default();
        if let Some(inp) = self.live_bots.chat_input.clone() {
            self.live_bots.syncing_chat_input = true;
            inp.update(cx, |st, cx| st.set_value(next_val, window, cx));
            self.live_bots.syncing_chat_input = false;
        }
    }

    pub(crate) fn live_bots_history_detail_id(&self) -> Option<&str> {
        match &self.live_bots.mode {
            LiveBotMode::Browse => self.live_bots.selected_bot_id.as_deref(),
            LiveBotMode::Edit(id) => Some(id.as_str()),
            LiveBotMode::Create | LiveBotMode::ConnectExternal(_) => None,
        }
        .map(str::trim)
        .filter(|id| !id.is_empty())
    }

    pub(crate) fn live_bots_history_title(&self, bot_id: &str) -> Option<&str> {
        self.live_bots
            .bots
            .iter()
            .find(|b| b.id == bot_id)
            .map(|b| {
                let name = b.name.trim();
                if !name.is_empty() {
                    name
                } else {
                    b.handle.trim()
                }
            })
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn live_bots_history_status(&self, bot_id: &str) -> crate::actions::DetailStatus {
        if self.live_bots.is_loaded_for(self.active) {
            if self.live_bots.bots.iter().any(|b| b.id == bot_id) {
                crate::actions::DetailStatus::Available
            } else {
                crate::actions::DetailStatus::Missing
            }
        } else {
            crate::actions::DetailStatus::Unloaded
        }
    }

    pub(crate) fn live_bots_has_unsaved_draft(
        &self,
        target_bot_id: Option<&str>,
        cx: &App,
    ) -> bool {
        let name = self
            .live_bots
            .name_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let handle = self
            .live_bots
            .handle_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let role = self
            .live_bots
            .role_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        match &self.live_bots.mode {
            LiveBotMode::Browse | LiveBotMode::ConnectExternal(_) => false,
            LiveBotMode::Create => {
                !name.trim().is_empty()
                    || !handle.trim().is_empty()
                    || !role.trim().is_empty()
                    || !self.live_bots.form.description.trim().is_empty()
                    || self.live_bots.form.palette_touched
                    || self.live_bots.form.chat_level_touched
                    || self.live_bots.form.computer_grant_level.is_some()
                    || !self.live_bots.form.project_grants.is_empty()
                    || !self.live_bots.form.folder_grants.is_empty()
                    || !self.live_bots.form.remote_computer_grants.is_empty()
                    || !self.live_bots.form.remote_project_grants.is_empty()
                    || !self.live_bots.form.remote_folder_grants.is_empty()
                    || !self.live_bots.form.ssh_grants.is_empty()
                    || !self.live_bots.form.mcp_tool_grants.is_empty()
                    || self.live_bots.form.limits != LiveBotLimits::default()
                    || self.live_bots.form.sync_mode != "single_host"
            }
            LiveBotMode::Edit(editing_id) if target_bot_id == Some(editing_id.as_str()) => false,
            LiveBotMode::Edit(editing_id) => {
                self.live_bots
                    .form
                    .baseline
                    .as_ref()
                    .is_none_or(|baseline| {
                        !matches!(
                            build_edit_payload(
                                editing_id,
                                baseline,
                                &self.live_bots.form,
                                &name,
                                &handle,
                                &role,
                            ),
                            Ok(None)
                        )
                    })
            }
        }
    }

    pub(crate) fn restore_live_bot_detail(
        &mut self,
        target_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live_bots.is_loaded_for(self.active) && self.services_ready() {
            self.ensure_live_bots_loaded(cx);
        }
        match target_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(bot_id) => {
                if self.live_bots.selected_bot_id.as_deref() == Some(bot_id)
                    || matches!(&self.live_bots.mode, LiveBotMode::Edit(id) if id == bot_id)
                {
                    self.live_bots.narrow_detail_open = true;
                    return;
                }
                self.apply_live_bot_selection(bot_id.to_owned(), window, cx);
            }
            None => {
                if self.live_bots.mode != LiveBotMode::Browse {
                    self.live_bots.mode = LiveBotMode::Browse;
                }
                self.live_bots.narrow_detail_open = false;
            }
        }
    }

    pub(crate) fn select_live_bot(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bot_id = bot_id.trim().to_owned();
        if bot_id.is_empty() {
            return;
        }
        if self.live_bots.selected_bot_id.as_deref() == Some(bot_id.as_str())
            && self.live_bots.mode == LiveBotMode::Browse
        {
            self.live_bots.narrow_detail_open = true;
            cx.notify();
            return;
        }
        self.record_live_detail_transition(
            Page::Bots,
            crate::actions::SubPage::Root,
            Some(crate::actions::DetailTarget::Bot(bot_id.clone())),
        );
        self.apply_live_bot_selection(bot_id, window, cx);
    }

    fn apply_live_bot_selection(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.selected_bot_id = Some(bot_id.clone());
        self.live_bots.selected_chat_id = None;
        self.live_bots.show_archived_chats = false;
        self.live_bots.renaming_chat = None;
        self.live_bots.confirm_delete_bot = None;
        self.live_bots.confirm_move_home = None;
        self.live_bots.confirm_takeover_bot = None;
        self.live_bots.routine_view = BotRoutineView::List;
        self.live_bots.routine_confirm = None;
        self.live_bots.routine_error = None;
        self.live_bots.routine_validation_error = None;
        self.live_bots.routine_expanded_failed_run_id = None;
        self.live_bots.confirm_delete_chat = None;
        self.live_bots.confirm_delete_request = None;
        self.live_bots.confirm_copy_work_session = None;
        self.live_bots.last_archived_requests = None;
        self.live_bots.overview_avatar_open = false;
        self.live_bots.overview_add_project_open = false;
        self.live_bots.overview_add_ssh_open = false;
        self.live_bots.overview_add_mcp_open = false;
        self.live_bots.overview_add_exception_open = false;
        self.live_bots.dispatch_open = false;
        self.live_bots.dispatch_agent_id = None;
        self.live_bots.dispatch_model = None;
        self.live_bots.chat_start_agent = None;
        self.live_bots.chat_start_model = None;
        self.live_bots.chat_start_effort = None;
        self.live_bots.chat_start_mode = None;
        self.live_bots.chat_start_open = false;
        self.live_bots.chat_stash_open = false;
        self.live_bots.auto_prepared_key = None;
        self.discard_live_bot_prepared(cx);
        self.close_bot_channels(cx);
        self.live_bots.inspect_work_session_id = None;
        self.live_bots.mode = LiveBotMode::Browse;
        self.live_bots.narrow_detail_open = true;
        self.live_bots.action_error = None;
        self.live_bots.last_shown_key = None;
        self.live_bots.clear_history_view();
        self.sync_live_bot_chat_input(window, cx);

        if self.services_ready() {
            let id = self.active;
            if let Some(token) =
                self.send_service("bots", id, json!({ "action": "get", "botId": bot_id }), cx)
            {
                self.live_bots.detail_pending = Some(DetailPending { token, id, bot_id });
            }
        }
        cx.notify();
    }

    pub(crate) fn select_live_bot_chat(
        &mut self,
        chat_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_bots.selected_chat_id.as_deref() == Some(chat_id.as_str()) {
            return;
        }
        let locate_bot_id = self.live_bots.selected_bot().and_then(|bot| {
            (!bot.chats.iter().any(|c| c.id == chat_id) && bot.has_more_chats())
                .then(|| bot.id.clone())
        });
        self.live_bots.selected_chat_id = Some(chat_id.clone());
        self.live_bots.renaming_chat = None;
        self.live_bots.confirm_delete_chat = None;
        self.live_bots.chat_start_agent = None;
        self.live_bots.chat_start_model = None;
        self.live_bots.chat_start_effort = None;
        self.live_bots.chat_start_mode = None;
        self.live_bots.chat_start_open = false;
        self.live_bots.chat_stash_open = false;
        self.live_bots.auto_prepared_key = None;
        self.discard_live_bot_prepared(cx);
        self.live_bots.action_error = None;
        self.live_bots.last_shown_key = None;
        self.live_bots.clear_history_view();
        self.sync_live_bot_chat_input(window, cx);
        if let Some(bot_id) = locate_bot_id {
            self.locate_live_bot_chat(bot_id, chat_id, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn locate_live_bot_chat(
        &mut self,
        bot_id: String,
        chat_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.chats_page_pending.is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "listChats",
                "botId": bot_id,
                "chatId": chat_id,
            }),
            cx,
        ) {
            self.live_bots.chats_page_pending = Some(ChatsPagePending {
                token,
                id,
                bot_id,
                archived: false,
                from: None,
                locate_chat_id: Some(chat_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn request_live_bot_history(
        &mut self,
        bot_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_bots.history_dirty = false;
        self.live_bots.history_error = None;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "chatHistory",
                "botId": bot_id,
                "sessionId": session_id,
            }),
            cx,
        ) {
            self.live_bots.history_pending = Some(HistoryPending {
                token,
                id,
                bot_id,
                session_id,
            });
            cx.notify();
        }
    }

    pub(crate) fn open_live_bot_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_live_bots_loaded(cx);
        self.ensure_live_bots_inputs(window, cx);
        let default_agent = self.default_usable_bot_agent_id();
        self.live_bots.mode = LiveBotMode::Create;
        self.live_bots.narrow_detail_open = true;
        self.live_bots.action_error = None;
        self.live_bots.confirm_delete_bot = None;
        self.live_bots.created_bot_proposal = None;
        self.live_bots.new_bot_ui = external::NewBotUiState::default();
        self.live_bots.form = BotFormDraft {
            preset: BotPreset::Owl,
            palette: BotPalette::Indigo,
            agent_id: default_agent,
            chat_level: None,
            ..BotFormDraft::default()
        };
        self.set_live_bot_form_inputs(
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            window,
            cx,
        );
        self.ensure_live_bot_avatar_packs(cx);
        cx.notify();
    }

    pub(crate) fn open_live_bot_connect_external(
        &mut self,
        step: external::NewBotConnectStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_bots_loaded(cx);
        self.ensure_live_bots_inputs(window, cx);
        if self.live_bots.external_connect.is_under_way() {
            self.cancel_live_external_connect(cx);
        }
        self.live_bots.external_connect.reset_flow();
        self.live_bots.external_connect.renew_bot_id = None;
        self.live_bots.mode = LiveBotMode::ConnectExternal(step);
        self.live_bots.narrow_detail_open = true;
        self.live_bots.action_error = None;
        self.live_bots.new_bot_ui.close_popups();

        if let external::NewBotConnectStep::Provider(provider) = step {
            let connected: Vec<&LiveBot> = self
                .live_bots
                .bots
                .iter()
                .filter(|b| b.external_provider() == Some(provider))
                .collect();
            let used_colors: Vec<external::ExternalColor> = connected
                .iter()
                .filter_map(|b| b.external.as_ref().and_then(|e| e.color()))
                .collect();
            self.live_bots.external_connect.color = if connected.is_empty() {
                None
            } else {
                external::ExternalColor::ALL
                    .iter()
                    .copied()
                    .find(|c| !used_colors.contains(c))
                    .or(Some(external::ExternalColor::Teal))
            };
            let taken: Vec<&str> = self
                .live_bots
                .bots
                .iter()
                .map(|b| b.name.as_str())
                .collect();
            let suggested_name = external::external_bot_name(provider, &taken);
            if let Some(inp) = self.live_bots.external_connect.name_input.clone() {
                inp.update(cx, |st, cx| st.set_value(suggested_name, window, cx));
            }
            self.fetch_live_external_options(provider, cx);
        }
        cx.notify();
    }

    pub(crate) fn fetch_live_external_options(
        &mut self,
        provider: external::ExternalProvider,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.external_connect.options_provider = Some(provider);
        self.live_bots.external_connect.options = None;
        self.live_bots.external_connect.options_error = None;
        self.live_bots.external_connect.options_pending = None;
        if !external::ExternalProvider::CONNECTABLE.contains(&provider)
            || self.live.is_none()
            || !self.services_ready()
        {
            self.live_bots.external_connect.options_error = Some("request_failed".into());
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "externalOptions",
            "provider": provider.as_wire(),
        });
        if let Some(token) = self.send_service("bots", id, payload, cx) {
            self.live_bots.external_connect.options_pending =
                Some((PendingSlot { token, id }, provider));
        } else {
            self.live_bots.external_connect.options_error = Some("request_failed".into());
        }
    }

    pub(crate) fn start_live_external_connect(
        &mut self,
        provider: external::ExternalProvider,
        own_sign_in: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.external_connect.is_under_way()
        {
            return;
        }
        let connected_count = self
            .live_bots
            .bots
            .iter()
            .filter(|b| b.external_provider() == Some(provider))
            .count();
        let rt = &self.live_bots.external_connect;
        let another = connected_count > 0 && rt.renew_bot_id.is_none();
        let Some(mut sign_in) = rt
            .options
            .as_ref()
            .and_then(|o| o.sign_in(provider, another))
        else {
            return;
        };
        if own_sign_in && provider == external::ExternalProvider::Dots {
            sign_in = external::ExternalSignIn::SeparateChatGpt;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("externalConnect"));
        payload.insert("provider".into(), json!(provider.as_wire()));
        if let Some(bot_id) = &rt.renew_bot_id {
            payload.insert("botId".into(), json!(bot_id));
        } else if another {
            let taken: Vec<&str> = self
                .live_bots
                .bots
                .iter()
                .map(|b| b.name.as_str())
                .collect();
            let raw_name = self
                .live_bots
                .external_connect
                .name_input
                .as_ref()
                .map(|e| e.read(cx).value().trim().to_string())
                .unwrap_or_default();
            let final_name = if raw_name.is_empty() {
                external::external_bot_name(provider, &taken)
            } else {
                raw_name.chars().take(MAX_NAME_CHARS).collect()
            };
            payload.insert("name".into(), json!(final_name));
            if let Some(color) = self.live_bots.external_connect.color {
                payload.insert("color".into(), json!(color.as_wire()));
            }
        }
        if sign_in == external::ExternalSignIn::SeparateChatGpt {
            payload.insert("ownSignIn".into(), json!(true));
        }

        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.external_connect.connect_pending = Some(PendingSlot { token, id });
            self.live_bots.external_connect.connect_id = None;
            self.live_bots.external_connect.sign_in = Some(sign_in);
            self.live_bots.external_connect.error = None;
            self.live_bots.external_connect.phase =
                Some(external::ExternalConnectPhase::Preparing { percent: None });
        } else {
            self.live_bots.external_connect.error = Some("request_failed".into());
        }
        cx.notify();
    }

    fn cancel_external_sign_in(&mut self, connect_id: String, cx: &mut Context<Self>) {
        if self.live.is_some() && self.services_ready() {
            let _ = self.send_service(
                "bots",
                self.active,
                json!({
                    "action": "externalConnectCancel",
                    "connectId": connect_id,
                }),
                cx,
            );
        }
    }

    pub(crate) fn cancel_live_external_connect(&mut self, cx: &mut Context<Self>) {
        let rt = &mut self.live_bots.external_connect;
        if let Some(slot) = rt.connect_pending.take() {
            rt.cancelled_starts.push(slot);
        }
        let connect_id = rt.connect_id.take();
        rt.reset_flow();
        if let Some(id) = connect_id {
            self.cancel_external_sign_in(id, cx);
        }
        cx.notify();
    }

    pub(crate) fn retry_live_external_bot(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "externalRetry", "botId": bot_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::ExternalRetry(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn apply_live_bot_example(
        &mut self,
        example_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        self.live_bots.new_bot_ui.examples_open = false;
        self.live_bots.new_bot_ui.server_handle_error = None;
        let Some(id) = example_id else {
            self.live_bots.form.preset = BotPreset::Owl;
            self.live_bots.form.palette = BotPalette::Indigo;
            self.live_bots.form.avatar_mode = BotAvatarMode::Preset;
            self.live_bots.form.palette_touched = false;
            self.live_bots.form.handle_touched = false;
            self.live_bots.form.description.clear();
            self.live_bots.new_bot_ui.name_touched = false;
            self.live_bots.new_bot_ui.description_touched = false;
            self.set_live_bot_form_inputs(
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                window,
                cx,
            );
            cx.notify();
            return;
        };
        let (ex_name, ex_handle, preset, palette, role): (
            &str,
            &str,
            BotPreset,
            BotPalette,
            &str,
        ) = match id {
            "dev-manager" => (
                t.tr("Dev Manager", "研发管家"),
                "dev",
                BotPreset::Fox,
                BotPalette::Fox,
                t.tr(
                    "You are the user's development manager across their projects.\n\nScope:\n- Turn goals into concrete changes in the repositories you have access to.\n- Run builds and tests before handing work back.\n- Ask before deleting data, pushing to shared branches, or changing outside your grants.\n\nDelivery:\n- Report what changed, which checks ran, and any follow-up left.",
                    "你是用户在多个项目中的研发管家。\n\n职责范围：\n- 把需求拆解并落实到已授权仓库的具体改动里。\n- 交付前运行必要的构建与测试。\n- 删除数据、推送共享分支或超出授权范围前，先向用户确认。\n\n交付方式：\n- 汇报改动点、运行过的检查以及遗留事项。",
                ),
            ),
            "pr-reviewer" => (
                t.tr("PR Reviewer", "PR 审查官"),
                "reviewer",
                BotPreset::Owl,
                BotPalette::Indigo,
                t.tr(
                    "You review pull requests and diffs for correctness, regressions, and edge cases.\n\nScope:\n- Read diffs, related code, and tests without editing repository files unless asked.\n- Flag concrete bugs, security gaps, and missing tests with file and line references.\n\nDelivery:\n- Lead with blocking findings, followed by concise improvement suggestions.",
                    "你负责审查 Pull Request 与代码差异，排查逻辑错误、回归风险和边界问题。\n\n职责范围：\n- 阅读改动、上下文代码和测试；未获要求时不直接修改仓库文件。\n- 给出带文件与行号的具体问题、安全隐患和缺失测试。\n\n交付方式：\n- 先列阻断性问题，再列简明的改进建议。",
                ),
            ),
            "ci-oncall" => (
                t.tr("CI On-Call", "CI 值班员"),
                "oncall",
                BotPreset::Penguin,
                BotPalette::Amber,
                t.tr(
                    "You triage failing CI checks, diagnose root causes, and propose minimal fixes.\n\nScope:\n- Inspect failure logs, reproduce issues locally, and isolate flaky vs. real regressions.\n- Open a minimal patch or clear diagnosis without touching unrelated code.\n\nDelivery:\n- State the failing check, root cause, reproduction steps, and verified fix or next action.",
                    "你负责值守 CI 失败检查、定位根因并给出最小修复方案。\n\n职责范围：\n- 查看失败日志并在本地复现，区分偶发抖动与真实回归。\n- 仅做最小必要改动或给出清晰诊断，不碰无关代码。\n\n交付方式：\n- 说明失败项、根因、复现方式，以及已验证的修复或下一步建议。",
                ),
            ),
            _ => return,
        };
        let mut handle = ex_handle.to_string();
        if self.live_bots.bots.iter().any(|b| b.handle == handle) {
            for n in 2..=99 {
                let candidate = format!("{ex_handle}-{n}");
                if !self.live_bots.bots.iter().any(|b| b.handle == candidate) {
                    handle = candidate;
                    break;
                }
            }
        }
        let summary = external::role_summary(role);
        let cur_name = self
            .live_bots
            .name_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let next_name = if self.live_bots.new_bot_ui.name_touched && !cur_name.is_empty() {
            cur_name
        } else {
            ex_name.to_string()
        };
        let cur_handle = self
            .live_bots
            .handle_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let next_handle = if self.live_bots.form.handle_touched && !cur_handle.is_empty() {
            cur_handle
        } else {
            handle
        };
        let next_desc = if self.live_bots.new_bot_ui.description_touched
            && !self.live_bots.form.description.trim().is_empty()
        {
            self.live_bots.form.description.clone()
        } else {
            summary
        };
        if !self.live_bots.form.palette_touched {
            self.live_bots.form.avatar_mode = BotAvatarMode::Preset;
            self.live_bots.form.preset = preset;
            self.live_bots.form.palette = palette;
        }
        self.live_bots.form.description = next_desc.clone();
        self.set_live_bot_form_inputs(
            next_name,
            next_handle,
            next_desc,
            self.live_bots.form.monogram_text.clone(),
            role.to_string(),
            window,
            cx,
        );
        cx.notify();
    }

    /// Opens the New Bot creation form pre-populated from a `bot_change` create proposal
    /// ("Edit first before creating"), initializing inputs even if `Page::Bots` has not rendered yet.
    pub(crate) fn open_live_bot_create_prefilled(
        &mut self,
        prefill: BotCreatePrefill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Page::Bots, window, cx);
        self.ensure_live_bots_loaded(cx);
        self.ensure_live_bots_inputs(window, cx);
        let default_agent = self.default_usable_bot_agent_id();
        let (draft, name, handle, description, monogram, role) =
            form_draft_from_prefill(&prefill, default_agent);
        self.live_bots.mode = LiveBotMode::Create;
        self.live_bots.narrow_detail_open = true;
        self.live_bots.action_error = None;
        self.live_bots.confirm_delete_bot = None;
        self.live_bots.confirm_move_home = None;
        self.live_bots.confirm_takeover_bot = None;
        self.live_bots.created_bot_proposal = None;
        self.live_bots.new_bot_ui = external::NewBotUiState {
            name_touched: !name.trim().is_empty(),
            description_touched: !description.trim().is_empty(),
            ..external::NewBotUiState::default()
        };
        self.live_bots.form = draft;
        self.set_live_bot_form_inputs(name, handle, description, monogram, role, window, cx);
        self.ensure_live_bot_avatar_packs(cx);
        cx.notify();
    }

    /// Returns the active `bot_change` proposal if the New Bot form was opened via "Edit first".
    pub(crate) fn active_create_proposal(&self) -> Option<&BotCreateProposal> {
        (self.live_bots.mode == LiveBotMode::Create)
            .then_some(self.live_bots.form.proposal.as_ref())
            .flatten()
    }

    /// Consumes the settled proposal record after a pre-filled Bot creation succeeds,
    /// so `review_live` / main thread can confirm `bots.answerChange` with `createdBotId`.
    pub(crate) fn take_created_bot_proposal(&mut self) -> Option<BotProposalCreated> {
        self.live_bots.created_bot_proposal.take()
    }

    fn settle_created_bot_proposal(&mut self, settled: BotProposalCreated, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || settled.proposal.host_id.is_some() {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "settleCreateProposal",
            "sessionId": settled.proposal.session_id,
            "entryId": settled.proposal.entry_id,
            "createdBotId": settled.bot_id,
        });
        if let Some(token) = self.send_service("bots", id, payload, cx) {
            self.live_bots.proposal_settle_pending = Some(PendingSlot { token, id });
        }
    }

    pub(crate) fn open_live_bot_edit(
        &mut self,
        bot_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.live_bots.bots.iter().find(|b| b.id == bot_id).cloned() else {
            return;
        };
        self.ensure_live_bots_inputs(window, cx);
        let avatar_mode = if bot.avatar.kind == "monogram" {
            BotAvatarMode::Monogram
        } else {
            BotAvatarMode::Preset
        };
        let monogram_text = if bot.avatar.kind == "monogram" {
            bot.avatar.text.clone().unwrap_or_default()
        } else {
            String::new()
        };
        let computer_grant_level = bot
            .computer_grant_level
            .as_deref()
            .and_then(BotLevel::try_from_wire);
        let baseline = EditBaseline {
            name: bot.name.clone(),
            handle: bot.handle.clone(),
            description: bot.description.clone(),
            avatar_mode,
            preset: bot.avatar.preset(),
            palette: bot.avatar.palette(),
            monogram_text: monogram_text.clone(),
            has_image_avatar: bot.avatar.is_image,
            agent_id: bot.agent_id.clone(),
            model: bot.model.clone(),
            effort: bot.effort.clone(),
            chat_level: bot.chat_level.clone(),
            role_markdown: bot.role_markdown.clone(),
            role_hash: bot.role_hash.clone(),
            computer_grant_level,
            project_grants: bot
                .project_grants
                .iter()
                .filter(|g| g.host_id.is_none())
                .map(|g| (g.path.clone(), g.level.clone()))
                .collect(),
            folder_grants: bot
                .folder_grants
                .iter()
                .filter(|g| g.host_id.is_none())
                .map(|g| (g.path.clone(), g.level.clone()))
                .collect(),
            remote_computer_grants: bot
                .computer_grants
                .iter()
                .filter_map(|g| g.host_id.clone().map(|h| (h, g.level.clone())))
                .collect(),
            remote_project_grants: bot
                .project_grants
                .iter()
                .filter_map(|g| {
                    g.host_id
                        .clone()
                        .map(|h| (h, g.path.clone(), g.level.clone()))
                })
                .collect(),
            remote_folder_grants: bot
                .folder_grants
                .iter()
                .filter_map(|g| {
                    g.host_id
                        .clone()
                        .map(|h| (h, g.path.clone(), g.level.clone()))
                })
                .collect(),
            ssh_grants: bot.ssh_grants.iter().map(|g| g.server_id.clone()).collect(),
            mcp_tool_grants: bot
                .mcp_tool_grants
                .iter()
                .map(|g| (g.server.clone(), g.tool.clone()))
                .collect(),
            limits: bot.limits.clone(),
            show_work_in_projects: bot.show_work_in_projects,
            sync_mode: bot.sync_mode.clone(),
        };
        let project_grants = bot
            .project_grants
            .iter()
            .filter(|g| g.host_id.is_none())
            .map(|g| {
                (
                    g.path.clone(),
                    BotLevel::try_from_wire(&g.level).unwrap_or(BotLevel::Read),
                )
            })
            .collect();
        let folder_grants = bot
            .folder_grants
            .iter()
            .filter(|g| g.host_id.is_none())
            .map(|g| {
                (
                    g.path.clone(),
                    g.name.clone(),
                    BotLevel::try_from_wire(&g.level).unwrap_or(BotLevel::Read),
                )
            })
            .collect();
        let remote_computer_grants = bot
            .computer_grants
            .iter()
            .filter_map(|g| {
                g.host_id.clone().map(|h| {
                    (
                        h,
                        g.host_name.clone(),
                        BotLevel::try_from_wire(&g.level).unwrap_or(BotLevel::Read),
                    )
                })
            })
            .collect();
        let remote_project_grants = bot
            .project_grants
            .iter()
            .filter_map(|g| {
                g.host_id.clone().map(|h| {
                    (
                        h,
                        g.host_name.clone(),
                        g.path.clone(),
                        g.name.clone(),
                        BotLevel::try_from_wire(&g.level).unwrap_or(BotLevel::Read),
                    )
                })
            })
            .collect();
        let remote_folder_grants = bot
            .folder_grants
            .iter()
            .filter_map(|g| {
                g.host_id.clone().map(|h| {
                    (
                        h,
                        g.host_name.clone(),
                        g.path.clone(),
                        g.name.clone(),
                        BotLevel::try_from_wire(&g.level).unwrap_or(BotLevel::Read),
                    )
                })
            })
            .collect();
        let ssh_grants = bot
            .ssh_grants
            .iter()
            .map(|g| (g.server_id.clone(), g.name.clone()))
            .collect();
        let mcp_tool_grants = bot
            .mcp_tool_grants
            .iter()
            .map(|g| (g.server.clone(), g.tool.clone()))
            .collect();
        self.live_bots.mode = LiveBotMode::Edit(bot.id.clone());
        self.live_bots.narrow_detail_open = true;
        self.live_bots.action_error = None;
        self.live_bots.confirm_delete_bot = None;
        self.live_bots.confirm_move_home = None;
        self.live_bots.new_bot_ui = external::NewBotUiState {
            name_touched: true,
            description_touched: true,
            ..external::NewBotUiState::default()
        };
        self.live_bots.form = BotFormDraft {
            draft_avatar: None,
            description: bot.description.clone(),
            avatar_mode,
            preset: bot.avatar.preset(),
            palette: bot.avatar.palette(),
            monogram_text: monogram_text.clone(),
            palette_open: false,
            palette_touched: false,
            handle_touched: true,
            agent_id: bot.agent_id.clone(),
            model: bot.model.clone(),
            effort: bot.effort.clone(),
            chat_level: bot.chat_level.as_deref().and_then(BotLevel::try_from_wire),
            chat_level_touched: false,
            computer_grant_level,
            project_grants,
            folder_grants,
            remote_computer_grants,
            remote_project_grants,
            remote_folder_grants,
            ssh_grants,
            mcp_tool_grants,
            limits: bot.limits,
            show_work_in_projects: bot.show_work_in_projects,
            sync_mode: bot.sync_mode,
            created_by: None,
            proposal: None,
            baseline: Some(baseline),
        };
        self.set_live_bot_form_inputs(
            bot.name,
            bot.handle,
            bot.description,
            monogram_text,
            bot.role_markdown,
            window,
            cx,
        );
        self.ensure_live_bot_avatar_packs(cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn set_live_bot_form_inputs(
        &self,
        name: String,
        handle: String,
        description: String,
        monogram: String,
        role: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(inp) = self.live_bots.name_input.clone() {
            inp.update(cx, |st, cx| st.set_value(name, window, cx));
        }
        if let Some(inp) = self.live_bots.handle_input.clone() {
            inp.update(cx, |st, cx| st.set_value(handle, window, cx));
        }
        if let Some(inp) = self.live_bots.description_input.clone() {
            inp.update(cx, |st, cx| st.set_value(description, window, cx));
        }
        if let Some(inp) = self.live_bots.monogram_input.clone() {
            inp.update(cx, |st, cx| st.set_value(monogram, window, cx));
        }
        if let Some(inp) = self.live_bots.folder_path_input.clone() {
            inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
        }
        if let Some(inp) = self.live_bots.role_input.clone() {
            inp.update(cx, |st, cx| st.set_value(role, window, cx));
        }
    }

    pub(crate) fn default_usable_bot_agent_id(&self) -> String {
        let Some(live) = self.live.as_ref() else {
            return String::new();
        };
        let usable = live.agents().iter().find(|a| {
            a.id != "fake-agent"
                && matches!(
                    a.state,
                    crate::host::live::Availability::Available
                        | crate::host::live::Availability::Unchecked
                )
        });
        usable.map(|a| a.id.clone()).unwrap_or_default()
    }

    pub(crate) fn submit_live_bot_form(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let name = self
            .live_bots
            .name_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let handle = self
            .live_bots
            .handle_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_ascii_lowercase())
            .unwrap_or_default();
        let role = self
            .live_bots
            .role_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        if let Some(desc_inp) = self.live_bots.description_input.as_ref() {
            self.live_bots.form.description = desc_inp
                .read(cx)
                .value()
                .trim()
                .chars()
                .take(MAX_DESCRIPTION_CHARS)
                .collect();
        }
        if let Some(mono_inp) = self.live_bots.monogram_input.as_ref() {
            self.live_bots.form.monogram_text = mono_inp.read(cx).value().trim().to_string();
        }

        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            self.live_bots.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        if !is_valid_bot_handle(&handle) {
            self.live_bots.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        if role.chars().count() > MAX_ROLE_CHARS {
            self.live_bots.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        let agent_id = self.live_bots.form.agent_id.trim().to_string();
        if agent_id.is_empty() || agent_id == "fake-agent" {
            self.live_bots.action_error = Some("agent_unavailable".into());
            cx.notify();
            return;
        }

        let id = self.active;

        match self.live_bots.mode.clone() {
            LiveBotMode::Create => {
                let mut grants_json: Vec<Value> = self
                    .live_bots
                    .form
                    .project_grants
                    .iter()
                    .map(|(path, level)| json!({ "path": path, "level": level.as_wire() }))
                    .collect();
                for (host_id, host_name, path, proj_name, level) in
                    &self.live_bots.form.remote_project_grants
                {
                    grants_json.push(json!({
                        "hostId": host_id,
                        "hostName": host_name,
                        "path": path,
                        "name": proj_name,
                        "level": level.as_wire(),
                    }));
                }
                let mut folders_json: Vec<Value> = self
                    .live_bots
                    .form
                    .folder_grants
                    .iter()
                    .map(|(path, _, level)| json!({ "path": path, "level": level.as_wire() }))
                    .collect();
                for (host_id, host_name, path, fld_name, level) in
                    &self.live_bots.form.remote_folder_grants
                {
                    folders_json.push(json!({
                        "hostId": host_id,
                        "hostName": host_name,
                        "path": path,
                        "name": fld_name,
                        "level": level.as_wire(),
                    }));
                }
                let mut computers_json: Vec<Value> = self
                    .live_bots
                    .form
                    .remote_computer_grants
                    .iter()
                    .map(|(host_id, host_name, level)| {
                        json!({
                            "hostId": host_id,
                            "hostName": host_name,
                            "level": level.as_wire(),
                        })
                    })
                    .collect();
                if let Some(comp) = self.live_bots.form.computer_grant_level {
                    computers_json.push(json!({ "hostId": null, "level": comp.as_wire() }));
                }
                let ssh_json: Vec<Value> = self
                    .live_bots
                    .form
                    .ssh_grants
                    .iter()
                    .map(|(server_id, srv_name)| {
                        json!({ "serverId": server_id, "name": srv_name, "level": "exec" })
                    })
                    .collect();
                let mcp_json: Vec<Value> = self
                    .live_bots
                    .form
                    .mcp_tool_grants
                    .iter()
                    .map(|(server, tool)| json!({ "server": server, "tool": tool }))
                    .collect();
                let mut map = serde_json::Map::new();
                map.insert("action".into(), json!("create"));
                map.insert("name".into(), json!(name));
                map.insert("handle".into(), json!(handle));
                let effective_desc: String = if !self.live_bots.form.description.is_empty() {
                    self.live_bots.form.description.clone()
                } else if !self.live_bots.new_bot_ui.description_touched {
                    external::role_summary(&role)
                        .chars()
                        .take(MAX_DESCRIPTION_CHARS)
                        .collect()
                } else {
                    String::new()
                };
                if !effective_desc.is_empty() {
                    map.insert("description".into(), json!(effective_desc));
                }
                map.insert(
                    "palette".into(),
                    json!(palette_as_wire(self.live_bots.form.palette)),
                );
                match self.live_bots.form.avatar_mode {
                    BotAvatarMode::Preset => {
                        map.insert("avatarKind".into(), json!("preset"));
                        map.insert("preset".into(), json!(self.live_bots.form.preset.as_wire()));
                    }
                    BotAvatarMode::Monogram => {
                        let mono: String = self
                            .live_bots
                            .form
                            .monogram_text
                            .trim()
                            .chars()
                            .take(2)
                            .collect();
                        let mono = if mono.is_empty() {
                            name.chars()
                                .next()
                                .map(|c| c.to_uppercase().to_string())
                                .unwrap_or_else(|| "B".to_string())
                        } else {
                            mono
                        };
                        map.insert("avatarKind".into(), json!("monogram"));
                        map.insert("monogramText".into(), json!(mono));
                    }
                }
                map.insert("agentId".into(), json!(agent_id));
                if let Some(model) = &self.live_bots.form.model {
                    map.insert("model".into(), json!(model));
                }
                if let Some(effort) = &self.live_bots.form.effort {
                    map.insert("effort".into(), json!(effort));
                }
                map.insert("roleMarkdown".into(), json!(role));
                map.insert(
                    "chatLevel".into(),
                    json!(self.live_bots.form.chat_level.map(BotLevel::as_wire)),
                );
                map.insert("projectGrants".into(), Value::Array(grants_json));
                if !computers_json.is_empty() {
                    map.insert("computerGrants".into(), Value::Array(computers_json));
                }
                if !folders_json.is_empty() {
                    map.insert("folderGrants".into(), Value::Array(folders_json));
                }
                if !ssh_json.is_empty() {
                    map.insert("sshGrants".into(), Value::Array(ssh_json));
                }
                if !mcp_json.is_empty() {
                    map.insert("mcpToolGrants".into(), Value::Array(mcp_json));
                }
                if self.live_bots.form.limits != LiveBotLimits::default() {
                    map.insert("limits".into(), self.live_bots.form.limits.to_wire_json());
                }
                map.insert(
                    "showWorkInProjects".into(),
                    json!(self.live_bots.form.show_work_in_projects),
                );
                map.insert("syncMode".into(), json!(self.live_bots.form.sync_mode));
                if self.live_bots.form.proposal.is_some()
                    && let Some(created_by) = &self.live_bots.form.created_by
                {
                    map.insert("createdBy".into(), created_by.to_wire_json());
                }

                if let Some(token) = self.send_service("bots", id, Value::Object(map), cx) {
                    self.live_bots.action_error = None;
                    self.live_bots.mutation_pending = Some(MutationPending {
                        token,
                        id,
                        kind: MutationKind::Create,
                    });
                    cx.notify();
                }
            }
            LiveBotMode::Edit(bot_id) => {
                let Some(baseline) = self.live_bots.form.baseline.as_ref() else {
                    self.live_bots.action_error = Some("invalid_request".into());
                    cx.notify();
                    return;
                };
                match build_edit_payload(
                    &bot_id,
                    baseline,
                    &self.live_bots.form,
                    &name,
                    &handle,
                    &role,
                ) {
                    Ok(None) => {
                        self.live_bots.mode = LiveBotMode::Browse;
                        self.live_bots.action_error = None;
                        cx.notify();
                    }
                    Ok(Some(payload)) => {
                        if let Some(token) = self.send_service("bots", id, payload, cx) {
                            self.live_bots.action_error = None;
                            self.live_bots.mutation_pending = Some(MutationPending {
                                token,
                                id,
                                kind: MutationKind::Update(bot_id),
                            });
                            cx.notify();
                        }
                    }
                    Err(code) => {
                        self.live_bots.action_error = Some(code.into());
                        cx.notify();
                    }
                }
            }
            LiveBotMode::Browse | LiveBotMode::ConnectExternal(_) => {}
        }
    }

    /// Sends an immediate partial update for a Bot (used by inline Settings / Overview controls).
    pub(crate) fn patch_live_bot(
        &mut self,
        bot_id: String,
        mut patch: serde_json::Map<String, Value>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        patch.insert("action".into(), json!("update"));
        patch.insert("botId".into(), json!(bot_id));
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(patch), cx) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::QuickPatch(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn begin_delete_live_bot(&mut self, bot_id: String, cx: &mut Context<Self>) {
        self.live_bots.confirm_delete_bot = Some(DeleteBotConfirm {
            bot_id: bot_id.clone(),
            keep_sessions: true,
        });
        self.live_bots.kept_work = None;
        if self.live.is_some() && self.services_ready() {
            let id = self.active;
            if let Some(token) = self.send_service(
                "bots",
                id,
                json!({ "action": "keptWork", "botId": bot_id }),
                cx,
            ) {
                self.live_bots.kept_work_pending = Some(KeptWorkPending { token, id, bot_id });
            }
        }
        cx.notify();
    }

    /// Deletes a Bot ONLY after explicit confirmation matching upstream `DeleteBotDialog`.
    pub(crate) fn confirm_delete_live_bot(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let Some(confirm) = self.live_bots.confirm_delete_bot.clone() else {
            return;
        };
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "delete",
                "botId": confirm.bot_id,
                "keepSessions": confirm.keep_sessions,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::Delete(confirm.bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn toggle_live_bot_paused(
        &mut self,
        bot_id: String,
        paused: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "setPaused", "botId": bot_id, "paused": paused }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::SetPaused(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn start_live_bot_new_chat(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "newChat", "botId": bot_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::NewChat(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn begin_rename_live_bot_chat(
        &mut self,
        bot_id: String,
        chat_id: String,
        current_title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.renaming_chat = Some((bot_id, chat_id));
        self.live_bots.action_error = None;
        if let Some(inp) = self.live_bots.rename_chat_input.clone() {
            inp.update(cx, |st, cx| st.set_value(current_title, window, cx));
        }
        cx.notify();
    }

    pub(crate) fn submit_rename_live_bot_chat(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let Some((bot_id, chat_id)) = self.live_bots.renaming_chat.clone() else {
            return;
        };
        let title = self
            .live_bots
            .rename_chat_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if title.is_empty() || title.chars().count() > MAX_CHAT_TITLE_CHARS {
            self.live_bots.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "renameChat",
                "botId": bot_id,
                "chatId": chat_id,
                "title": title,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::RenameChat { bot_id, chat_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn archive_live_bot_chat(
        &mut self,
        bot_id: String,
        chat_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "archiveChat", "botId": bot_id, "chatId": chat_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::ArchiveChat { bot_id, chat_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn restore_live_bot_chat(
        &mut self,
        bot_id: String,
        chat_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "restoreChat", "botId": bot_id, "chatId": chat_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::RestoreChat { bot_id, chat_id },
            });
            cx.notify();
        }
    }

    /// Permanently deletes a chat ONLY after explicit confirmation (matching upstream `BotChatDeleteDialog`).
    pub(crate) fn confirm_delete_live_bot_chat(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let Some((bot_id, chat_id)) = self.live_bots.confirm_delete_chat.clone() else {
            return;
        };
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "deleteChat", "botId": bot_id, "chatId": chat_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::DeleteChat { bot_id, chat_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn set_default_live_bot_chat(
        &mut self,
        bot_id: String,
        chat_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "setDefaultChat", "botId": bot_id, "chatId": chat_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::SetDefaultChat { bot_id, chat_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn set_live_bot_chat_level(
        &mut self,
        bot_id: String,
        chat_id: String,
        level: BotLevel,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "setChatLevel",
                "botId": bot_id,
                "chatId": chat_id,
                "level": level.as_wire(),
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::SetChatLevel { bot_id, chat_id },
            });
            cx.notify();
        }
    }

    /// Sends a message to the currently selected Bot ONLY when explicitly triggered by the user.
    pub(crate) fn send_live_bot_chat(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let Some(bot) = self.live_bots.selected_bot().cloned() else {
            return;
        };
        if bot.paused {
            self.live_bots.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        let active_chat = bot.active_chat(self.live_bots.selected_chat_id.as_deref());
        if active_chat.is_some_and(|c| c.archived) {
            self.live_bots.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        let Some(expected_key) = self.live_bots.current_chat_draft_key() else {
            return;
        };
        if self.live_bots.draft_target.as_ref() != Some(&expected_key) {
            return;
        }
        let text = self
            .live_bots
            .chat_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let attachments = self
            .live_bots
            .chat_attachments
            .get(&expected_key)
            .cloned()
            .unwrap_or_default();
        if text.is_empty() && attachments.is_empty() {
            return;
        }
        if text.chars().count() > MAX_CHAT_CHARS {
            self.live_bots.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        let chat_id = active_chat.map(|c| c.id.clone());
        let is_empty_chat = active_chat.is_none_or(|c| c.session_id.is_none());
        let chat_key = chat_id
            .clone()
            .unwrap_or_else(|| DEFAULT_CHAT_DRAFT_KEY.to_string());
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("sendChat"));
        payload.insert("botId".into(), json!(bot.id));
        payload.insert("text".into(), json!(text));
        if !attachments.is_empty() {
            payload.insert(
                "attachments".into(),
                Value::Array(
                    attachments
                        .iter()
                        .map(BotChatAttachment::to_wire_json)
                        .collect(),
                ),
            );
        }
        if let Some(cid) = chat_id {
            payload.insert("chatId".into(), json!(cid));
        }
        if is_empty_chat {
            let mut start = serde_json::Map::new();
            if let Some(ag) = &self.live_bots.chat_start_agent {
                start.insert("agentId".into(), json!(ag));
            }
            if let Some(m) = &self.live_bots.chat_start_model {
                start.insert("model".into(), json!(m));
            }
            if let Some(e) = &self.live_bots.chat_start_effort {
                start.insert("effort".into(), json!(e));
            }
            if let Some(mode) = &self.live_bots.chat_start_mode {
                start.insert("mode".into(), json!(mode));
            }
            if !start.is_empty() {
                payload.insert("start".into(), Value::Object(start));
            }
            if self.live_bots.prepared_bot_id.as_deref() == Some(bot.id.as_str())
                && let Some(prep_id) = self.live_bots.prepared_id.take()
            {
                payload.insert("preparedId".into(), json!(prep_id));
            }
        }
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::SendChat {
                    bot_id: bot.id,
                    chat_key,
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn cancel_live_bot_chat(
        &mut self,
        bot_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "cancelChat",
                "botId": bot_id,
                "sessionId": session_id,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::CancelChat { bot_id, session_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn respond_live_bot_permission(
        &mut self,
        bot_id: String,
        session_id: String,
        request_id: String,
        option_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "respondPermission",
                "botId": bot_id,
                "sessionId": session_id,
                "requestId": request_id,
                "optionId": option_id,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::RespondPermission { bot_id, session_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn answer_live_bot_delivery(
        &mut self,
        bot_id: String,
        request_id: String,
        delivery_action: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "deliveryAction",
                "botId": bot_id,
                "requestId": request_id,
                "deliveryAction": delivery_action,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::DeliveryAction { bot_id, request_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn answer_live_bot_change(
        &mut self,
        bot_id: String,
        session_id: String,
        entry_id: String,
        decision: &'static str,
        keep_sessions: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("answerBotChange"));
        payload.insert("botId".into(), json!(bot_id));
        payload.insert("sessionId".into(), json!(session_id));
        payload.insert("entryId".into(), json!(entry_id));
        payload.insert("decision".into(), json!(decision));
        if let Some(keep) = keep_sessions {
            payload.insert("keepSessions".into(), json!(keep));
        }
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::AnswerBotChange { bot_id, session_id },
            });
            cx.notify();
        }
    }

    pub(crate) fn edit_live_bot_change_proposal(
        &mut self,
        bot_id: String,
        session_id: String,
        entry_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.edit_create_pending.is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "editBotCreateProposal",
                "botId": bot_id,
                "sessionId": session_id,
                "entryId": entry_id,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.edit_create_pending = Some(PendingSlot { token, id });
            cx.notify();
        }
    }

    pub(crate) fn copy_live_bot_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notice(self.theme.tr("Copied.", "已复制。"), cx);
    }

    pub(crate) fn pick_live_bot_chat_attachments(&mut self, folders: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some(
                self.theme
                    .tr(
                        if folders {
                            "Attach folders"
                        } else {
                            "Attach files"
                        },
                        if folders {
                            "添加文件夹附件"
                        } else {
                            "添加文件附件"
                        },
                    )
                    .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = dialog.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.attach_live_bot_chat_paths(paths, cx);
            });
        })
        .detach();
    }

    pub(crate) fn attach_live_bot_chat_paths(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let Some(key) = self.live_bots.current_chat_draft_key() else {
            return;
        };
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let classified = background
                .spawn(async move {
                    let mut out = Vec::new();
                    for path in paths.into_iter().take(MAX_CHAT_ATTACHMENTS) {
                        let Ok(meta) = std::fs::metadata(&path) else {
                            continue;
                        };
                        let kind = if meta.is_dir() {
                            BotChatAttachmentKind::Folder
                        } else if meta.is_file() {
                            BotChatAttachmentKind::File
                        } else {
                            continue;
                        };
                        let name = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(str::to_owned)
                            .unwrap_or_else(|| path.to_string_lossy().into_owned());
                        out.push((kind, name, path.to_string_lossy().into_owned()));
                    }
                    out
                })
                .await;
            if classified.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                let mut overflow = false;
                for (kind, name, path_str) in classified {
                    let already_len = this
                        .live_bots
                        .chat_attachments
                        .get(&key)
                        .map_or(0, Vec::len);
                    if already_len >= MAX_CHAT_ATTACHMENTS {
                        overflow = true;
                        break;
                    }
                    let dup = this
                        .live_bots
                        .chat_attachments
                        .get(&key)
                        .is_some_and(|list| {
                            list.iter()
                                .any(|a| a.path.as_deref() == Some(path_str.as_str()))
                        });
                    if dup {
                        continue;
                    }
                    let id = this.live_bots.next_chat_item_id();
                    this.live_bots
                        .chat_attachments
                        .entry(key.clone())
                        .or_default()
                        .push(BotChatAttachment {
                            id,
                            kind,
                            name,
                            path: Some(path_str),
                            mime_type: None,
                            data_base64: None,
                        });
                }
                if overflow {
                    this.notice(
                        this.theme.tr(
                            "Attach up to 8 items per message.",
                            "每条消息最多添加 8 个附件。",
                        ),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn paste_live_bot_chat_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.live_bots.current_chat_draft_key() else {
            return;
        };
        let Some(item) = cx.read_from_clipboard() else {
            self.notice(
                self.theme.tr(
                    "Clipboard does not contain an image or file.",
                    "剪贴板中没有可粘贴的图片或文件。",
                ),
                cx,
            );
            return;
        };
        let mut paths = Vec::new();
        let mut images = Vec::new();
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(ext) => {
                    paths.extend(ext.paths().iter().cloned());
                }
                ClipboardEntry::Image(img) => {
                    images.push(img.clone());
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if !paths.is_empty() {
            self.attach_live_bot_chat_paths(paths, cx);
            return;
        }
        if images.is_empty() {
            self.notice(
                self.theme.tr(
                    "Clipboard does not contain an image or file.",
                    "剪贴板中没有可粘贴的图片或文件。",
                ),
                cx,
            );
            return;
        }
        let background = cx.background_executor().clone();
        let zh = self.theme.zh;
        let existing_count = self
            .live_bots
            .chat_attachments
            .get(&key)
            .map_or(0, Vec::len);
        cx.spawn(async move |this, cx| {
            let encoded = background
                .spawn(async move {
                    let mut out = Vec::new();
                    for (idx, img) in images.into_iter().take(MAX_CHAT_ATTACHMENTS).enumerate() {
                        if let Some((mime, ext, bytes)) = decode_bot_clipboard_image(img) {
                            let number = existing_count + idx + 1;
                            let name = if zh {
                                format!("图片-{number}.{ext}")
                            } else {
                                format!("image-{number}.{ext}")
                            };
                            let b64 = encode_base64(&bytes);
                            out.push((name, mime.to_string(), b64));
                        }
                    }
                    out
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if encoded.is_empty() {
                    this.notice(
                        this.theme.tr(
                            "Image is unsupported or exceeds the 3.75 MiB limit.",
                            "图片格式不支持或超过 3.75 MiB 限制。",
                        ),
                        cx,
                    );
                    return;
                }
                for (name, mime, b64) in encoded {
                    let already_len = this
                        .live_bots
                        .chat_attachments
                        .get(&key)
                        .map_or(0, Vec::len);
                    if already_len >= MAX_CHAT_ATTACHMENTS {
                        break;
                    }
                    let id = this.live_bots.next_chat_item_id();
                    this.live_bots
                        .chat_attachments
                        .entry(key.clone())
                        .or_default()
                        .push(BotChatAttachment {
                            id,
                            kind: BotChatAttachmentKind::Picture,
                            name,
                            path: None,
                            mime_type: Some(mime),
                            data_base64: Some(b64),
                        });
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn remove_live_bot_chat_attachment(&mut self, att_id: u64, cx: &mut Context<Self>) {
        let Some(key) = self.live_bots.current_chat_draft_key() else {
            return;
        };
        if let Some(list) = self.live_bots.chat_attachments.get_mut(&key) {
            list.retain(|a| a.id != att_id);
            if list.is_empty() {
                self.live_bots.chat_attachments.remove(&key);
            }
            cx.notify();
        }
    }

    pub(crate) fn stash_current_live_bot_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.live_bots.current_chat_draft_key() else {
            return;
        };
        let text = self
            .live_bots
            .chat_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let attachments = self
            .live_bots
            .chat_attachments
            .remove(&key)
            .unwrap_or_default();
        if !self
            .live_bots
            .stash_draft_for(key.clone(), text, attachments)
        {
            return;
        }
        self.live_bots.chat_drafts.remove(&key);
        if let Some(inp) = self.live_bots.chat_input.clone() {
            self.live_bots.syncing_chat_input = true;
            inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
            self.live_bots.syncing_chat_input = false;
        }
        self.live_bots.chat_stash_open = true;
        cx.notify();
    }

    pub(crate) fn restore_live_bot_stash(
        &mut self,
        stash_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.live_bots.current_chat_draft_key() else {
            return;
        };
        let cur_text = self
            .live_bots
            .chat_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let cur_attachments = self
            .live_bots
            .chat_attachments
            .remove(&key)
            .unwrap_or_default();
        let Some(restored) =
            self.live_bots
                .restore_stash_for(&key, stash_id, cur_text, cur_attachments)
        else {
            return;
        };
        self.live_bots
            .save_chat_draft(key.clone(), restored.text.clone());
        if !restored.attachments.is_empty() {
            self.live_bots
                .chat_attachments
                .insert(key, restored.attachments);
        }
        if let Some(inp) = self.live_bots.chat_input.clone() {
            self.live_bots.syncing_chat_input = true;
            inp.update(cx, |st, cx| st.set_value(restored.text, window, cx));
            self.live_bots.syncing_chat_input = false;
        }
        cx.notify();
    }

    pub(crate) fn remove_live_bot_stash(&mut self, stash_id: u64, cx: &mut Context<Self>) {
        let Some(key) = self.live_bots.current_chat_draft_key() else {
            return;
        };
        if let Some(list) = self.live_bots.chat_stashes.get_mut(&key) {
            list.retain(|item| item.id != stash_id);
            if list.is_empty() {
                self.live_bots.chat_stashes.remove(&key);
                self.live_bots.chat_stash_open = false;
            }
            cx.notify();
        }
    }

    pub(crate) fn clear_live_bot_stashes(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.live_bots.current_chat_draft_key() else {
            return;
        };
        if self.live_bots.chat_stashes.remove(&key).is_some() {
            self.live_bots.chat_stash_open = false;
            cx.notify();
        }
    }

    pub(crate) fn ensure_auto_prepared_live_bot_chat(
        &mut self,
        bot_id: String,
        chat_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.is_live_bot_home_offline()
            || self.live_bots.prepare_pending.is_some()
        {
            return;
        }
        let Some(bot) = self.live_bots.bots.iter().find(|b| b.id == bot_id) else {
            return;
        };
        if bot.paused || bot.is_external() || bot.relocated_to.is_some() {
            return;
        }
        let key = format!(
            "{}|{}|{}|{}|{}|{}",
            bot_id,
            chat_id.as_deref().unwrap_or(""),
            self.live_bots
                .chat_start_agent
                .as_deref()
                .unwrap_or(&bot.agent_id),
            self.live_bots
                .chat_start_model
                .as_deref()
                .or(bot.model.as_deref())
                .unwrap_or(""),
            self.live_bots
                .chat_start_effort
                .as_deref()
                .or(bot.effort.as_deref())
                .unwrap_or(""),
            self.live_bots.chat_start_mode.as_deref().unwrap_or(""),
        );
        if self.live_bots.auto_prepared_key.as_deref() == Some(key.as_str()) {
            return;
        }
        self.live_bots.auto_prepared_key = Some(key);
        let replace = self.live_bots.prepared_bot_id.as_deref() == Some(bot_id.as_str())
            && self.live_bots.prepared_id.is_some();
        self.prepare_live_bot_blank_chat(bot_id, chat_id, replace, cx);
    }

    /// Cancels a work item directly (matches upstream `bot-panel.tsx`, no extra GPUI confirmation).
    pub(crate) fn cancel_live_bot_request(
        &mut self,
        bot_id: String,
        request_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "cancelRequest",
                "botId": bot_id,
                "requestId": request_id,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::CancelRequest(request_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn confirm_live_bot_grant_hold(
        &mut self,
        bot_id: String,
        hold_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "grantConfirm",
                "botId": bot_id,
                "holdId": hold_id,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::GrantConfirm(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn load_more_live_bot_chats(
        &mut self,
        bot_id: String,
        archived: bool,
        before: PageCursor,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.chats_page_pending.is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "listChats",
                "botId": bot_id,
                "archived": archived,
                "before": before,
                "limit": 50,
            }),
            cx,
        ) {
            self.live_bots.chats_page_pending = Some(ChatsPagePending {
                token,
                id,
                bot_id,
                archived,
                from: Some(before),
                locate_chat_id: None,
            });
            cx.notify();
        }
    }

    pub(crate) fn load_more_live_bot_requests(
        &mut self,
        bot_id: String,
        before: PageCursor,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.requests_page_pending.is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "listRequests",
                "botId": bot_id,
                "before": before,
                "limit": 50,
            }),
            cx,
        ) {
            self.live_bots.requests_page_pending = Some(RequestsPagePending { token, id, bot_id });
            cx.notify();
        }
    }

    pub(crate) fn reveal_live_bot_workspace(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "revealWorkspace", "botId": bot_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::RevealWorkspace(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn apply_live_bot_pack_avatar(
        &mut self,
        bot_id: String,
        pack_id: String,
        avatar_id: String,
        palette: Option<BotPalette>,
        cx: &mut Context<Self>,
    ) {
        let source_host_id = self
            .live_bots
            .avatar_packs
            .iter()
            .find(|p| p.id == pack_id)
            .and_then(|p| p.source_host_id.clone());
        self.apply_live_bot_pack_avatar_from_host(
            bot_id,
            pack_id,
            avatar_id,
            palette,
            source_host_id,
            cx,
        );
    }

    pub(crate) fn apply_live_bot_pack_avatar_from_host(
        &mut self,
        bot_id: String,
        pack_id: String,
        avatar_id: String,
        palette: Option<BotPalette>,
        source_host_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("applyPackAvatar"));
        payload.insert("botId".into(), json!(bot_id));
        payload.insert("packId".into(), json!(pack_id));
        payload.insert("avatarId".into(), json!(avatar_id));
        if let Some(pal) = palette {
            payload.insert("palette".into(), json!(palette_as_wire(pal)));
        }
        payload.insert("sourceHostId".into(), json!(source_host_id));
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::ApplyPackAvatar(bot_id),
            });
            cx.notify();
        }
    }

    /// Opens native file picker for an image, loads a bounded preview on a background thread,
    /// and presents the interactive drag-and-zoom crop dialog before uploading.
    pub(crate) fn pick_live_bot_avatar_file(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = dialog.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let open_path = path.clone();
            let bot_id_open = bot_id.clone();
            let opened = this
                .update(cx, |app, cx| {
                    if app.live.is_none() || !app.services_ready() {
                        return false;
                    }
                    app.live_bots.avatar.crop_modal = Some(if bot_id_open.is_empty() {
                        if app.live_bots.mode != LiveBotMode::Create {
                            return false;
                        }
                        AvatarCropModalState::open_draft(open_path)
                    } else {
                        AvatarCropModalState::open(bot_id_open, open_path)
                    });
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !opened {
                return;
            }
            let preview_path = path.clone();
            let loaded = cx
                .background_executor()
                .spawn(async move { load_crop_preview_image(&preview_path) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(modal) = app.live_bots.avatar.crop_modal.as_mut()
                    && modal.bot_id == bot_id
                    && modal.path == path
                {
                    modal.apply_loaded_preview(loaded);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Unified Bot avatar renderer with live 5-state expressions (including 1.8s `Done` flourish),
    /// SVG/raster/tinted pack decoding, crop framing, and corner status indicator.
    pub(crate) fn render_live_bot_avatar(&self, bot: &LiveBot, size_px: f32) -> Div {
        self.live_bot_avatar_tile(bot, size_px, true)
    }

    /// Quiet variant of `render_live_bot_avatar` (no corner status dot, for sidebar/compact rows).
    pub(crate) fn render_live_bot_avatar_quiet(&self, bot: &LiveBot, size_px: f32) -> Div {
        self.live_bot_avatar_tile(bot, size_px, false)
    }

    fn live_bot_avatar_tile(&self, bot: &LiveBot, size_px: f32, show_status: bool) -> Div {
        if let Some(ext) = bot.external.as_ref()
            && let Some(provider) = ext.provider()
            && external::shows_external_mark(provider, &bot.avatar)
        {
            return external::render_external_face(
                provider,
                ext.color(),
                bot.external_away(),
                size_px,
                self.theme,
            );
        }
        let allow_preview = self.live_bots.selected_bot_id.as_deref() == Some(bot.id.as_str());
        let expr = self.live_bots.bot_expression_state(bot, allow_preview);
        let raster = self
            .live_bots
            .avatar_image_for_state(bot, expr, self.theme.dark);
        render_bot_avatar_with_state(
            &bot.avatar,
            &bot.name,
            raster,
            expr,
            show_status,
            size_px,
            self.theme,
        )
    }

    /// Renders the active drag-and-zoom Bot avatar crop modal overlay when open.
    pub(crate) fn render_live_bot_avatar_crop_modal(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        render_avatar_crop_modal(self, self.theme, cx)
    }

    /// Immediately dispatches a `readAvatar` fetch for `(bot_id, state)` if not cached or in flight.
    pub(crate) fn ensure_live_bot_avatar_state_loaded(
        &mut self,
        bot_id: &str,
        state: BotAvatarExpressionState,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(bot) = self.live_bots.bots.iter().find(|b| b.id == bot_id) else {
            return;
        };
        let Some(plan) = self.live_bots.avatar.plan_read(
            AvatarReadTarget {
                bot_id: &bot.id,
                avatar: &bot.avatar,
                mode: bot.avatar.mode.as_deref(),
                state,
                resolved_file: None,
                crop: bot.avatar.crop,
            },
            self.theme,
        ) else {
            return;
        };
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, plan.payload.clone(), cx) {
            self.live_bots.avatar.track_read(token, id, plan);
        }
    }

    fn schedule_live_bot_expression_refresh(&self, cx: &mut Context<Self>) {
        let Some(delay_ms) = self
            .live_bots
            .avatar
            .expressions
            .next_done_expiry_ms(now_unix_ms())
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms.saturating_add(25)))
                .await;
            let _ = this.update(cx, |_, cx| {
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens native directory picker to add an extra local folder grant (validated via host `bots.checkFolder`).
    pub(crate) fn pick_live_bot_extra_folder(
        &mut self,
        for_bot_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = dialog.await else {
                return;
            };
            let Some(path_str) = paths
                .into_iter()
                .next()
                .and_then(|p| p.to_str().map(str::to_owned))
            else {
                return;
            };
            let _ = this.update(cx, |app, cx| {
                if app.live.is_none() || !app.services_ready() || app.live_bots.is_mutating() {
                    return;
                }
                if let Some(bot_id) = for_bot_id {
                    let mut patch = serde_json::Map::new();
                    patch.insert(
                        "grantChanges".into(),
                        json!({
                            "setFolders": [{ "path": path_str, "level": "read" }]
                        }),
                    );
                    app.patch_live_bot(bot_id, patch, cx);
                } else {
                    let id = app.active;
                    if let Some(token) = app.send_service(
                        "bots",
                        id,
                        json!({ "action": "checkFolder", "path": path_str }),
                        cx,
                    ) {
                        app.live_bots.action_error = None;
                        app.live_bots.mutation_pending = Some(MutationPending {
                            token,
                            id,
                            kind: MutationKind::CheckFolderForForm {
                                host_id: None,
                                host_name: String::new(),
                            },
                        });
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn submit_live_bot_folder_path(
        &mut self,
        for_bot_id: Option<String>,
        host_id: Option<String>,
        host_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let path_str = self
            .live_bots
            .folder_path_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if path_str.is_empty() {
            return;
        }
        if let Some(inp) = self.live_bots.folder_path_input.clone() {
            inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
        }
        if let Some(bot_id) = for_bot_id {
            let mut folder_obj = serde_json::Map::new();
            folder_obj.insert("path".into(), json!(path_str));
            folder_obj.insert("level".into(), json!("read"));
            if let Some(hid) = host_id {
                folder_obj.insert("hostId".into(), json!(hid));
                if !host_name.is_empty() {
                    folder_obj.insert("hostName".into(), json!(host_name));
                }
            }
            let mut patch = serde_json::Map::new();
            patch.insert(
                "grantChanges".into(),
                json!({ "setFolders": [Value::Object(folder_obj)] }),
            );
            self.patch_live_bot(bot_id, patch, cx);
        } else {
            let id = self.active;
            let mut payload = serde_json::Map::new();
            payload.insert("action".into(), json!("checkFolder"));
            payload.insert("path".into(), json!(path_str));
            if let Some(hid) = host_id.as_ref() {
                payload.insert("hostId".into(), json!(hid));
            }
            if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
                self.live_bots.action_error = None;
                self.live_bots.mutation_pending = Some(MutationPending {
                    token,
                    id,
                    kind: MutationKind::CheckFolderForForm { host_id, host_name },
                });
                cx.notify();
            }
        }
    }

    pub(crate) fn submit_live_bot_mcp_grant(
        &mut self,
        for_bot_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let server = self
            .live_bots
            .mcp_server_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let tool = self
            .live_bots
            .mcp_tool_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let valid_ident = |s: &str, max: usize| {
            !s.is_empty()
                && s.len() <= max
                && !s.chars().any(|c| {
                    c.is_whitespace() || c.is_control() || matches!(c, '*' | '?' | ',' | ';')
                })
        };
        if !valid_ident(&server, 128) || !valid_ident(&tool, 256) {
            self.live_bots.action_error = Some("invalid_request".into());
            cx.notify();
            return;
        }
        if let Some(inp) = self.live_bots.mcp_tool_input.clone() {
            inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
        }
        if let Some(bot_id) = for_bot_id {
            let mut patch = serde_json::Map::new();
            patch.insert(
                "grantChanges".into(),
                json!({ "setMcpTools": [{ "server": server, "tool": tool }] }),
            );
            self.patch_live_bot(bot_id, patch, cx);
        } else {
            if !self
                .live_bots
                .form
                .mcp_tool_grants
                .iter()
                .any(|(s, t)| s == &server && t == &tool)
            {
                self.live_bots.form.mcp_tool_grants.push((server, tool));
            }
            self.live_bots.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn begin_move_home_live_bot(
        &mut self,
        bot_id: String,
        host_id: String,
        host_name: String,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.confirm_move_home = Some(MoveHomeConfirm {
            bot_id,
            host_id,
            host_name,
        });
        cx.notify();
    }

    pub(crate) fn confirm_move_home_live_bot(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let Some(confirm) = self.live_bots.confirm_move_home.clone() else {
            return;
        };
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "moveHome",
                "botId": confirm.bot_id,
                "hostId": confirm.host_id,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::MoveHome {
                    bot_id: confirm.bot_id,
                    host_name: confirm.host_name,
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn reset_live_bot_main_chat(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "resetMain", "botId": bot_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::ResetMain(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn prepare_live_bot_blank_chat(
        &mut self,
        bot_id: String,
        chat_id: Option<String>,
        replace: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.prepare_pending.is_some()
        {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("prepareChat"));
        payload.insert("botId".into(), json!(bot_id));
        if let Some(cid) = chat_id {
            payload.insert("chatId".into(), json!(cid));
        }
        if replace {
            payload.insert("replace".into(), json!(true));
        }
        let mut start = serde_json::Map::new();
        if let Some(ag) = &self.live_bots.chat_start_agent {
            start.insert("agentId".into(), json!(ag));
        }
        if let Some(m) = &self.live_bots.chat_start_model {
            start.insert("model".into(), json!(m));
        }
        if let Some(e) = &self.live_bots.chat_start_effort {
            start.insert("effort".into(), json!(e));
        }
        if let Some(mode) = &self.live_bots.chat_start_mode {
            start.insert("mode".into(), json!(mode));
        }
        if !start.is_empty() {
            payload.insert("start".into(), Value::Object(start));
        }
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.prepare_pending = Some(PreparePending { token, id, bot_id });
            cx.notify();
        }
    }

    pub(crate) fn discard_live_bot_prepared(&mut self, cx: &mut Context<Self>) {
        let Some(bot_id) = self.live_bots.prepared_bot_id.take() else {
            self.live_bots.prepared_id = None;
            self.live_bots.prepared_commands.clear();
            self.live_bots.auto_prepared_key = None;
            return;
        };
        let prepared_id = self.live_bots.prepared_id.take();
        self.live_bots.prepared_commands.clear();
        self.live_bots.auto_prepared_key = None;
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("discardPrepared"));
        payload.insert("botId".into(), json!(bot_id));
        if let Some(pid) = prepared_id {
            payload.insert("preparedId".into(), json!(pid));
        }
        let _ = self.send_service("bots", self.active, Value::Object(payload), cx);
    }

    pub(crate) fn refresh_live_bot_commands(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.commands_pending.is_some()
        {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("listCommands"));
        payload.insert("botId".into(), json!(bot_id));
        if let Some(ag) = &self.live_bots.chat_start_agent {
            payload.insert("agentId".into(), json!(ag));
        }
        if let Some(m) = &self.live_bots.chat_start_model {
            payload.insert("model".into(), json!(m));
        }
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.commands_pending = Some(CommandsPending { token, id, bot_id });
            cx.notify();
        }
    }

    pub(crate) fn submit_live_bot_dispatch(
        &mut self,
        bot_id: String,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let Some(project_path) = self.live_bots.dispatch_project_path.clone() else {
            self.live_bots.action_error = Some("project_unavailable".into());
            cx.notify();
            return;
        };
        let title = self
            .live_bots
            .dispatch_title_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let prompt = self
            .live_bots
            .dispatch_prompt_input
            .as_ref()
            .map(|e| e.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if title.is_empty() || prompt.is_empty() {
            self.live_bots.action_error = Some("empty_text".into());
            cx.notify();
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("dispatch"));
        payload.insert("botId".into(), json!(bot_id));
        payload.insert(
            "targetHostId".into(),
            json!(self.live_bots.dispatch_target_host),
        );
        payload.insert("projectPath".into(), json!(project_path));
        payload.insert("title".into(), json!(title));
        payload.insert("prompt".into(), json!(prompt));
        if let Some(ag) = &self.live_bots.dispatch_agent_id {
            payload.insert("agentId".into(), json!(ag));
        }
        if let Some(model) = &self.live_bots.dispatch_model {
            payload.insert("model".into(), json!(model));
        }
        if self.live_bots.dispatch_worktree {
            payload.insert("worktree".into(), json!(true));
        }
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::Dispatch(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn dismiss_idle_live_bots(&mut self, bot_ids: Vec<String>, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.is_mutating()
            || bot_ids.is_empty()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "dismissIdle", "botIds": bot_ids }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::DismissIdle(bot_ids),
            });
            cx.notify();
        }
    }

    pub(crate) fn start_idle_bots_batch_delete(
        &mut self,
        delete_ids: Vec<String>,
        keep_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.is_mutating()
            || delete_ids.is_empty()
        {
            return;
        }
        let mut iter = delete_ids.into_iter();
        let Some(first) = iter.next() else {
            return;
        };
        self.live_bots.idle_delete_queue = iter.collect();
        self.live_bots.idle_dismiss_after_delete = keep_ids;
        self.live_bots.idle_review_open = false;
        self.live_bots.idle_review_selected.clear();
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "delete",
                "botId": first,
                "keepSessions": true,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::Delete(first),
            });
            cx.notify();
        }
    }

    fn continue_idle_bots_batch_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(next_id) = self.live_bots.idle_delete_queue.first().cloned() {
            self.live_bots.idle_delete_queue.remove(0);
            let id = self.active;
            if let Some(token) = self.send_service(
                "bots",
                id,
                json!({
                    "action": "delete",
                    "botId": next_id,
                    "keepSessions": true,
                }),
                cx,
            ) {
                self.live_bots.mutation_pending = Some(MutationPending {
                    token,
                    id,
                    kind: MutationKind::Delete(next_id),
                });
                return;
            }
        }
        let keep_ids = std::mem::take(&mut self.live_bots.idle_dismiss_after_delete);
        if !keep_ids.is_empty() {
            self.dismiss_idle_live_bots(keep_ids, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn answer_live_bot_grant_ask(
        &mut self,
        bot_id: String,
        session_id: String,
        entry_id: String,
        kind: String,
        decision: &'static str,
        level: Option<String>,
        register_project: bool,
        unregister_project: bool,
        cx: &mut Context<Self>,
    ) {
        self.answer_live_bot_grant_ask_with_mode(
            bot_id,
            session_id,
            entry_id,
            kind,
            decision,
            level,
            register_project,
            unregister_project,
            None,
            &[],
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn answer_live_bot_grant_ask_with_mode(
        &mut self,
        bot_id: String,
        session_id: String,
        entry_id: String,
        kind: String,
        decision: &'static str,
        level: Option<String>,
        register_project: bool,
        unregister_project: bool,
        project_mode: Option<&'static str>,
        project_indices: &[usize],
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("answerGrantAsk"));
        payload.insert("botId".into(), json!(bot_id));
        payload.insert("sessionId".into(), json!(session_id));
        payload.insert("entryId".into(), json!(entry_id));
        payload.insert("kind".into(), json!(kind));
        payload.insert("decision".into(), json!(decision));
        if let Some(lvl) = level {
            payload.insert("level".into(), json!(lvl));
        }
        if register_project {
            payload.insert("registerProject".into(), json!(true));
        }
        if unregister_project {
            payload.insert("unregisterProject".into(), json!(true));
        }
        if let Some(mode) = project_mode {
            payload.insert("projectMode".into(), json!(mode));
            if mode == "selected_projects" {
                payload.insert("projectIndices".into(), json!(project_indices));
            }
        }
        let id = self.active;
        if let Some(token) = self.send_service("bots", id, Value::Object(payload), cx) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::AnswerGrantAsk(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn export_live_bot(&mut self, bot_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "exportBot", "botId": bot_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::ExportBot(bot_id),
            });
            cx.notify();
        }
    }

    fn save_exported_bot_zip(&mut self, file_name: String, base64: String, cx: &mut Context<Self>) {
        let Some(bytes) = crate::base64::decode_base64(&base64, 16 * 1024 * 1024) else {
            self.live_bots.action_error = Some("invalid_response".into());
            cx.notify();
            return;
        };
        let t = self.theme;
        let dir = std::env::home_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let dialog = cx.prompt_for_new_path(&dir, Some(&file_name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest))) = dialog.await else {
                return;
            };
            let ok = cx
                .background_executor()
                .spawn(async move { std::fs::write(&dest, bytes).is_ok() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.notice(
                    if ok {
                        t.tr("Exported Bot backup (.zip).", "已导出 Bot 备份（.zip）。")
                    } else {
                        t.tr("Could not save Bot backup.", "保存 Bot 备份失败。")
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub(crate) fn retry_live_bot_request(
        &mut self,
        bot_id: String,
        request_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "retryPending", "botId": bot_id, "requestId": request_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::RetryPending(request_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn move_live_bot_request_to_front(
        &mut self,
        bot_id: String,
        request_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "moveToFront", "botId": bot_id, "requestId": request_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::MoveToFront(request_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn archive_done_live_bot_requests(
        &mut self,
        bot_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({ "action": "archiveDone", "botId": bot_id }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::ArchiveDone(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn archive_live_bot_requests(
        &mut self,
        bot_id: String,
        request_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.is_mutating()
            || request_ids.is_empty()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "archiveRequests",
                "botId": bot_id,
                "requestIds": request_ids,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::ArchiveRequests {
                    bot_id,
                    request_ids,
                },
            });
            cx.notify();
        }
    }

    pub(crate) fn unarchive_live_bot_requests(
        &mut self,
        bot_id: String,
        request_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_bots.is_mutating()
            || request_ids.is_empty()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "unarchiveRequests",
                "botId": bot_id,
                "requestIds": request_ids,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::UnarchiveRequests(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn confirm_delete_live_bot_request(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let Some((bot_id, request_id)) = self.live_bots.confirm_delete_request.clone() else {
            return;
        };
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "deleteRequests",
                "botId": bot_id,
                "requestIds": [request_id],
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::DeleteRequests(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn confirm_copy_live_bot_work_session(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        let Some((bot_id, session_id, _)) = self.live_bots.confirm_copy_work_session.clone() else {
            return;
        };
        let id = self.active;
        if let Some(token) = self.send_service(
            "bots",
            id,
            json!({
                "action": "copyAsMySession",
                "botId": bot_id,
                "sessionId": session_id,
            }),
            cx,
        ) {
            self.live_bots.action_error = None;
            self.live_bots.mutation_pending = Some(MutationPending {
                token,
                id,
                kind: MutationKind::CopyAsMySession(bot_id),
            });
            cx.notify();
        }
    }

    pub(crate) fn open_live_bot_session_in_thread(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_linked_session(session_id, window, cx)
    }

    /// Opens a Bot routine run's session via `open_linked_session` (loads dynamically even when
    /// not yet present in `self.sessions`) and marks unseen results seen on the routine.
    pub(crate) fn open_live_bot_routine_run_session(
        &mut self,
        routine_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let has_unseen = self
            .live_routines
            .routine(routine_id)
            .is_some_and(|r| r.unseen.total() > 0);
        let opened = self.open_linked_session(session_id, window, cx);
        if opened && has_unseen {
            self.mark_live_routine_seen(routine_id, cx);
        }
        opened
    }

    fn spawn_decode_avatar(
        &self,
        cache_key: String,
        data_url: String,
        crop: Option<AvatarCrop>,
        tint_hex: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    decode_avatar_data_url_with_options(&data_url, crop, tint_hex.as_deref())
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live.is_none() {
                    return;
                }
                app.live_bots.avatar.record_decoded(cache_key, decoded);
                cx.notify();
            });
        })
        .detach();
    }

    fn spawn_decode_pack_previews(&self, cx: &mut Context<Self>) {
        let t = self.theme;
        let pending: Vec<(String, String, Option<String>)> = self
            .live_bots
            .avatar_packs
            .iter()
            .flat_map(|pack| {
                pack.avatars.iter().filter_map(move |av| {
                    let key = format!("{}:{}", pack.id, av.id);
                    if self.live_bots.pack_preview_images.contains_key(&key) {
                        return None;
                    }
                    let tint = (av.mode == "tinted").then(|| {
                        let pal = av
                            .default_palette
                            .as_deref()
                            .map(palette_from_wire)
                            .unwrap_or_default();
                        palette_tint_hex(pal, t)
                    });
                    av.preview_data_url.clone().map(|url| (key, url, tint))
                })
            })
            .collect();
        if pending.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let decoded: Vec<(String, Arc<Image>)> = cx
                .background_executor()
                .spawn(async move {
                    pending
                        .into_iter()
                        .filter_map(|(k, url, tint)| {
                            decode_avatar_data_url_with_options(&url, None, tint.as_deref())
                                .map(|img| (k, img))
                        })
                        .collect()
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live.is_none() {
                    return;
                }
                for (k, img) in decoded {
                    app.live_bots.pack_preview_images.insert(k, img);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn is_live_bot_home_offline(&self) -> bool {
        self.is_remote_workspace()
            && self.remote_connection_status()
                != crate::host::remote::RemoteConnectionStatus::Online
    }

    /// Idle Bots eligible for the 30-day reminder, matching upstream `useIdleBots`.
    /// Excludes Bots that own a routine and sorts oldest-idle first.
    pub(crate) fn idle_eligible_live_bots(&self) -> Vec<LiveBot> {
        if self.live.is_none()
            || !self.live_bots.is_loaded_for(self.active)
            || self.is_live_bot_home_offline()
        {
            return Vec::new();
        }
        let routine_bot_ids: HashSet<&str> = self
            .live_routines
            .routines
            .iter()
            .filter_map(|r| r.bot_id.as_deref())
            .collect();
        select_idle_live_bots(&self.live_bots.bots, &routine_bot_ids)
            .into_iter()
            .cloned()
            .collect()
    }

    pub(crate) fn begin_takeover_live_bot(
        &mut self,
        bot_id: String,
        host_name: String,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.confirm_takeover_bot = Some(BotTakeoverConfirm { bot_id, host_name });
        cx.notify();
    }

    pub(crate) fn confirm_takeover_live_bot(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.live_bots.confirm_takeover_bot.take() else {
            return;
        };
        let Some(bot) = self
            .live_bots
            .bots
            .iter()
            .find(|b| b.id == confirm.bot_id)
            .cloned()
        else {
            cx.notify();
            return;
        };
        let req = build_bot_takeover_request(&bot);
        self.send_takeover_to_main(req, cx);
        cx.notify();
    }

    pub(crate) fn sync_live_bot_routine_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.syncing_routine_inputs = true;
        let name = self.live_bots.routine_draft.name.clone();
        let prompt = self.live_bots.routine_draft.prompt.clone();
        let time = self.live_bots.routine_draft.time.clone();
        let date = self.live_bots.routine_draft.once_date.clone();
        let cron = self.live_bots.routine_draft.cron_expr.clone();
        if let Some(inp) = self.live_bots.routine_name_input.clone() {
            inp.update(cx, |s, cx| s.set_value(name, window, cx));
        }
        if let Some(inp) = self.live_bots.routine_prompt_input.clone() {
            inp.update(cx, |s, cx| s.set_value(prompt, window, cx));
        }
        if let Some(inp) = self.live_bots.routine_time_input.clone() {
            inp.update(cx, |s, cx| s.set_value(time, window, cx));
        }
        if let Some(inp) = self.live_bots.routine_date_input.clone() {
            inp.update(cx, |s, cx| s.set_value(date, window, cx));
        }
        if let Some(inp) = self.live_bots.routine_cron_input.clone() {
            inp.update(cx, |s, cx| s.set_value(cron, window, cx));
        }
        self.live_bots.syncing_routine_inputs = false;
    }

    pub(crate) fn open_live_bot_routine_new(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.live_bots.bots.iter().find(|b| b.id == bot_id).cloned() else {
            return;
        };
        let default_time_limit = bot
            .limits
            .time_limit_minutes
            .map(|limit| limit.min(60) as u32)
            .filter(|m| crate::routines_live::TIME_LIMIT_CHOICES.contains(m))
            .unwrap_or(60);
        self.live_bots.routine_draft = crate::routines_live::LiveDraft {
            agent_id: bot.agent_id.clone(),
            project_path: None,
            bot_id: Some(bot.id.clone()),
            inherit_bot_agent: true,
            time_limit_minutes: default_time_limit,
            ..crate::routines_live::LiveDraft::default()
        };
        self.live_bots.routine_view = BotRoutineView::New;
        self.live_bots.routine_confirm = None;
        self.live_bots.routine_error = None;
        self.live_bots.routine_validation_error = None;
        self.live_bots.routine_expanded_failed_run_id = None;
        self.sync_live_bot_routine_inputs(window, cx);
        cx.notify();
    }

    pub(crate) fn open_live_bot_routine_detail(
        &mut self,
        routine_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(routine) = self.live_routines.routine(&routine_id).cloned() else {
            return;
        };
        let has_unseen = routine.unseen.total() > 0;
        self.live_bots.routine_draft = crate::routines_live::LiveDraft::from_routine(&routine);
        self.live_bots.routine_view = BotRoutineView::Detail(routine.id.clone());
        self.live_bots.routine_confirm = None;
        self.live_bots.routine_error = None;
        self.live_bots.routine_validation_error = None;
        self.live_bots.routine_expanded_failed_run_id = None;
        self.sync_live_bot_routine_inputs(window, cx);
        if self.services_ready() {
            self.request_live_routine_runs(&routine.id, None, cx);
            if has_unseen {
                self.mark_live_routine_seen(&routine.id, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn close_live_bot_routine_subpage(&mut self, cx: &mut Context<Self>) {
        self.live_bots.routine_view = BotRoutineView::List;
        self.live_bots.routine_confirm = None;
        self.live_bots.routine_error = None;
        self.live_bots.routine_validation_error = None;
        self.live_bots.routine_expanded_failed_run_id = None;
        cx.notify();
    }

    pub(crate) fn submit_live_bot_routine_create(
        &mut self,
        bot_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_routines.is_mutating() {
            return;
        }
        self.live_bots.routine_draft.bot_id = Some(bot_id);
        self.live_bots.routine_draft.inherit_bot_agent = true;
        match self
            .live_bots
            .routine_draft
            .validate_for_create(crate::routines_live::now_ms())
        {
            Ok(_) => {
                self.live_bots.routine_validation_error = None;
                self.live_bots.routine_error = None;
                // NOTE: Main-thread `routines_live.rs` must serialize `botId` and
                // `inheritBotAgent` inside `LiveDraft::validate_for_create` (or expose
                // `submit_live_bot_routine_create`) so the host binds the new routine to this Bot.
                let prev_draft = self.live_routines.draft.clone();
                self.live_routines.draft = self.live_bots.routine_draft.clone();
                self.submit_live_create_routine(cx);
                if self.live_routines.view != crate::routines_live::LiveView::List {
                    self.live_routines.draft = prev_draft;
                }
                self.live_bots.routine_view = BotRoutineView::List;
                cx.notify();
            }
            Err(err) => {
                self.live_bots.routine_validation_error = Some(err);
                cx.notify();
            }
        }
    }

    pub(crate) fn submit_live_bot_routine_update(
        &mut self,
        routine_id: &str,
        confirmed_trim: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_routines.is_mutating() {
            return;
        }
        let Some(orig) = self.live_routines.routine(routine_id).cloned() else {
            return;
        };
        let kept = self.live_bots.routine_draft.kept_run_sessions;
        if !confirmed_trim && kept < orig.kept_run_sessions && (kept as usize) < orig.sessions {
            self.live_bots.routine_confirm = Some(BotRoutineConfirm::TrimKept {
                routine_id: orig.id,
                kept,
                removing: orig.sessions.saturating_sub(kept as usize),
            });
            cx.notify();
            return;
        }
        match self
            .live_bots
            .routine_draft
            .build_diff_changes(&orig, crate::routines_live::now_ms())
        {
            Ok(Some(_)) => {
                self.live_bots.routine_validation_error = None;
                self.live_bots.routine_error = None;
                self.live_bots.routine_confirm = None;
                let prev_draft = self.live_routines.draft.clone();
                self.live_routines.draft = self.live_bots.routine_draft.clone();
                self.submit_live_update_routine(routine_id, confirmed_trim, cx);
                if self.live_routines.view != crate::routines_live::LiveView::List {
                    self.live_routines.draft = prev_draft;
                }
                cx.notify();
            }
            Ok(None) => {
                self.live_bots.routine_validation_error = None;
                self.live_bots.routine_confirm = None;
                cx.notify();
            }
            Err(err) => {
                self.live_bots.routine_validation_error = Some(err);
                cx.notify();
            }
        }
    }

    pub(crate) fn confirm_live_bot_routine_delete(
        &mut self,
        routine_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.routine_confirm = None;
        self.confirm_live_delete_routine(routine_id, cx);
        self.live_bots.routine_view = BotRoutineView::List;
        cx.notify();
    }

    pub(crate) fn receive_bots(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            if self.live_bots.has_state() {
                if self.live.is_some() && self.is_remote_workspace() {
                    self.live_bots.clear_pending_for_offline();
                } else {
                    self.live_bots.clear_for_disconnect();
                }
                cx.notify();
            }
            return;
        }
        if self.receive_bot_space(id, token, &result, window, cx)
            || self.receive_bot_work(id, token, &result, cx)
        {
            if self.live_bots.dirty {
                self.ensure_live_bots_list(cx);
            }
            return;
        }
        if self.receive_bot_channels_in(token, &result, window, cx)
            || self.receive_bot_mention_handoff(id, token, &result, window, cx)
        {
            return;
        }
        match self.live_bots.apply_response(id, token, result) {
            ApplyOutcome::Ignored => {}
            ApplyOutcome::Updated => {
                if let Some((bot_id, avatar)) = self.live_bots.created_bot_avatar.take() {
                    match avatar {
                        DraftAvatar::Upload { mime, data, .. } => {
                            let row = self.active;
                            if let Some(token)=self.send_service("bots",row,json!({"action":"uploadAvatar","botId":bot_id,"mimeType":mime,"dataBase64":data}),cx) {
                                self.live_bots.mutation_pending=Some(MutationPending{token,id:row,kind:MutationKind::UploadAvatar(bot_id)});
                            } else {self.live_bots.action_error=Some("request_failed".into());}
                        }
                        DraftAvatar::Pack {
                            pack,
                            avatar,
                            palette,
                            host,
                        } => self.apply_live_bot_pack_avatar_from_host(
                            bot_id, pack, avatar, palette, host, cx,
                        ),
                    }
                }
                if let Some(settled) = self.take_created_bot_proposal() {
                    self.settle_created_bot_proposal(settled, cx);
                }
                if self.live_bots.bot_groups.refresh_needed {
                    self.request_bot_groups(cx);
                }
                self.schedule_live_bot_expression_refresh(cx);
                self.sync_live_bot_chat_input(window, cx);
                cx.notify();
            }
            ApplyOutcome::DecodeAvatar {
                cache_key,
                data_url,
                crop,
                tint_hex,
            } => {
                self.spawn_decode_avatar(cache_key, data_url, crop, tint_hex, cx);
            }
            ApplyOutcome::DecodePackPreviews => {
                self.spawn_decode_pack_previews(cx);
                cx.notify();
            }
            ApplyOutcome::SentChat {
                bot_id,
                chat_key,
                resolved_chat_id,
                session_id,
                still_active,
            } => {
                if still_active {
                    let next_key = resolved_chat_id.unwrap_or(chat_key);
                    self.live_bots.draft_target = Some((bot_id.clone(), next_key));
                    if let Some(chat_ent) = self.live_bots.chat_input.clone() {
                        self.live_bots.syncing_chat_input = true;
                        chat_ent.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                        self.live_bots.syncing_chat_input = false;
                    }
                    if self.page == Page::Bots {
                        self.request_live_bot_history(bot_id, session_id, cx);
                    }
                } else {
                    self.sync_live_bot_chat_input(window, cx);
                }
                cx.notify();
            }
            ApplyOutcome::ReloadHistory { bot_id, session_id } => {
                if self.page == Page::Bots && self.live_bots.history_pending.is_none() {
                    self.request_live_bot_history(bot_id, session_id, cx);
                }
                cx.notify();
            }
            ApplyOutcome::Dispatched => {
                if let Some(inp) = self.live_bots.dispatch_title_input.clone() {
                    inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                }
                if let Some(inp) = self.live_bots.dispatch_prompt_input.clone() {
                    inp.update(cx, |st, cx| st.set_value(String::new(), window, cx));
                }
                self.live_bots.dispatch_agent_id = None;
                self.live_bots.dispatch_model = None;
                cx.notify();
            }
            ApplyOutcome::ExportedBot { file_name, base64 } => {
                self.save_exported_bot_zip(file_name, base64, cx);
                cx.notify();
            }
            ApplyOutcome::CopiedWorkSession { session_id } => {
                if !self.open_live_bot_session_in_thread(&session_id, window, cx) {
                    self.notice(
                        self.theme.tr(
                            "Copied into a new session under your projects.",
                            "已复制为你的独立会话。",
                        ),
                        cx,
                    );
                }
                cx.notify();
            }
            ApplyOutcome::DeletedBotContinueIdle => {
                self.continue_idle_bots_batch_delete(cx);
                cx.notify();
            }
            ApplyOutcome::ProposalSettled(result) => {
                if let Err(code) = result
                    && code != "not_found"
                {
                    self.notice(
                        self.theme.tr(
                            "Bot created, but the original proposal card could not be updated.",
                            "已创建 Bot，但原提议卡片未能自动结算。",
                        ),
                        cx,
                    );
                }
                cx.notify();
            }
            ApplyOutcome::OpenCreatePrefill(prefill) => {
                self.open_live_bot_create_prefilled(*prefill, window, cx);
            }
            ApplyOutcome::OpenExternalSignIn => {
                if let Some(external::ExternalConnectPhase::Waiting { url: Some(url) }) =
                    &self.live_bots.external_connect.phase
                {
                    cx.open_url(url);
                }
                cx.notify();
            }
            ApplyOutcome::CancelExternalSignIn { connect_id } => {
                self.cancel_external_sign_in(connect_id, cx);
                cx.notify();
            }
            ApplyOutcome::ExternalConnected { bot_id } => {
                self.live_bots.detail_tab = LiveDetailTab::Chat;
                self.live_bots.dirty = true;
                self.ensure_live_bots_list(cx);
                self.select_live_bot(bot_id, window, cx);
            }
        }
    }
}

impl AvatarCropHost for Workbench {
    fn avatar_crop_modal(&self) -> Option<&AvatarCropModalState> {
        self.live_bots.avatar.crop_modal.as_ref()
    }

    fn avatar_crop_modal_mut(&mut self) -> Option<&mut AvatarCropModalState> {
        self.live_bots.avatar.crop_modal.as_mut()
    }

    fn on_avatar_crop_cancel(&mut self, cx: &mut Context<Self>) {
        if self.live_bots.avatar.crop_modal.take().is_some() {
            cx.notify();
        }
    }

    fn on_avatar_crop_confirm(
        &mut self,
        bot_id: String,
        path: PathBuf,
        crop: AvatarCrop,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        if let Some(modal) = self.live_bots.avatar.crop_modal.as_mut() {
            modal.submitting = true;
            modal.error = None;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            let encoded = cx
                .background_executor()
                .spawn(async move {
                    let (mime, data) = compress_avatar_file_with_crop(&path, crop)?;
                    let image = decode_avatar_data_url_with_options(
                        &format!("data:{mime};base64,{data}"),
                        None,
                        None,
                    )
                    .ok_or("invalid_request")?;
                    Ok::<_, &'static str>((mime, data, image))
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live.is_none() || !app.services_ready() || app.live_bots.is_mutating() {
                    if let Some(modal) = app.live_bots.avatar.crop_modal.as_mut() {
                        modal.submitting = false;
                        cx.notify();
                    }
                    return;
                }
                match encoded {
                    Ok((mime_type, data_base64, preview)) => {
                        if bot_id.is_empty() {
                            if app.live_bots.mode == LiveBotMode::Create
                                && app
                                    .live_bots
                                    .avatar
                                    .crop_modal
                                    .as_ref()
                                    .is_some_and(|modal| modal.is_draft() && modal.submitting)
                            {
                                app.live_bots.form.draft_avatar = Some(DraftAvatar::Upload {
                                    mime: mime_type,
                                    data: data_base64,
                                    preview,
                                });
                                app.live_bots.form.palette_open = false;
                                app.live_bots.form.palette_touched = true;
                            }
                            app.live_bots.avatar.crop_modal = None;
                            cx.notify();
                            return;
                        }
                        let id = app.active;
                        if let Some(token) = app.send_service(
                            "bots",
                            id,
                            json!({
                                "action": "uploadAvatar",
                                "botId": bot_id,
                                "mimeType": mime_type,
                                "dataBase64": data_base64,
                                "crop": AvatarCrop::default().to_json(),
                            }),
                            cx,
                        ) {
                            app.live_bots.action_error = None;
                            app.live_bots.mutation_pending = Some(MutationPending {
                                token,
                                id,
                                kind: MutationKind::UploadAvatar(bot_id),
                            });
                            cx.notify();
                        } else if let Some(modal) = app.live_bots.avatar.crop_modal.as_mut() {
                            modal.submitting = false;
                            modal.error = Some("request_failed".into());
                            cx.notify();
                        }
                    }
                    Err(code) => {
                        if let Some(modal) = app.live_bots.avatar.crop_modal.as_mut() {
                            modal.submitting = false;
                            modal.error = Some(code.into());
                        }
                        app.live_bots.action_error = Some(code.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn on_avatar_crop_repick(&mut self, bot_id: String, cx: &mut Context<Self>) {
        self.pick_live_bot_avatar_file(bot_id, cx);
    }
}

impl AvatarStatePreviewHost for Workbench {
    fn avatar_preview_state(&self) -> Option<BotAvatarExpressionState> {
        self.live_bots.avatar.preview_state
    }

    fn set_avatar_preview_state(
        &mut self,
        bot_id: String,
        state: Option<BotAvatarExpressionState>,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.avatar.preview_state = state;
        if let Some(target_state) = state {
            self.ensure_live_bot_avatar_state_loaded(&bot_id, target_state, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_sign_in_waits_for_its_id_before_opening_the_browser() {
        let mut state = State::default();
        state.external_connect.sign_in = Some(external::ExternalSignIn::SeparateChatGpt);
        state.external_connect.connect_pending = Some(PendingSlot { id: 1, token: 2 });
        let waiting = json!({"event":"externalConnect","state":{
            "connectId":"new", "phase":"waiting","url":"https://auth.openai.com/oauth/authorize"
        }});
        assert_eq!(
            state.apply_push_event(waiting.clone()),
            ApplyOutcome::Ignored
        );
        assert_eq!(
            state.apply_push_event(json!({"event":"externalConnect","state":{
                "connectId":"old","phase":"cancelled"
            }})),
            ApplyOutcome::Ignored
        );
        assert_eq!(
            state.apply_response(1, 2, Ok(json!({"connectId":"new"}))),
            ApplyOutcome::OpenExternalSignIn
        );
        assert_eq!(state.apply_push_event(waiting), ApplyOutcome::Ignored);
        assert_eq!(
            state.apply_push_event(json!({"event":"externalConnect","state":{
                "connectId":"new","phase":"connected","botId":"bot-123456"
            }})),
            ApplyOutcome::ExternalConnected {
                bot_id: "bot-123456".into()
            }
        );
        assert!(!state.external_connect.is_under_way());
    }

    #[test]
    fn external_sign_in_rejects_unexpected_urls_and_malformed_responses() {
        use external::{ExternalConnectPhase, ExternalSignIn};
        let mut state = State::default();
        for (sign_in, url) in [
            (ExternalSignIn::LocalCodex, "https://auth.openai.com/login"),
            (
                ExternalSignIn::SeparateChatGpt,
                "https://auth.openai.com.example.org",
            ),
            (
                ExternalSignIn::SeparateChatGpt,
                "https://example.org@auth.openai.com",
            ),
            (ExternalSignIn::SeparateChatGpt, "http://auth.openai.com"),
        ] {
            state.external_connect.sign_in = Some(sign_in);
            state.external_connect.connect_id = Some("current".into());
            let event = json!({"event":"externalConnect", "state":{"connectId":"current","phase":"waiting","url":url}});
            assert_eq!(
                state.apply_push_event(event),
                ApplyOutcome::CancelExternalSignIn {
                    connect_id: "current".into()
                }
            );
            assert!(!state.external_connect.is_under_way());
        }
        state.external_connect.connect_pending = Some(PendingSlot { id: 1, token: 2 });
        state.external_connect.phase = Some(ExternalConnectPhase::Preparing { percent: None });
        assert_eq!(
            state.apply_response(1, 2, Ok(json!({}))),
            ApplyOutcome::Updated
        );
        assert_eq!(
            state.external_connect.error.as_deref(),
            Some("invalid_response")
        );
        assert!(!state.external_connect.is_under_way());
    }

    #[test]
    fn external_login_expiry_and_network_failure_have_different_actions() {
        let mut raw = sample_bot_json("bot-123456", "dots", false);
        raw["external"] = json!({"provider":"dots"});
        for (status, away, sign_in) in [
            ("ready", false, false),
            ("signed_out", true, true),
            ("unreachable", true, false),
        ] {
            raw["externalState"] = json!({"state":status});
            let bot: LiveBot = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(bot.external_away(), away);
            assert_eq!(bot.external_needs_sign_in(), sign_in);
            assert!(!bot.external_can_start_chat());
        }
    }

    #[test]
    fn settings_shortlist_uses_need_then_activity_for_equal_status() {
        let items = [
            ("paused", Some(100), 0),
            ("idle", None, 91),
            ("running", Some(12), 0),
            ("needs_you", Some(1), 0),
            ("running", None, 18),
        ];
        let mut ordered = items;
        ordered.sort_by_key(|(status, time, created)| priority(status, *time, *created));
        assert_eq!(ordered, [items[3], items[4], items[2], items[1], items[0]]);
    }

    fn sample_bot_json(id: &str, name: &str, paused: bool) -> Value {
        let mut sample = json!({
            "id": id,
            "name": name,
            "handle": "release-shepherd",
            "description": "Coordinates releases.",
            "avatar": { "kind": "preset", "preset": "fox", "palette": "fox" },
            "agentId": "codex",
            "model": "gpt-5.2-codex",
            "effort": "medium",
            "paused": paused,
            "status": if paused { "paused" } else { "idle" },
            "unread": false,
            "roleMarkdown": "Handle releases carefully.",
            "roleHash": "a".repeat(64),
            "chatLevel": "read",
            "computerGrantLevel": null,
            "projectGrants": [
                { "path": "/repo/kettu", "name": "kettu", "level": "read" }
            ],
            "folderGrants": [],
            "otherGrantCount": 1,
            "mainSessionId": "sess_main_1",
            "defaultChatId": "chat_main_1",
        });
        let mut details = json!({
            "chats": [
                {
                    "id": "chat_main_1",
                    "kind": "main",
                    "sessionId": "sess_main_1",
                    "title": "Release check",
                    "isDefault": true,
                    "archived": false,
                    "level": "read",
                    "createdAt": 100,
                    "updatedAt": 200
                }
            ],
            "chatPage": {
                "openTotal": 2,
                "openBefore": { "at": 200, "id": "chat_main_1" },
                "archivedTotal": 0,
                "archivedBefore": null
            },
            "grantHolds": [],
            "channelChatCount": 0,
            "channels": [],
            "activeCount": 1,
            "needsYouCount": 0,
            "pendingHostCount": 0,
            "todayCount": 2,
            "memoryCount": 3,
            "limits": {
                "maxConcurrent": 2,
                "maxDaily": null,
                "timeLimitMinutes": 30,
                "maxUnattendedRounds": null,
                "inactivityLimitMinutes": null
            },
            "notify": { "waiting": true, "done": true, "failed": true },
            "collab": { "acceptHandoffs": true, "private": false, "exceptions": [] },
            "showWorkInProjects": true,
            "syncMode": "single_host",
            "lastActivityAt": 500,
            "createdAt": 100,
            "updatedAt": 500
        });
        sample
            .as_object_mut()
            .unwrap()
            .append(details.as_object_mut().unwrap());
        sample
    }

    fn sample_request_json(id: &str, bot_id: &str, status: &str) -> Value {
        json!({
            "id": id,
            "botId": bot_id,
            "title": "Run release checks",
            "status": status,
            "sourceKind": "main",
            "projectName": "kettu",
            "workspace": false,
            "extraFolder": false,
            "remoteHost": false,
            "agentId": "codex",
            "level": "read",
            "sessionId": "sess_work_1",
            "summary": "All green",
            "errorKind": null,
            "createdAt": 300,
            "updatedAt": 400,
            "startedAt": 310,
            "endedAt": null,
            "archived": false
        })
    }

    #[test]
    fn bot_level_supports_full_and_defaults_safely_to_read() {
        assert_eq!(BotLevel::default(), BotLevel::Read);
        assert_eq!(BotLevel::try_from_wire("full"), Some(BotLevel::Full));
        assert_eq!(BotLevel::Commands.next(), BotLevel::Full);
        assert_eq!(BotLevel::Full.next(), BotLevel::Read);
        assert_eq!(slugify_bot_handle("Release Shepherd!"), "release-shepherd");
        assert!(is_valid_bot_handle("release-shepherd_1"));
        assert!(!is_valid_bot_handle("-leading-dash"));
        assert!(!is_valid_bot_handle("Upper"));
        assert!(!is_valid_bot_handle(""));
    }

    #[test]
    fn edit_payload_supports_full_permissions_model_effort_limits_and_preserves_untouched_fields() {
        let hash = "a".repeat(64);
        let baseline = EditBaseline {
            name: "Release Shepherd".into(),
            handle: "release-shepherd".into(),
            description: "Desc".into(),
            avatar_mode: BotAvatarMode::Preset,
            preset: BotPreset::Fox,
            palette: BotPalette::Fox,
            monogram_text: String::new(),
            has_image_avatar: true,
            agent_id: "codex".into(),
            model: Some("gpt-5.2-codex".into()),
            effort: Some("medium".into()),
            chat_level: Some("read".into()),
            role_markdown: "Existing role.".into(),
            role_hash: Some(hash.clone()),
            computer_grant_level: None,
            project_grants: vec![("/repo/a".into(), "read".into())],
            folder_grants: Vec::new(),
            remote_computer_grants: Vec::new(),
            remote_project_grants: Vec::new(),
            remote_folder_grants: Vec::new(),
            ssh_grants: Vec::new(),
            mcp_tool_grants: Vec::new(),
            limits: LiveBotLimits::default(),
            show_work_in_projects: true,
            sync_mode: "single_host".into(),
        };
        let form = BotFormDraft {
            draft_avatar: None,
            description: "Desc".into(),
            avatar_mode: BotAvatarMode::Preset,
            preset: BotPreset::Fox,
            palette: BotPalette::Fox,
            monogram_text: String::new(),
            palette_open: false,
            palette_touched: false,
            handle_touched: true,
            agent_id: "codex".into(),
            model: Some("gpt-5.2-codex".into()),
            effort: Some("medium".into()),
            chat_level: Some(BotLevel::Read),
            chat_level_touched: false,
            computer_grant_level: None,
            project_grants: vec![("/repo/a".into(), BotLevel::Read)],
            folder_grants: Vec::new(),
            remote_computer_grants: Vec::new(),
            remote_project_grants: Vec::new(),
            remote_folder_grants: Vec::new(),
            ssh_grants: Vec::new(),
            mcp_tool_grants: Vec::new(),
            limits: LiveBotLimits::default(),
            show_work_in_projects: true,
            sync_mode: "single_host".into(),
            created_by: None,
            proposal: None,
            baseline: Some(baseline.clone()),
        };

        // Unchanged submit emits no host write.
        assert_eq!(
            build_edit_payload(
                "b1",
                &baseline,
                &form,
                "Release Shepherd",
                "release-shepherd",
                "Existing role.",
            ),
            Ok(None)
        );

        // Renaming sends ONLY name; image avatar & other fields stay untouched.
        assert_eq!(
            build_edit_payload(
                "b1",
                &baseline,
                &form,
                "Release Shepherd v2",
                "release-shepherd",
                "Existing role.",
            ),
            Ok(Some(json!({
                "action": "update",
                "botId": "b1",
                "name": "Release Shepherd v2"
            })))
        );

        // Upgrading chatLevel & project grant to full + model/effort + limits + computer grant emits delta.
        let mut upgraded = form.clone();
        upgraded.model = Some("gpt-5.3-codex".into());
        upgraded.effort = Some("high".into());
        upgraded.chat_level = Some(BotLevel::Full);
        upgraded.chat_level_touched = true;
        upgraded.computer_grant_level = Some(BotLevel::Full);
        upgraded.project_grants[0].1 = BotLevel::Full;
        upgraded.limits.max_concurrent = Some(4);
        upgraded.sync_mode = "replica".into();
        let payload = build_edit_payload(
            "b1",
            &baseline,
            &upgraded,
            "Release Shepherd",
            "release-shepherd",
            "Updated role.",
        )
        .unwrap()
        .unwrap();
        assert_eq!(payload["chatLevel"], json!("full"));
        assert_eq!(payload["model"], json!("gpt-5.3-codex"));
        assert_eq!(payload["effort"], json!("high"));
        assert_eq!(payload["expectedRoleHash"], json!(hash));
        assert_eq!(payload["grantChanges"]["computerLevel"], json!("full"));
        assert_eq!(
            payload["grantChanges"]["set"],
            json!([{ "path": "/repo/a", "level": "full" }])
        );
        assert_eq!(payload["limits"]["maxConcurrent"], json!(4));
        assert_eq!(payload["syncMode"], json!("replica"));

        // Clearing chatLevel to follow agent default emits null.
        let mut follow = form.clone();
        follow.chat_level = None;
        follow.chat_level_touched = true;
        assert_eq!(
            build_edit_payload(
                "b1",
                &baseline,
                &follow,
                "Release Shepherd",
                "release-shepherd",
                "Existing role.",
            ),
            Ok(Some(json!({
                "action": "update",
                "botId": "b1",
                "chatLevel": null
            })))
        );
    }

    #[test]
    fn delete_bot_delete_chat_paging_and_disconnect_wipe_work_cleanly() {
        let mut state = State::default();
        state.switch_row(0);
        state.list_pending = Some(PendingSlot { token: 1, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                1,
                Ok(json!({
                    "bots": [sample_bot_json("b1", "Alpha", false)],
                    "requests": [sample_request_json("r1", "b1", "running")],
                    "requestsBefore": { "b1": { "at": 300, "id": "r1" } }
                })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.bots.len(), 1);
        assert!(
            state
                .requests_before
                .get("b1")
                .and_then(|c| c.as_ref())
                .is_some()
        );

        // Paging loads older chats and updates cursor.
        state.chats_page_pending = Some(ChatsPagePending {
            token: 2,
            id: 0,
            bot_id: "b1".into(),
            archived: false,
            from: Some(PageCursor {
                at: 200,
                id: "chat_main_1".into(),
            }),
            locate_chat_id: None,
        });
        assert_eq!(
            state.apply_response(
                0,
                2,
                Ok(json!({
                    "botId": "b1",
                    "archived": false,
                    "chats": [{
                        "id": "chat_old",
                        "kind": "user",
                        "sessionId": "sess_old",
                        "title": "Older",
                        "isDefault": false,
                        "archived": false,
                        "level": null
                    }],
                    "before": null
                })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.bots[0].chats.len(), 2);
        assert!(
            state.bots[0]
                .chat_page
                .as_ref()
                .and_then(|p| p.open_before.as_ref())
                .is_none()
        );

        // KeptWork populates delete summary.
        state.kept_work_pending = Some(KeptWorkPending {
            token: 3,
            id: 0,
            bot_id: "b1".into(),
        });
        assert_eq!(
            state.apply_response(
                0,
                3,
                Ok(json!({ "botId": "b1", "sessions": 4, "projects": ["kettu"] })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.kept_work.as_ref().map(|k| k.sessions), Some(4));

        // Direct cancel request updates request status without confirmation gate.
        state.mutation_pending = Some(MutationPending {
            token: 4,
            id: 0,
            kind: MutationKind::CancelRequest("r1".into()),
        });
        assert_eq!(
            state.apply_response(
                0,
                4,
                Ok(json!({ "request": sample_request_json("r1", "b1", "cancelled") })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.requests[0].status, "cancelled");

        // Deleting Bot removes it, its requests, its confirmation, and its keptWork cache.
        state.confirm_delete_bot = Some(DeleteBotConfirm {
            bot_id: "b1".into(),
            keep_sessions: true,
        });
        state.mutation_pending = Some(MutationPending {
            token: 5,
            id: 0,
            kind: MutationKind::Delete("b1".into()),
        });
        assert_eq!(
            state.apply_response(0, 5, Ok(json!({ "botId": "b1" }))),
            ApplyOutcome::Updated
        );
        assert!(state.bots.is_empty());
        assert!(state.requests.is_empty());
        assert!(state.confirm_delete_bot.is_none());
        assert!(state.kept_work.is_none());

        // Disconnect wipes everything.
        state.clear_for_disconnect();
        assert!(!state.has_state());
    }

    #[test]
    fn target_access_picks_individual_projects_and_keeps_unregistration_scoped() {
        let mut ask: LiveTranscriptGrantAsk = serde_json::from_value(json!({
            "askKind":"target", "targetName":"Desktop", "level":"full",
            "needsScopeSelection":true, "availableProjects":[
                {"name":"One","path":"/app/one","existing":true},
                {"name":"Two","path":"/app/two","existing":false}
            ]
        }))
        .unwrap();
        let mut draft = GrantDraft::new(&ask);
        assert!(draft.projects.is_empty());
        assert_eq!(draft.mode(&ask), Some("selected_projects"));
        draft.whole = true;
        assert_eq!(draft.mode(&ask), Some("all_projects"));
        ask.unregister_project_only = true;
        assert_eq!(draft.mode(&ask), Some("selected_projects"));
        let mut removal = GrantDraft::new(&ask);
        assert_eq!(removal.projects.len(), 2);
        removal.projects.remove(&0);
        assert_eq!(removal.projects.into_iter().collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn remote_ssh_mcp_grants_move_home_and_new_rpc_states() {
        let baseline = EditBaseline {
            name: "Alpha".into(),
            handle: "alpha".into(),
            agent_id: "codex".into(),
            remote_computer_grants: vec![("h_old".into(), "read".into())],
            ssh_grants: vec!["ssh_old".into()],
            mcp_tool_grants: vec![("linear".into(), "get_issue".into())],
            show_work_in_projects: true,
            sync_mode: "single_host".into(),
            ..EditBaseline::default()
        };
        let mut form = BotFormDraft {
            agent_id: "codex".into(),
            show_work_in_projects: baseline.show_work_in_projects,
            remote_computer_grants: vec![("h_new".into(), "Linux Box".into(), BotLevel::Commands)],
            remote_project_grants: vec![(
                "h_new".into(),
                "Linux Box".into(),
                "/srv/app".into(),
                "app".into(),
                BotLevel::Write,
            )],
            remote_folder_grants: vec![(
                "h_new".into(),
                "Linux Box".into(),
                "/var/log/app".into(),
                "app".into(),
                BotLevel::Read,
            )],
            ssh_grants: vec![("ssh_new".into(), "prod-db".into())],
            mcp_tool_grants: vec![("linear".into(), "create_issue".into())],
            ..BotFormDraft::default()
        };
        let payload = build_edit_payload("b1", &baseline, &form, "Alpha", "alpha", "")
            .unwrap()
            .unwrap();
        let gc = &payload["grantChanges"];
        assert_eq!(gc["setComputers"][0]["hostId"], json!("h_new"));
        assert_eq!(gc["setComputers"][0]["level"], json!("commands"));
        assert_eq!(gc["removeComputers"], json!(["h_old"]));
        assert_eq!(gc["set"][0]["hostId"], json!("h_new"));
        assert_eq!(gc["set"][0]["path"], json!("/srv/app"));
        assert_eq!(gc["setFolders"][0]["hostId"], json!("h_new"));
        assert_eq!(gc["setSsh"][0]["serverId"], json!("ssh_new"));
        assert_eq!(gc["removeSsh"], json!(["ssh_old"]));
        assert_eq!(gc["setMcpTools"][0]["tool"], json!("create_issue"));
        assert_eq!(gc["removeMcpTools"][0]["tool"], json!("get_issue"));

        // Ensure untouched remote/SSH/MCP grants produce no diff.
        form.remote_computer_grants = vec![("h_old".into(), "Old".into(), BotLevel::Read)];
        form.remote_project_grants.clear();
        form.remote_folder_grants.clear();
        form.ssh_grants = vec![("ssh_old".into(), "old".into())];
        form.mcp_tool_grants = vec![("linear".into(), "get_issue".into())];
        assert_eq!(
            build_edit_payload("b1", &baseline, &form, "Alpha", "alpha", ""),
            Ok(None)
        );

        // State transitions for listResources, channel chat, ResetMain, Dispatch, DismissIdle, MoveHome.
        let mut state = State::default();
        state.switch_row(0);
        let mut bot_val = sample_bot_json("b1", "Alpha", false);
        bot_val["idleEligible"] = json!(true);
        bot_val["chats"].as_array_mut().unwrap().push(json!({
            "id": "chat_chan_1",
            "kind": "channel",
            "sessionId": "sess_chan_1",
            "title": "Team group",
            "isDefault": false,
            "archived": false,
            "level": null
        }));
        state.list_pending = Some(PendingSlot { token: 1, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                1,
                Ok(json!({ "bots": [bot_val], "requests": [], "requestsBefore": {} })),
            ),
            ApplyOutcome::Updated
        );
        assert!(state.bots[0].idle_eligible);
        assert!(state.bots[0].chats.iter().any(|c| c.kind == "channel"));

        state.resources_pending = Some(PendingSlot { token: 2, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                2,
                Ok(json!({
                    "targets": [{
                        "hostId": "h_new",
                        "name": "Linux Box",
                        "online": true,
                        "projects": [{ "path": "/srv/app", "name": "app" }]
                    }],
                    "sshServers": [{
                        "id": "ssh_new",
                        "alias": "prod-db",
                        "host": "10.0.0.5",
                        "port": 22,
                        "username": "ops",
                        "tier": "production"
                    }],
                    "mcpServers": [{
                        "server": "linear",
                        "title": "Linear",
                        "builtIn": false,
                        "running": true,
                        "tools": [{ "name": "get_issue", "description": "Read issue", "readOnly": true }]
                    }]
                })),
            ),
            ApplyOutcome::Updated
        );
        assert!(state.resources_loaded);
        assert_eq!(state.resources_targets.len(), 1);
        assert_eq!(state.resources_ssh.len(), 1);
        assert_eq!(state.resources_mcp.len(), 1);

        state.dispatch_open = true;
        state.mutation_pending = Some(MutationPending {
            token: 3,
            id: 0,
            kind: MutationKind::Dispatch("b1".into()),
        });
        assert_eq!(
            state.apply_response(
                0,
                3,
                Ok(json!({ "request": sample_request_json("r_disp", "b1", "queued") })),
            ),
            ApplyOutcome::Dispatched
        );
        assert!(!state.dispatch_open);
        assert!(state.action_error.is_none());
        assert_eq!(state.requests[0].id, "r_disp");

        state.mutation_pending = Some(MutationPending {
            token: 4,
            id: 0,
            kind: MutationKind::DismissIdle(vec!["b1".into()]),
        });
        assert_eq!(
            state.apply_response(0, 4, Ok(json!({ "dismissed": 1 }))),
            ApplyOutcome::Updated
        );
        assert!(!state.bots[0].idle_eligible);

        state.confirm_move_home = Some(MoveHomeConfirm {
            bot_id: "b1".into(),
            host_id: "h_new".into(),
            host_name: "Linux Box".into(),
        });
        state.mutation_pending = Some(MutationPending {
            token: 5,
            id: 0,
            kind: MutationKind::MoveHome {
                bot_id: "b1".into(),
                host_name: "Linux Box".into(),
            },
        });
        assert_eq!(
            state.apply_response(0, 5, Ok(json!({ "botId": "b1", "hostId": "h_new" }))),
            ApplyOutcome::Updated
        );
        assert!(state.bots.is_empty());
        assert!(state.confirm_move_home.is_none());
    }

    #[test]
    fn multi_page_chat_merge_removed_refresh_and_blank_archive() {
        let mut state = State::default();
        state.switch_row(0);

        // Initial list returns newest window with openBefore=(200, chat_main_1) & archivedBefore=(150, chat_arch_new).
        let mut bot_val = sample_bot_json("b1", "Alpha", false);
        bot_val["chats"] = json!([
            {
                "id": "chat_main_1",
                "kind": "main",
                "sessionId": "sess_main_1",
                "title": "Main",
                "isDefault": true,
                "archived": false,
                "level": "read",
                "createdAt": 100,
                "updatedAt": 200
            },
            {
                "id": "chat_arch_new",
                "kind": "user",
                "sessionId": "sess_arch_new",
                "title": "Archived New",
                "isDefault": false,
                "archived": true,
                "level": null,
                "createdAt": 120,
                "updatedAt": 150
            }
        ]);
        bot_val["chatPage"] = json!({
            "openTotal": 3,
            "openBefore": { "at": 200, "id": "chat_main_1" },
            "archivedTotal": 2,
            "archivedBefore": { "at": 150, "id": "chat_arch_new" },
            "removed": []
        });
        state.list_pending = Some(PendingSlot { token: 1, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                1,
                Ok(json!({ "bots": [bot_val.clone()], "requests": [], "requestsBefore": {} })),
            ),
            ApplyOutcome::Updated
        );

        // 1. Load page 2 of open chats: older open chat merged in Bot order; openBefore advances to null.
        state.chats_page_pending = Some(ChatsPagePending {
            token: 2,
            id: 0,
            bot_id: "b1".into(),
            archived: false,
            from: Some(PageCursor {
                at: 200,
                id: "chat_main_1".into(),
            }),
            locate_chat_id: None,
        });
        assert_eq!(
            state.apply_response(
                0,
                2,
                Ok(json!({
                    "botId": "b1",
                    "archived": false,
                    "chats": [{
                        "id": "chat_open_old",
                        "kind": "user",
                        "sessionId": "sess_open_old",
                        "title": "Older Open",
                        "isDefault": false,
                        "archived": false,
                        "level": null,
                        "createdAt": 50,
                        "updatedAt": 90
                    }],
                    "before": null
                })),
            ),
            ApplyOutcome::Updated
        );
        assert!(state.bots[0].chats.iter().any(|c| c.id == "chat_open_old"));
        assert!(
            state.bots[0]
                .chat_page
                .as_ref()
                .unwrap()
                .open_before
                .is_none()
        );

        // 2. Async bot.changed carrying only the newest window keeps the already-loaded older open chat
        //    and preserves its further openBefore=None cursor!
        let mut pushed = bot_val.clone();
        pushed["name"] = json!("Alpha Updated");
        assert_eq!(
            state.apply_push_event(json!({ "event": "botChanged", "bot": pushed })),
            ApplyOutcome::Updated
        );
        assert_eq!(state.bots[0].name, "Alpha Updated");
        assert!(state.bots[0].chats.iter().any(|c| c.id == "chat_open_old"));
        assert!(
            state.bots[0]
                .chat_page
                .as_ref()
                .unwrap()
                .open_before
                .is_none()
        );

        // 3. Selecting the older chat and refreshing bots.list keeps the shown older chat via keep_shown_bot_chat.
        state.selected_chat_id = Some("chat_open_old".into());
        state.list_pending = Some(PendingSlot { token: 3, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                3,
                Ok(json!({ "bots": [bot_val.clone()], "requests": [], "requestsBefore": {} })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.selected_chat_id.as_deref(), Some("chat_open_old"));
        assert!(state.bots[0].chats.iter().any(|c| c.id == "chat_open_old"));

        // 4. Async bot.changed naming chat_open_old in chatPage.removed drops it cleanly and resets selection.
        let mut removed_bot = bot_val.clone();
        removed_bot["chatPage"]["removed"] = json!(["chat_open_old"]);
        assert_eq!(
            state.apply_push_event(json!({ "event": "botChanged", "bot": removed_bot })),
            ApplyOutcome::Updated
        );
        assert!(!state.bots[0].chats.iter().any(|c| c.id == "chat_open_old"));
        assert_eq!(state.selected_chat_id, None);

        // 5. Archiving a renamed blank chat (no sessionId): host deletes it and names it in removed;
        //    GPUI drops it cleanly and falls back to the main chat.
        let mut with_blank = bot_val.clone();
        with_blank["chats"].as_array_mut().unwrap().push(json!({
            "id": "chat_blank_1",
            "kind": "user",
            "sessionId": null,
            "title": "Draft Title",
            "isDefault": false,
            "archived": false,
            "level": null,
            "createdAt": 250,
            "updatedAt": 260
        }));
        assert_eq!(
            state.apply_push_event(json!({ "event": "botChanged", "bot": with_blank })),
            ApplyOutcome::Updated
        );
        state.selected_chat_id = Some("chat_blank_1".into());
        state.mutation_pending = Some(MutationPending {
            token: 4,
            id: 0,
            kind: MutationKind::ArchiveChat {
                bot_id: "b1".into(),
                chat_id: "chat_blank_1".into(),
            },
        });
        let mut after_blank_archive = bot_val.clone();
        after_blank_archive["chatPage"]["removed"] = json!(["chat_blank_1"]);
        assert_eq!(
            state.apply_response(0, 4, Ok(json!({ "bot": after_blank_archive }))),
            ApplyOutcome::Updated
        );
        assert!(!state.bots[0].chats.iter().any(|c| c.id == "chat_blank_1"));
        assert_eq!(state.selected_chat_id, None);

        // 6. On-demand locate_chat_id loads an older archived chat; empty locate drops a vanished chat.
        state.selected_chat_id = Some("chat_arch_old".into());
        state.chats_page_pending = Some(ChatsPagePending {
            token: 5,
            id: 0,
            bot_id: "b1".into(),
            archived: false,
            from: None,
            locate_chat_id: Some("chat_arch_old".into()),
        });
        assert_eq!(
            state.apply_response(
                0,
                5,
                Ok(json!({
                    "botId": "b1",
                    "archived": true,
                    "chats": [{
                        "id": "chat_arch_old",
                        "kind": "user",
                        "sessionId": "sess_arch_old",
                        "title": "Old Archived",
                        "isDefault": false,
                        "archived": true,
                        "level": null,
                        "createdAt": 10,
                        "updatedAt": 20
                    }],
                    "before": null
                })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.selected_chat_id.as_deref(), Some("chat_arch_old"));
        assert!(state.bots[0].chats.iter().any(|c| c.id == "chat_arch_old"));
    }

    #[test]
    fn bot_chat_trigger_detects_slash_and_mentions_safely() {
        assert_eq!(
            active_bot_chat_trigger("/rev"),
            Some(ChatComposerTrigger::Slash("rev"))
        );
        assert_eq!(
            active_bot_chat_trigger("  /"),
            Some(ChatComposerTrigger::Slash(""))
        );
        assert_eq!(active_bot_chat_trigger("/review now"), None);
        assert_eq!(
            active_bot_chat_trigger("ask @dev"),
            Some(ChatComposerTrigger::Mention {
                start: 4,
                query: "dev"
            })
        );
        assert_eq!(
            active_bot_chat_trigger("帮我找＠qa"),
            Some(ChatComposerTrigger::Mention {
                start: "帮我找".len(),
                query: "qa"
            })
        );
        assert_eq!(active_bot_chat_trigger("email@example.com"), None);
        assert!(WorkSourceFilter::Main.matches("main"));
        assert!(WorkSourceFilter::Main.matches("mention"));
        assert!(!WorkSourceFilter::Channel.matches("main"));
        assert!(WorkSourceFilter::Handoff.matches("handoff"));
    }

    #[test]
    fn grant_asks_handoffs_relocation_work_actions_and_export_state() {
        let mut state = State::default();
        let mut bot_val = sample_bot_json("b1", "Alpha", false);
        bot_val["grantHolds"] = json!([{
            "id": "h_0",
            "kind": "ssh",
            "label": "Prod Box",
            "was": "read",
            "targetId": "ssh-srv-1"
        }]);
        bot_val["grantAsks"] = json!([{
            "sessionId": "sess_main_1",
            "entryId": "e_ask_1",
            "kind": "target",
            "projectName": "repo-b",
            "hostId": null,
            "hostName": "This Mac",
            "level": "write",
            "expiresAt": 999999
        }]);
        bot_val["handoffs"] = json!([{
            "id": "ho_1",
            "fromBotId": "b1",
            "toBotId": "b2",
            "title": "Check docs",
            "status": "running",
            "createdAt": 100
        }]);
        bot_val["relocatedTo"] = json!({
            "hostId": "host_remote_1",
            "hostName": "Linux Box",
            "movedAt": 200
        });
        bot_val["createdBy"] = json!({
            "kind": "agent",
            "botId": null,
            "request": "Make a release bot"
        });
        let req_val = json!({
            "id": "r1",
            "botId": "b1",
            "title": "Run tests",
            "status": "delivered",
            "sourceKind": "main",
            "projectName": "kettu",
            "workspace": false,
            "extraFolder": false,
            "remoteHost": false,
            "agentId": "codex",
            "level": "commands",
            "sessionId": "sess_w1",
            "summary": "All green",
            "errorKind": null,
            "archived": false
        });

        state.list_pending = Some(PendingSlot { token: 1, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                1,
                Ok(json!({ "bots": [bot_val], "requests": [req_val], "requestsBefore": {} })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.bots[0].grant_asks.len(), 1);
        assert_eq!(
            state.bots[0].grant_holds[0].target_id.as_deref(),
            Some("ssh-srv-1")
        );
        assert_eq!(state.bots[0].handoffs.len(), 1);
        assert_eq!(
            state.bots[0]
                .relocated_to
                .as_ref()
                .and_then(|r| r.host_id.as_deref()),
            Some("host_remote_1")
        );
        assert!(state.requests[0].can_delete());

        // Archive + Undo banner state
        state.mutation_pending = Some(MutationPending {
            token: 2,
            id: 0,
            kind: MutationKind::ArchiveRequests {
                bot_id: "b1".into(),
                request_ids: vec!["r1".into()],
            },
        });
        assert_eq!(
            state.apply_response(0, 2, Ok(json!({ "requests": [] }))),
            ApplyOutcome::Updated
        );
        assert!(state.requests[0].archived);
        assert_eq!(
            state.last_archived_requests,
            Some(("b1".into(), vec!["r1".into()]))
        );

        // Export returns ExportedBot outcome
        state.mutation_pending = Some(MutationPending {
            token: 3,
            id: 0,
            kind: MutationKind::ExportBot("b1".into()),
        });
        assert_eq!(
            state.apply_response(
                0,
                3,
                Ok(json!({ "fileName": "alpha.zip", "base64": "UEsDBA==" })),
            ),
            ApplyOutcome::ExportedBot {
                file_name: "alpha.zip".into(),
                base64: "UEsDBA==".into(),
            }
        );

        // CopyAsMySession returns CopiedWorkSession outcome
        state.confirm_copy_work_session = Some(("b1".into(), "sess_w1".into(), "Run tests".into()));
        state.mutation_pending = Some(MutationPending {
            token: 4,
            id: 0,
            kind: MutationKind::CopyAsMySession("b1".into()),
        });
        assert_eq!(
            state.apply_response(0, 4, Ok(json!({ "sessionId": "sess_copied_1" }))),
            ApplyOutcome::CopiedWorkSession {
                session_id: "sess_copied_1".into(),
            }
        );
        assert!(state.confirm_copy_work_session.is_none());

        // DeleteRequests removes finished record
        state.confirm_delete_request = Some(("b1".into(), "r1".into()));
        state.mutation_pending = Some(MutationPending {
            token: 5,
            id: 0,
            kind: MutationKind::DeleteRequests("b1".into()),
        });
        assert_eq!(
            state.apply_response(0, 5, Ok(json!({ "deletedRequestIds": ["r1"] }))),
            ApplyOutcome::Updated
        );
        assert!(state.requests.is_empty());
        assert!(state.confirm_delete_request.is_none());

        // Batch idle delete continues queue
        state.idle_delete_queue = vec!["b2".into()];
        state.mutation_pending = Some(MutationPending {
            token: 6,
            id: 0,
            kind: MutationKind::Delete("b1".into()),
        });
        assert_eq!(
            state.apply_response(0, 6, Ok(json!({ "botId": "b1" }))),
            ApplyOutcome::DeletedBotContinueIdle
        );
        assert!(state.bots.is_empty());
    }

    #[test]
    fn takeover_request_sanitizes_image_avatar_and_strips_host_prefix() {
        let bot: LiveBot = serde_json::from_value(json!({
            "id": "host-remote-1::bot_abc",
            "name": "Ops",
            "handle": "ops",
            "description": "Nightly watcher",
            "avatar": { "kind": "image", "palette": "indigo", "isImage": true },
            "agentId": "codex:default",
            "model": "gpt-5",
            "effort": "high",
            "roleMarkdown": "# Ops\nWatch logs.",
            "limits": { "maxConcurrent": 2, "maxDaily": 50, "timeLimitMinutes": 30 },
            "idleEligible": true,
            "createdAt": 100
        }))
        .unwrap();
        let req = build_bot_takeover_request(&bot);
        assert_eq!(req.bot_id, "host-remote-1::bot_abc");
        assert_eq!(req.raw_bot_id, "bot_abc");
        assert_eq!(req.handle, "ops");
        assert_eq!(req.fallback["agentId"], "codex");
        assert_eq!(
            req.fallback["avatar"],
            json!({ "kind": "preset", "preset": "fox", "palette": "fox" })
        );
        assert_eq!(req.fallback["limits"]["maxDaily"], 50);

        // Pack avatar preserves mode, validated file (or safe default), packId, avatarId, palette.
        let pack_bot: LiveBot = serde_json::from_value(json!({
            "id": "host-remote-1::bot_pack",
            "name": "Fox Pack",
            "handle": "fox-pack",
            "avatar": {
                "kind": "pack",
                "packId": "linecraft",
                "avatarId": "fox-hero",
                "mode": "tinted",
                "file": "avatar-idle.webp",
                "palette": "indigo",
                "isImage": true
            },
            "agentId": "codex"
        }))
        .unwrap();
        let pack_req = build_bot_takeover_request(&pack_bot);
        assert_eq!(
            pack_req.fallback["avatar"],
            json!({
                "kind": "pack",
                "packId": "linecraft",
                "avatarId": "fox-hero",
                "mode": "tinted",
                "file": "avatar-idle.webp",
                "palette": "indigo"
            })
        );

        // Missing or unsafe file falls back to canonical safe `avatar-idle.svg` and valid mode.
        let pack_default: LiveBot = serde_json::from_value(json!({
            "id": "bot_pack2",
            "name": "Pack Default",
            "handle": "pack-default",
            "avatar": {
                "kind": "pack",
                "packId": "origami-plus",
                "avatarId": "cat",
                "file": "../escape.svg",
                "palette": "amber",
                "isImage": true
            },
            "agentId": "codex"
        }))
        .unwrap();
        let pack_default_req = build_bot_takeover_request(&pack_default);
        assert_eq!(
            pack_default_req.fallback["avatar"],
            json!({
                "kind": "pack",
                "packId": "origami-plus",
                "avatarId": "cat",
                "mode": "fullBleed",
                "file": "avatar-idle.svg",
                "palette": "amber"
            })
        );
    }

    #[test]
    fn idle_selector_excludes_routine_owners_and_sorts_oldest_first() {
        let b1: LiveBot = serde_json::from_value(json!({
            "id": "b1",
            "name": "Newer",
            "handle": "newer",
            "agentId": "codex",
            "idleEligible": true,
            "lastActivityAt": 500,
            "createdAt": 100
        }))
        .unwrap();
        let b2: LiveBot = serde_json::from_value(json!({
            "id": "b2",
            "name": "Oldest",
            "handle": "oldest",
            "agentId": "codex",
            "idleEligible": true,
            "lastActivityAt": 200,
            "createdAt": 100
        }))
        .unwrap();
        let b3: LiveBot = serde_json::from_value(json!({
            "id": "b3",
            "name": "HasRoutine",
            "handle": "has-routine",
            "agentId": "codex",
            "idleEligible": true,
            "lastActivityAt": 50,
            "createdAt": 50
        }))
        .unwrap();
        let bots = vec![b1, b2, b3];
        let routine_owners: HashSet<&str> = ["b3"].into_iter().collect();
        let selected = select_idle_live_bots(&bots, &routine_owners);
        let ids: Vec<&str> = selected.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, vec!["b2", "b1"]);
    }

    #[test]
    fn bot_routine_grant_level_and_permission_mode_cap_match_upstream() {
        let bot: LiveBot = serde_json::from_value(json!({
            "id": "b1",
            "name": "Dev",
            "handle": "dev",
            "agentId": "codex",
            "projectGrants": [
                { "hostId": null, "hostName": "", "path": "/repo/app", "name": "app", "level": "write" }
            ],
            "folderGrants": [
                { "hostId": null, "hostName": "", "path": "/data/logs", "name": "logs", "level": "read" }
            ]
        }))
        .unwrap();
        // Own workspace => Full
        assert_eq!(bot_routine_grant_level(&bot, None), Some(BotLevel::Full));
        assert!(bot_routine_permission_allowed(
            "full-access",
            Some(BotLevel::Full)
        ));
        // Project with write grant => caps auto/full-access down to accept-edits
        let proj_grant = bot_routine_grant_level(&bot, Some("/repo/app"));
        assert_eq!(proj_grant, Some(BotLevel::Write));
        assert!(bot_routine_permission_allowed("accept-edits", proj_grant));
        assert!(!bot_routine_permission_allowed("auto", proj_grant));
        assert_eq!(
            cap_bot_routine_permission_mode(Some("full-access"), proj_grant),
            Some("accept-edits")
        );
        // Folder with read grant => caps to ask
        let folder_grant = bot_routine_grant_level(&bot, Some("/data/logs"));
        assert_eq!(folder_grant, Some(BotLevel::Read));
        assert_eq!(
            cap_bot_routine_permission_mode(Some("auto"), folder_grant),
            Some("ask")
        );
        // Unrelated path => None
        let ungranted = bot_routine_grant_level(&bot, Some("/repo/other"));
        assert_eq!(ungranted, None);
        assert!(!bot_routine_permission_allowed("ask", ungranted));
        assert_eq!(
            cap_bot_routine_permission_mode(Some("ask"), ungranted),
            None
        );
    }

    #[test]
    fn bot_create_prefill_normalizes_draft_and_settles_proposal_on_create() {
        let prefill = BotCreatePrefill {
            name: "  Release Helper  ".into(),
            handle: "Release Helper!".into(),
            description: "Watches release pipelines".into(),
            avatar: Some(LiveBotAvatar {
                kind: "preset".into(),
                preset: Some("owl".into()),
                palette: "indigo".into(),
                ..LiveBotAvatar::default()
            }),
            agent_id: None,
            model: Some("gpt-5".into()),
            effort: Some("high".into()),
            chat_level: Some(BotLevel::Write),
            project_grants: vec![("/repo/app".into(), BotLevel::Commands)],
            limits: Some(LiveBotLimits {
                max_concurrent: Some(2),
                max_daily: Some(40),
                ..LiveBotLimits::default()
            }),
            role_markdown: "# Release Helper\nCheck tags.".into(),
            sync_mode: Some("replica".into()),
            proposal: Some(BotCreateProposal {
                session_id: "sess_1".into(),
                entry_id: "entry_9".into(),
                host_id: None,
            }),
            ..BotCreatePrefill::default()
        };
        let (draft, name, handle, desc, _mono, role) =
            form_draft_from_prefill(&prefill, "codex".into());
        assert_eq!(name, "Release Helper");
        assert_eq!(handle, "release-helper");
        assert_eq!(desc, "Watches release pipelines");
        assert_eq!(role, "# Release Helper\nCheck tags.");
        assert_eq!(draft.agent_id, "codex");
        assert_eq!(draft.preset, BotPreset::Owl);
        assert_eq!(draft.palette, BotPalette::Indigo);
        assert!(draft.handle_touched);
        assert_eq!(draft.sync_mode, "replica");
        assert_eq!(draft.project_grants.len(), 1);
        assert_eq!(draft.limits.max_daily, Some(40));

        let mut state = State {
            mode: LiveBotMode::Create,
            form: draft,
            mutation_pending: Some(MutationPending {
                token: 11,
                id: 0,
                kind: MutationKind::Create,
            }),
            ..State::default()
        };
        assert_eq!(
            state.apply_response(
                0,
                11,
                Ok(json!({
                    "bot": {
                        "id": "bot_new_9",
                        "name": "Release Helper",
                        "handle": "release-helper",
                        "agentId": "codex"
                    }
                })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.selected_bot_id.as_deref(), Some("bot_new_9"));
        let settled = state.created_bot_proposal.take().expect("proposal settled");
        assert_eq!(settled.bot_id, "bot_new_9");
        assert_eq!(settled.proposal.session_id, "sess_1");
        assert_eq!(settled.proposal.entry_id, "entry_9");

        state.proposal_settle_pending = Some(PendingSlot { token: 12, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                12,
                Ok(json!({
                    "action": "settleCreateProposal",
                    "ok": true,
                    "botId": "bot_new_9",
                    "sessionId": "sess_1",
                    "entryId": "entry_9"
                })),
            ),
            ApplyOutcome::ProposalSettled(Ok(()))
        );
        assert!(state.proposal_settle_pending.is_none());

        state.proposal_settle_pending = Some(PendingSlot { token: 13, id: 0 });
        assert_eq!(
            state.apply_response(0, 13, Err("not_found".into())),
            ApplyOutcome::ProposalSettled(Err("not_found".into()))
        );

        let provenance = LiveBotCreatedBy {
            kind: "bot".into(),
            at: Some(1_700_000_000_000),
            bot_id: Some("bot_proposer".into()),
            bot_name: Some("Lead Bot".into()),
            session_id: Some("sess_1".into()),
            session_title: Some("Release planning".into()),
            request: Some("Create a release helper".into()),
        };
        assert_eq!(
            provenance.to_wire_json(),
            json!({
                "kind": "bot",
                "at": 1_700_000_000_000u64,
                "botId": "bot_proposer",
                "botName": "Lead Bot",
                "sessionId": "sess_1",
                "sessionTitle": "Release planning",
                "request": "Create a release helper"
            })
        );
    }

    #[test]
    fn bot_mode_allowed_by_ceiling_matches_upstream_rules() {
        assert!(bot_mode_allowed_by_ceiling(
            "codex",
            "agent-full-access",
            BotLevel::Full
        ));
        assert!(!bot_mode_allowed_by_ceiling(
            "codex",
            "agent-full-access",
            BotLevel::Commands
        ));
        assert!(bot_mode_allowed_by_ceiling(
            "codex",
            "agent",
            BotLevel::Commands
        ));
        assert!(!bot_mode_allowed_by_ceiling(
            "codex",
            "agent",
            BotLevel::Write
        ));
        assert!(bot_mode_allowed_by_ceiling(
            "codex",
            "workspace-write",
            BotLevel::Write
        ));
        assert!(!bot_mode_allowed_by_ceiling(
            "codex",
            "workspace-write",
            BotLevel::Read
        ));
        assert!(bot_mode_allowed_by_ceiling(
            "codex",
            "read-only",
            BotLevel::Read
        ));
        assert!(bot_mode_allowed_by_ceiling(
            "claude-code:pro",
            "acceptEdits",
            BotLevel::Write
        ));
        assert!(!bot_mode_allowed_by_ceiling(
            "claude-code:pro",
            "bypassPermissions",
            BotLevel::Commands
        ));
    }

    #[test]
    fn rich_transcript_entries_deserialize_errors_tools_diffs_permissions_and_bot_cards() {
        let entries: Vec<LiveTranscriptEntry> = serde_json::from_value(json!([
            {
                "kind": "error",
                "id": "err_1",
                "text": "Daily token quota reached.",
                "title": "Quota exhausted",
                "detail": "Daily token quota reached.",
                "cause": "out_of_credit"
            },
            {
                "kind": "tool",
                "id": "tool_1",
                "text": "Edit src/app.ts",
                "title": "Edit src/app.ts",
                "toolKind": "edit",
                "status": "in_progress",
                "locations": ["src/app.ts:12"],
                "outputSummary": "Applied 1 hunk",
                "diffs": [{ "path": "src/app.ts", "added": 2, "removed": 1, "patch": "-old\n+new" }],
                "permission": {
                    "requestId": "perm_1",
                    "risky": true,
                    "risk": "risky",
                    "reason": "Edits source file",
                    "options": [{ "id": "allow_once", "name": "Allow once", "kind": "allow_once", "preferred": true }]
                }
            },
            {
                "kind": "bot_delivery",
                "id": "deliv_1",
                "text": "Fix login redirect",
                "title": "Fix login redirect",
                "requestId": "req_1",
                "projectName": "web",
                "branch": "bot/fix-login",
                "sessionId": "sess_w1",
                "delivery": {
                    "summary": "Fixed OAuth check",
                    "added": 18,
                    "removed": 4,
                    "files": 2,
                    "checks": [{ "name": "vitest", "ok": true, "count": 14 }],
                    "steps": []
                }
            },
            {
                "kind": "bot_target_access",
                "id": "ask_1",
                "text": "payments — Need webhook test",
                "title": "payments",
                "status": "pending",
                "grantAsk": {
                    "askKind": "target",
                    "targetName": "payments",
                    "hostName": "This computer",
                    "level": "write",
                    "reason": "Need webhook test",
                    "outcome": null
                }
            }
        ]))
        .expect("deserialize rich transcript");

        assert_eq!(entries[0].title.as_deref(), Some("Quota exhausted"));
        assert_eq!(
            entries[0].detail.as_deref(),
            Some("Daily token quota reached.")
        );
        assert_eq!(entries[1].diffs.len(), 1);
        assert_eq!(entries[1].diffs[0].path, "src/app.ts");
        assert_eq!(
            entries[1]
                .permission
                .as_ref()
                .map(|p| p.request_id.as_str()),
            Some("perm_1")
        );
        assert_eq!(entries[2].delivery.as_ref().and_then(|d| d.added), Some(18));
        assert_eq!(
            entries[3]
                .grant_ask
                .as_ref()
                .map(|g| g.target_name.as_str()),
            Some("payments")
        );
    }

    #[test]
    fn chat_prompt_stash_swaps_restores_and_caps_entries() {
        let mut state = State::default();
        let key = ("bot_1".to_string(), "chat_1".to_string());
        assert!(!state.stash_draft_for(key.clone(), "   ".into(), Vec::new()));

        let att = BotChatAttachment {
            id: state.next_chat_item_id(),
            kind: BotChatAttachmentKind::File,
            name: "README.md".into(),
            path: Some("/repo/README.md".into()),
            mime_type: None,
            data_base64: None,
        };
        assert!(state.stash_draft_for(key.clone(), "First draft".into(), vec![att.clone()]));
        let stash_id = state.chat_stashes[&key][0].id;

        let restored = state
            .restore_stash_for(&key, stash_id, "Current typing".into(), Vec::new())
            .expect("restored stash");
        assert_eq!(restored.text, "First draft");
        assert_eq!(restored.attachments.len(), 1);
        assert_eq!(state.chat_stashes[&key].len(), 1);
        assert_eq!(state.chat_stashes[&key][0].text, "Current typing");
    }

    #[test]
    fn send_chat_clears_attachments_and_start_mode_and_chat_mutations_reload_history() {
        let mut state = State {
            selected_bot_id: Some("bot_1".into()),
            selected_chat_id: Some("chat_1".into()),
            chat_start_mode: Some("workspace-write".into()),
            ..State::default()
        };
        let att_id = state.next_chat_item_id();
        state.chat_attachments.insert(
            ("bot_1".into(), "chat_1".into()),
            vec![BotChatAttachment {
                id: att_id,
                kind: BotChatAttachmentKind::File,
                name: "a.txt".into(),
                path: Some("/tmp/a.txt".into()),
                mime_type: None,
                data_base64: None,
            }],
        );
        state.mutation_pending = Some(MutationPending {
            token: 31,
            id: 0,
            kind: MutationKind::SendChat {
                bot_id: "bot_1".into(),
                chat_key: "chat_1".into(),
            },
        });
        let outcome = state.apply_response(
            0,
            31,
            Ok(json!({
                "botId": "bot_1",
                "chatId": "chat_1",
                "sessionId": "sess_1",
                "bot": {
                    "id": "bot_1",
                    "name": "Alpha",
                    "handle": "alpha",
                    "agentId": "codex"
                }
            })),
        );
        assert!(matches!(outcome, ApplyOutcome::SentChat { .. }));
        assert!(state.chat_attachments.is_empty());
        assert!(state.chat_start_mode.is_none());

        state.mutation_pending = Some(MutationPending {
            token: 32,
            id: 0,
            kind: MutationKind::CancelChat {
                bot_id: "bot_1".into(),
                session_id: "sess_1".into(),
            },
        });
        assert_eq!(
            state.apply_response(0, 32, Ok(json!({ "action": "cancelChat" }))),
            ApplyOutcome::ReloadHistory {
                bot_id: "bot_1".into(),
                session_id: "sess_1".into(),
            }
        );
    }

    #[test]
    fn avatar_runtime_wiring_handles_svg_states_crop_and_expression_transitions() {
        let mut state = State::default();
        let light = Theme {
            dark: false,
            zh: false,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        };

        let bot_running: LiveBot = serde_json::from_value(json!({
            "id": "bot_svg",
            "name": "Vector Fox",
            "handle": "vector-fox",
            "agentId": "codex",
            "status": "running",
            "avatar": {
                "kind": "pack",
                "packId": "linecraft",
                "avatarId": "fox",
                "mode": "tinted",
                "palette": "indigo",
                "states": ["idle", "working", "done"],
                "isImage": true
            }
        }))
        .expect("deserialize pack bot");
        assert_eq!(bot_running.avatar.mode.as_deref(), Some("tinted"));
        assert_eq!(bot_running.avatar.available_expression_states().len(), 3);

        // BotChanged running -> idle transitions expression tracker to Done.
        assert_eq!(
            state.apply_response(
                0,
                0,
                Ok(json!({ "event": "botChanged", "bot": {
                    "id": "bot_svg",
                    "name": "Vector Fox",
                    "handle": "vector-fox",
                    "agentId": "codex",
                    "status": "running",
                    "avatar": {
                        "kind": "pack",
                        "packId": "linecraft",
                        "avatarId": "fox",
                        "mode": "tinted",
                        "palette": "indigo",
                        "states": ["idle", "working", "done"],
                        "isImage": true
                    }
                }}))
            ),
            ApplyOutcome::Ignored // Not yet loaded
        );
        state.loaded = true;
        state.upsert_bot(bot_running);
        assert_eq!(
            state.bot_expression_state(&state.bots[0], false),
            BotAvatarExpressionState::Working
        );

        let mut bot_idle = state.bots[0].clone();
        bot_idle.status = "idle".into();
        state.upsert_bot(bot_idle);
        assert_eq!(
            state.bot_expression_state(&state.bots[0], false),
            BotAvatarExpressionState::Done
        );

        // Concurrent readAvatar routes DecodeAvatar with tint_hex and crop.
        let plan = state
            .avatar
            .plan_read(
                AvatarReadTarget {
                    bot_id: "bot_svg",
                    avatar: &state.bots[0].avatar,
                    mode: state.bots[0].avatar.mode.as_deref(),
                    state: BotAvatarExpressionState::Working,
                    resolved_file: None,
                    crop: Some(AvatarCrop {
                        x: 5.0,
                        y: -5.0,
                        scale: 1.5,
                    }),
                },
                light,
            )
            .expect("plan read");
        state.avatar.track_read(99, 0, plan);
        let outcome = state.apply_response(
            0,
            99,
            Ok(json!({
                "action": "readAvatar",
                "botId": "bot_svg",
                "state": "working",
                "dataUrl": "data:image/svg+xml;base64,PHN2Zy8+"
            })),
        );
        match outcome {
            ApplyOutcome::DecodeAvatar {
                data_url,
                crop,
                tint_hex,
                ..
            } => {
                assert!(data_url.starts_with("data:image/svg+xml;base64,"));
                assert_eq!(
                    crop,
                    Some(AvatarCrop {
                        x: 5.0,
                        y: -5.0,
                        scale: 1.5
                    })
                );
                assert!(tint_hex.is_some());
            }
            other => panic!("expected DecodeAvatar, got {other:?}"),
        }

        // UploadAvatar response closes crop_modal and stores updated crop on LiveBotAvatar.
        let mut modal = AvatarCropModalState::open("bot_svg".into(), PathBuf::from("hero.png"));
        modal.submitting = true;
        state.avatar.crop_modal = Some(modal);
        state.mutation_pending = Some(MutationPending {
            token: 100,
            id: 0,
            kind: MutationKind::UploadAvatar("bot_svg".into()),
        });
        assert_eq!(
            state.apply_response(
                0,
                100,
                Ok(json!({
                    "bot": {
                        "id": "bot_svg",
                        "name": "Vector Fox",
                        "handle": "vector-fox",
                        "agentId": "codex",
                        "status": "idle",
                        "avatar": {
                            "kind": "image",
                            "palette": "fox",
                            "crop": { "x": 12.0, "y": -8.0, "scale": 1.5 },
                            "isImage": true
                        }
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert!(state.avatar.crop_modal.is_none());
        assert_eq!(
            state.bots[0].avatar.crop,
            Some(AvatarCrop {
                x: 12.0,
                y: -8.0,
                scale: 1.5
            })
        );
    }
}
