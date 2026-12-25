//! Live Bot channels and webhooks state, host-service dispatch, and confirmation boundaries.
//! Credentials, webhook URLs, one-time secrets, pairing codes and internal IDs stay on the host.
mod view;
mod webhooks_view;
mod work;

use std::collections::BTreeMap;

use super::{LiveBot, LiveBotMode, LiveDetailTab, channel_state_label};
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
    #[serde(default)]
    remote: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Field {
    title: String,
    #[serde(default)]
    hint: String,
    secret: bool,
    #[serde(default)]
    url: bool,
    required: bool,
    kept: bool,
    #[serde(default)]
    value: Option<String>,
    options: Vec<String>,
    selected: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    name: String,
    #[serde(default)]
    paired_at: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelRole {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    default_access: String,
    #[serde(default)]
    choices: Vec<String>,
    access: String,
    #[serde(default)]
    waiting: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    name: String,
    status: String,
    #[serde(default)]
    at: u64,
    #[serde(default)]
    ask_text: String,
    #[serde(default)]
    own_access: Option<BTreeMap<String, String>>,
    #[serde(default)]
    chat_count: usize,
    #[serde(default)]
    has_chat: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingReplyFile {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    problem: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingReply {
    chat_title: String,
    #[serde(default)]
    created_at: u64,
    #[serde(default)]
    body: String,
    #[serde(default)]
    ask_sender: Option<String>,
    #[serde(default)]
    ask_text: String,
    #[serde(default)]
    send_as: Option<String>,
    #[serde(default)]
    took_ms: Option<u64>,
    #[serde(default)]
    report: bool,
    #[serde(default)]
    files: Vec<PendingReplyFile>,
    #[serde(default)]
    error: String,
    #[serde(default)]
    can_open_chat: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplyResult {
    outcome: String,
    #[serde(default)]
    edited: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Channel {
    title: String,
    #[serde(default)]
    mode: String,
    personal: bool,
    #[serde(default)]
    noun: String,
    #[serde(default)]
    help: String,
    #[serde(default)]
    how_to_ask: String,
    #[serde(default)]
    identity_label: Option<String>,
    enabled: bool,
    locked: bool,
    #[serde(default)]
    grant_held: bool,
    shared_enabled: bool,
    missing: bool,
    #[serde(default)]
    active: bool,
    state: String,
    connected: bool,
    conflict: bool,
    #[serde(default)]
    has_error_detail: bool,
    #[serde(default)]
    direct: bool,
    group: bool,
    #[serde(default)]
    scopes: bool,
    can_pair: bool,
    platform_pairing: bool,
    #[serde(default)]
    pairing_expires_at: Option<u64>,
    reply_mode: String,
    reply_length: String,
    #[serde(default)]
    max_level: String,
    #[serde(default)]
    project_index: Option<usize>,
    #[serde(default)]
    start_agent_id: Option<String>,
    #[serde(default)]
    scope_list: Vec<String>,
    #[serde(default)]
    roles: Option<Vec<ChannelRole>>,
    fields: Vec<Field>,
    owners: Vec<Owner>,
    groups: Vec<Group>,
    #[serde(default)]
    has_more_groups: bool,
    #[serde(default)]
    pending_replies: Vec<PendingReply>,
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
    protected_store: bool,
    #[serde(default)]
    private_bot: bool,
    #[serde(default)]
    projects: Vec<ProjectOption>,
    channels: Vec<Channel>,
    #[serde(default)]
    webhooks: WebhooksSnapshot,
    #[serde(default)]
    created_webhook_index: Option<usize>,
    #[serde(default)]
    copied: Option<String>,
    #[serde(default)]
    test_result: Option<String>,
    #[serde(default)]
    test_label: Option<String>,
    #[serde(default)]
    reply_result: Option<ReplyResult>,
    #[serde(default)]
    open_target: Option<OpenTarget>,
}

impl Snapshot {
    fn parse(value: &Value, bot: &str) -> Option<Self> {
        serde_json::from_value::<Self>(value.clone())
            .ok()
            .filter(|v| {
                v.bot_id == bot
                    && v.revision > 0
                    && v.channels.len() <= 128
                    && v.channels.iter().all(|c| c.fields.len() <= 8)
                    && v.webhooks.entries.len() <= 100
            })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SectionTab {
    #[default]
    Channels,
    Webhooks,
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

enum FieldInput {
    Text(Entity<InputState>),
    Choice(Option<usize>),
}

struct Editor {
    index: usize,
    fields: Vec<FieldInput>,
    initial_access: BTreeMap<String, String>,
    initial_start: Option<String>,
}

struct ScopeEditor {
    index: usize,
    input: Entity<InputState>,
}

struct GroupAccessEditor {
    channel_index: usize,
    group_index: usize,
    overrides: BTreeMap<String, Option<String>>,
}

struct ReplyEditor {
    channel_index: usize,
    reply_index: usize,
    input: Entity<TextareaState>,
}

/// Summary of one pending group/channel reply waiting for owner review on the current Bot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChannelPendingReplySummary {
    pub(crate) channel_index: usize,
    pub(crate) reply_index: usize,
    pub(crate) channel_title: String,
    pub(crate) chat_title: String,
    pub(crate) created_at: u64,
    pub(crate) body_preview: String,
    pub(crate) error: Option<String>,
    pub(crate) can_open_chat: bool,
}

/// Summary of one group asking to admit the current Bot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChannelAskingGroupSummary {
    pub(crate) channel_index: usize,
    pub(crate) group_index: usize,
    pub(crate) channel_title: String,
    pub(crate) group_name: String,
    pub(crate) ask_text: String,
    pub(crate) at: u64,
}

/// Summary of one channel role waiting for owner approval.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChannelWaitingRoleSummary {
    pub(crate) channel_index: usize,
    pub(crate) channel_title: String,
    pub(crate) role_id: String,
    pub(crate) role_title: String,
}

/// Summary of one channel or webhook grant hold waiting for owner confirmation.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChannelGrantHoldSummary {
    pub(crate) is_webhook: bool,
    pub(crate) index: usize,
    pub(crate) title: String,
}

/// Aggregated channel/webhook attention items for the currently loaded Bot, exposed for the Work page.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BotChannelPendingSummary {
    pub(crate) bot_id: String,
    pub(crate) revision: u64,
    pub(crate) pending_replies: Vec<ChannelPendingReplySummary>,
    pub(crate) asking_groups: Vec<ChannelAskingGroupSummary>,
    pub(crate) waiting_roles: Vec<ChannelWaitingRoleSummary>,
    pub(crate) grant_holds: Vec<ChannelGrantHoldSummary>,
    pub(crate) error_channels: usize,
}

#[allow(dead_code)]
impl BotChannelPendingSummary {
    pub(crate) fn reply_count(&self) -> usize {
        self.pending_replies.len()
    }

    pub(crate) fn asking_group_count(&self) -> usize {
        self.asking_groups.len()
    }

    pub(crate) fn waiting_role_count(&self) -> usize {
        self.waiting_roles.len()
    }

    pub(crate) fn grant_hold_count(&self) -> usize {
        self.grant_holds.len()
    }

    pub(crate) fn total_needs_you(&self) -> usize {
        self.pending_replies.len()
            + self.asking_groups.len()
            + self.waiting_roles.len()
            + self.grant_holds.len()
    }
}

fn single_line_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_space = true;
    let mut count = 0usize;
    for ch in text.chars() {
        let mapped = if ch.is_whitespace() { ' ' } else { ch };
        if mapped == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(mapped);
        count += 1;
    }
    out.trim_end().to_owned()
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
    section: SectionTab,
    editor: Option<Editor>,
    scope_editor: Option<ScopeEditor>,
    group_access_editor: Option<GroupAccessEditor>,
    reply_editor: Option<ReplyEditor>,
    expanded: Option<usize>,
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
        self.editor.is_some()
            || self.scope_editor.is_some()
            || self.group_access_editor.is_some()
            || self.reply_editor.is_some()
            || self.webhook_create.is_some()
            || self.webhook_editor.is_some()
    }

    fn clear_editors(&mut self) {
        self.editor = None;
        self.scope_editor = None;
        self.group_access_editor = None;
        self.reply_editor = None;
        self.webhook_create = None;
        self.webhook_editor = None;
    }

    fn is_composing(&self, cx: &Context<Workbench>) -> bool {
        if let Some(editor) = &self.editor
            && editor
                .fields
                .iter()
                .any(|f| matches!(f, FieldInput::Text(input) if input.read(cx).is_composing()))
        {
            return true;
        }
        if let Some(scope) = &self.scope_editor
            && scope.input.read(cx).is_composing()
        {
            return true;
        }
        if let Some(reply_ed) = &self.reply_editor
            && reply_ed.input.read(cx).is_composing()
        {
            return true;
        }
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

    /// Returns channel/webhook pending attention items for `bot_id` from the currently loaded snapshot.
    pub(crate) fn pending_summary_for(&self, bot_id: &str) -> Option<BotChannelPendingSummary> {
        let view = self.snapshot.as_ref().filter(|s| s.bot_id == bot_id)?;
        let mut pending_replies = Vec::new();
        let mut asking_groups = Vec::new();
        let mut waiting_roles = Vec::new();
        let mut grant_holds = Vec::new();
        let mut error_channels = 0usize;

        for (ci, ch) in view.channels.iter().enumerate() {
            if (ch.connected || ch.active) && (ch.state == "error" || ch.conflict) {
                error_channels += 1;
            }
            if ch.grant_held {
                grant_holds.push(ChannelGrantHoldSummary {
                    is_webhook: false,
                    index: ci,
                    title: ch.title.clone(),
                });
            }
            if !ch.locked {
                for (ri, reply) in ch.pending_replies.iter().enumerate() {
                    pending_replies.push(ChannelPendingReplySummary {
                        channel_index: ci,
                        reply_index: ri,
                        channel_title: ch.title.clone(),
                        chat_title: reply.chat_title.clone(),
                        created_at: reply.created_at,
                        body_preview: single_line_preview(&reply.body, 160),
                        error: (!reply.error.is_empty()).then(|| reply.error.clone()),
                        can_open_chat: reply.can_open_chat,
                    });
                }
                for (gi, group) in ch.groups.iter().enumerate() {
                    if group.status == "asking" {
                        asking_groups.push(ChannelAskingGroupSummary {
                            channel_index: ci,
                            group_index: gi,
                            channel_title: ch.title.clone(),
                            group_name: group.name.clone(),
                            ask_text: group.ask_text.clone(),
                            at: group.at,
                        });
                    }
                }
                if (ch.connected || !ch.personal)
                    && let Some(roles) = &ch.roles
                {
                    for role in roles {
                        if role.waiting {
                            waiting_roles.push(ChannelWaitingRoleSummary {
                                channel_index: ci,
                                channel_title: ch.title.clone(),
                                role_id: role.id.clone(),
                                role_title: role.title.clone(),
                            });
                        }
                    }
                }
            }
        }

        for (wi, hook) in view.webhooks.entries.iter().enumerate() {
            if hook.grant_held {
                grant_holds.push(ChannelGrantHoldSummary {
                    is_webhook: true,
                    index: wi,
                    title: hook.name.clone(),
                });
            }
        }

        pending_replies.sort_by_key(|reply| std::cmp::Reverse(reply.created_at));

        Some(BotChannelPendingSummary {
            bot_id: view.bot_id.clone(),
            revision: view.revision,
            pending_replies,
            asking_groups,
            waiting_roles,
            grant_holds,
            error_channels,
        })
    }
}

fn role_access_payload(role_id: &str, access: &str) -> Value {
    let mut map = serde_json::Map::new();
    map.insert(role_id.to_owned(), json!(access));
    json!({ "value": Value::Object(map) })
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
            || !matches!(
                self.live_bots.detail_tab,
                LiveDetailTab::Overview | LiveDetailTab::Work
            )
        {
            return None;
        }
        self.live_bots.selected_bot().map(|bot| bot.id.as_str())
    }

    /// Pending channel/webhook attention summary for the currently selected Bot (for Work page).
    #[allow(dead_code)]
    pub(crate) fn current_bot_channel_pending(&self) -> Option<BotChannelPendingSummary> {
        let bot_id = self.live_bots.selected_bot()?.id.as_str();
        self.live_bots.channel_settings.pending_summary_for(bot_id)
    }

    /// Total channel/webhook attention items waiting on the owner for the currently selected Bot.
    #[allow(dead_code)]
    pub(crate) fn current_bot_channel_pending_count(&self) -> usize {
        self.current_bot_channel_pending()
            .map_or(0, |summary| summary.total_needs_you())
    }

    /// Switches to the Overview tab's Channels section and expands `channel_index`.
    pub(crate) fn jump_to_bot_channel(&mut self, channel_index: usize, cx: &mut Context<Self>) {
        self.live_bots.detail_tab = LiveDetailTab::Overview;
        let state = &mut self.live_bots.channel_settings;
        state.clear_editors();
        state.section = SectionTab::Channels;
        state.expanded = Some(channel_index);
        cx.notify();
    }

    /// Jumps from the Work page to a pending channel reply: opens its group chat directly when
    /// `open_chat` is true, or expands its channel card on Overview to review/edit/send inline.
    pub(crate) fn jump_to_bot_pending_reply(
        &mut self,
        channel_index: usize,
        reply_index: usize,
        open_chat: bool,
        cx: &mut Context<Self>,
    ) {
        if open_chat {
            self.run_channel_op(
                channel_index,
                "replyOpenChat",
                json!({ "item": reply_index }),
                cx,
            );
            return;
        }
        self.jump_to_bot_channel(channel_index, cx);
    }

    /// Switches to the Overview tab's Webhooks section and opens `webhook_index`.
    #[allow(dead_code)]
    pub(crate) fn jump_to_bot_webhook(&mut self, webhook_index: usize, cx: &mut Context<Self>) {
        self.live_bots.detail_tab = LiveDetailTab::Overview;
        let state = &mut self.live_bots.channel_settings;
        state.clear_editors();
        state.section = SectionTab::Webhooks;
        state.webhook_page = WebhookPage::Detail(webhook_index);
        state.webhook_tab = WebhookSubTab::Setup;
        state.webhook_example_open = false;
        cx.notify();
    }

    /// Answers an asking group's join request directly (e.g. from Work page Needs-you card).
    pub(crate) fn answer_bot_asking_group(
        &mut self,
        channel_index: usize,
        group_index: usize,
        join: bool,
        cx: &mut Context<Self>,
    ) {
        let op = if join { "acceptGroup" } else { "rejectGroup" };
        self.run_channel_op(channel_index, op, json!({ "item": group_index }), cx);
    }

    /// Answers a pending group/channel reply directly through `channel_settings` so the response
    /// token, snapshot refresh, and error receipts are handled by `receive_bot_channels_in`.
    pub(crate) fn answer_bot_pending_reply(
        &mut self,
        channel_index: usize,
        reply_index: usize,
        send: bool,
        cx: &mut Context<Self>,
    ) {
        let value = if send { "send" } else { "keep" };
        self.run_channel_op(
            channel_index,
            "answerReply",
            json!({ "item": reply_index, "value": value }),
            cx,
        );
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

    pub(crate) fn close_bot_channels(&mut self, cx: &mut Context<Self>) {
        let state = std::mem::take(&mut self.live_bots.channel_settings);
        if let Some((_, "pair")) = state.pending
            && let Some(view) = state.snapshot
        {
            self.send_service(
                "bots",
                self.active,
                json!({"action":"cancelBotPairing","botId":view.bot_id,"revision":view.revision}),
                cx,
            );
        }
    }

    pub(crate) fn close_channel_editor(&mut self, cx: &mut Context<Self>) -> bool {
        let state = &mut self.live_bots.channel_settings;
        if state.is_composing(cx) {
            return true;
        }
        if state.editor.is_some() {
            state.editor = None;
            cx.notify();
            return true;
        }
        if state.scope_editor.is_some() {
            state.scope_editor = None;
            cx.notify();
            return true;
        }
        if state.group_access_editor.is_some() {
            state.group_access_editor = None;
            cx.notify();
            return true;
        }
        if state.reply_editor.is_some() {
            state.reply_editor = None;
            cx.notify();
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
        if state.section == SectionTab::Webhooks && !matches!(state.webhook_page, WebhookPage::List)
        {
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
        if !matches!(
            operation,
            "webhookCopy"
                | "webhookOpenSession"
                | "groupOpenChat"
                | "replyOpenChat"
                | "answerReply"
        ) {
            state.clear_editors();
        }
        state.dirty = false;
        state.pending = token.map(|tok| (tok, operation));
        state.failed = token.is_none();
        cx.notify();
    }

    /// Directly dispatches a non-destructive channel operation without an extra confirmation dialog.
    fn run_channel_op(
        &mut self,
        index: usize,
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
        payload["index"] = json!(index);
        self.send_channel_settings(operation, payload, cx);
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
            let test_result = view.test_result.clone();
            let test_label = view.test_label.clone();
            let reply_result = view.reply_result.clone();
            let open_target = view.open_target.clone();
            let webhook_count = view.webhooks.entries.len();
            let channel_count = view.channels.len();

            if let Some(exp) = state.expanded
                && exp >= channel_count
            {
                state.expanded = None;
            }
            if op == "answerReply" {
                let keep_editor = reply_result
                    .as_ref()
                    .is_some_and(|r| matches!(r.outcome.as_str(), "failed" | "files_changed"));
                if !keep_editor {
                    state.reply_editor = None;
                }
            }
            let editor_invalid = state.reply_editor.as_ref().is_some_and(|ed| {
                view.channels
                    .get(ed.channel_index)
                    .and_then(|c| c.pending_replies.get(ed.reply_index))
                    .is_none()
            });
            if editor_invalid {
                state.reply_editor = None;
            }
            if op == "webhookCreate" {
                if let Some(idx) = created_idx {
                    state.section = SectionTab::Webhooks;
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
                "pair" => self.notice(
                    t.tr(
                        "Pairing command copied. Send it in a private chat within five minutes.",
                        "已复制配对命令。请在 5 分钟内通过私聊发送。",
                    ),
                    cx,
                ),
                "test" => {
                    let msg = match test_result.as_deref() {
                        Some("conflict") => t
                            .tr(
                                "Another connection is receiving this bot's messages.",
                                "另一个连接正在接收该机器人的消息。",
                            )
                            .to_owned(),
                        Some("failed") => t
                            .tr(
                                "Connection test failed. Check your credentials and try again.",
                                "连接测试失败，请检查凭据后重试。",
                            )
                            .to_owned(),
                        _ => match test_label {
                            Some(label) if !label.is_empty() => {
                                if t.zh {
                                    format!("连接测试通过（{label}）。")
                                } else {
                                    format!("Connection test passed ({label}).")
                                }
                            }
                            _ => t.tr("Connection test passed.", "连接测试通过。").to_owned(),
                        },
                    };
                    self.notice(msg, cx);
                }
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
                "answerReply" => {
                    if let Some(res) = reply_result {
                        let msg = match res.outcome.as_str() {
                            "sent" if res.edited => t
                                .tr("Edited reply sent to the group.", "已将修改后的回复发送到群里。")
                                .to_owned(),
                            "sent" => t.tr("Reply sent to the group.", "已发送回复到群里。").to_owned(),
                            "kept" => t
                                .tr("Reply kept in Kettu.", "回复已仅留在 Kettu。")
                                .to_owned(),
                            "already_answered" => t
                                .tr(
                                    "This reply was already handled.",
                                    "这条待审核回复已被处理。",
                                )
                                .to_owned(),
                            "files_changed" => res.error.filter(|s| !s.is_empty()).unwrap_or_else(|| {
                                t.tr(
                                    "Attached files changed before sending. Review and send again.",
                                    "发送前附件文件已变更，请确认后再次发送。",
                                )
                                .to_owned()
                            }),
                            _ => res.error.filter(|s| !s.is_empty()).unwrap_or_else(|| {
                                t.tr(
                                    "Could not send the reply. Check the channel status and try again.",
                                    "回复发送失败，请检查渠道状态后重试。",
                                )
                                .to_owned()
                            }),
                        };
                        self.notice(msg, cx);
                    }
                }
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
            } else if op == "groupOpenChat" || op == "replyOpenChat" {
                self.notice(
                    self.theme.tr(
                        "This group has no open chat to jump to yet.",
                        "该群组暂无可打开的对话。",
                    ),
                    cx,
                );
            } else {
                self.notice(
                    self.theme.tr(
                        "Could not read or save the channel or webhook settings. Try again.",
                        "无法读取或保存渠道与 Webhook 配置，请重试。",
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

    /// Receives a channel/webhook service response with a window handle and immediately performs
    /// any pending session or group-chat navigation (wired from `bots_live.rs::receive_bots`).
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

    /// Executes a pending session or group-chat navigation target once a `Window` is available.
    pub(crate) fn flush_bot_channel_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.live_bots.channel_settings.pending_open.take() {
            self.open_bot_channel_target(target, window, cx);
        }
    }

    /// Opens a resolved webhook delivery session or channel group chat, reusing `open_session`
    /// and `select_live_bot_chat` before falling back to the Bot Work transcript view.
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
                        "该群组对话尚未加载到侧栏或 Bot 对话列表中。".to_owned()
                    } else {
                        format!("群组对话「{title}」尚未加载到侧栏或 Bot 对话列表中。")
                    }
                } else if title.is_empty() {
                    "This group chat is not loaded in the sidebar or Bot chat list yet.".to_owned()
                } else {
                    format!(
                        "Group chat \"{title}\" is not loaded in the sidebar or Bot chat list yet."
                    )
                };
                self.notice(msg, cx);
            }
        }
    }

    fn edit_channel(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(channel) = view.channels.get(index) else {
            return;
        };
        if !view.protected_store || channel.locked || !channel.personal || state.pending.is_some() {
            return;
        }
        let mut fields = Vec::new();
        for field in &channel.fields {
            if field.options.is_empty() {
                let placeholder = if field.kept {
                    self.theme
                        .tr("Leave blank to keep the current value", "留空就用原来的")
                } else if field.url {
                    "https://"
                } else {
                    ""
                };
                let initial = if !field.secret {
                    field.value.clone().unwrap_or_default()
                } else {
                    String::new()
                };
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .masked(field.secret)
                        .validate(|v, _| v.len() <= 4096 && !v.contains(char::is_control))
                });
                if !initial.is_empty() {
                    input.update(cx, |st, cx| st.set_value(initial, window, cx));
                }
                if fields.is_empty() {
                    input.read(cx).focus_handle(cx).focus(window, cx);
                }
                fields.push(FieldInput::Text(input));
            } else {
                fields.push(FieldInput::Choice(
                    usize::try_from(field.selected)
                        .ok()
                        .filter(|n| *n < field.options.len()),
                ));
            }
        }
        let mut initial_access = BTreeMap::new();
        if !channel.connected
            && !view.private_bot
            && let Some(roles) = &channel.roles
        {
            for role in roles {
                let chosen = if !role.access.is_empty() {
                    role.access.as_str()
                } else {
                    role.default_access.as_str()
                };
                let safe = if channel.grant_held && chosen == "act" {
                    "ask"
                } else {
                    chosen
                };
                initial_access.insert(role.id.clone(), safe.to_owned());
            }
        }
        let initial_start = if !channel.connected {
            channel.start_agent_id.clone()
        } else {
            None
        };
        state.clear_editors();
        state.editor = Some(Editor {
            index,
            fields,
            initial_access,
            initial_start,
        });
        cx.notify();
    }

    /// Directly submits the channel credentials form (matches upstream CredentialsDialog).
    fn submit_channel_connect(&mut self, index: usize, cx: &mut Context<Self>) {
        let state = &self.live_bots.channel_settings;
        let Some(view) = state.snapshot.as_ref() else {
            return;
        };
        let Some(channel) = view.channels.get(index) else {
            return;
        };
        let Some(editor) = state.editor.as_ref().filter(|e| e.index == index) else {
            return;
        };
        let mut values = Vec::with_capacity(editor.fields.len());
        let mut valid = true;
        let mut bad_url = false;
        for (input, field) in editor.fields.iter().zip(&channel.fields) {
            let value = match input {
                FieldInput::Choice(n) => json!(n),
                FieldInput::Text(input) => {
                    let v = input.read(cx);
                    if v.is_composing() {
                        return;
                    }
                    let value = v.value();
                    let trimmed = value.trim();
                    if field.url
                        && !trimmed.is_empty()
                        && !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
                    {
                        bad_url = true;
                    }
                    json!(trimmed)
                }
            };
            if field.required && !field.kept && (value.is_null() || value == "") {
                valid = false;
            }
            values.push(value);
        }
        if !valid {
            self.notice(
                self.theme
                    .tr("Fill out all required fields.", "请填写所有必填项。"),
                cx,
            );
            return;
        }
        if bad_url {
            self.notice(
                self.theme.tr(
                    "URL fields must start with http:// or https://.",
                    "网址字段必须以 http:// 或 https:// 开头。",
                ),
                cx,
            );
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("fields".to_owned(), Value::Array(values));
        if !channel.connected {
            if !editor.initial_access.is_empty() && !view.private_bot {
                let mut access = serde_json::Map::new();
                for (role_id, level) in &editor.initial_access {
                    access.insert(role_id.clone(), json!(level));
                }
                payload.insert("access".to_owned(), Value::Object(access));
            }
            if let Some(agent_id) = &editor.initial_start {
                payload.insert("start".to_owned(), json!(agent_id));
            }
        }
        self.run_channel_op(index, "connect", Value::Object(payload), cx);
    }

    fn open_scope_editor(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(channel) = view.channels.get(index) else {
            return;
        };
        let existing = channel.scope_list.join(", ");
        let ph = self
            .theme
            .tr("owner/repo, owner/other", "owner/repo, owner/other");
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(ph)
                .validate(|v, _| v.len() <= 2048 && !v.contains(char::is_control))
        });
        if !existing.is_empty() {
            input.update(cx, |st, cx| st.set_value(existing, window, cx));
        }
        input.read(cx).focus_handle(cx).focus(window, cx);
        state.clear_editors();
        state.scope_editor = Some(ScopeEditor { index, input });
        cx.notify();
    }

    fn submit_scope_editor(&mut self, cx: &mut Context<Self>) {
        let Some((index, scopes)) = self
            .live_bots
            .channel_settings
            .scope_editor
            .as_ref()
            .and_then(|ed| {
                let st = ed.input.read(cx);
                if st.is_composing() {
                    return None;
                }
                let list: Vec<String> = st
                    .value()
                    .split([',', '\n', ' '])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                Some((ed.index, list))
            })
        else {
            return;
        };
        self.run_channel_op(index, "scope", json!({ "value": scopes }), cx);
    }

    fn open_group_access_editor(
        &mut self,
        channel_index: usize,
        group_index: usize,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(channel) = view.channels.get(channel_index) else {
            return;
        };
        let Some(roles) = &channel.roles else { return };
        let Some(group) = channel.groups.get(group_index) else {
            return;
        };
        let mut overrides = BTreeMap::new();
        for role in roles {
            let val = group
                .own_access
                .as_ref()
                .and_then(|m| m.get(&role.id))
                .cloned();
            overrides.insert(role.id.clone(), val);
        }
        state.clear_editors();
        state.group_access_editor = Some(GroupAccessEditor {
            channel_index,
            group_index,
            overrides,
        });
        cx.notify();
    }

    fn submit_group_access_editor(&mut self, cx: &mut Context<Self>) {
        let Some((channel_index, group_index, map)) = self
            .live_bots
            .channel_settings
            .group_access_editor
            .as_ref()
            .map(|ed| {
                let mut m = serde_json::Map::new();
                for (role_id, access) in &ed.overrides {
                    m.insert(role_id.clone(), json!(access));
                }
                (ed.channel_index, ed.group_index, Value::Object(m))
            })
        else {
            return;
        };
        self.run_channel_op(
            channel_index,
            "groupAccess",
            json!({ "item": group_index, "value": map }),
            cx,
        );
    }

    fn open_reply_editor(
        &mut self,
        channel_index: usize,
        reply_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(reply) = view
            .channels
            .get(channel_index)
            .and_then(|c| c.pending_replies.get(reply_index))
        else {
            return;
        };
        let initial = reply.body.clone();
        let placeholder = self.theme.tr(
            "Edit the reply to send to the group…",
            "编辑要发送到群里的回复…",
        );
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder(placeholder)
        });
        if !initial.is_empty() {
            input.update(cx, |st, cx| st.set_value(initial, window, cx));
        }
        input.read(cx).focus_handle(cx).focus(window, cx);
        state.clear_editors();
        state.reply_editor = Some(ReplyEditor {
            channel_index,
            reply_index,
            input,
        });
        cx.notify();
    }

    fn submit_reply_editor(&mut self, cx: &mut Context<Self>) {
        let Some((channel_index, reply_index, text)) = self
            .live_bots
            .channel_settings
            .reply_editor
            .as_ref()
            .and_then(|ed| {
                let st = ed.input.read(cx);
                if st.is_composing() {
                    return None;
                }
                let value = st.value();
                Some((ed.channel_index, ed.reply_index, value.trim().to_owned()))
            })
        else {
            return;
        };
        if text.is_empty() {
            self.notice(
                self.theme
                    .tr("Reply text cannot be empty.", "回复正文不能为空。"),
                cx,
            );
            return;
        }
        if text.chars().count() > 20_000 {
            self.notice(
                self.theme.tr(
                    "Reply text is too long (maximum 20,000 characters).",
                    "回复正文过长（最多 20,000 字）。",
                ),
                cx,
            );
            return;
        }
        self.run_channel_op(
            channel_index,
            "answerReply",
            json!({ "item": reply_index, "value": "send", "text": text }),
            cx,
        );
    }

    /// Upstream-aligned confirmation dialog ONLY for disconnecting a Bot's channel credentials.
    fn confirm_channel_disconnect(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bot) = self.live_bots.selected_bot() else {
            return;
        };
        let state = &self.live_bots.channel_settings;
        let Some(view) = &state.snapshot else { return };
        let Some(channel) = view.channels.get(index) else {
            return;
        };
        if state.pending.is_some() || self.overlay.is_some() {
            return;
        }
        let t = self.theme;
        let title = if t.zh {
            format!("断开「{}」与 {} 的连接？", bot.name, channel.title)
        } else {
            format!("Disconnect {} from {}?", bot.name, channel.title)
        };
        let detail = t.tr(
            "Disconnect this Bot and forget its credentials and paired owners.",
            "断开此 Bot 的连接并删除凭据和已绑定账号。",
        );
        let revision = view.revision;
        let bot_id = bot.id.clone();
        let prompt = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.tr("Disconnect", "断开连接")),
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
                        "disconnect",
                        json!({ "confirmed": true, "revision": revision, "index": index }),
                        cx,
                    );
                });
            }
        })
        .detach();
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
        state.section = SectionTab::Webhooks;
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
    fn snapshot_parses_full_channel_and_webhook_payload() {
        let reply: Value = serde_json::from_str(
            r#"{
            "botId": "bot-1",
            "revision": 3,
            "protectedStore": true,
            "privateBot": false,
            "projects": [{"name": "repo-a", "remote": false}],
            "channels": [{
                "title": "Telegram",
                "mode": "connections",
                "personal": true,
                "noun": "bot",
                "help": "Create in BotFather",
                "howToAsk": "@coder hi",
                "identityLabel": "@coder_bot",
                "enabled": true,
                "locked": false,
                "grantHeld": false,
                "sharedEnabled": false,
                "missing": false,
                "active": true,
                "state": "connected",
                "connected": true,
                "conflict": false,
                "direct": true,
                "group": true,
                "scopes": false,
                "canPair": true,
                "platformPairing": true,
                "pairingExpiresAt": 1700000300000,
                "replyMode": "review_first",
                "replyLength": "summary",
                "maxLevel": "write",
                "projectIndex": 0,
                "startAgentId": "codex",
                "scopeList": [],
                "fields": [],
                "owners": [{"name": "Alice", "pairedAt": 1700000000000}],
                "groups": [{"name": "Team", "status": "asking", "askText": "help"}],
                "hasMoreGroups": true,
                "pendingReplies": [{"chatTitle": "Team"}]
            }],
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
        assert_eq!(parsed.channels.len(), 1);
        assert_eq!(parsed.channels[0].max_level, "write");
        assert!(parsed.channels[0].has_more_groups);
        assert_eq!(parsed.webhooks.entries.len(), 1);
        assert_eq!(parsed.webhooks.entries[0].calls_per_minute, Some(30));
        assert!(parsed.webhooks.made_secret.is_some());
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
    fn snapshot_parses_url_field_and_structured_test_result() {
        let field = json!({
            "title": "Homeserver",
            "secret": false,
            "url": true,
            "required": true,
            "kept": true,
            "value": "https://matrix.example.test",
            "options": [],
            "selected": -1
        });
        let channel = json!({
            "title": "Matrix",
            "mode": "connections",
            "personal": true,
            "enabled": true,
            "locked": false,
            "sharedEnabled": false,
            "missing": false,
            "state": "error",
            "connected": true,
            "conflict": true,
            "group": false,
            "canPair": false,
            "platformPairing": false,
            "replyMode": "review_first",
            "replyLength": "summary",
            "fields": [field],
            "owners": [],
            "groups": []
        });
        let reply = json!({
            "botId": "bot-1",
            "revision": 6,
            "protectedStore": true,
            "testResult": "conflict",
            "channels": [channel]
        });
        let parsed = Snapshot::parse(&reply, "bot-1").expect("should parse");
        assert_eq!(parsed.test_result.as_deref(), Some("conflict"));
        assert!(parsed.channels[0].fields[0].url);
        assert_eq!(
            parsed.channels[0].fields[0].value.as_deref(),
            Some("https://matrix.example.test")
        );
    }

    #[test]
    fn snapshot_parses_pending_reply_body_files_error_and_builds_work_summary() {
        let reply_result = json!({
            "outcome": "failed",
            "edited": true,
            "error": "Could not send reply: 403 Forbidden"
        });
        let role = json!({
            "id": "member",
            "title": "Group members",
            "defaultAccess": "ask",
            "choices": ["act", "ask", "ignore"],
            "access": "ignore",
            "waiting": true
        });
        let groups = json!([
            {
                "name": "Dev Room",
                "status": "asking",
                "at": 1700000050000u64,
                "askText": "Can the bot join?"
            },
            { "name": "Ops", "status": "joined" }
        ]);
        let file = json!({ "name": "report.pdf", "size": 2048, "problem": "changed" });
        let pending_reply = json!({
            "chatTitle": "Ops",
            "createdAt": 1700000100000u64,
            "body": "Build finished.\nAll 42 tests passed.",
            "askSender": "Alice",
            "askText": "Did CI pass?",
            "sendAs": "@coder_bot",
            "tookMs": 3200,
            "files": [file],
            "error": "Could not send reply: 403 Forbidden",
            "canOpenChat": true
        });
        let channel = json!({
            "title": "Telegram",
            "mode": "connections",
            "personal": true,
            "enabled": true,
            "locked": false,
            "grantHeld": true,
            "sharedEnabled": false,
            "missing": false,
            "state": "error",
            "connected": true,
            "conflict": false,
            "group": true,
            "canPair": true,
            "platformPairing": true,
            "replyMode": "review_first",
            "replyLength": "summary",
            "fields": [],
            "owners": [],
            "roles": [role],
            "groups": groups,
            "pendingReplies": [pending_reply]
        });
        let webhook = json!({
            "name": "Deploy",
            "instruction": "Check logs",
            "enabled": true,
            "maxLevel": "read",
            "grantHeld": true,
            "authMode": "signature",
            "hasCallback": false,
            "secretAt": 1700000000000u64
        });
        let webhooks = json!({
            "available": true,
            "entries": [webhook]
        });
        let reply = json!({
            "botId": "bot-1",
            "revision": 7,
            "protectedStore": true,
            "replyResult": reply_result,
            "channels": [channel],
            "webhooks": webhooks
        });
        let parsed = Snapshot::parse(&reply, "bot-1").expect("should parse");
        let rr = parsed.reply_result.as_ref().expect("reply_result");
        assert_eq!(rr.outcome, "failed");
        assert!(rr.edited);
        assert_eq!(
            rr.error.as_deref(),
            Some("Could not send reply: 403 Forbidden")
        );

        let pr = &parsed.channels[0].pending_replies[0];
        assert_eq!(pr.body, "Build finished.\nAll 42 tests passed.");
        assert_eq!(pr.ask_sender.as_deref(), Some("Alice"));
        assert_eq!(pr.files.len(), 1);
        assert_eq!(pr.files[0].problem.as_deref(), Some("changed"));
        assert!(pr.can_open_chat);

        let state = State {
            bot: Some("bot-1".to_owned()),
            snapshot: Some(parsed),
            ..State::default()
        };
        assert!(state.pending_summary_for("other-bot").is_none());
        let summary = state
            .pending_summary_for("bot-1")
            .expect("summary for matching bot");
        assert_eq!(summary.revision, 7);
        assert_eq!(summary.reply_count(), 1);
        assert_eq!(summary.asking_group_count(), 1);
        assert_eq!(summary.asking_groups[0].at, 1700000050000);
        assert_eq!(summary.waiting_role_count(), 1);
        assert_eq!(summary.grant_hold_count(), 2);
        assert_eq!(summary.total_needs_you(), 5);
        assert_eq!(summary.error_channels, 1);
        assert_eq!(
            summary.pending_replies[0].body_preview,
            "Build finished. All 42 tests passed."
        );
        assert_eq!(
            summary.pending_replies[0].error.as_deref(),
            Some("Could not send reply: 403 Forbidden")
        );
    }
}
