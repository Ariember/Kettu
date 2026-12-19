//! Live Bots state, host service responses, and pure validation helpers for GPUI `--live`.
mod channels;
use std::collections::HashMap;

use gpui::{App, Context, Entity, Subscription, Window};
use gpui_component::input::{InputState, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Page, Workbench, pages::kit::BotPalette, ui::Theme};

const MAX_NAME_CHARS: usize = 60;
const MAX_ROLE_CHARS: usize = 20_000;
const MAX_CHAT_CHARS: usize = 32_768;
const MAX_CHAT_TITLE_CHARS: usize = 120;
const DEFAULT_CHAT_DRAFT_KEY: &str = "__default__";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SafeLevel {
    #[default]
    Read,
    Write,
    Commands,
}

impl SafeLevel {
    pub(crate) const ALL: [Self; 3] = [Self::Read, Self::Write, Self::Commands];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Commands => "commands",
        }
    }

    pub(crate) fn try_from_wire(raw: &str) -> Option<Self> {
        match raw {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "commands" => Some(Self::Commands),
            _ => None,
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Read => Self::Write,
            Self::Write => Self::Commands,
            Self::Commands => Self::Read,
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Read => t.tr("Read only", "只读"),
            Self::Write => t.tr("Read-write files", "读写文件"),
            Self::Commands => t.tr("Read-write + commands", "读写 + 命令"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FormGrantLevel {
    Safe(SafeLevel),
    /// Preserves an existing unrepresentable host grant level (such as `"full"`) until the user
    /// explicitly lowers or removes it.
    KeepExisting(String),
}

impl FormGrantLevel {
    pub(crate) fn from_existing(raw: &str) -> Self {
        SafeLevel::try_from_wire(raw)
            .map(Self::Safe)
            .unwrap_or_else(|| Self::KeepExisting(raw.to_string()))
    }

    pub(crate) fn cycle_safe(&self) -> Self {
        match self {
            Self::Safe(lvl) => Self::Safe(lvl.next()),
            Self::KeepExisting(_) => Self::Safe(SafeLevel::Read),
        }
    }

    pub(crate) fn label(&self, t: Theme) -> &'static str {
        match self {
            Self::Safe(lvl) => lvl.label(t),
            Self::KeepExisting(raw) => grant_level_label(raw, t),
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

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotAvatar {
    #[serde(default)]
    pub(crate) palette: String,
    #[serde(default)]
    pub(crate) text: Option<String>,
    #[serde(default)]
    pub(crate) is_image: bool,
}

impl LiveBotAvatar {
    pub(crate) fn palette(&self) -> BotPalette {
        palette_from_wire(&self.palette)
    }

    pub(crate) fn badge_name<'a>(&'a self, fallback_name: &'a str) -> &'a str {
        self.text
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_name)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotProjectGrant {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) level: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveBotLimits {
    pub(crate) max_concurrent: Option<u64>,
    pub(crate) max_daily: Option<u64>,
    pub(crate) time_limit_minutes: Option<u64>,
    pub(crate) max_unattended_rounds: Option<u64>,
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
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

#[derive(Clone, Debug, Deserialize)]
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
    pub(crate) role_markdown: String,
    pub(crate) role_hash: Option<String>,
    pub(crate) chat_level: Option<String>,
    #[serde(default)]
    pub(crate) project_grants: Vec<LiveBotProjectGrant>,
    #[serde(default)]
    pub(crate) other_grant_count: usize,
    pub(crate) main_session_id: Option<String>,
    pub(crate) default_chat_id: Option<String>,
    #[serde(default)]
    pub(crate) chats: Vec<LiveBotChat>,
    #[serde(default)]
    pub(crate) channel_chat_count: usize,
    #[serde(default)]
    pub(crate) channels: Vec<LiveBotChannelStatus>,
    #[serde(default)]
    pub(crate) active_count: usize,
    #[serde(default)]
    pub(crate) needs_you_count: usize,
    #[serde(default)]
    pub(crate) pending_host_count: usize,
    #[serde(default)]
    pub(crate) today_count: usize,
    #[serde(default)]
    pub(crate) memory_count: usize,
    #[serde(default)]
    pub(crate) limits: LiveBotLimits,
    #[serde(default)]
    last_activity_at: Option<u64>,
    #[serde(default)]
    created_at: u64,
}

impl LiveBot {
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
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTranscriptEntry {
    pub(crate) kind: String,
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) text: String,
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) streaming: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveBotMode {
    #[default]
    Browse,
    Create,
    Edit(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveDetailTab {
    #[default]
    Chat,
    Work,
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

pub(crate) fn channel_state_label(state: &str, t: Theme) -> &'static str {
    match state {
        "connected" => t.tr("Connected", "已连接"),
        "connecting" => t.tr("Connecting", "连接中"),
        "reconnecting" => t.tr("Reconnecting", "重连中"),
        "error" => t.tr("Error", "异常"),
        _ => t.tr("Off", "未开启"),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EditBaseline {
    pub(crate) name: String,
    pub(crate) handle: String,
    pub(crate) palette: BotPalette,
    pub(crate) has_image_avatar: bool,
    pub(crate) agent_id: String,
    pub(crate) chat_level: Option<String>,
    pub(crate) role_markdown: String,
    pub(crate) role_hash: Option<String>,
    pub(crate) project_grants: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BotFormDraft {
    pub(crate) palette: BotPalette,
    pub(crate) palette_open: bool,
    pub(crate) palette_touched: bool,
    pub(crate) handle_touched: bool,
    pub(crate) agent_id: String,
    pub(crate) chat_level: Option<SafeLevel>,
    pub(crate) chat_level_touched: bool,
    pub(crate) project_grants: Vec<(String, FormGrantLevel)>,
    pub(crate) baseline: Option<EditBaseline>,
}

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
    if form.palette_touched && (baseline.has_image_avatar || form.palette != baseline.palette) {
        map.insert("palette".into(), json!(palette_as_wire(form.palette)));
        changed = true;
    }
    if form.agent_id != baseline.agent_id {
        map.insert("agentId".into(), json!(form.agent_id));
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
    if form.chat_level_touched
        && let Some(lvl) = form.chat_level
        && baseline.chat_level.as_deref() != Some(lvl.as_wire())
    {
        map.insert("chatLevel".into(), json!(lvl.as_wire()));
        changed = true;
    }

    let mut set_grants = Vec::new();
    for (path, level) in &form.project_grants {
        if let FormGrantLevel::Safe(safe) = level {
            let initial = baseline
                .project_grants
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, l)| l.as_str());
            if initial != Some(safe.as_wire()) {
                set_grants.push(json!({ "path": path, "level": safe.as_wire() }));
            }
        }
    }
    let mut remove_grants = Vec::new();
    for (path, _) in &baseline.project_grants {
        if !form.project_grants.iter().any(|(p, _)| p == path) {
            remove_grants.push(json!(path));
        }
    }
    if !set_grants.is_empty() || !remove_grants.is_empty() {
        let mut grant_changes = serde_json::Map::new();
        if !set_grants.is_empty() {
            grant_changes.insert("set".into(), Value::Array(set_grants));
        }
        if !remove_grants.is_empty() {
            grant_changes.insert("remove".into(), Value::Array(remove_grants));
        }
        map.insert("grantChanges".into(), Value::Object(grant_changes));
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
pub(crate) enum MutationKind {
    Create,
    Update(String),
    SetPaused(String),
    NewChat(String),
    RenameChat { bot_id: String, chat_id: String },
    ArchiveChat { bot_id: String, chat_id: String },
    RestoreChat { bot_id: String, chat_id: String },
    SetDefaultChat { bot_id: String, chat_id: String },
    SendChat { bot_id: String, chat_key: String },
    CancelRequest(String),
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
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotResponse {
    bot: LiveBot,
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
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Ignored,
    Updated,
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
}

#[derive(Default)]
pub(crate) struct State {
    channel_settings: channels::State,
    pub(crate) bots: Vec<LiveBot>,
    pub(crate) requests: Vec<LiveBotRequest>,
    pub(crate) selected_bot_id: Option<String>,
    pub(crate) selected_chat_id: Option<String>,
    pub(crate) show_archived_chats: bool,
    pub(crate) renaming_chat: Option<(String, String)>,
    pub(crate) confirm_cancel_request: Option<(String, String)>,
    pub(crate) detail_tab: LiveDetailTab,
    pub(crate) work_filter: WorkFilter,
    pub(crate) mode: LiveBotMode,
    pub(crate) form: BotFormDraft,
    pub(crate) inspect_work_session_id: Option<String>,
    pub(crate) history_session_id: Option<String>,
    pub(crate) history_read_only: bool,
    pub(crate) history_status: Option<String>,
    pub(crate) history_entries: Vec<LiveTranscriptEntry>,
    pub(crate) history_error: Option<String>,
    pub(crate) history_dirty: bool,
    pub(crate) error: Option<String>,
    pub(crate) action_error: Option<String>,
    pub(crate) dirty: bool,
    pub(crate) narrow_detail_open: bool,
    pub(crate) chat_drafts: HashMap<(String, String), String>,
    pub(crate) draft_target: Option<(String, String)>,
    pub(crate) syncing_chat_input: bool,
    active_row: Option<usize>,
    loaded: bool,
    load_failed: bool,
    list_pending: Option<PendingSlot>,
    detail_pending: Option<DetailPending>,
    history_pending: Option<HistoryPending>,
    mutation_pending: Option<MutationPending>,
    pub(crate) name_input: Option<Entity<InputState>>,
    pub(crate) handle_input: Option<Entity<InputState>>,
    pub(crate) role_input: Option<Entity<TextareaState>>,
    pub(crate) chat_input: Option<Entity<InputState>>,
    pub(crate) rename_chat_input: Option<Entity<InputState>>,
    pub(crate) subscriptions: Vec<Subscription>,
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
            || self.role_input.is_some()
            || self.chat_input.is_some()
            || self.rename_chat_input.is_some()
    }

    /// Wipes cached bots, transcripts, unsent drafts, form state, inputs, and pending slots
    /// on host disconnect so private data never lingers across disconnects or reconnects.
    pub(crate) fn clear_for_disconnect(&mut self) {
        *self = Self::default();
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
            LiveDetailTab::Overview => None,
        }
    }

    pub(crate) fn clear_history_view(&mut self) {
        self.history_pending = None;
        self.history_session_id = None;
        self.history_read_only = false;
        self.history_status = None;
        self.history_entries.clear();
        self.history_error = None;
        self.history_dirty = false;
    }

    /// Records the active sidebar session row used for host frame transport.
    /// Bots belong to the same global local host, so switching sidebar sessions preserves
    /// loaded Bots, selection, unsent per-chat drafts, and open create/edit forms while
    /// scheduling a non-destructive background refresh.
    pub(crate) fn switch_row(&mut self, row: usize) {
        if self.active_row == Some(row) {
            return;
        }
        let had_prev = self.active_row.is_some();
        self.active_row = Some(row);
        if had_prev {
            self.confirm_cancel_request = None;
            self.load_failed = false;
            self.dirty = true;
        }
    }

    fn upsert_bot(&mut self, bot: LiveBot) {
        if let Some(slot) = self.bots.iter_mut().find(|b| b.id == bot.id) {
            *slot = bot;
        } else {
            self.bots.push(bot);
        }
        self.reconcile_selection();
    }

    fn remove_bot(&mut self, bot_id: &str) {
        self.bots.retain(|b| b.id != bot_id);
        self.requests.retain(|r| r.bot_id != bot_id);
        if matches!(&self.mode, LiveBotMode::Edit(id) if id == bot_id) {
            self.mode = LiveBotMode::Browse;
            self.form = BotFormDraft::default();
        }
        self.reconcile_selection();
    }

    fn upsert_request(&mut self, req: LiveBotRequest) {
        if !req.can_cancel()
            && self
                .confirm_cancel_request
                .as_ref()
                .is_some_and(|(bid, rid)| bid == &req.bot_id && rid == &req.id)
        {
            self.confirm_cancel_request = None;
        }
        if let Some(slot) = self.requests.iter_mut().find(|r| r.id == req.id) {
            *slot = req;
        } else {
            self.requests.insert(0, req);
        }
    }

    fn reconcile_selection(&mut self) {
        // Prune unsent drafts for removed bots or deleted/archived chats so drafts never leak.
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
            self.confirm_cancel_request = None;
            self.inspect_work_session_id = None;
            self.clear_history_view();
            self.narrow_detail_open = false;
        }
        if self.selected_bot_id.is_none()
            && let Some(first) = self.bots.first()
        {
            self.selected_bot_id = Some(first.id.clone());
        }

        if self.selected_chat_id.as_deref().is_some_and(|cid| {
            self.selected_bot()
                .is_none_or(|b| !b.chats.iter().any(|c| c.id == cid))
        }) {
            self.selected_chat_id = None;
            self.clear_history_view();
        }

        if self.renaming_chat.as_ref().is_some_and(|(bid, cid)| {
            !self
                .bots
                .iter()
                .any(|b| &b.id == bid && b.chats.iter().any(|c| &c.id == cid && !c.archived))
        }) {
            self.renaming_chat = None;
        }

        if self
            .confirm_cancel_request
            .as_ref()
            .is_some_and(|(bid, rid)| {
                !self
                    .requests
                    .iter()
                    .any(|r| &r.bot_id == bid && &r.id == rid && r.can_cancel())
            })
        {
            self.confirm_cancel_request = None;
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
                if self
                    .confirm_cancel_request
                    .as_ref()
                    .is_some_and(|(bid, rid)| {
                        bid == &bot_id && request_ids.iter().any(|i| i == rid)
                    })
                {
                    self.confirm_cancel_request = None;
                }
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
        }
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
                        self.bots = parsed.bots;
                        self.requests = parsed.requests;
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
            // Discard transcript if user switched to another bot/chat/work session while loading.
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
                        self.history_session_id = Some(parsed.session_id);
                        self.history_read_only = parsed.read_only;
                        self.history_status = Some(parsed.status);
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

        if let Some(pending) = self
            .mutation_pending
            .take_if(|p| p.token == token && p.id == id)
        {
            match pending.kind {
                MutationKind::Create => match result {
                    Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                        Ok(parsed) => {
                            let new_id = parsed.bot.id.clone();
                            self.upsert_bot(parsed.bot);
                            self.selected_bot_id = Some(new_id);
                            self.selected_chat_id = None;
                            self.detail_tab = LiveDetailTab::Chat;
                            self.mode = LiveBotMode::Browse;
                            self.form = BotFormDraft::default();
                            self.narrow_detail_open = true;
                            self.clear_history_view();
                            self.action_error = None;
                            return ApplyOutcome::Updated;
                        }
                        Err(_) => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
                    }
                },
                MutationKind::Update(bot_id) => match result {
                    Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                        Ok(parsed) if parsed.bot.id == bot_id => {
                            self.upsert_bot(parsed.bot);
                            if matches!(&self.mode, LiveBotMode::Edit(id) if id == &bot_id) {
                                self.mode = LiveBotMode::Browse;
                                self.form = BotFormDraft::default();
                            }
                            self.action_error = None;
                            return ApplyOutcome::Updated;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        if code == "not_found" {
                            self.remove_bot(&bot_id);
                        } else if code == "conflict" {
                            self.dirty = true;
                        }
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
                    }
                },
                MutationKind::SetPaused(bot_id) => match result {
                    Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                        Ok(parsed) if parsed.bot.id == bot_id => {
                            self.upsert_bot(parsed.bot);
                            self.action_error = None;
                            return ApplyOutcome::Updated;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        if code == "not_found" {
                            self.remove_bot(&bot_id);
                        }
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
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
                                self.detail_tab = LiveDetailTab::Chat;
                                self.clear_history_view();
                            }
                            self.action_error = None;
                            return ApplyOutcome::Updated;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        if code == "not_found" {
                            self.remove_bot(&bot_id);
                        }
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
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
                            return ApplyOutcome::Updated;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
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
                        return ApplyOutcome::Updated;
                    }
                },
                MutationKind::ArchiveChat { bot_id, chat_id } => match result {
                    Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                        Ok(parsed) if parsed.bot.id == bot_id => {
                            let was_active = self.selected_bot_id.as_deref()
                                == Some(bot_id.as_str())
                                && self
                                    .selected_bot()
                                    .and_then(|b| b.active_chat(self.selected_chat_id.as_deref()))
                                    .is_some_and(|c| c.id == chat_id);
                            self.chat_drafts.remove(&(bot_id.clone(), chat_id.clone()));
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
                            self.action_error = None;
                            return ApplyOutcome::Updated;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        if matches!(code.as_str(), "not_found" | "conflict") {
                            self.dirty = true;
                        }
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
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
                            return ApplyOutcome::Updated;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        if matches!(code.as_str(), "not_found" | "conflict") {
                            self.dirty = true;
                        }
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
                    }
                },
                MutationKind::SetDefaultChat { bot_id, .. } => match result {
                    Ok(value) => match serde_json::from_value::<BotResponse>(value) {
                        Ok(parsed) if parsed.bot.id == bot_id => {
                            self.upsert_bot(parsed.bot);
                            self.action_error = None;
                            return ApplyOutcome::Updated;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        if matches!(code.as_str(), "not_found" | "conflict") {
                            self.dirty = true;
                        }
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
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
                            if let Some(cid) = &resolved_chat_id {
                                self.chat_drafts.remove(&(bot_id.clone(), cid.clone()));
                            }
                            self.upsert_bot(parsed.bot);
                            if still_active {
                                if let Some(cid) = &resolved_chat_id {
                                    self.selected_chat_id = Some(cid.clone());
                                }
                                self.history_dirty = true;
                            }
                            self.action_error = None;
                            return ApplyOutcome::SentChat {
                                bot_id,
                                chat_key,
                                resolved_chat_id,
                                session_id,
                                still_active,
                            };
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        if matches!(code.as_str(), "not_found" | "conflict") {
                            self.dirty = true;
                        }
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
                    }
                },
                MutationKind::CancelRequest(request_id) => match result {
                    Ok(value) => match serde_json::from_value::<RequestResponse>(value) {
                        Ok(parsed) if parsed.request.id == request_id => {
                            self.upsert_request(parsed.request);
                            if self
                                .confirm_cancel_request
                                .as_ref()
                                .is_some_and(|(_, rid)| rid == &request_id)
                            {
                                self.confirm_cancel_request = None;
                            }
                            self.action_error = None;
                            return ApplyOutcome::Updated;
                        }
                        _ => {
                            self.action_error = Some("invalid_response".into());
                            return ApplyOutcome::Updated;
                        }
                    },
                    Err(code) => {
                        if matches!(code.as_str(), "not_found" | "conflict") {
                            if self
                                .confirm_cancel_request
                                .as_ref()
                                .is_some_and(|(_, rid)| rid == &request_id)
                            {
                                self.confirm_cancel_request = None;
                            }
                            self.dirty = true;
                        }
                        self.action_error = Some(code);
                        return ApplyOutcome::Updated;
                    }
                },
            }
        }

        ApplyOutcome::Ignored
    }
}

pub(crate) fn bots_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "Conflict: the handle is already taken or ROLE.md was modified externally. Refresh and retry.",
            "发生冲突：代号已被占用或 ROLE.md 已被外部修改，请刷新后重试。",
        ),
        "agent_unavailable" => t.tr(
            "The selected agent cannot run a Bot right now. Check its installation and sign-in.",
            "所选智能体当前不可用于运行 Bot，请检查安装和登录状态。",
        ),
        "operation_restricted" => t.tr(
            "This action is restricted (for example, the Bot is paused or full-access default is blocked).",
            "该操作受限（例如 Bot 已暂停，或不允许默认设为完全访问权限）。",
        ),
        "not_found" => t.tr(
            "This Bot or work item is no longer available. Refresh the list.",
            "该 Bot 或工作记录已不存在，请刷新列表。",
        ),
        "project_unavailable" | "invalid_path" => t.tr(
            "One of the selected projects is no longer available on this computer.",
            "所选项目在当前电脑上已不可用。",
        ),
        "empty_text" | "missing_text" => t.tr("Enter a message first.", "请先输入消息内容。"),
        "text_too_long" => t.tr("Message is too long.", "消息内容过长。"),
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
    /// Idempotent initial/refresh load called from the live Bots page render path.
    /// Never runs mutations or sends prompts automatically.
    pub(crate) fn ensure_live_bots_list(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.sessions.is_empty() {
            if self.live_bots.has_state() {
                self.live_bots.clear_for_disconnect();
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

    pub(crate) fn refresh_live_bots(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        self.live_bots.active_row = Some(id);
        self.live_bots.dirty = false;
        self.live_bots.load_failed = false;
        self.live_bots.error = None;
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
            LiveBotMode::Create => None,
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
            LiveBotMode::Browse => false,
            LiveBotMode::Create => {
                !name.trim().is_empty()
                    || !handle.trim().is_empty()
                    || !role.trim().is_empty()
                    || self.live_bots.form.palette_touched
                    || self.live_bots.form.chat_level_touched
                    || !self.live_bots.form.project_grants.is_empty()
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
        self.live_bots.confirm_cancel_request = None;
        self.live_bots.inspect_work_session_id = None;
        self.live_bots.mode = LiveBotMode::Browse;
        self.live_bots.narrow_detail_open = true;
        self.live_bots.action_error = None;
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
        self.live_bots.selected_chat_id = Some(chat_id);
        self.live_bots.renaming_chat = None;
        self.live_bots.action_error = None;
        self.live_bots.clear_history_view();
        self.sync_live_bot_chat_input(window, cx);
        cx.notify();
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
        let default_agent = self.default_usable_bot_agent_id();
        self.live_bots.mode = LiveBotMode::Create;
        self.live_bots.narrow_detail_open = true;
        self.live_bots.action_error = None;
        self.live_bots.form = BotFormDraft {
            palette: BotPalette::Fox,
            palette_open: false,
            palette_touched: false,
            handle_touched: false,
            agent_id: default_agent,
            // Safe default: read-only, never full access.
            chat_level: Some(SafeLevel::Read),
            chat_level_touched: false,
            project_grants: Vec::new(),
            baseline: None,
        };
        self.set_live_bot_form_inputs(String::new(), String::new(), String::new(), window, cx);
        cx.notify();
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
        let baseline = EditBaseline {
            name: bot.name.clone(),
            handle: bot.handle.clone(),
            palette: bot.avatar.palette(),
            has_image_avatar: bot.avatar.is_image,
            agent_id: bot.agent_id.clone(),
            chat_level: bot.chat_level.clone(),
            role_markdown: bot.role_markdown.clone(),
            role_hash: bot.role_hash.clone(),
            project_grants: bot
                .project_grants
                .iter()
                .map(|g| (g.path.clone(), g.level.clone()))
                .collect(),
        };
        let project_grants = bot
            .project_grants
            .iter()
            .map(|g| (g.path.clone(), FormGrantLevel::from_existing(&g.level)))
            .collect();
        self.live_bots.mode = LiveBotMode::Edit(bot.id.clone());
        self.live_bots.narrow_detail_open = true;
        self.live_bots.action_error = None;
        self.live_bots.form = BotFormDraft {
            palette: bot.avatar.palette(),
            palette_open: false,
            palette_touched: false,
            handle_touched: true,
            agent_id: bot.agent_id.clone(),
            chat_level: bot.chat_level.as_deref().and_then(SafeLevel::try_from_wire),
            chat_level_touched: false,
            project_grants,
            baseline: Some(baseline),
        };
        self.set_live_bot_form_inputs(bot.name, bot.handle, bot.role_markdown, window, cx);
        cx.notify();
    }

    fn set_live_bot_form_inputs(
        &self,
        name: String,
        handle: String,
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
                let grants_json: Vec<Value> = self
                    .live_bots
                    .form
                    .project_grants
                    .iter()
                    .filter_map(|(path, level)| match level {
                        FormGrantLevel::Safe(safe) => {
                            Some(json!({ "path": path, "level": safe.as_wire() }))
                        }
                        FormGrantLevel::KeepExisting(_) => None,
                    })
                    .collect();
                let palette = palette_as_wire(self.live_bots.form.palette);
                let chat_level = self
                    .live_bots
                    .form
                    .chat_level
                    .unwrap_or(SafeLevel::Read)
                    .as_wire();
                let payload = json!({
                    "action": "create",
                    "name": name,
                    "handle": handle,
                    "palette": palette,
                    "preset": "fox",
                    "agentId": agent_id,
                    "roleMarkdown": role,
                    "chatLevel": chat_level,
                    "projectGrants": grants_json,
                });
                if let Some(token) = self.send_service("bots", id, payload, cx) {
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
            LiveBotMode::Browse => {}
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
        if text.is_empty() {
            return;
        }
        if text.chars().count() > MAX_CHAT_CHARS {
            self.live_bots.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        let chat_id = active_chat.map(|c| c.id.clone());
        let chat_key = chat_id
            .clone()
            .unwrap_or_else(|| DEFAULT_CHAT_DRAFT_KEY.to_string());
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("sendChat"));
        payload.insert("botId".into(), json!(bot.id));
        payload.insert("text".into(), json!(text));
        if let Some(cid) = chat_id {
            payload.insert("chatId".into(), json!(cid));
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

    /// Cancels a work item ONLY after explicit per-request confirmation.
    pub(crate) fn cancel_live_bot_request(
        &mut self,
        bot_id: String,
        request_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_bots.is_mutating() {
            return;
        }
        if self
            .live_bots
            .confirm_cancel_request
            .as_ref()
            .is_none_or(|(b, r)| b != &bot_id || r != &request_id)
        {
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
                self.live_bots.clear_for_disconnect();
                cx.notify();
            }
            return;
        }
        if self.receive_bot_channels(token, &result, cx) {
            return;
        }
        match self.live_bots.apply_response(id, token, result) {
            ApplyOutcome::Ignored => {}
            ApplyOutcome::Updated => {
                self.sync_live_bot_chat_input(window, cx);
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        json!({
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
            "projectGrants": [
                { "path": "/repo/kettu", "name": "kettu", "level": "read" }
            ],
            "otherGrantCount": 1,
            "mainSessionId": "sess_main_1",
            "defaultChatId": "chat_main_1",
            "chats": [
                {
                    "id": "chat_main_1",
                    "kind": "main",
                    "sessionId": "sess_main_1",
                    "title": "Release check",
                    "isDefault": true,
                    "level": "read",
                    "createdAt": 100,
                    "updatedAt": 200
                }
            ],
            "channelChatCount": 0,
            "activeCount": 1,
            "needsYouCount": 0,
            "pendingHostCount": 0,
            "todayCount": 2,
            "memoryCount": 3,
            "limits": {
                "maxConcurrent": 2,
                "maxDaily": null,
                "timeLimitMinutes": 30,
                "maxUnattendedRounds": null
            },
            "lastActivityAt": 500,
            "createdAt": 100,
            "updatedAt": 500
        })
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
    fn rejects_mismatched_token_and_cross_row_responses() {
        let mut state = State::default();
        state.switch_row(0);
        state.list_pending = Some(PendingSlot { token: 11, id: 0 });

        // Wrong token is ignored.
        assert_eq!(
            state.apply_response(
                0,
                10,
                Ok(json!({ "bots": [sample_bot_json("b1", "Alpha", false)], "requests": [] })),
            ),
            ApplyOutcome::Ignored
        );
        assert!(state.bots.is_empty());

        // Wrong transport row id for pending slot is ignored.
        assert_eq!(
            state.apply_response(
                1,
                11,
                Ok(json!({ "bots": [sample_bot_json("b1", "Alpha", false)], "requests": [] })),
            ),
            ApplyOutcome::Ignored
        );
        assert!(state.bots.is_empty());

        // Switching sidebar rows does not discard an in-flight global-host list reply matching its
        // own (token, id) slot.
        state.switch_row(1);
        assert_eq!(
            state.apply_response(
                0,
                11,
                Ok(json!({
                    "bots": [sample_bot_json("b1", "Alpha", false)],
                    "requests": [sample_request_json("r1", "b1", "running")]
                })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.bots.len(), 1);
        assert_eq!(state.requests.len(), 1);
        assert_eq!(state.selected_bot_id.as_deref(), Some("b1"));
        assert!(state.is_loaded_for(1));
        assert!(state.is_loaded_for(0));
    }

    #[test]
    fn switching_rows_preserves_global_host_state_and_disconnect_wipes_private_data() {
        let mut state = State::default();
        state.switch_row(0);
        state.list_pending = Some(PendingSlot { token: 1, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                1,
                Ok(json!({ "bots": [sample_bot_json("b1", "Alpha", false)], "requests": [] })),
            ),
            ApplyOutcome::Updated
        );
        state.save_chat_draft(("b1".into(), "chat_main_1".into()), "Unsent note".into());
        state.draft_target = Some(("b1".into(), "chat_main_1".into()));
        state.mode = LiveBotMode::Create;
        state.history_pending = Some(HistoryPending {
            token: 2,
            id: 0,
            bot_id: "b1".into(),
            session_id: "sess_other".into(),
        });

        // Switching sidebar rows preserves Bots, selection, unsent drafts, and open forms while
        // scheduling a background refresh; mismatched history replies are still discarded.
        state.switch_row(2);
        assert!(state.is_loaded_for(2));
        assert!(state.dirty);
        assert_eq!(state.bots.len(), 1);
        assert_eq!(state.selected_bot_id.as_deref(), Some("b1"));
        assert_eq!(state.mode, LiveBotMode::Create);
        assert_eq!(
            state.draft_for(&("b1".into(), "chat_main_1".into())),
            "Unsent note"
        );
        assert_eq!(
            state.apply_response(
                0,
                2,
                Ok(json!({
                    "botId": "b1",
                    "sessionId": "sess_other",
                    "readOnly": false,
                    "status": "ready",
                    "entries": []
                })),
            ),
            ApplyOutcome::Ignored
        );

        // Disconnect wipes all bots, drafts, form state, and pending slots for privacy, and late
        // replies or push events are ignored afterwards.
        state.list_pending = Some(PendingSlot { token: 3, id: 2 });
        state.clear_for_disconnect();
        assert!(!state.has_state());
        assert!(!state.is_loaded_for(2));
        assert!(state.bots.is_empty());
        assert!(state.requests.is_empty());
        assert!(state.chat_drafts.is_empty());
        assert!(state.draft_target.is_none());
        assert_eq!(state.mode, LiveBotMode::Browse);
        assert!(state.selected_bot_id.is_none());
        assert!(state.error.is_none());
        assert_eq!(
            state.apply_response(
                2,
                3,
                Ok(json!({ "bots": [sample_bot_json("b1", "Alpha", false)], "requests": [] })),
            ),
            ApplyOutcome::Ignored
        );
        assert_eq!(
            state.apply_response(
                0,
                0,
                Ok(json!({ "event": "botChanged", "bot": sample_bot_json("b1", "Alpha", false) })),
            ),
            ApplyOutcome::Ignored
        );
    }

    #[test]
    fn push_events_and_mutations_keep_state_consistent() {
        let mut state = State::default();
        // Unsolicited push event before load is ignored.
        assert_eq!(
            state.apply_response(
                0,
                0,
                Ok(json!({ "event": "botChanged", "bot": sample_bot_json("b1", "Alpha", false) })),
            ),
            ApplyOutcome::Ignored
        );

        state.switch_row(0);
        state.list_pending = Some(PendingSlot { token: 5, id: 0 });
        state.apply_response(
            0,
            5,
            Ok(json!({
                "bots": [sample_bot_json("b1", "Alpha", false)],
                "requests": [sample_request_json("r1", "b1", "running")]
            })),
        );

        // Pause mutation updates bot status.
        state.mutation_pending = Some(MutationPending {
            token: 6,
            id: 0,
            kind: MutationKind::SetPaused("b1".into()),
        });
        assert_eq!(
            state.apply_response(
                0,
                6,
                Ok(json!({ "bot": sample_bot_json("b1", "Alpha", true) })),
            ),
            ApplyOutcome::Updated
        );
        assert!(state.bots[0].paused);

        // Push event removing bot clears selection and its requests.
        assert_eq!(
            state.apply_response(0, 0, Ok(json!({ "event": "botRemoved", "botId": "b1" }))),
            ApplyOutcome::Updated
        );
        assert!(state.bots.is_empty());
        assert!(state.requests.is_empty());
        assert!(state.selected_bot_id.is_none());
    }

    #[test]
    fn safe_level_never_defaults_to_full_and_handle_validation_matches_shared_rules() {
        assert_eq!(SafeLevel::default(), SafeLevel::Read);
        assert_eq!(SafeLevel::try_from_wire("full"), None);
        assert_eq!(
            FormGrantLevel::from_existing("full"),
            FormGrantLevel::KeepExisting("full".into())
        );
        assert_eq!(slugify_bot_handle("Release Shepherd!"), "release-shepherd");
        assert!(is_valid_bot_handle("release-shepherd_1"));
        assert!(!is_valid_bot_handle("-leading-dash"));
        assert!(!is_valid_bot_handle("Upper"));
        assert!(!is_valid_bot_handle(""));
    }

    #[test]
    fn editing_only_name_preserves_image_avatar_full_permissions_and_role() {
        let hash = "a".repeat(64);
        let baseline = EditBaseline {
            name: "Release Shepherd".into(),
            handle: "release-shepherd".into(),
            palette: BotPalette::Fox,
            has_image_avatar: true,
            agent_id: "codex".into(),
            chat_level: Some("full".into()),
            role_markdown: "Existing role.".into(),
            role_hash: Some(hash.clone()),
            project_grants: vec![("/repo/a".into(), "full".into())],
        };
        let form = BotFormDraft {
            palette: BotPalette::Fox,
            palette_open: false,
            palette_touched: false,
            handle_touched: true,
            agent_id: "codex".into(),
            chat_level: None,
            chat_level_touched: false,
            project_grants: vec![("/repo/a".into(), FormGrantLevel::from_existing("full"))],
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

        // Renaming sends ONLY name; avatar, full chatLevel, full project grant, and role stay untouched.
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

        // Adding a second project grant emits only that delta and preserves /repo/a (full);
        // changing roleMarkdown sends the loaded roleHash verbatim.
        let mut form_add = form.clone();
        form_add
            .project_grants
            .push(("/repo/b".into(), FormGrantLevel::Safe(SafeLevel::Write)));
        assert_eq!(
            build_edit_payload(
                "b1",
                &baseline,
                &form_add,
                "Release Shepherd",
                "release-shepherd",
                "Updated role.",
            ),
            Ok(Some(json!({
                "action": "update",
                "botId": "b1",
                "roleMarkdown": "Updated role.",
                "expectedRoleHash": hash,
                "grantChanges": {
                    "set": [{ "path": "/repo/b", "level": "write" }]
                }
            })))
        );

        // Editing role without a loaded roleHash refuses blind overwrite.
        let mut no_hash = baseline.clone();
        no_hash.role_hash = None;
        assert_eq!(
            build_edit_payload(
                "b1",
                &no_hash,
                &form,
                "Release Shepherd",
                "release-shepherd",
                "Updated role.",
            ),
            Err("conflict")
        );
    }

    #[test]
    fn multi_chat_drafts_prevent_cross_chat_bleed_and_support_archive_restore() {
        let mut state = State::default();
        state.switch_row(0);
        state.list_pending = Some(PendingSlot { token: 1, id: 0 });
        let mut bot = sample_bot_json("b1", "Alpha", false);
        bot["chats"] = json!([
            {
                "id": "chat_a",
                "kind": "main",
                "sessionId": "sess_a",
                "title": "Main",
                "isDefault": true,
                "archived": false,
                "level": "read"
            },
            {
                "id": "chat_b",
                "kind": "user",
                "sessionId": "sess_b",
                "title": "Second",
                "isDefault": false,
                "archived": false,
                "level": null
            }
        ]);
        bot["defaultChatId"] = json!("chat_a");
        assert_eq!(
            state.apply_response(0, 1, Ok(json!({ "bots": [bot.clone()], "requests": [] }))),
            ApplyOutcome::Updated
        );

        // Unsent drafts stay isolated per (bot_id, chat_id).
        state.save_chat_draft(("b1".into(), "chat_a".into()), "Draft A".into());
        state.save_chat_draft(("b1".into(), "chat_b".into()), "Draft B".into());

        // User sends in chat_a, then switches to chat_b before the reply arrives.
        state.selected_chat_id = Some("chat_b".into());
        state.mutation_pending = Some(MutationPending {
            token: 2,
            id: 0,
            kind: MutationKind::SendChat {
                bot_id: "b1".into(),
                chat_key: "chat_a".into(),
            },
        });
        assert_eq!(
            state.apply_response(
                0,
                2,
                Ok(json!({
                    "botId": "b1",
                    "chatId": "chat_a",
                    "sessionId": "sess_a",
                    "bot": bot.clone()
                })),
            ),
            ApplyOutcome::SentChat {
                bot_id: "b1".into(),
                chat_key: "chat_a".into(),
                resolved_chat_id: Some("chat_a".into()),
                session_id: "sess_a".into(),
                still_active: false,
            }
        );
        // Only chat_a's draft is cleared; chat_b stays selected with its unsent draft intact.
        assert_eq!(state.draft_for(&("b1".into(), "chat_a".into())), "");
        assert_eq!(state.draft_for(&("b1".into(), "chat_b".into())), "Draft B");
        assert_eq!(state.selected_chat_id.as_deref(), Some("chat_b"));

        // Archiving selected chat_b clears its draft and falls back selection cleanly.
        let mut archived_bot = bot.clone();
        archived_bot["chats"][1]["archived"] = json!(true);
        state.mutation_pending = Some(MutationPending {
            token: 3,
            id: 0,
            kind: MutationKind::ArchiveChat {
                bot_id: "b1".into(),
                chat_id: "chat_b".into(),
            },
        });
        assert_eq!(
            state.apply_response(0, 3, Ok(json!({ "bot": archived_bot }))),
            ApplyOutcome::Updated
        );
        assert_eq!(state.selected_chat_id, None);
        assert_eq!(state.draft_for(&("b1".into(), "chat_b".into())), "");
        assert_eq!(state.bots[0].archived_chats().count(), 1);
        assert_eq!(state.bots[0].active_chats().count(), 1);

        // Restoring chat_b selects it back.
        state.mutation_pending = Some(MutationPending {
            token: 4,
            id: 0,
            kind: MutationKind::RestoreChat {
                bot_id: "b1".into(),
                chat_id: "chat_b".into(),
            },
        });
        assert_eq!(
            state.apply_response(0, 4, Ok(json!({ "bot": bot }))),
            ApplyOutcome::Updated
        );
        assert_eq!(state.selected_chat_id.as_deref(), Some("chat_b"));
        assert_eq!(state.bots[0].archived_chats().count(), 0);
    }

    #[test]
    fn channel_states_work_groups_and_cancel_confirmation_behave_safely() {
        assert_eq!(work_group_of("waiting_user"), WorkGroup::NeedsYou);
        assert_eq!(work_group_of("approval_timeout"), WorkGroup::NeedsYou);
        assert_eq!(work_group_of("running"), WorkGroup::WorkingQueued);
        assert_eq!(work_group_of("queued"), WorkGroup::WorkingQueued);
        assert_eq!(work_group_of("delivered"), WorkGroup::Completed);
        assert_eq!(work_group_of("failed"), WorkGroup::NotDone);
        assert_eq!(work_group_of("cancelled"), WorkGroup::NotDone);

        let mut state = State::default();
        state.switch_row(0);
        state.list_pending = Some(PendingSlot { token: 1, id: 0 });
        state.apply_response(
            0,
            1,
            Ok(json!({
                "bots": [sample_bot_json("b1", "Alpha", false)],
                "requests": [sample_request_json("r1", "b1", "queued")]
            })),
        );

        // Read-only channelStates push updates only safe connection status.
        assert_eq!(
            state.apply_response(
                0,
                0,
                Ok(json!({
                    "event": "channelStates",
                    "byBot": {
                        "b1": [
                            { "shortLabel": "TG", "title": "Telegram", "state": "connected", "enabled": true, "conflict": false }
                        ]
                    }
                })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.bots[0].channels.len(), 1);
        assert_eq!(state.bots[0].channels[0].state, "connected");

        // Cancel confirmation clears upon confirmed cancel or row switch.
        state.confirm_cancel_request = Some(("b1".into(), "r1".into()));
        state.mutation_pending = Some(MutationPending {
            token: 2,
            id: 0,
            kind: MutationKind::CancelRequest("r1".into()),
        });
        assert_eq!(
            state.apply_response(
                0,
                2,
                Ok(json!({ "request": sample_request_json("r1", "b1", "cancelled") })),
            ),
            ApplyOutcome::Updated
        );
        assert!(state.confirm_cancel_request.is_none());

        state.confirm_cancel_request = Some(("b1".into(), "r1".into()));
        state.switch_row(1);
        assert!(state.confirm_cancel_request.is_none());
    }

    #[test]
    fn sidebar_switch_preserves_drafts_and_form_while_isolating_deleted_and_conflicted_targets() {
        let mut state = State::default();
        state.switch_row(0);
        state.list_pending = Some(PendingSlot { token: 1, id: 0 });
        let mut b1 = sample_bot_json("b1", "Alpha", false);
        b1["chats"][0]["id"] = json!("chat_a");
        b1["defaultChatId"] = json!("chat_a");
        let mut b2 = sample_bot_json("b2", "Beta", false);
        b2["chats"][0]["id"] = json!("chat_b");
        b2["chats"][0]["sessionId"] = json!("sess_b");
        b2["defaultChatId"] = json!("chat_b");
        b2["mainSessionId"] = json!("sess_b");

        assert_eq!(
            state.apply_response(
                0,
                1,
                Ok(json!({ "bots": [b1.clone(), b2.clone()], "requests": [] })),
            ),
            ApplyOutcome::Updated
        );

        // User has unsent drafts on both bots and opens Edit on b1.
        state.selected_bot_id = Some("b1".into());
        state.selected_chat_id = Some("chat_a".into());
        state.save_chat_draft(("b1".into(), "chat_a".into()), "Draft for B1".into());
        state.save_chat_draft(("b2".into(), "chat_b".into()), "Draft for B2".into());
        state.draft_target = Some(("b1".into(), "chat_a".into()));
        state.mode = LiveBotMode::Edit("b1".into());
        state.form = BotFormDraft {
            palette: BotPalette::Indigo,
            palette_open: false,
            palette_touched: true,
            handle_touched: true,
            agent_id: "codex".into(),
            chat_level: Some(SafeLevel::Write),
            chat_level_touched: true,
            project_grants: Vec::new(),
            baseline: Some(EditBaseline {
                name: "Alpha".into(),
                handle: "release-shepherd".into(),
                palette: BotPalette::Fox,
                has_image_avatar: false,
                agent_id: "codex".into(),
                chat_level: Some("read".into()),
                role_markdown: "Handle releases carefully.".into(),
                role_hash: Some("a".repeat(64)),
                project_grants: Vec::new(),
            }),
        };

        // Switching sidebar rows (0 -> 3 -> 0) preserves selection, per-chat drafts, and Edit form.
        state.switch_row(3);
        state.switch_row(0);
        assert!(state.is_loaded_for(0));
        assert!(state.dirty);
        assert_eq!(state.selected_bot_id.as_deref(), Some("b1"));
        assert_eq!(state.selected_chat_id.as_deref(), Some("chat_a"));
        assert_eq!(state.mode, LiveBotMode::Edit("b1".into()));
        assert!(state.form.baseline.is_some());
        assert_eq!(
            state.draft_for(&("b1".into(), "chat_a".into())),
            "Draft for B1"
        );
        assert_eq!(
            state.draft_for(&("b2".into(), "chat_b".into())),
            "Draft for B2"
        );
        assert_eq!(state.draft_target, Some(("b1".into(), "chat_a".into())));

        // Background list refresh while b1 still exists keeps Edit form and both drafts intact.
        state.list_pending = Some(PendingSlot { token: 2, id: 0 });
        assert_eq!(
            state.apply_response(
                0,
                2,
                Ok(json!({ "bots": [b1.clone(), b2.clone()], "requests": [] })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.mode, LiveBotMode::Edit("b1".into()));
        assert_eq!(
            state.draft_for(&("b1".into(), "chat_a".into())),
            "Draft for B1"
        );
        assert_eq!(
            state.draft_for(&("b2".into(), "chat_b".into())),
            "Draft for B2"
        );

        // Conflict on Update preserves the user's Edit form and marks state dirty for refresh.
        state.mutation_pending = Some(MutationPending {
            token: 3,
            id: 0,
            kind: MutationKind::Update("b1".into()),
        });
        assert_eq!(
            state.apply_response(0, 3, Err("conflict".into())),
            ApplyOutcome::Updated
        );
        assert_eq!(state.mode, LiveBotMode::Edit("b1".into()));
        assert_eq!(state.action_error.as_deref(), Some("conflict"));
        assert!(state.dirty);

        // If b1 is deleted/inaccessible on the host, Edit exits cleanly, b1's draft & draft_target
        // are purged (never handed to b2), and b2's own draft stays intact.
        state.detail_pending = Some(DetailPending {
            token: 4,
            id: 0,
            bot_id: "b1".into(),
        });
        state.list_pending = Some(PendingSlot { token: 5, id: 0 });
        assert_eq!(
            state.apply_response(0, 5, Ok(json!({ "bots": [b2.clone()], "requests": [] }))),
            ApplyOutcome::Updated
        );
        assert_eq!(state.mode, LiveBotMode::Browse);
        assert!(state.form.baseline.is_none());
        assert_eq!(state.action_error.as_deref(), Some("not_found"));
        assert_eq!(state.selected_bot_id.as_deref(), Some("b2"));
        assert_eq!(state.draft_for(&("b1".into(), "chat_a".into())), "");
        assert_eq!(state.draft_target, None);
        assert_eq!(
            state.draft_for(&("b2".into(), "chat_b".into())),
            "Draft for B2"
        );

        // A late detail response for deleted b1 is ignored and never resurrects b1.
        assert_eq!(
            state.apply_response(0, 4, Ok(json!({ "bot": b1 }))),
            ApplyOutcome::Ignored
        );
        assert_eq!(state.bots.len(), 1);
        assert_eq!(state.bots[0].id, "b2");

        // An async NewChat reply for b2 does not yank an open Create form out of Create mode.
        state.mode = LiveBotMode::Create;
        state.mutation_pending = Some(MutationPending {
            token: 6,
            id: 0,
            kind: MutationKind::NewChat("b2".into()),
        });
        assert_eq!(
            state.apply_response(
                0,
                6,
                Ok(json!({ "chatId": "chat_b_new", "bot": b2.clone() })),
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.mode, LiveBotMode::Create);
        assert_eq!(state.selected_chat_id, None);

        // External archiving of chat_b prunes its draft and clears its draft_target.
        state.mode = LiveBotMode::Browse;
        state.selected_chat_id = Some("chat_b".into());
        state.draft_target = Some(("b2".into(), "chat_b".into()));
        let mut b2_archived = b2;
        b2_archived["chats"][0]["archived"] = json!(true);
        assert_eq!(
            state.apply_response(
                0,
                0,
                Ok(json!({ "event": "botChanged", "bot": b2_archived }))
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(state.draft_for(&("b2".into(), "chat_b".into())), "");
        assert_eq!(state.draft_target, None);
        assert_eq!(state.current_chat_draft_key(), None);
    }
}
