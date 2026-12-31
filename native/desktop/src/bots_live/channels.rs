//! Live Bot webhooks state, host-service dispatch, and confirmation boundaries.
//! Webhook URLs, one-time secrets, and internal IDs stay on the host.
mod view;
mod webhooks_view;

use super::{LiveBot, LiveBotMode, LiveDetailTab};
use crate::{
    Page, Workbench,
    host::live::Availability,
    settings::controls::{
        danger_btn, primary_btn, primary_btn_small, secondary_btn, secondary_btn_small,
        segmented_small, switch_btn,
    },
    ui::{Theme, col, icon, row},
};
use gpui::{
    AppContext as _, Context, Div, Entity, Focusable, FontWeight, MouseButton, PromptButton,
    PromptLevel, SharedString, Window, div, prelude::*, px,
};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectOption {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebhookDelivery {
    at: u64,
    status: String,
    #[serde(default)]
    cause: Option<String>,
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    callback: Option<String>,
    #[serde(default)]
    can_open_session: bool,
    #[serde(default)]
    work_mark: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum OpenTarget {
    Session {
        #[serde(rename = "botId")]
        bot_id: String,
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    ChannelChat {
        #[serde(rename = "botId")]
        bot_id: String,
        #[serde(rename = "chatId")]
        chat_id: String,
        #[serde(rename = "sessionId")]
        session_id: Option<String>,
        #[serde(default)]
        title: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebhookBurst {
    calls: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebhookEntry {
    name: String,
    instruction: String,
    enabled: bool,
    max_level: String,
    #[serde(default)]
    grant_held: bool,
    auth_mode: String,
    #[serde(default)]
    auth_header: Option<String>,
    #[serde(default)]
    has_callback: bool,
    #[serde(default)]
    callback_display: Option<String>,
    #[serde(default)]
    project_index: Option<usize>,
    #[serde(default)]
    start_agent_id: Option<String>,
    #[serde(default)]
    calls_per_minute: Option<u64>,
    #[serde(default)]
    session_idle_minutes: Option<u64>,
    #[serde(default)]
    burst: Option<WebhookBurst>,
    #[serde(default)]
    secret_at: u64,
    #[serde(default)]
    deliveries: Vec<WebhookDelivery>,
    #[serde(default)]
    has_more_calls: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MadeSecret {
    webhook_index: usize,
    auth_mode: String,
    #[serde(default)]
    auth_header: Option<String>,
    #[serde(default)]
    has_token_url: bool,
    #[serde(default)]
    has_address: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebhooksSnapshot {
    #[serde(default)]
    available: bool,
    #[serde(default)]
    address_mask: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    unavailable: Option<String>,
    #[serde(default)]
    tunable: bool,
    #[serde(default)]
    max_count: usize,
    #[serde(default)]
    entries: Vec<WebhookEntry>,
    #[serde(default)]
    made_secret: Option<MadeSecret>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    bot_id: String,
    revision: u64,
    #[serde(default)]
    private_bot: bool,
    #[serde(default)]
    projects: Vec<ProjectOption>,
    #[serde(default)]
    webhooks: WebhooksSnapshot,
    #[serde(default)]
    created_webhook_index: Option<usize>,
    #[serde(default)]
    copied: Option<String>,
    #[serde(default)]
    open_target: Option<OpenTarget>,
}

impl Snapshot {
    fn parse(value: &Value, bot: &str) -> Option<Self> {
        serde_json::from_value::<Self>(value.clone())
            .ok()
            .filter(|v| v.bot_id == bot && v.revision > 0 && v.webhooks.entries.len() <= 100)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WebhookSubTab {
    #[default]
    Calls,
    Setup,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WebhookPage {
    #[default]
    List,
    Create,
    Detail(usize),
}

struct WebhookCreateForm {
    name: Entity<InputState>,
    instruction: Entity<TextareaState>,
    auth_header: Entity<InputState>,
    project_index: Option<usize>,
    auth_mode: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WebhookEditField {
    Name,
    Instruction,
    Callback,
    AuthHeader,
    CallsLimit,
}

enum WebhookFieldInput {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
}

struct WebhookInlineEditor {
    webhook_index: usize,
    field: WebhookEditField,
    input: WebhookFieldInput,
}

#[derive(Default)]
pub(super) struct State {
    bot: Option<String>,
    snapshot: Option<Snapshot>,
    webhook_page: WebhookPage,
    webhook_tab: WebhookSubTab,
    webhook_create: Option<WebhookCreateForm>,
    webhook_editor: Option<WebhookInlineEditor>,
    webhook_example_open: bool,
    just_created_webhook: Option<usize>,
    pending_open: Option<OpenTarget>,
    pending: Option<(u32, &'static str)>,
    failed: bool,
    dirty: bool,
}

impl State {
    fn has_active_editor(&self) -> bool {
        self.webhook_create.is_some() || self.webhook_editor.is_some()
    }

    fn clear_editors(&mut self) {
        self.webhook_create = None;
        self.webhook_editor = None;
    }

    fn is_composing(&self, cx: &Context<Workbench>) -> bool {
        if let Some(form) = &self.webhook_create
            && (form.name.read(cx).is_composing()
                || form.instruction.read(cx).is_composing()
                || form.auth_header.read(cx).is_composing())
        {
            return true;
        }
        if let Some(inline) = &self.webhook_editor {
            return match &inline.input {
                WebhookFieldInput::Line(i) => i.read(cx).is_composing(),
                WebhookFieldInput::Area(a) => a.read(cx).is_composing(),
            };
        }
        false
    }
}

fn note(t: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .text_color(t.c("shell-muted"))
        .line_height(px(18.))
        .whitespace_normal()
        .child(text.into())
}

fn format_unix_date(ts_ms: u64, zh: bool) -> String {
    if ts_ms == 0 {
        return String::new();
    }
    let secs = (ts_ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    if zh {
        format!("{year}/{month:02}/{day:02}")
    } else {
        format!("{year}-{month:02}-{day:02}")
    }
}

fn format_unix_datetime(ts_ms: u64, zh: bool) -> String {
    if ts_ms == 0 {
        return String::new();
    }
    let secs = (ts_ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let (_year, month, day) = civil_from_days(days);
    if zh {
        format!("{month:02}/{day:02} {hour:02}:{minute:02}")
    } else {
        format!("{month:02}-{day:02} {hour:02}:{minute:02}")
    }
}

/// Howard Hinnant's civil-from-days algorithm (UTC).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn redacted_curl_preview(mask: Option<&str>, auth_mode: &str, auth_header: Option<&str>) -> String {
    let url = mask.unwrap_or("https://…");
    let json_hdr = "-H \"Content-Type: application/json\"";
    let body = "-d '{\"event\":\"deploy_failed\"}'";
    match auth_mode {
        "none" => format!("curl -X POST '{url}' \\\n  {json_hdr} \\\n  {body}"),
        "token" => {
            let hdr = match auth_header {
                Some(h) if !h.is_empty() => format!("{h}: $SECRET"),
                _ => "Authorization: Bearer $SECRET".to_owned(),
            };
            format!(
                "curl -X POST '{url}' \\\n  -H \"{hdr}\" \\\n  {json_hdr} \\\n  {body}\n\n# Or query parameter\ncurl -X POST \"{url}?token=$SECRET\" \\\n  {json_hdr} \\\n  {body}"
            )
        }
        _ => format!(
            "ts=$(date +%s)\nbody='{{\"event\":\"deploy_failed\"}}'\nsig=$(printf '%s.%s' \"$ts\" \"$body\" | openssl dgst -sha256 -hmac \"$SECRET\" | sed 's/^.* //')\ncurl -X POST '{url}' \\\n  -H \"X-Kettu-Timestamp: $ts\" \\\n  -H \"X-Kettu-Signature: sha256=$sig\" \\\n  {json_hdr} \\\n  -d \"$body\""
        ),
    }
}

impl Workbench {
    fn channel_target(&self) -> Option<&str> {
        if self.live.is_none()
            || !self.services_ready()
            || self.page != Page::Bots
            || self.overlay.is_some()
            || self.live_bots.mode != LiveBotMode::Browse
            || self.live_bots.detail_tab != LiveDetailTab::Overview
        {
            return None;
        }
        self.live_bots.selected_bot().map(|bot| bot.id.as_str())
    }

    fn usable_channel_agents(&self) -> Vec<(String, String)> {
        self.live
            .as_ref()
            .map(|l| {
                l.agents()
                    .iter()
                    .filter(|a| {
                        a.id != "fake-agent"
                            && matches!(a.state, Availability::Available | Availability::Unchecked)
                    })
                    .map(|a| (a.id.clone(), a.name.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn close_bot_channels(&mut self, _cx: &mut Context<Self>) {
        let _ = std::mem::take(&mut self.live_bots.channel_settings);
    }

    pub(crate) fn close_channel_editor(&mut self, cx: &mut Context<Self>) -> bool {
        let state = &mut self.live_bots.channel_settings;
        if state.is_composing(cx) {
            return true;
        }
        if state.webhook_editor.is_some() {
            state.webhook_editor = None;
            cx.notify();
            return true;
        }
        if state.webhook_create.is_some() {
            state.webhook_create = None;
            state.webhook_page = WebhookPage::List;
            cx.notify();
            return true;
        }
        if !matches!(state.webhook_page, WebhookPage::List) {
            state.webhook_page = WebhookPage::List;
            state.webhook_example_open = false;
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn ensure_bot_channels(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.channel_target().map(str::to_owned) else {
            self.close_bot_channels(cx);
            return;
        };
        if self.live_bots.channel_settings.bot.as_ref() != Some(&id) {
            self.close_bot_channels(cx);
            self.live_bots.channel_settings.bot = Some(id);
            self.send_channel_settings("list", json!({}), cx);
        } else {
            let state = &self.live_bots.channel_settings;
            if state.dirty && !state.has_active_editor() && state.pending.is_none() && !state.failed
            {
                self.send_channel_settings("list", json!({}), cx);
            }
        }
    }

    fn send_channel_settings(
        &mut self,
        operation: &'static str,
        mut payload: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.channel_target() else {
            return;
        };
        if self.live_bots.channel_settings.pending.is_some() {
            return;
        }
        payload["action"] = json!("channelSettings");
        payload["operation"] = json!(operation);
        payload["botId"] = json!(bot);
        let token = self.send_service("bots", self.active, payload, cx);
        let state = &mut self.live_bots.channel_settings;
        if !matches!(operation, "webhookCopy" | "webhookOpenSession") {
            state.clear_editors();
        }
        state.dirty = false;
        state.pending = token.map(|tok| (tok, operation));
        state.failed = token.is_none();
        cx.notify();
    }

    /// Directly dispatches a non-destructive webhook operation without an extra confirmation dialog.
    fn run_webhook_op(
        &mut self,
        index: Option<usize>,
        operation: &'static str,
        mut payload: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(revision) = self
            .live_bots
            .channel_settings
            .snapshot
            .as_ref()
            .map(|s| s.revision)
        else {
            return;
        };
        payload["revision"] = json!(revision);
        if let Some(i) = index {
            payload["index"] = json!(i);
        }
        self.send_channel_settings(operation, payload, cx);
    }

    pub(super) fn receive_bot_channels(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = self.channel_target().map(str::to_owned);
        let state = &mut self.live_bots.channel_settings;
        if token == 0 {
            if result
                .as_ref()
                .ok()
                .and_then(|v| v["event"].as_str())
                .is_some_and(|event| matches!(event, "channelStates" | "botChanged"))
            {
                state.dirty = true;
            }
            return false;
        }
        let Some((_, op)) = state.pending.take_if(|(id, _)| *id == token) else {
            return false;
        };
        let Some(bot) = state
            .bot
            .as_deref()
            .filter(|id| Some(*id) == target.as_deref())
        else {
            self.close_bot_channels(cx);
            return true;
        };
        let response = result.as_ref().ok().and_then(|v| Snapshot::parse(v, bot));
        state.failed = response.is_none();
        if let Some(view) = response {
            let created_idx = view.created_webhook_index;
            let copied_kind = view.copied.clone();
            let open_target = view.open_target.clone();
            let webhook_count = view.webhooks.entries.len();

            if op == "webhookCreate" {
                if let Some(idx) = created_idx {
                    state.webhook_page = WebhookPage::Detail(idx);
                    state.webhook_tab = WebhookSubTab::Setup;
                    state.just_created_webhook = Some(idx);
                } else {
                    state.webhook_page = WebhookPage::List;
                    state.just_created_webhook = None;
                }
            } else if op == "webhookRemove" {
                state.webhook_page = WebhookPage::List;
                state.webhook_example_open = false;
                state.just_created_webhook = None;
            } else if let WebhookPage::Detail(idx) = state.webhook_page
                && idx >= webhook_count
            {
                state.webhook_page = WebhookPage::List;
                state.just_created_webhook = None;
            }

            state.snapshot = Some(view);
            state.dirty = false;
            state.pending_open = open_target;
            let t = self.theme;
            match op {
                "webhookCopy" => {
                    let msg = match copied_kind.as_deref() {
                        Some("secret") => t.tr("Webhook secret copied.", "已复制 Webhook 密钥。"),
                        Some("tokenUrl") => t.tr(
                            "Address with token copied.",
                            "已复制带密钥的 Webhook 地址。",
                        ),
                        Some("example") => t.tr("Shell example copied.", "已复制终端调用示例。"),
                        _ => t.tr("Webhook address copied.", "已复制 Webhook 地址。"),
                    };
                    self.notice(msg, cx);
                }
                "webhookCreate" => self.notice(
                    t.tr(
                        "Webhook created. Copy the one-time secret before closing.",
                        "Webhook 已创建，请先复制一次性密钥。",
                    ),
                    cx,
                ),
                "webhookRotate" => self.notice(
                    t.tr(
                        "Secret rotated. Copy the new secret now; the old one stopped working.",
                        "密钥已轮换，旧密钥立刻失效，请立即复制新密钥。",
                    ),
                    cx,
                ),
                "webhookRemove" => self.notice(t.tr("Webhook deleted.", "Webhook 已删除。"), cx),
                _ => {}
            }
            // If a webhook work session is not in sidebar sessions, open it in the Bot's Work
            // transcript inspector immediately without waiting for a window handle.
            if let Some(OpenTarget::Session { bot_id, session_id }) =
                self.live_bots.channel_settings.pending_open.clone()
                && self.find_live_session_index(&session_id).is_none()
            {
                self.live_bots.channel_settings.pending_open = None;
                self.open_work_transcript_fallback(bot_id, session_id, cx);
            }
        } else {
            let err_code = result.as_ref().err().map(String::as_str).unwrap_or("");
            if err_code == "conflict" {
                // Reload fresh snapshot on conflict so the user sees current host state.
                state.dirty = true;
                self.notice(
                    self.theme.tr(
                        "Settings changed on the host. Refreshing…",
                        "配置已更新，正在刷新…",
                    ),
                    cx,
                );
                self.send_channel_settings("list", json!({}), cx);
            } else if op == "webhookOpenSession" {
                self.notice(
                    self.theme.tr(
                        "This webhook call has no local session to open.",
                        "此次 Webhook 调用没有可打开的本机会话。",
                    ),
                    cx,
                );
            } else {
                self.notice(
                    self.theme.tr(
                        "Could not read or save the webhook settings. Try again.",
                        "无法读取或保存 Webhook 配置，请重试。",
                    ),
                    cx,
                );
            }
        }
        cx.notify();
        true
    }

    fn find_live_session_index(&self, session_id: &str) -> Option<usize> {
        self.sessions
            .iter()
            .position(|s| {
                !s.archived && s.session_available() && s.live.session_key() == Some(session_id)
            })
            .or_else(|| {
                self.sessions
                    .iter()
                    .position(|s| s.session_available() && s.live.session_key() == Some(session_id))
            })
    }

    fn open_work_transcript_fallback(
        &mut self,
        bot_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        self.live_bots.detail_tab = LiveDetailTab::Work;
        self.live_bots.inspect_work_session_id = Some(session_id.clone());
        self.live_bots.clear_history_view();
        self.request_live_bot_history(bot_id, session_id, cx);
        cx.notify();
    }

    /// Receives a webhook service response with a window handle and immediately performs
    /// any pending session navigation (wired from `bots_live.rs::receive_bots`).
    pub(super) fn receive_bot_channels_in(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let handled = self.receive_bot_channels(token, result, cx);
        if handled {
            self.flush_bot_channel_open(window, cx);
        }
        handled
    }

    /// Executes a pending session navigation target once a `Window` is available.
    pub(crate) fn flush_bot_channel_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.live_bots.channel_settings.pending_open.take() {
            self.open_bot_channel_target(target, window, cx);
        }
    }

    /// Opens a resolved webhook delivery session or historical channel chat, reusing
    /// `open_session` and `select_live_bot_chat` before falling back to the Bot Work transcript.
    pub(crate) fn open_bot_channel_target(
        &mut self,
        target: OpenTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            OpenTarget::Session { bot_id, session_id } => {
                if let Some(index) = self.find_live_session_index(&session_id) {
                    self.open_session(index, window, cx);
                    return;
                }
                self.open_work_transcript_fallback(bot_id, session_id, cx);
            }
            OpenTarget::ChannelChat {
                bot_id,
                chat_id,
                session_id,
                title,
            } => {
                if let Some(sid) = session_id.as_deref()
                    && let Some(index) = self.find_live_session_index(sid)
                {
                    self.open_session(index, window, cx);
                    return;
                }
                if self
                    .live_bots
                    .selected_bot()
                    .is_some_and(|b| b.id == bot_id && b.chats.iter().any(|c| c.id == chat_id))
                {
                    self.live_bots.detail_tab = LiveDetailTab::Chat;
                    self.select_live_bot_chat(chat_id, window, cx);
                    return;
                }
                let msg = if self.theme.zh {
                    if title.is_empty() {
                        "该历史对话尚未加载到侧栏或 Bot 对话列表中。".to_owned()
                    } else {
                        format!("历史对话「{title}」尚未加载到侧栏或 Bot 对话列表中。")
                    }
                } else if title.is_empty() {
                    "This conversation is not loaded in the sidebar or Bot chat list yet."
                        .to_owned()
                } else {
                    format!(
                        "Conversation \"{title}\" is not loaded in the sidebar or Bot chat list yet."
                    )
                };
                self.notice(msg, cx);
            }
        }
    }

    fn open_new_webhook(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.tr("Deploy failed", "部署失败"))
                .validate(|v, _| v.chars().count() <= 60 && !v.contains(char::is_control))
        });
        let instruction = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder(t.tr(
                    "Find out why this deploy failed, and fix it if you can",
                    "看一下这次部署为什么失败，修得了就修",
                ))
        });
        let auth_header = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t.tr("e.g. X-Custom-Token", "如 X-Custom-Token"))
                .validate(|v, _| v.len() <= 64 && !v.contains(char::is_control))
        });
        name.read(cx).focus_handle(cx).focus(window, cx);
        let state = &mut self.live_bots.channel_settings;
        state.clear_editors();
        state.webhook_page = WebhookPage::Create;
        state.webhook_create = Some(WebhookCreateForm {
            name,
            instruction,
            auth_header,
            project_index: None,
            auth_mode: "signature",
        });
        cx.notify();
    }

    fn submit_new_webhook(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.live_bots.channel_settings.webhook_create.as_ref() else {
            return;
        };
        if form.name.read(cx).is_composing()
            || form.instruction.read(cx).is_composing()
            || form.auth_header.read(cx).is_composing()
        {
            return;
        }
        let name = form.name.read(cx).value().trim().to_owned();
        let instruction = form.instruction.read(cx).value().trim().to_owned();
        let header = form.auth_header.read(cx).value().trim().to_owned();
        let auth_mode = form.auth_mode;
        let project_index = form.project_index;
        if name.is_empty() || instruction.is_empty() {
            self.notice(
                self.theme.tr(
                    "Enter both a name and what to do when it fires.",
                    "请填写名称和收到时要做什么。",
                ),
                cx,
            );
            return;
        }
        if instruction.chars().count() > 1000 {
            self.notice(
                self.theme.tr(
                    "Instruction must be at most 1000 characters.",
                    "触发指令不能超过 1000 字。",
                ),
                cx,
            );
            return;
        }
        let mut webhook = json!({
            "name": name,
            "instruction": instruction,
            "authMode": auth_mode,
        });
        if let Some(p) = project_index {
            webhook["projectIndex"] = json!(p);
        }
        if auth_mode == "token" && !header.is_empty() {
            webhook["authHeader"] = json!(header);
        }
        self.run_webhook_op(None, "webhookCreate", json!({ "webhook": webhook }), cx);
    }

    fn open_webhook_inline_editor(
        &mut self,
        webhook_index: usize,
        field: WebhookEditField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(hook) = view.webhooks.entries.get(webhook_index) else {
            return;
        };
        let t = self.theme;
        let input = match field {
            WebhookEditField::Name => {
                let current = hook.name.clone();
                let ent = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(t.tr("Deploy failed", "部署失败"))
                        .validate(|v, _| v.chars().count() <= 60 && !v.contains(char::is_control))
                });
                ent.update(cx, |st, cx| st.set_value(current, window, cx));
                ent.read(cx).focus_handle(cx).focus(window, cx);
                WebhookFieldInput::Line(ent)
            }
            WebhookEditField::Instruction => {
                let current = hook.instruction.clone();
                let ent = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 8));
                ent.update(cx, |st, cx| st.set_value(current, window, cx));
                ent.read(cx).focus_handle(cx).focus(window, cx);
                WebhookFieldInput::Area(ent)
            }
            WebhookEditField::Callback => {
                let ph = "https://";
                let ent = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(ph)
                        .validate(|v, _| v.len() <= 2048 && !v.contains(char::is_control))
                });
                ent.read(cx).focus_handle(cx).focus(window, cx);
                WebhookFieldInput::Line(ent)
            }
            WebhookEditField::AuthHeader => {
                let current = hook.auth_header.clone().unwrap_or_default();
                let ph = t.tr("e.g. X-Custom-Token", "如 X-Custom-Token");
                let ent = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(ph)
                        .validate(|v, _| v.len() <= 64 && !v.contains(char::is_control))
                });
                if !current.is_empty() {
                    ent.update(cx, |st, cx| st.set_value(current, window, cx));
                }
                ent.read(cx).focus_handle(cx).focus(window, cx);
                WebhookFieldInput::Line(ent)
            }
            WebhookEditField::CallsLimit => {
                let current = hook
                    .calls_per_minute
                    .map(|n| n.to_string())
                    .unwrap_or_default();
                let ph = t.tr("Unlimited", "无限制");
                let ent = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(ph)
                        .validate(|v, _| v.len() <= 5 && v.chars().all(|c| c.is_ascii_digit()))
                });
                if !current.is_empty() {
                    ent.update(cx, |st, cx| st.set_value(current, window, cx));
                }
                ent.read(cx).focus_handle(cx).focus(window, cx);
                WebhookFieldInput::Line(ent)
            }
        };
        state.clear_editors();
        state.webhook_editor = Some(WebhookInlineEditor {
            webhook_index,
            field,
            input,
        });
        cx.notify();
    }

    fn submit_webhook_inline_editor(&mut self, cx: &mut Context<Self>) {
        let Some((webhook_index, field, raw)) = self
            .live_bots
            .channel_settings
            .webhook_editor
            .as_ref()
            .and_then(|ed| {
                let text = match &ed.input {
                    WebhookFieldInput::Line(ent) => {
                        let st = ent.read(cx);
                        if st.is_composing() {
                            return None;
                        }
                        st.value().trim().to_owned()
                    }
                    WebhookFieldInput::Area(ent) => {
                        let st = ent.read(cx);
                        if st.is_composing() {
                            return None;
                        }
                        st.value().trim().to_owned()
                    }
                };
                Some((ed.webhook_index, ed.field, text))
            })
        else {
            return;
        };
        let changes = match field {
            WebhookEditField::Name => {
                if raw.is_empty() {
                    self.notice(self.theme.tr("Name cannot be empty.", "名称不能为空。"), cx);
                    return;
                }
                json!({ "name": raw })
            }
            WebhookEditField::Instruction => {
                if raw.is_empty() || raw.chars().count() > 1000 {
                    self.notice(
                        self.theme.tr(
                            "Instruction must be 1 to 1000 characters.",
                            "触发指令须为 1 至 1000 字。",
                        ),
                        cx,
                    );
                    return;
                }
                json!({ "instruction": raw })
            }
            WebhookEditField::Callback => {
                if raw.is_empty() {
                    json!({ "callbackUrl": Value::Null })
                } else if !raw.starts_with("https://") && !raw.starts_with("http://") {
                    self.notice(
                        self.theme.tr(
                            "Callback address must start with http:// or https://.",
                            "回调地址必须以 http:// 或 https:// 开头。",
                        ),
                        cx,
                    );
                    return;
                } else {
                    json!({ "callbackUrl": raw })
                }
            }
            WebhookEditField::AuthHeader => {
                if raw.is_empty() {
                    json!({ "authHeader": Value::Null })
                } else if !raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    self.notice(
                        self.theme.tr(
                            "Header name may only use letters, digits and hyphens.",
                            "请求头名称只能包含字母、数字和连字符。",
                        ),
                        cx,
                    );
                    return;
                } else {
                    json!({ "authHeader": raw.to_ascii_lowercase() })
                }
            }
            WebhookEditField::CallsLimit => {
                if raw.is_empty() {
                    json!({ "callsPerMinute": Value::Null })
                } else {
                    let Ok(n) = raw.parse::<u64>() else {
                        self.notice(
                            self.theme.tr(
                                "Enter a number between 1 and 10000.",
                                "请输入 1 至 10000 之间的整数。",
                            ),
                            cx,
                        );
                        return;
                    };
                    if !(1..=10_000).contains(&n) {
                        self.notice(
                            self.theme.tr(
                                "Enter a number between 1 and 10000.",
                                "请输入 1 至 10000 之间的整数。",
                            ),
                            cx,
                        );
                        return;
                    }
                    json!({ "callsPerMinute": n })
                }
            }
        };
        self.run_webhook_op(
            Some(webhook_index),
            "webhookUpdate",
            json!({ "changes": changes }),
            cx,
        );
    }

    /// Upstream-aligned confirmation dialog ONLY for rotating or deleting a webhook.
    fn confirm_webhook_destructive(
        &mut self,
        index: usize,
        operation: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.live_bots.selected_bot() else {
            return;
        };
        let state = &self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(hook) = view.webhooks.entries.get(index) else {
            return;
        };
        if state.pending.is_some() || self.overlay.is_some() {
            return;
        }
        let t = self.theme;
        let is_remove = operation == "webhookRemove";
        let title = if is_remove {
            if t.zh {
                format!("删除 Webhook「{}」？", hook.name)
            } else {
                format!("Delete webhook \"{}\"?", hook.name)
            }
        } else if t.zh {
            format!("给「{}」换密钥？", hook.name)
        } else {
            format!("Rotate secret for \"{}\"?", hook.name)
        };
        let detail = if is_remove {
            t.tr(
                "Its URL stops working immediately and its secret is deleted; open sessions stay.",
                "它的地址立刻失效，密钥一起删掉；已经开的会话留着。",
            )
        } else {
            t.tr(
                "The old secret stops working immediately, and calls signed with it will be rejected. The new secret is shown only once.",
                "旧密钥立刻失效，用它签名的调用会被拒绝。新密钥只显示一次。",
            )
        };
        let confirm_label = if is_remove {
            t.tr("Remove", "删除")
        } else {
            t.tr("Rotate secret", "换密钥")
        };
        let revision = view.revision;
        let bot_id = bot.id.clone();
        let prompt = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(confirm_label),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if matches!(prompt.await, Ok(1)) {
                let _ = this.update(cx, |this, cx| {
                    if this.channel_target() != Some(bot_id.as_str()) || this.overlay.is_some() {
                        return;
                    }
                    let ok = this
                        .live_bots
                        .channel_settings
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.revision == revision);
                    if !ok {
                        return;
                    }
                    this.send_channel_settings(
                        operation,
                        json!({ "confirmed": true, "revision": revision, "index": index }),
                        cx,
                    );
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_reply_may_only_bind_to_the_selected_bot() {
        let reply = json!({"botId":"one","revision":2,"protectedStore":true,"channels":[]});
        assert!(Snapshot::parse(&reply, "one").is_some());
        assert!(Snapshot::parse(&reply, "other").is_none());
        let malformed = json!({"botId":"one","revision":0,"protectedStore":true,"channels":[]});
        assert!(Snapshot::parse(&malformed, "one").is_none());
    }

    #[test]
    fn snapshot_parses_webhook_payload_and_ignores_empty_channels() {
        let reply: Value = serde_json::from_str(
            r#"{
            "botId": "bot-1",
            "revision": 3,
            "protectedStore": true,
            "privateBot": false,
            "projects": [{"name": "repo-a", "remote": false}],
            "channels": [],
            "webhooks": {
                "available": true,
                "addressMask": "https://relay.example.test/…",
                "source": "own-relay",
                "unavailable": null,
                "tunable": true,
                "maxCount": 20,
                "entries": [{
                    "name": "Deploy",
                    "instruction": "Check logs",
                    "enabled": true,
                    "maxLevel": "read",
                    "grantHeld": false,
                    "authMode": "token",
                    "authHeader": "x-custom-token",
                    "hasCallback": true,
                    "callbackDisplay": "https://hooks.example.test/done",
                    "projectIndex": 0,
                    "startAgentId": "codex",
                    "callsPerMinute": 30,
                    "secretAt": 1700000000000,
                    "deliveries": [{
                        "at": 1700000001000,
                        "status": "accepted",
                        "outcome": "opened",
                        "result": "done",
                        "callback": "sent"
                    }],
                    "hasMoreCalls": true
                }],
                "madeSecret": {
                    "webhookIndex": 0,
                    "authMode": "token",
                    "authHeader": "x-custom-token",
                    "hasTokenUrl": true,
                    "hasAddress": true
                }
            },
            "createdWebhookIndex": 0
        }"#,
        )
        .unwrap();
        let parsed = Snapshot::parse(&reply, "bot-1").expect("should parse");
        assert!(!parsed.private_bot);
        assert_eq!(parsed.projects.len(), 1);
        assert_eq!(parsed.projects[0].name, "repo-a");
        assert_eq!(parsed.webhooks.entries.len(), 1);
        assert_eq!(parsed.webhooks.entries[0].calls_per_minute, Some(30));
        assert!(parsed.webhooks.made_secret.is_some());
        assert_eq!(parsed.created_webhook_index, Some(0));
    }

    #[test]
    fn snapshot_rejects_excessive_webhooks_and_ignores_legacy_channel_fields() {
        let legacy_reply = json!({
            "botId": "bot-1",
            "revision": 4,
            "protectedStore": true,
            "channels": [{"title": "Legacy"}],
            "webhooks": {"available": true, "entries": []}
        });
        let parsed = Snapshot::parse(&legacy_reply, "bot-1").expect("legacy fields ignored");
        assert!(parsed.webhooks.entries.is_empty());

        let too_many: Vec<Value> = (0..101)
            .map(|i| {
                json!({
                    "name": format!("Hook {i}"),
                    "instruction": "Check",
                    "enabled": true,
                    "maxLevel": "read",
                    "authMode": "signature"
                })
            })
            .collect();
        let overflow_reply = json!({
            "botId": "bot-1",
            "revision": 5,
            "webhooks": {"available": true, "entries": too_many}
        });
        assert!(Snapshot::parse(&overflow_reply, "bot-1").is_none());
    }

    #[test]
    fn curl_preview_never_contains_real_secret_and_formats_modes() {
        let sig = redacted_curl_preview(Some("https://relay.test/…"), "signature", None);
        assert!(sig.contains("X-Kettu-Signature"));
        assert!(sig.contains("$SECRET"));

        let tok = redacted_curl_preview(
            Some("https://relay.test/…"),
            "token",
            Some("x-yunxiao-token"),
        );
        assert!(tok.contains("x-yunxiao-token: $SECRET"));
        assert!(tok.contains("?token=$SECRET"));

        let none = redacted_curl_preview(Some("https://relay.test/…"), "none", None);
        assert!(!none.contains("$SECRET"));
    }

    #[test]
    fn date_formatter_handles_epoch_and_modern_timestamps() {
        assert_eq!(format_unix_date(0, false), "");
        assert_eq!(format_unix_date(1_700_000_000_000, false), "2023-11-14");
        assert_eq!(format_unix_date(1_700_000_000_000, true), "2023/11/14");
        assert_eq!(format_unix_datetime(0, false), "");
        assert_eq!(
            format_unix_datetime(1_700_000_000_000, false),
            "11-14 22:13"
        );
        assert_eq!(format_unix_datetime(1_700_000_000_000, true), "11/14 22:13");
    }

    #[test]
    fn snapshot_parses_open_targets_for_webhook_session_and_group_chat() {
        let session_reply = json!({
            "botId": "bot-1",
            "revision": 4,
            "protectedStore": true,
            "channels": [],
            "openTarget": {
                "kind": "session",
                "botId": "bot-1",
                "sessionId": "sess_wh_123"
            }
        });
        let parsed = Snapshot::parse(&session_reply, "bot-1").expect("should parse");
        assert_eq!(
            parsed.open_target,
            Some(OpenTarget::Session {
                bot_id: "bot-1".to_owned(),
                session_id: "sess_wh_123".to_owned(),
            })
        );

        let chat_reply = json!({
            "botId": "bot-1",
            "revision": 5,
            "protectedStore": true,
            "channels": [],
            "openTarget": {
                "kind": "channelChat",
                "botId": "bot-1",
                "chatId": "chat_grp_1",
                "sessionId": "sess_grp_1",
                "title": "Eng"
            }
        });
        let parsed = Snapshot::parse(&chat_reply, "bot-1").expect("should parse");
        assert_eq!(
            parsed.open_target,
            Some(OpenTarget::ChannelChat {
                bot_id: "bot-1".to_owned(),
                chat_id: "chat_grp_1".to_owned(),
                session_id: Some("sess_grp_1".to_owned()),
                title: "Eng".to_owned(),
            })
        );
    }

    #[test]
    fn webhook_grant_holds_belong_to_the_selected_bot() {
        let reply = json!({
            "botId": "bot-1",
            "revision": 7,
            "protectedStore": true,
            "channels": [],
            "webhooks": {
                "available": true,
                "entries": [
                    {
                        "name": "Deploy",
                        "instruction": "Check logs",
                        "enabled": true,
                        "maxLevel": "full",
                        "grantHeld": true,
                        "authMode": "signature",
                        "hasCallback": false,
                        "secretAt": 1700000000000u64
                    },
                    {
                        "name": "Alerts",
                        "instruction": "Summarize alert",
                        "enabled": true,
                        "maxLevel": "read",
                        "grantHeld": false,
                        "authMode": "token",
                        "hasCallback": false,
                        "secretAt": 1700000000000u64
                    }
                ]
            }
        });
        assert!(Snapshot::parse(&reply, "other-bot").is_none());
        let parsed = Snapshot::parse(&reply, "bot-1").unwrap();
        assert_eq!(parsed.revision, 7);
        let held: Vec<_> = parsed
            .webhooks
            .entries
            .iter()
            .filter(|hook| hook.grant_held)
            .map(|hook| hook.name.as_str())
            .collect();
        assert_eq!(held, ["Deploy"]);
    }

    #[test]
    fn state_defaults_directly_to_webhooks_list_with_no_channel_tab() {
        let state = State::default();
        assert_eq!(state.webhook_page, WebhookPage::List);
        assert_eq!(state.webhook_tab, WebhookSubTab::Calls);
        assert!(!state.has_active_editor());
    }
}
