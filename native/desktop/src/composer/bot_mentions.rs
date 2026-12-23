//! Regular-session `@Bot` mention helpers, leading `@handle` handoff banner,
//! cross-session `bots.handoff` dispatch, failure draft rollback, and target Bot navigation.
//!
//! Aligned with upstream `features/session/composer/{composer.tsx,prompt-box.tsx}`,
//! `@shared/bot-handoff`, and `@shared/mention-menu`.

use std::collections::HashSet;
use std::ops::Range;

use gpui::{
    Context, Div, FontWeight, MouseButton, Role, SharedString, Window, div, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use serde_json::{Map, Value, json};

use super::{
    Attachment, AttachmentKind, LaunchMode, artifact_picker, attachments::Submission, mentions,
};
use crate::{
    Page, Workbench,
    bots_live::{
        LiveBot, LiveBotAvatar, avatar::render_bot_avatar, bots_error_label, is_valid_bot_handle,
    },
    ui::{Theme, icon, row},
};

/// Maximum number of Bot rows shown at the top of the `@` mention popover.
pub(super) const BOT_MENTION_LIMIT: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LeadingBotMention {
    pub(super) handle: String,
    pub(super) body: String,
}

#[derive(Clone)]
struct PendingBotHandoff {
    token: u32,
    session_ix: usize,
    bot_id: String,
    bot_name: String,
    bot_handle: String,
    rollback: Submission,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LastBotHandoff {
    session_ix: usize,
    bot_id: String,
    bot_name: String,
    bot_handle: String,
    prior_handoff_ids: HashSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandoffLiveOutcome {
    Working,
    Completed,
    Failed,
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<PendingBotHandoff>,
    last_sent: Option<LastBotHandoff>,
    pub(super) preferred: Option<(usize, String, String)>,
}

impl State {
    pub(super) fn is_pending_for(&self, session_ix: usize) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.session_ix == session_ix)
    }

    pub(super) fn clear_last_sent_for(&mut self, session_ix: usize) {
        if self
            .last_sent
            .as_ref()
            .is_some_and(|sent| sent.session_ix == session_ix)
        {
            self.last_sent = None;
        }
    }
}

/// Extracts a leading `@handle` (ASCII `@` or full-width `＠`) and trimmed body from a composer
/// draft, matching `@shared/bots::parseLeadingBotMention`.
pub(super) fn parse_leading_bot_mention(text: &str) -> Option<LeadingBotMention> {
    let mut chars = text.chars();
    let sign = chars.next()?;
    if !matches!(sign, '@' | '\u{FF20}') {
        return None;
    }
    let after_sign = &text[sign.len_utf8()..];
    let split_at = after_sign
        .find(char::is_whitespace)
        .unwrap_or(after_sign.len());
    let raw_handle = &after_sign[..split_at];
    let handle = raw_handle.to_ascii_lowercase();
    if !is_valid_bot_handle(&handle) {
        return None;
    }
    let body = after_sign[split_at..].trim().to_owned();
    Some(LeadingBotMention { handle, body })
}

/// Strips a leading `@handle` (ASCII `@` or full-width `＠`, optional leading whitespace) when
/// cancelling a Bot handoff banner, matching `@shared/mention-menu::stripLeadingBotMention`.
pub(super) fn strip_leading_bot_mention(text: &str, handle: &str) -> String {
    let trimmed_start = text.trim_start();
    let mut chars = trimmed_start.chars();
    let Some(sign) = chars.next() else {
        return text.to_owned();
    };
    if !matches!(sign, '@' | '\u{FF20}') {
        return text.to_owned();
    }
    let after_sign = &trimmed_start[sign.len_utf8()..];
    if after_sign.len() < handle.len() || !after_sign.is_char_boundary(handle.len()) {
        return text.to_owned();
    }
    if !after_sign[..handle.len()].eq_ignore_ascii_case(handle) {
        return text.to_owned();
    }
    let rest = &after_sign[handle.len()..];
    if rest.is_empty() {
        return String::new();
    }
    if let Some(after_crlf) = rest.strip_prefix("\r\n") {
        return after_crlf.to_owned();
    }
    if let Some(after_lf) = rest.strip_prefix('\n') {
        return after_lf.to_owned();
    }
    let ws_len = rest
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    if ws_len > 0 {
        return rest[ws_len..].to_owned();
    }
    text.to_owned()
}

/// Extracts the embedded host ID from a renderer-scoped Bot ID (`kettu-host:<hostId>:<rawId>`),
/// or returns `None` for local bare IDs (matching `@shared/bot-sidebar-dedupe::hostOfScopedBotId`).
fn host_of_scoped_bot_id(id: &str) -> Option<&str> {
    let rest = id.strip_prefix("kettu-host:")?;
    let (host, raw) = rest.split_once(':')?;
    (!host.is_empty() && !raw.is_empty()).then_some(host)
}

/// Filters sorted Bots for the `@` mention popover by both `name` and `handle`, excluding
/// relocated tombstones and the active Bot session's own Bot, matching
/// `@shared/mention-menu::filterMentionableBots` and `@shared/bot-sidebar-dedupe`.
pub(super) fn filter_mentionable_bots<'a>(
    bots: &[&'a LiveBot],
    active_bot_id: Option<&str>,
    query: &str,
    limit: usize,
) -> Vec<&'a LiveBot> {
    if limit == 0 {
        return Vec::new();
    }
    let q = query.trim().to_lowercase();
    let mut out = Vec::with_capacity(limit.min(bots.len()));
    for &bot in bots {
        if bot.relocated_to.is_some() {
            continue;
        }
        if active_bot_id.is_some_and(|id| id == bot.id) {
            continue;
        }
        if !q.is_empty()
            && !bot.handle.to_lowercase().contains(&q)
            && !bot.name.to_lowercase().contains(&q)
        {
            continue;
        }
        out.push(bot);
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Finds an active (non-relocated) Bot by its handle (case-insensitive) from priority-sorted Bots.
/// When synced Bots share a handle across hosts, prefers `preferred_host_id` (if given), then a
/// local Bot, before falling back to the highest-priority match (matching upstream `botByHandle`).
pub(super) fn bot_by_handle<'a>(
    bots: &[&'a LiveBot],
    handle: &str,
    preferred_host_id: Option<&str>,
) -> Option<&'a LiveBot> {
    let matches: Vec<&'a LiveBot> = bots
        .iter()
        .copied()
        .filter(|bot| bot.relocated_to.is_none() && bot.handle.eq_ignore_ascii_case(handle))
        .collect();
    if matches.len() <= 1 {
        return matches.first().copied();
    }
    if let Some(preferred) = preferred_host_id
        && let Some(found) = matches
            .iter()
            .copied()
            .find(|bot| host_of_scoped_bot_id(&bot.id) == Some(preferred))
    {
        return Some(found);
    }
    if let Some(local) = matches
        .iter()
        .copied()
        .find(|bot| host_of_scoped_bot_id(&bot.id).is_none())
    {
        return Some(local);
    }
    matches.first().copied()
}

/// Resolves the live completion state of a recently dispatched user handoff from the target Bot's
/// synced `handoffs` feed (newest matching non-Bot-origin handoff created after dispatch).
fn resolve_handoff_outcome(
    bot: Option<&LiveBot>,
    prior_handoff_ids: &HashSet<String>,
) -> HandoffLiveOutcome {
    let Some(bot) = bot else {
        return HandoffLiveOutcome::Working;
    };
    let matched = bot
        .handoffs
        .iter()
        .filter(|h| {
            h.to_bot_id == bot.id && h.from_bot_id.is_none() && !prior_handoff_ids.contains(&h.id)
        })
        .max_by_key(|h| h.created_at);
    match matched.map(|h| h.status.as_str()) {
        Some("completed") => HandoffLiveOutcome::Completed,
        Some("failed") => HandoffLiveOutcome::Failed,
        _ => HandoffLiveOutcome::Working,
    }
}

/// Replaces the active `@query` span at `selection` with `@handle ` while preserving surrounding
/// text and reusing an existing space right after the caret.
pub(super) fn replace_bot_mention_at(
    text: &str,
    selection: Range<usize>,
    handle: &str,
) -> Option<(String, usize)> {
    let lower = handle.to_ascii_lowercase();
    if !is_valid_bot_handle(&lower) {
        return None;
    }
    let span = mentions::active_mention_in_selection(text, selection)?;
    let token = format!("@{lower}");
    let prefix = &text[..span.start];
    let suffix = &text[span.end..];
    let updated = if suffix.starts_with(' ') {
        format!("{prefix}{token}{suffix}")
    } else {
        format!("{prefix}{token} {suffix}")
    };
    let caret = prefix.len() + token.len() + 1;
    Some((updated, caret))
}

/// Builds the JSON payload sent over the `bots` service (`action: "mention.handoff"`).
pub(super) fn build_handoff_wire_payload(
    bot_id: &str,
    parsed_body: &str,
    items: &[Attachment],
    context_summary: Option<&str>,
    workspace_folder: Option<&str>,
    t: Theme,
) -> Result<Value, &'static str> {
    let mut body_parts = Vec::new();
    let trimmed_body = parsed_body.trim();
    if !trimmed_body.is_empty() {
        body_parts.push(trimmed_body.to_owned());
    }
    let mut selections = Vec::new();
    let mut needs_project = false;
    let mut artifact_ids = Vec::new();
    let mut seen_artifacts = HashSet::new();

    for item in items {
        match &item.kind {
            AttachmentKind::Text { content } => {
                if !content.trim().is_empty() {
                    body_parts.push(content.clone());
                }
            }
            AttachmentKind::Selected(selection) => {
                if selection.copy().is_none() {
                    needs_project = true;
                }
                let encoded = serde_json::to_value(selection).map_err(|_| {
                    t.tr(
                        "Could not encode an attachment for Bot handoff. Your draft was kept.",
                        "无法编码待转交的附件，草稿已保留。",
                    )
                })?;
                selections.push(encoded);
            }
            AttachmentKind::LiveArtifact(art) => {
                if !artifact_picker::is_valid_artifact_id(&art.id) {
                    return Err(t.tr(
                        "An attached artifact is unavailable. Remove it before handing off.",
                        "已添加的产物不可用，请移除后再转交。",
                    ));
                }
                if seen_artifacts.insert(art.id.as_str()) {
                    artifact_ids.push(art.id.clone());
                }
            }
            _ => {
                return Err(t.tr(
                    "This attachment cannot be handed off to a Bot. Remove it before retrying.",
                    "该附件无法转交给 Bot，请移除后重试。",
                ));
            }
        }
    }

    let body = body_parts.join("\n\n");
    if body.trim().is_empty() && selections.is_empty() && artifact_ids.is_empty() {
        return Err(t.tr(
            "Add a message or attachment to hand off to this Bot.",
            "请输入消息或添加附件后再转交给该 Bot。",
        ));
    }

    let mut payload = Map::new();
    payload.insert("action".into(), json!("mention.handoff"));
    payload.insert("botId".into(), json!(bot_id));
    payload.insert("body".into(), json!(body));

    if let Some(summary) = context_summary.map(str::trim).filter(|s| !s.is_empty()) {
        payload.insert("contextSummary".into(), json!(summary));
    }
    if needs_project {
        let Some(folder) = workspace_folder.map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(t.tr(
                "Workspace folder is unavailable for the attached files. Your draft was kept.",
                "无法定位附件所属的工作区目录，草稿已保留。",
            ));
        };
        payload.insert("project".into(), json!(folder));
    } else if let Some(folder) = workspace_folder.map(str::trim).filter(|s| !s.is_empty()) {
        payload.insert("project".into(), json!(folder));
    }
    if !selections.is_empty() {
        payload.insert("attachments".into(), Value::Array(selections));
    }
    if !artifact_ids.is_empty() {
        payload.insert("artifacts".into(), json!(artifact_ids));
    }
    Ok(Value::Object(payload))
}

pub(super) fn bot_handoff_error_label(code: &str, rollback: &Submission, t: Theme) -> &'static str {
    if let Some(msg) = rollback.attachment_error(code, t) {
        return msg;
    }
    match code {
        "session_not_started" => t.tr(
            "Send a message in this session first before handing off to a Bot. Your draft was kept.",
            "请先在本会话发送消息后再转交给 Bot，草稿已保留。",
        ),
        "empty_text" | "missing_text" => t.tr(
            "Add a message or attachment to hand off to this Bot.",
            "请输入消息或添加附件后再转交给该 Bot。",
        ),
        "conflict" => t.tr(
            "This Bot cannot accept this handoff right now. Your draft was kept.",
            "该 Bot 当前无法接收此次交接，草稿已保留。",
        ),
        "operation_restricted" => t.tr(
            "This handoff is not allowed for the current session or Bot. Your draft was kept.",
            "当前会话或该 Bot 不允许此交接操作，草稿已保留。",
        ),
        "disconnected" => t.tr(
            "Disconnected from the local host. Your draft was kept.",
            "与本机服务断开连接，草稿已保留。",
        ),
        _ => bots_error_label(code, t),
    }
}

pub(super) struct BotMentionRow {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) handle: String,
    pub(super) avatar: LiveBotAvatar,
    pub(super) paused: bool,
}

impl Workbench {
    /// Returns the owning Bot ID when `sessions[index]` is a Bot's main or sibling chat session
    /// (`origin === 'bot_main'`).
    pub(super) fn active_bot_main_id(&self, index: usize) -> Option<&str> {
        let key = self.sessions.get(index)?.live.session_key()?;
        for bot in &self.live_bots.bots {
            if bot.main_session_id.as_deref() == Some(key) {
                return Some(bot.id.as_str());
            }
            if bot
                .chats
                .iter()
                .any(|chat| chat.kind != "channel" && chat.session_id.as_deref() == Some(key))
            {
                return Some(bot.id.as_str());
            }
        }
        None
    }

    /// Returns the owning Bot ID when `sessions[index]` is an active `bot_work` session opened
    /// in the thread view, so `@` menus and leading `@handle` banners never suggest self-handoff.
    pub(super) fn active_bot_work_id(&self, index: usize) -> Option<&str> {
        let key = self.sessions.get(index)?.live.session_key()?;
        self.live_bots
            .requests
            .iter()
            .find(|req| req.session_id.as_deref() == Some(key))
            .map(|req| req.bot_id.as_str())
    }

    /// Returns the owning Bot ID for either a Bot chat (`bot_main`) or Bot work (`bot_work`)
    /// session so the `@` mention menu always excludes the session's own Bot.
    pub(super) fn active_session_bot_id(&self, index: usize) -> Option<&str> {
        self.active_bot_main_id(index)
            .or_else(|| self.active_bot_work_id(index))
    }

    pub(super) fn session_is_swarm_worker(&self, index: usize) -> bool {
        self.sessions
            .get(index)
            .and_then(|s| s.host_info.swarm.as_ref())
            .is_some_and(|swarm| swarm.worker.is_some())
    }

    /// Whether `sessions[index]` is a regular live session that supports direct leading `@Bot`
    /// handoff (not a draft New Session, not archived, not a Bot main/sibling chat, not a Swarm
    /// worker).
    pub(super) fn supports_bot_direct_handoff(&self, index: usize) -> bool {
        if self.live.is_none() {
            return false;
        }
        let Some(session) = self.sessions.get(index) else {
            return false;
        };
        if session.is_draft() || session.archived || session.live.session_key().is_none() {
            return false;
        }
        self.active_bot_main_id(index).is_none() && !self.session_is_swarm_worker(index)
    }

    /// Lazily loads the live Bots list when `@` mentions or leading `@handle` handoff need it.
    pub(super) fn ensure_live_bots_for_mentions(&mut self, cx: &mut Context<Self>) {
        if self.live.is_some() && self.services_ready() && self.live_bots.needs_sidebar_load() {
            self.ensure_live_bots_list(cx);
        }
    }

    fn sorted_mention_targets(&self) -> Vec<&LiveBot> {
        let mut targets = self.live_bots.sorted_bots();
        targets.extend(self.live_bots.mention_targets.iter());
        targets
    }

    /// Returns filtered Bots for the active composer's `@` mention popover.
    pub(super) fn mentionable_bots_for_active(&self, query: &str) -> Vec<BotMentionRow> {
        if self.live.is_none() {
            return Vec::new();
        }
        let sorted = self.sorted_mention_targets();
        if sorted.is_empty() {
            return Vec::new();
        }
        let active_bot_id = self.active_session_bot_id(self.active);
        filter_mentionable_bots(&sorted, active_bot_id, query, BOT_MENTION_LIMIT)
            .into_iter()
            .map(|bot| BotMentionRow {
                id: bot.id.clone(),
                name: bot.name.clone(),
                handle: bot.handle.clone(),
                avatar: bot.avatar.clone(),
                paused: bot.paused || bot.status == "paused",
            })
            .collect()
    }

    /// Resolves a leading `@handle` in `text` to an active Bot when direct handoff applies.
    /// Excludes self-handoff when viewing a `bot_work` session owned by that same Bot.
    pub(super) fn leading_mentioned_bot<'a>(
        &'a self,
        index: usize,
        text: &str,
    ) -> Option<(&'a LiveBot, LeadingBotMention)> {
        if !self.supports_bot_direct_handoff(index) {
            return None;
        }
        let parsed = parse_leading_bot_mention(text)?;
        let sorted = self.sorted_mention_targets();
        let bot = if let Some((_, _, chosen)) = self
            .composer
            .bot_handoff
            .preferred
            .as_ref()
            .filter(|(row, handle, _)| *row == index && handle.eq_ignore_ascii_case(&parsed.handle))
        {
            sorted.into_iter().find(|bot| {
                bot.id == *chosen
                    && bot.relocated_to.is_none()
                    && bot.handle.eq_ignore_ascii_case(&parsed.handle)
            })?
        } else {
            bot_by_handle(&sorted, &parsed.handle, None)?
        };
        if self
            .active_bot_work_id(index)
            .is_some_and(|work_bot_id| work_bot_id == bot.id)
        {
            return None;
        }
        Some((bot, parsed))
    }

    /// Navigates to the Bots page and selects the target Bot.
    pub(super) fn open_live_bot_from_mention(
        &mut self,
        bot_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .composer
            .bot_handoff
            .last_sent
            .as_ref()
            .is_some_and(|sent| sent.bot_id == bot_id)
        {
            self.composer.bot_handoff.last_sent = None;
        }
        if let Some(host) = host_of_scoped_bot_id(&bot_id)
            && let Some(raw) = bot_id
                .strip_prefix("kettu-host:")
                .and_then(|id| id.split_once(':').map(|(_, raw)| raw))
        {
            self.open_workspace_target(
                host.to_owned(),
                "bots".to_owned(),
                raw.to_owned(),
                window,
                cx,
            );
            return;
        }
        self.navigate(Page::Bots, window, cx);
        self.select_live_bot(bot_id, window, cx);
    }

    /// Cancels the leading `@handle` handoff banner by stripping only the leading mention token.
    fn cancel_leading_bot_handoff(
        &mut self,
        index: usize,
        handle: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != index {
            return;
        }
        let current = self.composer.value(cx);
        self.composer.bot_handoff.preferred = None;
        let next = strip_leading_bot_mention(&current, handle);
        if next != current {
            self.composer
                .set_value_with_selection(next, 0..0, window, cx);
        }
        self.composer.focus(window, cx);
        cx.notify();
    }

    /// Renders the input-bar banner when a regular session draft starts with `@handle`.
    pub(super) fn render_bot_handoff_banner(
        &self,
        index: usize,
        focused: bool,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let (bot, _) = self.leading_mentioned_bot(index, text)?;
        let t = self.theme;
        let raster = self.live_bots.avatar_image_for(bot);
        let avatar = render_bot_avatar(&bot.avatar, &bot.name, raster, 20., t);
        let banner_text = if t.zh {
            format!("将以当前会话上下文转交给 {}（@{}）", bot.name, bot.handle)
        } else {
            format!(
                "Routing to {} (@{}) with context from this session",
                bot.name, bot.handle
            )
        };
        let cancel_label = if t.zh {
            format!("取消转交给 {}", bot.name)
        } else {
            format!("Cancel handoff to {}", bot.name)
        };
        let open_label = t.tr("Open Bot", "打开 Bot");
        let bot_id_for_open = bot.id.clone();
        let handle_for_cancel = bot.handle.clone();
        let sending = self.composer.bot_handoff.is_pending_for(index);

        Some(
            row()
                .id(("composer-bot-handoff-banner", index))
                .w_full()
                .min_w_0()
                .mb(px(6.))
                .py(px(4.))
                .pl(px(8.))
                .pr(px(5.))
                .gap(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-subtle"))
                .child(avatar)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c("text-primary"))
                        .child(SharedString::from(banner_text)),
                )
                .when(sending, |r| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Sending…", "转交中…")),
                    )
                })
                .when(!sending, |r| {
                    r.child(
                        row()
                            .id(("composer-bot-handoff-open", index))
                            .flex_shrink_0()
                            .h(px(20.))
                            .px(px(6.))
                            .rounded(px(5.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .when(focused, |btn| {
                                btn.role(Role::Button)
                                    .cursor_pointer()
                                    .aria_label(open_label)
                                    .hover(|s| {
                                        s.bg(t.c("bg-hover")).text_color(t.c("text-primary"))
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.open_live_bot_from_mention(
                                            bot_id_for_open.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                            })
                            .child(open_label),
                    )
                    .child(
                        row()
                            .id(("composer-bot-handoff-cancel", index))
                            .flex_shrink_0()
                            .size(px(20.))
                            .justify_center()
                            .rounded(px(5.))
                            .when(focused, |btn| {
                                let tip = SharedString::from(cancel_label.clone());
                                btn.role(Role::Button)
                                    .cursor_pointer()
                                    .aria_label(cancel_label)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.cancel_leading_bot_handoff(
                                            index,
                                            &handle_for_cancel,
                                            window,
                                            cx,
                                        );
                                    }))
                            })
                            .child(icon("Cancel01Icon", 13., t.c("text-tertiary"))),
                    )
                }),
        )
    }

    /// Renders a compact, dismissible confirmation strip with an "Open Bot" action after a
    /// cross-session `@Bot` handoff succeeds.
    pub(super) fn render_bot_handoff_sent_banner(
        &self,
        index: usize,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let sent = self
            .composer
            .bot_handoff
            .last_sent
            .as_ref()
            .filter(|sent| sent.session_ix == index)?;
        let t = self.theme;
        let bot = self
            .live_bots
            .bots
            .iter()
            .chain(&self.live_bots.mention_targets)
            .find(|b| b.id == sent.bot_id);
        let outcome = resolve_handoff_outcome(bot, &sent.prior_handoff_ids);
        let avatar = bot.map(|b| {
            let raster = self.live_bots.avatar_image_for(b);
            render_bot_avatar(&b.avatar, &b.name, raster, 18., t)
        });
        let (label, badge_label, badge_bg, badge_fg) = match outcome {
            HandoffLiveOutcome::Working => (
                if t.zh {
                    format!("已转交给 {}（@{}）", sent.bot_name, sent.bot_handle)
                } else {
                    format!("Handed off to {} (@{})", sent.bot_name, sent.bot_handle)
                },
                t.tr("Working", "在做"),
                t.c("bg-hover"),
                t.c("text-tertiary"),
            ),
            HandoffLiveOutcome::Completed => (
                if t.zh {
                    format!("{} 已回复", sent.bot_name)
                } else {
                    format!("{} replied", sent.bot_name)
                },
                t.tr("Handed back", "交回了"),
                t.c("control-on-tint"),
                t.c("control-on"),
            ),
            HandoffLiveOutcome::Failed => (
                if t.zh {
                    format!("{} 未能完成此次交接", sent.bot_name)
                } else {
                    format!("{} could not complete the handoff", sent.bot_name)
                },
                t.tr("Not done", "没做成"),
                t.c("danger").opacity(0.12),
                t.c("danger"),
            ),
        };
        let open_label = t.tr("Open Bot", "打开 Bot");
        let dismiss_label = t.tr("Dismiss", "关闭");
        let bot_id_for_open = sent.bot_id.clone();

        Some(
            row()
                .id(("composer-bot-handoff-sent", index))
                .w_full()
                .min_w_0()
                .mb(px(6.))
                .py(px(4.))
                .pl(px(8.))
                .pr(px(5.))
                .gap(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-subtle"))
                .when_some(avatar, |r, el| r.child(el))
                .when(bot.is_none(), |r| {
                    r.child(icon("BotIcon", 14., t.c("control-on")))
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(if outcome == HandoffLiveOutcome::Failed {
                            t.c("danger")
                        } else {
                            t.c("text-primary")
                        })
                        .child(SharedString::from(label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(badge_bg)
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(badge_fg)
                        .child(badge_label),
                )
                .child(
                    row()
                        .id(("composer-bot-handoff-sent-open", index))
                        .flex_shrink_0()
                        .h(px(20.))
                        .px(px(7.))
                        .rounded(px(5.))
                        .bg(t.c("control-on-tint"))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("control-on"))
                        .when(focused, |btn| {
                            btn.role(Role::Button)
                                .cursor_pointer()
                                .aria_label(open_label)
                                .hover(|s| s.opacity(0.88))
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_live_bot_from_mention(
                                        bot_id_for_open.clone(),
                                        window,
                                        cx,
                                    );
                                }))
                        })
                        .child(open_label),
                )
                .child(
                    row()
                        .id(("composer-bot-handoff-sent-close", index))
                        .flex_shrink_0()
                        .size(px(20.))
                        .justify_center()
                        .rounded(px(5.))
                        .when(focused, |btn| {
                            btn.role(Role::Button)
                                .cursor_pointer()
                                .aria_label(dismiss_label)
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.composer.bot_handoff.clear_last_sent_for(index);
                                    cx.notify();
                                }))
                        })
                        .child(icon("Cancel01Icon", 13., t.c("text-tertiary"))),
                ),
        )
    }

    /// Intercepts sending a leading `@handle` message in a regular live session and routes it
    /// directly to `bots.handoff`, carrying workspace attachments, copied images/text, live
    /// artifacts, and session title context. Returns `true` when the submission was handled.
    pub(super) fn try_submit_bot_handoff(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let index = self.active;
        let Some((bot_id, bot_name, bot_handle, parsed)) = self
            .leading_mentioned_bot(index, raw)
            .map(|(bot, parsed)| (bot.id.clone(), bot.name.clone(), bot.handle.clone(), parsed))
        else {
            if self.supports_bot_direct_handoff(index)
                && let Some((row, handle, _)) = &self.composer.bot_handoff.preferred
                && *row == index
                && parse_leading_bot_mention(raw)
                    .is_some_and(|parsed| parsed.handle.eq_ignore_ascii_case(handle))
            {
                self.notice(
                    self.theme.tr(
                        "This Bot is offline. Your draft was kept.",
                        "该 Bot 已离线，草稿已保留。",
                    ),
                    cx,
                );
                return true;
            }
            return false;
        };

        if parsed.body.is_empty() && self.composer.drafts.current.attachments.is_empty() {
            // Matches upstream `composer.tsx:1662`: `@handle` alone with no text or attachments
            // does not dispatch a handoff.
            return false;
        }

        let t = self.theme;
        if !self.services_ready() {
            self.notice(
                t.tr(
                    "Local host is not connected. Your draft was kept.",
                    "本机服务尚未连接，草稿已保留。",
                ),
                cx,
            );
            return true;
        }
        if self.composer.bot_handoff.is_pending_for(index) {
            self.notice(
                t.tr(
                    "A Bot handoff is already in progress. Please wait.",
                    "正在转交给 Bot，请稍候。",
                ),
                cx,
            );
            return true;
        }

        let (context_summary, workspace_folder) = {
            let Some(session) = self.sessions.get(index) else {
                return false;
            };
            let title = session.title.trim();
            let summary = (!title.is_empty()).then(|| title.to_owned());
            let folder = session.workspace_folder().map(str::to_owned);
            (summary, folder)
        };

        let body_with_quotes = super::draft_quotes::compose_draft_with_quotes(
            &parsed.body,
            self.composer.drafts.current.quotes.items(),
        );
        let payload = match build_handoff_wire_payload(
            &bot_id,
            &body_with_quotes,
            &self.composer.drafts.current.attachments,
            context_summary.as_deref(),
            workspace_folder.as_deref(),
            t,
        ) {
            Ok(payload) => payload,
            Err(reason) => {
                self.notice(reason, cx);
                return true;
            }
        };

        let draft_key = self.active_contributions_draft_key();
        let plugin_mentions = self.peek_market_contributions_draft_mentions(&draft_key, raw);
        let rollback = Submission::for_bot_handoff_rollback(
            raw.to_owned(),
            self.composer.drafts.current.attachments.clone(),
            self.composer.drafts.current.quotes.items().to_vec(),
            plugin_mentions,
        );

        let Some(token) = self.send_service("bots", index, payload, cx) else {
            self.notice(
                t.tr(
                    "Could not reach the local host. Your draft was kept.",
                    "无法连接本机服务，草稿已保留。",
                ),
                cx,
            );
            return true;
        };

        self.composer.bot_handoff.clear_last_sent_for(index);
        self.composer.bot_handoff.pending = Some(PendingBotHandoff {
            token,
            session_ix: index,
            bot_id,
            bot_name,
            bot_handle,
            rollback,
        });

        // Optimistically clear the composer just like upstream `box.take()`; on error
        // `receive_bot_mention_handoff` restores `rollback` via `return_submission`.
        self.composer.set_value(String::new(), window, cx);
        self.composer.input_history.clear();
        self.composer.drafts.current.dismissed_suggestion = None;
        self.composer.drafts.current.attachments.clear();
        self.composer.drafts.current.quotes.clear();
        self.clear_market_contributions_draft_mentions(&draft_key);
        self.composer.open_menu = None;
        self.composer.drafts.current.launch_mode = LaunchMode::Chat;
        cx.notify();
        true
    }

    /// Handles the asynchronous `bots` service reply for `action: "mention.handoff"`.
    /// Wired from `bots_live.rs::receive_bots` before `apply_response`.
    pub(crate) fn receive_bot_mention_handoff(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let matched = self
            .composer
            .bot_handoff
            .pending
            .as_ref()
            .is_some_and(|pending| pending.token == token && pending.session_ix == id);
        if !matched {
            return false;
        }
        let Some(pending) = self.composer.bot_handoff.pending.take() else {
            return false;
        };
        let t = self.theme;
        match result {
            Ok(value) => {
                let action_ok =
                    value.get("action").and_then(Value::as_str) == Some("mention.handoff");
                let bot_session_id = value
                    .get("botSessionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let entry_id = value
                    .get("entryId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if action_ok && bot_session_id.is_some() && entry_id.is_some() {
                    let toast = if t.zh {
                        format!("已转交给 {}（@{}）", pending.bot_name, pending.bot_handle)
                    } else {
                        format!(
                            "Handed off to {} (@{})",
                            pending.bot_name, pending.bot_handle
                        )
                    };
                    let prior_handoff_ids = self
                        .live_bots
                        .bots
                        .iter()
                        .chain(&self.live_bots.mention_targets)
                        .find(|b| b.id == pending.bot_id)
                        .map(|b| b.handoffs.iter().map(|h| h.id.clone()).collect())
                        .unwrap_or_default();
                    self.composer.bot_handoff.preferred = None;
                    self.composer.bot_handoff.last_sent = Some(LastBotHandoff {
                        session_ix: pending.session_ix,
                        bot_id: pending.bot_id,
                        bot_name: pending.bot_name,
                        bot_handle: pending.bot_handle,
                        prior_handoff_ids,
                    });
                    self.notice(toast, cx);
                    self.live_bots.dirty = true;
                    self.ensure_live_bots_list(cx);
                    cx.notify();
                } else {
                    let message = bot_handoff_error_label("invalid_response", &pending.rollback, t);
                    self.return_submission(id, pending.rollback, window, cx);
                    self.notice(message, cx);
                }
            }
            Err(code) => {
                let message = bot_handoff_error_label(code, &pending.rollback, t);
                self.return_submission(id, pending.rollback, window, cx);
                self.notice(message, cx);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts_live::LiveKind;

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: true,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn make_bot(id: &str, name: &str, handle: &str) -> LiveBot {
        serde_json::from_str(&format!(
            r#"{{
                "id": "{id}",
                "name": "{name}",
                "handle": "{handle}",
                "agentId": "codex"
            }}"#
        ))
        .expect("valid test LiveBot")
    }

    #[test]
    fn parse_leading_bot_mention_matches_upstream_and_rejects_paths() {
        assert_eq!(
            parse_leading_bot_mention("@Auditor review this\nline 2"),
            Some(LeadingBotMention {
                handle: "auditor".into(),
                body: "review this\nline 2".into(),
            })
        );
        assert_eq!(
            parse_leading_bot_mention("＠ops_bot 检查部署"),
            Some(LeadingBotMention {
                handle: "ops_bot".into(),
                body: "检查部署".into(),
            })
        );
        assert_eq!(
            parse_leading_bot_mention("@alpha"),
            Some(LeadingBotMention {
                handle: "alpha".into(),
                body: String::new(),
            })
        );
        assert_eq!(parse_leading_bot_mention(" @alpha hi"), None);
        assert_eq!(parse_leading_bot_mention("@src/main.rs fix"), None);
        assert_eq!(parse_leading_bot_mention("@auditor.ts check"), None);
        assert_eq!(parse_leading_bot_mention("hello @auditor"), None);
        assert_eq!(
            parse_leading_bot_mention(&format!("@{} hi", "a".repeat(33))),
            None
        );
    }

    #[test]
    fn strip_leading_bot_mention_preserves_remaining_draft() {
        assert_eq!(
            strip_leading_bot_mention("@auditor   check tests", "auditor"),
            "check tests"
        );
        assert_eq!(
            strip_leading_bot_mention("  ＠Auditor\r\nline 1\nline 2", "auditor"),
            "line 1\nline 2"
        );
        assert_eq!(strip_leading_bot_mention("@auditor", "auditor"), "");
        assert_eq!(
            strip_leading_bot_mention("@auditor_2 keep me", "auditor"),
            "@auditor_2 keep me"
        );
        assert_eq!(
            strip_leading_bot_mention("hello @auditor", "auditor"),
            "hello @auditor"
        );
    }

    #[test]
    fn filter_mentionable_bots_matches_name_and_handle_and_excludes_self() {
        let a = make_bot("bot_1", "Release Shepherd", "shepherd");
        let b = make_bot("bot_2", "代码审计助手", "auditor");
        let c = make_bot("bot_3", "Ops Watch", "ops");
        let all = vec![&a, &b, &c];

        let by_name = filter_mentionable_bots(&all, None, "审计", 6);
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].id, "bot_2");

        let by_handle = filter_mentionable_bots(&all, None, "SHEP", 6);
        assert_eq!(by_handle.len(), 1);
        assert_eq!(by_handle[0].id, "bot_1");

        let excluding_self = filter_mentionable_bots(&all, Some("bot_2"), "", 6);
        assert_eq!(
            excluding_self
                .iter()
                .map(|bot| bot.id.as_str())
                .collect::<Vec<_>>(),
            vec!["bot_1", "bot_3"]
        );

        let limited = filter_mentionable_bots(&all, None, "", 2);
        assert_eq!(limited.len(), 2);
    }

    #[test]
    fn replace_bot_mention_at_preserves_utf8_and_suffix_spacing() {
        let text = "请让＠aud后文保留";
        let caret = "请让＠aud".len();
        let (updated, new_caret) = replace_bot_mention_at(text, caret..caret, "auditor").unwrap();
        assert_eq!(updated, "请让@auditor 后文保留");
        assert_eq!(&updated[..new_caret], "请让@auditor ");
        assert_eq!(&updated[new_caret..], "后文保留");

        // Reuses existing trailing space at start of text.
        let lead = "@au review";
        let lead_caret = "@au".len();
        let (lead_updated, lead_new_caret) =
            replace_bot_mention_at(lead, lead_caret..lead_caret, "auditor").unwrap();
        assert_eq!(lead_updated, "@auditor review");
        assert_eq!(lead_new_caret, "@auditor ".len());

        // Non-empty selection and invalid handles never replace.
        assert!(replace_bot_mention_at(text, 0..caret, "auditor").is_none());
        assert!(replace_bot_mention_at(text, caret..caret, "bad/handle").is_none());
    }

    #[test]
    fn build_handoff_wire_payload_packs_body_pasted_text_artifacts_and_context() {
        let pasted = Attachment {
            id: 1,
            name: "Pasted text".into(),
            detail: "2 lines".into(),
            kind: AttachmentKind::Text {
                content: "stack trace line 1\nline 2".into(),
            },
            preview: None,
        };
        let art = Attachment {
            id: 2,
            name: "Report".into(),
            detail: "HTML".into(),
            kind: AttachmentKind::LiveArtifact(artifact_picker::ArtifactRef {
                id: "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3".into(),
                kind: LiveKind::Web,
                origin_session_key: None,
                origin_project: String::new(),
            }),
            preview: None,
        };
        let payload = build_handoff_wire_payload(
            "bot_auditor",
            "Check this",
            &[pasted, art],
            Some("Auth refactor"),
            Some("/repo"),
            test_theme(false),
        )
        .expect("valid payload");

        assert_eq!(payload["action"], "mention.handoff");
        assert_eq!(payload["botId"], "bot_auditor");
        assert_eq!(payload["body"], "Check this\n\nstack trace line 1\nline 2");
        assert_eq!(payload["contextSummary"], "Auth refactor");
        assert_eq!(payload["project"], "/repo");
        assert_eq!(
            payload["artifacts"],
            json!(["art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3"])
        );

        assert!(
            build_handoff_wire_payload("bot_auditor", "   ", &[], None, None, test_theme(false))
                .is_err()
        );
    }

    #[test]
    fn bot_by_handle_skips_relocated_and_disambiguates_hosts() {
        let relocated: LiveBot = serde_json::from_str(
            r#"{
                "id": "bot_old",
                "name": "Old Auditor",
                "handle": "auditor",
                "agentId": "codex",
                "relocatedTo": { "hostId": "host-b", "hostName": "Mac", "movedAt": 100 }
            }"#,
        )
        .expect("relocated bot");
        let remote_a = make_bot("kettu-host:host-a:bot_1", "Remote A", "auditor");
        let local = make_bot("bot_local", "Local Auditor", "auditor");
        let remote_b = make_bot("kettu-host:host-b:bot_2", "Remote B", "auditor");

        let list = vec![&relocated, &remote_a, &local, &remote_b];

        // Relocated tombstone is excluded from `@` menu and handle resolution.
        let filtered = filter_mentionable_bots(&list, None, "aud", 6);
        assert_eq!(
            filtered.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
            vec![
                "kettu-host:host-a:bot_1",
                "bot_local",
                "kettu-host:host-b:bot_2"
            ]
        );

        // Preferred host wins when present.
        assert_eq!(
            bot_by_handle(&list, "AUDITOR", Some("host-b")).map(|b| b.id.as_str()),
            Some("kettu-host:host-b:bot_2")
        );
        // Without preferred host, local Bot wins over remote clones.
        assert_eq!(
            bot_by_handle(&list, "auditor", None).map(|b| b.id.as_str()),
            Some("bot_local")
        );
        // If only relocated exists, returns None.
        assert!(bot_by_handle(&[&relocated], "auditor", None).is_none());
    }

    #[test]
    fn resolve_handoff_outcome_tracks_live_working_completed_and_failed_backfill() {
        let mut prior = HashSet::new();
        prior.insert("ho_old".to_owned());

        let working_bot: LiveBot = serde_json::from_str(
            r#"{
                "id": "bot_1",
                "name": "Auditor",
                "handle": "auditor",
                "agentId": "codex",
                "handoffs": [
                    { "id": "ho_old", "fromBotId": null, "toBotId": "bot_1", "title": "Old", "status": "failed", "createdAt": 10 },
                    { "id": "ho_new", "fromBotId": null, "toBotId": "bot_1", "title": "New", "status": "working", "createdAt": 20 }
                ]
            }"#,
        )
        .expect("working bot");
        assert_eq!(
            resolve_handoff_outcome(Some(&working_bot), &prior),
            HandoffLiveOutcome::Working
        );

        let completed_bot: LiveBot = serde_json::from_str(
            r#"{
                "id": "bot_1",
                "name": "Auditor",
                "handle": "auditor",
                "agentId": "codex",
                "handoffs": [
                    { "id": "ho_old", "fromBotId": null, "toBotId": "bot_1", "title": "Old", "status": "failed", "createdAt": 10 },
                    { "id": "ho_new", "fromBotId": null, "toBotId": "bot_1", "title": "New", "status": "completed", "createdAt": 20, "endedAt": 30 }
                ]
            }"#,
        )
        .expect("completed bot");
        assert_eq!(
            resolve_handoff_outcome(Some(&completed_bot), &prior),
            HandoffLiveOutcome::Completed
        );

        let failed_bot: LiveBot = serde_json::from_str(
            r#"{
                "id": "bot_1",
                "name": "Auditor",
                "handle": "auditor",
                "agentId": "codex",
                "handoffs": [
                    { "id": "ho_new", "fromBotId": null, "toBotId": "bot_1", "title": "New", "status": "failed", "createdAt": 20, "endedAt": 25 }
                ]
            }"#,
        )
        .expect("failed bot");
        assert_eq!(
            resolve_handoff_outcome(Some(&failed_bot), &prior),
            HandoffLiveOutcome::Failed
        );
    }
}
