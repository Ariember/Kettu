mod export;
mod images;

use super::{
    Channels, SideSessionState, card_ring_shadow, clean_quote_excerpt, context_tool_button,
    route_note,
};
use crate::{
    Page, Pane, Workbench,
    host::live::{
        self,
        options::{Kind as OptionKind, Phase as OptionPhase},
    },
    session::{FAKE_AGENT, Message, Session},
    sideagents_live::{self, LoadStatus, RowState as SideAgentsRow, SideOverrides},
    sidechat::{self, Command, Entry, Interrupted, Queued, Route, Status},
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, EntityInputHandler as _, ExternalPaths,
    FontWeight, ScrollHandle, SharedString, Stateful, Window, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _,
    input::{Enter, Escape, Position, Rope, RopeExt as _, Textarea, TextareaState},
    tooltip::Tooltip,
};

pub(super) use images::{render_attach_button, render_attachment_tray};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Restored {
    item: Queued,
    interrupted: Option<Interrupted>,
}

impl Restored {
    fn confirmed(item: Queued) -> Self {
        Self {
            item,
            interrupted: None,
        }
    }

    fn interrupted(item: Queued, reason: Interrupted) -> Self {
        Self {
            item,
            interrupted: Some(reason),
        }
    }
}

#[derive(Default)]
pub(super) struct Live {
    submitted: bool,
    editing: Option<Queued>,
    restored: Option<Restored>,
    scroll: ScrollHandle,
    tail: Option<(String, usize, usize, Status)>,
    effort_picker_open: bool,
    model_picker_open: bool,
    local_overrides: SideOverrides,
    pub(super) attachments: images::SideAttachmentStore,
}

impl Live {
    pub(super) fn edited(&mut self) {
        self.submitted = false;
    }

    fn can_edit_queue(&self) -> bool {
        self.editing.is_none() && self.restored.is_none()
    }

    fn has_pending_draft(&self) -> bool {
        self.attachments.has_attachments()
            || self.editing.as_ref().is_some_and(queued_has_content)
            || self
                .restored
                .as_ref()
                .is_some_and(|restored| queued_has_content(&restored.item))
    }

    fn reconcile(&mut self, state: &mut sidechat::State, synced: bool) -> bool {
        let mut changed = false;
        let interrupted = state.take_interrupted_unqueue();
        if !state.pending() && self.submitted {
            self.submitted = false;
            changed = true;
        }
        if !state.pending() && !self.attachments.submitted_keys.is_empty() {
            self.attachments.submitted_keys.clear();
            changed = true;
        }
        if let Some(editing) = self.editing.as_ref()
            && state.pending_unqueue_id() != Some(editing.id.as_str())
        {
            let item = self.editing.take().expect("checked editing");
            let still_queued = synced && state.chat.queue.iter().any(|queued| queued.id == item.id);
            if !still_queued && self.restored.is_none() && queued_has_content(&item) {
                let reason = interrupted
                    .as_ref()
                    .filter(|(entry, _)| *entry == item.id)
                    .map_or(Interrupted::Detached, |(_, reason)| *reason);
                self.restored = Some(Restored::interrupted(item, reason));
            }
            changed = true;
        }
        if synced
            && let Some(restored) = self.restored.as_ref()
            && restored.interrupted.is_some()
            && state
                .chat
                .queue
                .iter()
                .any(|queued| queued.id == restored.item.id)
        {
            self.restored = None;
            changed = true;
        }
        changed
    }
}

fn queued_has_content(item: &Queued) -> bool {
    !item.question.trim().is_empty()
        || !item.images.is_empty()
        || item
            .quote
            .as_deref()
            .is_some_and(|quote| !quote.trim().is_empty())
}

fn side_draft_has_content(text: &str, quote: Option<&str>, live: &Live) -> bool {
    !text.trim().is_empty()
        || quote.is_some_and(|quote| !quote.trim().is_empty())
        || live.has_pending_draft()
}

impl Channels {
    pub(crate) fn has_unsent_draft(&self, cx: &App, available: impl Fn(usize) -> bool) -> bool {
        self.side_sessions.iter().any(|(&id, side)| {
            if !available(id) {
                return false;
            }
            let text = side.input.read(cx).value();
            side_draft_has_content(&text, side.quote.as_deref(), &side.live)
        })
    }
}

pub(super) fn input(
    id: usize,
    input: &Entity<TextareaState>,
    height: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let editor = input.clone();
    let escape = input.clone();
    let weak_paste = cx.entity().downgrade();
    test_target(div(), "side-input")
        .w_full()
        .min_w_0()
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if editor.read(cx).is_composing() {
                editor.update(cx, |state, cx| state.unmark_text(window, cx));
                cx.stop_propagation();
            } else if action.secondary || (!action.shift && this.settings.send_with_enter) {
                cx.stop_propagation();
                this.submit_side_question(id, window, cx);
            } else {
                cx.propagate();
            }
        }))
        .capture_action(cx.listener(move |this, _: &Escape, window, cx| {
            if escape.read(cx).is_composing() {
                cx.propagate();
            } else {
                cx.stop_propagation();
                this.reveal_composer(window, cx);
            }
        }))
        .child(
            Textarea::new(input)
                .aria_label(t.tr("Side chat", "侧聊"))
                .small()
                .appearance(false)
                .bordered(false)
                .w_full()
                .min_h(px(30.))
                .max_h(px((height * 0.25).clamp(30., 160.)))
                .text_size(px(t.ui))
                .line_height(px(t.ui * 1.5))
                .text_color(t.c("text-primary"))
                .on_paste(move |item, _, cx| {
                    weak_paste
                        .update(cx, |this, cx| this.paste_side_clipboard(id, item, cx))
                        .unwrap_or(false)
                }),
        )
}

fn can_clear_draft(
    unchanged: bool,
    current: &str,
    current_quote: Option<&str>,
    question: &str,
    quote: Option<&str>,
) -> bool {
    unchanged && current == question && current_quote == quote
}

fn quote_lines(text: &str) -> String {
    text.split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn elapsed_label(ms: u64, zh: bool) -> String {
    let value = if ms < 10_000 {
        let tenths = ((ms + 50) / 100).max(1);
        format!("{}.{}", tenths / 10, tenths % 10)
    } else {
        (ms.saturating_add(500) / 1_000).to_string()
    };
    if zh {
        format!("{value} 秒")
    } else {
        format!("{value}s")
    }
}

fn restore_question(queued: &Queued, draft: &str, quote: Option<&str>) -> (String, Option<String>) {
    let mut text = queued.question.clone();
    // The input has one quote slot. Preserve the older quote inline if the
    // user has selected another passage while waiting for the acknowledgment.
    if let Some(old) = queued.quote.as_deref()
        && quote.is_some_and(|current| current != old)
    {
        text = format!("{}\n\n{text}", quote_lines(old));
    }
    if !draft.is_empty() {
        text.push('\n');
        text.push_str(draft);
    }
    (
        text,
        quote.map(str::to_owned).or_else(|| queued.quote.clone()),
    )
}

fn latest_answer(messages: &[Message]) -> Option<String> {
    messages.iter().rev().find_map(|message| match message {
        Message::Assistant(text) => clean_quote_excerpt(text),
        _ => None,
    })
}

fn can_suggest(
    chat: &sidechat::Chat,
    live: &Live,
    text: &Rope,
    quoted: bool,
    composing: bool,
) -> bool {
    chat.entries.is_empty()
        && chat.queue.is_empty()
        && !quoted
        && !composing
        && text.len() == 0
        && live.can_edit_queue()
        && !live.attachments.has_attachments()
}

fn has_question_text(text: &Rope) -> bool {
    // Whitespace protects a draft from suggestions but cannot be sent by itself.
    text.chunks().any(|chunk| !chunk.trim().is_empty())
}

fn suggestion_end(text: &Rope) -> Position {
    text.offset_to_position(text.len())
}

fn suggested_questions(t: Theme) -> [&'static str; 3] {
    [
        t.tr("Where are we now?", "现在做到哪了？"),
        t.tr("Which files changed?", "刚才改了哪些文件？"),
        t.tr("What did we miss?", "还有什么没考虑到？"),
    ]
}

fn suggestions(id: usize, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let mut buttons = row().w_full().min_w_0().flex_wrap().gap(px(6.));
    for (index, question) in suggested_questions(t).into_iter().enumerate() {
        buttons = buttons.child(
            div()
                .when(index == 0, |d| test_target(d, "side-suggestion-0"))
                .id(("side-suggestion", index))
                .role(gpui::Role::Button)
                .aria_label(question)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .min_w_0()
                .border_1()
                .border_color(t.c("border-subtle"))
                .rounded(px(7.))
                .px(px(9.))
                .py(px(5.))
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(t.c("text-secondary"))
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                .active(|s| s.bg(t.c("bg-selected")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .child(question)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !this.can_ask_side(id) {
                        return;
                    }
                    let Some(side) = this.channels.side_sessions.get_mut(&id) else {
                        return;
                    };
                    let input = side.input.read(cx);
                    if !can_suggest(
                        &this.sessions[id].side_chat.chat,
                        &side.live,
                        input.text(),
                        side.quote.is_some(),
                        input.is_composing(),
                    ) {
                        return;
                    }
                    side.live.edited();
                    side.input.update(cx, |state, cx| {
                        state.set_value(question, window, cx);
                        state.set_cursor_position(suggestion_end(state.text()), window, cx);
                    });
                    cx.notify();
                })),
        );
    }
    buttons
}

fn action(
    id: &str,
    glyph: &'static str,
    label: &'static str,
    enabled: bool,
    show: bool,
    t: Theme,
) -> Stateful<Div> {
    test_target(row(), id)
        .id(SharedString::from(id.to_owned()))
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(enabled)
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .flex_none()
        .justify_center()
        .h(px(24.))
        .px(px(5.))
        .gap(px(5.))
        .rounded(px(5.))
        .text_size(px(12.))
        .text_color(t.c("text-tertiary"))
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")).text_color(t.c("text-secondary")))
                .active(|s| s.bg(t.c("bg-selected")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
        })
        .when(!enabled, |b| b.opacity(0.4))
        .child(icon(glyph, 13., t.c("text-tertiary")))
        .when(show, |b| b.child(label))
}

fn side_agent_label(agent_id: &str, sideagents: Option<&SideAgentsRow>) -> String {
    sideagents
        .and_then(|row| row.agent_name(agent_id))
        .unwrap_or(agent_id)
        .to_owned()
}

fn canonical_effort_value(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "extra high" | "extra-high" | "extra_high" | "xhigh" | "very high" => "xhigh".into(),
        "max" | "maximum" => "max".into(),
        "high" => "high".into(),
        "medium" | "med" | "normal" | "balanced" => "medium".into(),
        "low" => "low".into(),
        "minimal" | "min" => "minimal".into(),
        "none" | "off" => "none".into(),
        _ => match trimmed {
            "极高" => "xhigh".into(),
            "最大" => "max".into(),
            "高" => "high".into(),
            "中" | "中等" => "medium".into(),
            "低" => "low".into(),
            "极低" => "minimal".into(),
            "关闭" | "无" => "none".into(),
            _ => trimmed.to_ascii_lowercase(),
        },
    }
}

fn effort_display_label(value: &str, t: Theme) -> String {
    match canonical_effort_value(value).as_str() {
        "minimal" => t.tr("Minimal", "极低").to_owned(),
        "low" => t.tr("Low", "低").to_owned(),
        "medium" => t.tr("Medium", "中").to_owned(),
        "high" => t.tr("High", "高").to_owned(),
        "xhigh" => t.tr("Extra high", "极高").to_owned(),
        "max" => t.tr("Max", "最大").to_owned(),
        "none" => t.tr("Off", "关闭").to_owned(),
        _ => value.trim().to_owned(),
    }
}

fn side_model_display_label(
    model_id: &str,
    models: &[(String, String)],
    fallback_model: Option<&str>,
) -> String {
    if let Some((_, name)) = models
        .iter()
        .find(|(id, name)| id == model_id || name.eq_ignore_ascii_case(model_id))
    {
        return name.clone();
    }
    if let Some(rest) = model_id.strip_prefix("kettu:provider:")
        && let Some((_, short)) = rest.split_once(':')
        && !short.trim().is_empty()
    {
        return short.trim().to_owned();
    }
    if let Some(fallback) = fallback_model
        && !fallback.trim().is_empty()
        && fallback.eq_ignore_ascii_case(model_id)
    {
        return fallback.to_owned();
    }
    model_id.to_owned()
}

fn side_effort_choices_for(
    session: &Session,
    effective_agent_id: Option<&str>,
    own_agent: bool,
    t: Theme,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let push_unique = |out: &mut Vec<(String, String)>, val: String, label: String| {
        if !val.is_empty() && !out.iter().any(|(existing, _)| existing == &val) {
            out.push((val, label));
        }
    };
    if own_agent
        && let Some(OptionPhase::Ready(menu)) = session.option_state().map(|s| &s.phase)
        && let Some(group) = menu.groups.iter().find(|g| g.kind == OptionKind::Effort)
    {
        for choice in &group.choices {
            let val = canonical_effort_value(&choice.name);
            push_unique(&mut out, val, choice.name.clone());
        }
    }
    if !out.is_empty() {
        return out;
    }
    let agent_lower = effective_agent_id.unwrap_or("").to_ascii_lowercase();
    let is_claude = agent_lower.starts_with("claude");
    let is_codex = agent_lower.starts_with("codex");
    let has_session_effort = session
        .host_info
        .effort
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let supports_defaults = is_claude
        || is_codex
        || agent_lower.starts_with("agy")
        || agent_lower.starts_with("antigravity")
        || agent_lower.starts_with("gemini")
        || agent_lower.starts_with("opencode")
        || agent_lower.starts_with("pi")
        || has_session_effort
        || session.agent == FAKE_AGENT;
    if supports_defaults {
        for level in ["low", "medium", "high", "xhigh"] {
            push_unique(&mut out, level.into(), effort_display_label(level, t));
        }
        if is_claude {
            push_unique(&mut out, "max".into(), effort_display_label("max", t));
        }
    }
    if let Some(current) = session
        .host_info
        .effort
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let val = canonical_effort_value(current);
        push_unique(&mut out, val.clone(), effort_display_label(&val, t));
    }
    out
}

fn resolve_side_fast_info(
    session: &Session,
    effective_agent_id: Option<&str>,
    model_override: Option<&str>,
    own_agent: bool,
) -> (bool, bool) {
    if model_override.is_some_and(|m| m.starts_with("kettu:provider:")) {
        return (false, false);
    }
    if own_agent
        && let Some(OptionPhase::Ready(menu)) = session.option_state().map(|s| &s.phase)
        && let Some(group) = menu.groups.iter().find(|g| g.kind == OptionKind::Speed)
    {
        return (true, group.toggle.unwrap_or(false));
    }
    let agent_lower = effective_agent_id.unwrap_or("").to_ascii_lowercase();
    let supported = agent_lower.starts_with("codex")
        || agent_lower.starts_with("claude")
        || session.agent == FAKE_AGENT;
    (supported, false)
}

fn side_override_badges(
    model: Option<&str>,
    effort: Option<&str>,
    fast: Option<bool>,
    t: Theme,
) -> Vec<String> {
    let mut badges = Vec::new();
    if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
        badges.push(side_model_display_label(m, &[], None));
    }
    if let Some(e) = effort.filter(|s| !s.trim().is_empty()) {
        badges.push(effort_display_label(e, t));
    }
    if fast == Some(true) {
        badges.push(t.tr("Fast", "快速").to_owned());
    }
    badges
}

fn empty(agent: &'static str, route: Route, unavailable: Option<&'static str>, t: Theme) -> Div {
    let mut body = col()
        .flex_none()
        .my_auto()
        .px(px(4.))
        .pb(px(24.))
        .gap(px(12.))
        .child(
            row()
                .gap(px(8.))
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(icon(agent, 16., t.c("text-primary")))
                .child(t.tr("Ask a side question", "发起侧聊")),
        );
    let lines = if let Some(reason) = unavailable {
        vec![
            reason,
            t.tr("You can keep drafting here.", "可以继续在这里起草问题。"),
        ]
    } else if matches!(route, Route::Claude | Route::Codex) {
        vec![
            if route == Route::Claude {
                t.tr(
                    "Claude can see the conversation, including the current turn.",
                    "Claude 可以看到主会话，包括正在进行的这一轮。",
                )
            } else {
                t.tr(
                    "Codex uses a temporary copy through the last completed turn.",
                    "Codex 使用截至上一轮结束时的临时会话副本。",
                )
            },
            t.tr(
                "Questions and answers stay separate from the main conversation.",
                "侧聊的问答不会写入主会话。",
            ),
        ]
    } else if route == Route::Fork {
        vec![
            t.tr(
                "The agent answers in a temporary copy of this session.",
                "智能体使用此会话的临时副本回答问题。",
            ),
            t.tr(
                "Sees the whole conversation so far. A tool call still running may be missing",
                "看得到到现在的全部对话，还在跑的那个工具调用不一定带上",
            ),
            t.tr(
                "Shares part of the session’s prompt cache. The fork takes a few seconds to open",
                "和主会话共用一部分缓存，复制要几秒",
            ),
            t.tr(
                "Does not interrupt it, and nothing enters the conversation",
                "不打断它，问答也不进对话",
            ),
        ]
    } else {
        vec![
            t.tr("The agent answers in a temporary session.", "智能体在临时会话中回答问题。"),
            t.tr("It gets the whole conversation when it fits the model’s window, else the first request and the latest turns", "放得下模型的窗口就带上全部对话，放不下带第一条请求和最近的几轮"),
            t.tr("The temporary session has its own prompt cache", "临时会话和主会话不共用缓存"),
            t.tr("Does not interrupt it, and nothing enters the conversation", "不打断它，问答也不进对话"),
        ]
    };
    let mut list = col()
        .gap(px(7.))
        .text_size(px(12.5))
        .line_height(px(18.))
        .text_color(t.c("text-secondary"));
    for line in lines {
        list = list.child(
            row()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(8.))
                        .flex_none()
                        .text_color(t.c("text-tertiary"))
                        .child("•"),
                )
                .child(div().flex_1().min_w_0().child(line)),
        );
    }
    body = body.child(list);
    body
}

fn quote_block(text: &str, t: Theme) -> Div {
    div()
        .min_w_0()
        .border_l_2()
        .border_color(t.c("border-strong"))
        .pl(px(8.))
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(t.c("text-secondary"))
        .line_clamp(2)
        .child(text.to_owned())
}

fn pick_agent_empty(
    id: usize,
    own_agent: &'static str,
    sideagents: Option<&SideAgentsRow>,
    ready: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut body = col()
        .flex_none()
        .my_auto()
        .px(px(4.))
        .pb(px(24.))
        .gap(px(12.))
        .child(
            row()
                .gap(px(8.))
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(icon(own_agent, 16., t.c("text-primary")))
                .child(t.tr("Choose an agent for side chat", "选择侧聊智能体")),
        )
        .child(
            div()
                .text_size(px(12.5))
                .line_height(px(18.))
                .text_color(t.c("text-secondary"))
                .child(t.tr(
                    "This session’s agent cannot answer side questions directly. Pick another agent to answer in a temporary session.",
                    "当前会话的智能体无法直接回答侧聊，请选择另一个智能体在临时会话中回答。",
                )),
        );
    if !ready {
        return body.child(
            div()
                .text_size(px(12.))
                .text_color(t.c("danger"))
                .child(sideagents_live::error_label("disconnected", t)),
        );
    }
    let status = sideagents.map_or(LoadStatus::Idle, |row| row.status);
    match status {
        LoadStatus::Idle | LoadStatus::Loading => {
            body = body.child(
                row()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(icon("Loading03Icon", 13., t.c("text-tertiary")))
                    .child(t.tr("Loading available agents…", "正在加载可用智能体…")),
            );
        }
        LoadStatus::Failed => {
            let code = sideagents
                .and_then(|row| row.list_error.as_deref())
                .unwrap_or("request_failed");
            body = body.child(
                col()
                    .gap(px(8.))
                    .child(
                        row()
                            .gap(px(6.))
                            .items_start()
                            .text_size(px(12.))
                            .text_color(t.c("danger"))
                            .child(icon("AlertCircleIcon", 13., t.c("danger")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(sideagents_live::error_label(code, t)),
                            ),
                    )
                    .child(
                        action(
                            "side-agents-retry",
                            "RefreshIcon",
                            t.tr("Retry", "重试"),
                            true,
                            true,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_sideagents(id, cx);
                        })),
                    ),
            );
        }
        LoadStatus::Loaded => {
            let agents = sideagents.map_or(&[][..], |row| row.agents.as_slice());
            if agents.is_empty() {
                body = body.child(
                    col()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "No other agents are available to answer side questions.",
                                    "暂无其他可用的智能体可回答侧聊。",
                                )),
                        )
                        .child(
                            action(
                                "side-agents-refresh-empty",
                                "RefreshIcon",
                                t.tr("Refresh", "刷新"),
                                true,
                                true,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.refresh_sideagents(id, cx);
                                },
                            )),
                        ),
                );
            } else {
                let mut list = col().w_full().gap(px(4.));
                for (index, agent) in agents.iter().enumerate() {
                    let target_id = agent.agent_id.clone();
                    let label = agent.name.clone();
                    let mark = live::mark(&agent.agent_id);
                    list = list.child(
                        test_target(row(), &format!("side-pick-agent-{index}"))
                            .id(("side-pick-agent", index))
                            .role(gpui::Role::Button)
                            .aria_label(label.clone())
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .w_full()
                            .min_w_0()
                            .h(px(32.))
                            .px(px(10.))
                            .gap(px(8.))
                            .rounded(px(8.))
                            .bg(t.c("thread-card"))
                            .shadow(card_ring_shadow(t))
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .active(|s| s.bg(t.c("bg-selected")))
                            .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_side_agent(id, Some(target_id.clone()), cx);
                            }))
                            .child(icon(mark, 14., t.c("text-primary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(label),
                            ),
                    );
                }
                body = body.child(list);
            }
        }
    }
    body
}

#[allow(clippy::too_many_arguments)]
fn agent_picker_card(
    id: usize,
    route: Route,
    live_mode: bool,
    own_agent: &'static str,
    own_model: String,
    models: &[(String, String)],
    overrides: &SideOverrides,
    sideagents: Option<&SideAgentsRow>,
    ready: bool,
    height: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let selected_agent = overrides.agent_id.as_deref();
    let selected_model = overrides.model.as_deref();
    let has_any_override = overrides.agent_id.is_some()
        || overrides.model.is_some()
        || overrides.effort.is_some()
        || overrides.fast.is_some();
    let status = sideagents.map_or(LoadStatus::Idle, |row| row.status);
    let loading = status == LoadStatus::Loading;
    let mut list = col()
        .id(("side-agent-picker-scroll", id))
        .w_full()
        .gap(px(2.))
        .max_h(px((height * 0.36).clamp(112., 250.)))
        .overflow_y_scroll();

    if route != Route::None {
        let is_following = selected_agent.is_none() && selected_model.is_none();
        let follow_label = t.tr("Follow session", "跟随当前会话");
        list = list.child(
            test_target(row(), "side-agent-follow")
                .id("side-agent-follow")
                .role(gpui::Role::Button)
                .aria_label(follow_label)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .w_full()
                .min_w_0()
                .h(px(30.))
                .px(px(6.))
                .gap(px(6.))
                .rounded(px(6.))
                .when(is_following, |d| d.bg(t.c("bg-selected")))
                .hover(|s| s.bg(t.c("bg-hover")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.follow_side_session_model(id, cx);
                }))
                .child(div().w(px(14.)).flex_none().when(is_following, |d| {
                    d.child(icon("Tick02Icon", 13., t.c("control-on")))
                }))
                .child(icon(own_agent, 14., t.c("text-secondary")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(follow_label),
                )
                .child(
                    div()
                        .max_w(px(110.))
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(own_model),
                ),
        );
    }

    if !models.is_empty() {
        if route != Route::None {
            list = list.child(div().w_full().h(px(1.)).my(px(2.)).bg(t.c("border-subtle")));
        }
        let heading = if let Some(agent_id) = selected_agent {
            let name = side_agent_label(agent_id, sideagents);
            if t.zh {
                format!("{name} 模型")
            } else {
                format!("{name} models")
            }
        } else {
            t.tr("Models", "模型").to_owned()
        };
        list = list.child(
            div()
                .px(px(6.))
                .py(px(2.))
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(heading),
        );
        for (idx, (choice_id, choice_name)) in models.iter().enumerate() {
            let chosen = selected_model == Some(choice_id.as_str());
            let target_model = choice_id.clone();
            let label = choice_name.clone();
            list = list.child(
                test_target(row(), &format!("side-model-option-{idx}"))
                    .id(("side-model-option", idx))
                    .role(gpui::Role::Button)
                    .aria_label(label.clone())
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .w_full()
                    .min_w_0()
                    .h(px(28.))
                    .px(px(6.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .when(chosen, |d| d.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_side_model_override(id, target_model.clone(), cx);
                    }))
                    .child(div().w(px(14.)).flex_none().when(chosen, |d| {
                        d.child(icon("Tick02Icon", 13., t.c("control-on")))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(if chosen {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(t.c("text-primary"))
                            .child(label),
                    ),
            );
        }
    }

    if live_mode {
        list = list.child(div().w_full().h(px(1.)).my(px(2.)).bg(t.c("border-subtle")));
        list = list.child(
            div()
                .px(px(6.))
                .py(px(2.))
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(t.tr("Other agents", "其他智能体")),
        );

        if !ready {
            list = list.child(
                div()
                    .px(px(6.))
                    .py(px(4.))
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(sideagents_live::error_label("disconnected", t)),
            );
        } else {
            match status {
                LoadStatus::Idle | LoadStatus::Loading => {
                    list = list.child(
                        row()
                            .px(px(6.))
                            .py(px(6.))
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(icon("Loading03Icon", 13., t.c("text-tertiary")))
                            .child(t.tr("Loading available agents…", "正在加载可用智能体…")),
                    );
                }
                LoadStatus::Failed => {
                    let code = sideagents
                        .and_then(|row| row.list_error.as_deref())
                        .unwrap_or("request_failed");
                    list = list.child(
                        row()
                            .w_full()
                            .min_w_0()
                            .px(px(6.))
                            .py(px(4.))
                            .gap(px(6.))
                            .child(icon("AlertCircleIcon", 13., t.c("danger")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .text_color(t.c("danger"))
                                    .child(sideagents_live::error_label(code, t)),
                            )
                            .child(
                                action(
                                    "side-picker-retry",
                                    "RefreshIcon",
                                    t.tr("Retry", "重试"),
                                    true,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.refresh_sideagents(id, cx);
                                    },
                                )),
                            ),
                    );
                }
                LoadStatus::Loaded => {
                    let agents = sideagents.map_or(&[][..], |row| row.agents.as_slice());
                    if agents.is_empty() {
                        list = list.child(
                            div()
                                .px(px(6.))
                                .py(px(6.))
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("No other agents available.", "暂无其他可用智能体。")),
                        );
                    } else {
                        for (index, agent) in agents.iter().enumerate() {
                            let chosen = selected_agent == Some(agent.agent_id.as_str());
                            let target_id = agent.agent_id.clone();
                            let label = agent.name.clone();
                            let mark = live::mark(&agent.agent_id);
                            list = list.child(
                                test_target(row(), &format!("side-agent-option-{index}"))
                                    .id(("side-agent-option", index))
                                    .role(gpui::Role::Button)
                                    .aria_label(label.clone())
                                    .focusable()
                                    .tab_stop(true)
                                    .cursor_pointer()
                                    .w_full()
                                    .min_w_0()
                                    .h(px(30.))
                                    .px(px(6.))
                                    .gap(px(6.))
                                    .rounded(px(6.))
                                    .when(chosen, |d| d.bg(t.c("bg-selected")))
                                    .hover(|s| s.bg(t.c("bg-hover")))
                                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_side_agent(id, Some(target_id.clone()), cx);
                                    }))
                                    .child(div().w(px(14.)).flex_none().when(chosen, |d| {
                                        d.child(icon("Tick02Icon", 13., t.c("control-on")))
                                    }))
                                    .child(icon(mark, 14., t.c("text-secondary")))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(label),
                                    ),
                            );
                        }
                    }
                }
            }
        }
    }

    col()
        .w_full()
        .flex_none()
        .gap(px(4.))
        .p(px(6.))
        .rounded(px(10.))
        .bg(t.c("thread-card"))
        .shadow(card_ring_shadow(t))
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(4.))
                .px(px(4.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Side chat model & agent", "侧聊模型与智能体")),
                )
                .when(has_any_override && route != Route::None, |r| {
                    r.child(
                        action(
                            "side-picker-reset",
                            "Undo02Icon",
                            t.tr("Reset", "恢复默认"),
                            true,
                            true,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.clear_side_overrides(id, cx);
                        })),
                    )
                })
                .when(live_mode, |r| {
                    r.child(
                        action(
                            "side-picker-refresh",
                            "RefreshIcon",
                            t.tr("Refresh agents", "刷新智能体列表"),
                            ready && !loading,
                            false,
                            t,
                        )
                        .when(ready && !loading, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.refresh_sideagents(id, cx);
                            }))
                        }),
                    )
                })
                .child(
                    action(
                        "side-picker-close",
                        "Cancel01Icon",
                        t.tr("Close", "关闭"),
                        true,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_side_pickers(id, cx);
                    })),
                ),
        )
        .child(list)
}

#[allow(clippy::too_many_arguments)]
fn effort_picker_card(
    id: usize,
    inherited_effort: Option<&str>,
    selected_effort: Option<&str>,
    choices: &[(String, String)],
    height: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut list = col()
        .id(("side-effort-picker-scroll", id))
        .w_full()
        .gap(px(2.))
        .max_h(px((height * 0.28).clamp(88., 190.)))
        .overflow_y_scroll();

    let is_following = selected_effort.is_none();
    let follow_label = t.tr("Follow session", "跟随当前会话");
    let inherited_text = inherited_effort
        .map(|e| effort_display_label(e, t))
        .unwrap_or_else(|| t.tr("Default", "默认").to_owned());
    list = list.child(
        test_target(row(), "side-effort-follow")
            .id("side-effort-follow")
            .role(gpui::Role::Button)
            .aria_label(follow_label)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .w_full()
            .min_w_0()
            .h(px(28.))
            .px(px(6.))
            .gap(px(6.))
            .rounded(px(6.))
            .when(is_following, |d| d.bg(t.c("bg-selected")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick_side_effort_override(id, None, cx);
            }))
            .child(div().w(px(14.)).flex_none().when(is_following, |d| {
                d.child(icon("Tick02Icon", 13., t.c("control-on")))
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(follow_label),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(inherited_text),
            ),
    );

    if !choices.is_empty() {
        list = list.child(div().w_full().h(px(1.)).my(px(2.)).bg(t.c("border-subtle")));
        for (idx, (val, label)) in choices.iter().enumerate() {
            let chosen = selected_effort.is_some_and(|cur| cur.eq_ignore_ascii_case(val));
            let target_val = val.clone();
            let display = label.clone();
            list = list.child(
                test_target(row(), &format!("side-effort-option-{idx}"))
                    .id(("side-effort-option", idx))
                    .role(gpui::Role::Button)
                    .aria_label(display.clone())
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .w_full()
                    .min_w_0()
                    .h(px(28.))
                    .px(px(6.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .when(chosen, |d| d.bg(t.c("bg-selected")))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_side_effort_override(id, Some(target_val.clone()), cx);
                    }))
                    .child(div().w(px(14.)).flex_none().when(chosen, |d| {
                        d.child(icon("Tick02Icon", 13., t.c("control-on")))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(if chosen {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(t.c("text-primary"))
                            .child(display),
                    ),
            );
        }
    }

    col()
        .w_full()
        .flex_none()
        .gap(px(4.))
        .p(px(6.))
        .rounded(px(10.))
        .bg(t.c("thread-card"))
        .shadow(card_ring_shadow(t))
        .child(
            row()
                .w_full()
                .min_w_0()
                .gap(px(4.))
                .px(px(4.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Reasoning effort", "推理强度")),
                )
                .child(
                    action(
                        "side-effort-close",
                        "Cancel01Icon",
                        t.tr("Close", "关闭"),
                        true,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_side_pickers(id, cx);
                    })),
                ),
        )
        .child(list)
}

#[allow(clippy::too_many_arguments)]
fn composer(
    id: usize,
    side: &SideSessionState,
    width: f32,
    height: f32,
    agent: &'static str,
    model_label: String,
    effort_label: Option<String>,
    effort_choices_available: bool,
    fast_supported: bool,
    inherited_fast: bool,
    overrides: &SideOverrides,
    route: Route,
    can_pick_model: bool,
    selected_name: Option<&str>,
    picker_open: bool,
    effort_picker_open: bool,
    can_ask: bool,
    answering: bool,
    can_steer: bool,
    pending: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let input_state = side.input.read(cx);
    let draft_text = input_state.text();
    let attachments = &side.live.attachments;
    let adding_attachments = attachments.is_adding();
    let attachment_notice =
        images::render_attachment_notice(attachments, draft_text.len(), side.quote.as_deref(), t);
    let can_send = can_ask
        && !input_state.is_composing()
        && !adding_attachments
        && attachment_notice.is_none()
        && (attachments.has_attachments() || has_question_text(draft_text));
    let label = if pending {
        t.tr("Waiting for the host", "等待主机确认")
    } else if adding_attachments {
        t.tr("Preparing attachments…", "正在准备附件…")
    } else if answering {
        t.tr("Queue follow-up", "排队追问")
    } else {
        t.tr("Ask", "问")
    };
    let glyph = if pending || adding_attachments {
        "Loading03Icon"
    } else if answering && can_send {
        "LeftToRightListNumberIcon"
    } else {
        "ArrowUp02Icon"
    };
    let steer_btn = (answering && can_steer && can_send).then(|| {
        let steer_lbl = t.tr("Steer into active answer", "立即插队发送至当前回答");
        test_target(row(), "side-send-steer")
            .id("side-send-steer")
            .role(gpui::Role::Button)
            .aria_label(steer_lbl)
            .focusable()
            .tab_stop(true)
            .flex_none()
            .size(px(28.))
            .rounded_full()
            .justify_center()
            .cursor_pointer()
            .bg(t.c("control-on-tint"))
            .hover(|s| s.bg(t.c("bg-hover")))
            .focus_visible(|s| s.border_1().border_color(t.c("focus")))
            .tooltip(move |window, cx| Tooltip::new(steer_lbl).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.submit_host_side_with_mode(id, Some("steer"), cx);
            }))
            .child(icon("FlashIcon", 14., t.c("control-on")))
    });
    let send =
        test_target(row(), "side-send")
            .id("side-send")
            .role(gpui::Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(can_send)
            .flex_none()
            .size(px(28.))
            .rounded_full()
            .justify_center()
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .when(can_send, |d| {
                d.cursor_pointer()
                    .bg(t.c("switch-on"))
                    .hover(|s| s.bg(t.c("control-on")))
                    .active(|s| s.opacity(0.8))
                    .focus_visible(|s| s.border_1().border_color(t.c("focus")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.submit_side_question(id, window, cx)
                    }))
            })
            .when(!can_send, |d| d.bg(t.c("bg-subtle")))
            .child(icon(
                glyph,
                15.,
                if can_send {
                    t.c("on-fill")
                } else if pending {
                    t.c("control-on")
                } else {
                    t.c("text-tertiary").opacity(0.52)
                },
            ));
    let selected_agent = overrides.agent_id.as_deref();
    let model_overridden = selected_agent.is_some() || overrides.model.is_some();
    let trigger_mark = selected_agent.map(live::mark).unwrap_or(agent);
    let trigger_label = if overrides.model.is_some() {
        model_label.clone()
    } else if let Some(name) = selected_name {
        name.to_owned()
    } else if route == Route::None {
        t.tr("Choose agent", "选择智能体").to_owned()
    } else {
        model_label.clone()
    };
    let trigger_tip = if let Some(name) = selected_name {
        if t.zh {
            format!("侧聊由 {name} 回答（点击切换模型或智能体）")
        } else {
            format!("Answered by {name} (click to switch model or agent)")
        }
    } else if overrides.model.is_some() {
        if t.zh {
            format!("侧聊覆盖模型：{model_label}（点击切换）")
        } else {
            format!("Side chat model override: {model_label} (click to change)")
        }
    } else {
        t.tr("Choose side chat model or agent.", "选择侧聊模型或智能体。")
            .to_owned()
    };
    let model_control = if can_pick_model {
        test_target(row(), "side-agent-picker")
            .id("side-agent-picker")
            .role(gpui::Role::Button)
            .aria_label(trigger_label.clone())
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .h(px(24.))
            .gap(px(5.))
            .px(px(6.))
            .rounded(px(6.))
            .min_w_0()
            .when(picker_open || model_overridden, |d| d.bg(t.c("bg-subtle")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .tooltip(move |window, cx| Tooltip::new(trigger_tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_side_model_picker(id, cx);
            }))
            .child(icon(trigger_mark, 14., t.c("text-secondary")))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(if model_overridden {
                        t.c("text-primary")
                    } else {
                        t.c("text-secondary")
                    })
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(trigger_label),
            )
            .child(icon("ArrowDown01Icon", 10., t.c("text-tertiary")))
            .into_any_element()
    } else {
        let tip = t.tr(
            "Side chat follows the main conversation’s settings.",
            "侧聊沿用主会话设置。",
        );
        row()
            .id("side-model-fixed")
            .gap(px(5.))
            .px(px(6.))
            .opacity(0.76)
            .min_w_0()
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .child(icon(agent, 14., t.c("text-secondary")))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.c("text-secondary"))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(model_label),
            )
            .into_any_element()
    };

    let effort_overridden = overrides.effort.is_some();
    let effort_btn = (effort_choices_available && width >= 256.).then(|| {
        let lbl = effort_label
            .clone()
            .unwrap_or_else(|| t.tr("Effort", "推理").to_owned());
        let tip = if effort_overridden {
            if t.zh {
                format!("侧聊推理强度：{lbl}（点击切换）")
            } else {
                format!("Side chat reasoning effort: {lbl} (click to change)")
            }
        } else if t.zh {
            format!("推理强度：{lbl}（跟随会话，点击覆盖）")
        } else {
            format!("Reasoning effort: {lbl} (following session, click to override)")
        };
        test_target(row(), "side-effort-picker")
            .id("side-effort-picker")
            .role(gpui::Role::Button)
            .aria_label(lbl.clone())
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .h(px(24.))
            .min_w_0()
            .px(px(6.))
            .gap(px(4.))
            .rounded(px(6.))
            .when(effort_picker_open || effort_overridden, |d| {
                d.bg(t.c("bg-subtle"))
            })
            .hover(|s| s.bg(t.c("bg-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_side_effort_picker(id, cx);
            }))
            .child(icon(
                "AiBrain01Icon",
                13.,
                if effort_overridden {
                    t.c("control-on")
                } else {
                    t.c("text-secondary")
                },
            ))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if effort_overridden {
                        t.c("text-primary")
                    } else {
                        t.c("text-secondary")
                    })
                    .child(lbl),
            )
            .child(icon("ArrowDown01Icon", 10., t.c("text-tertiary")))
    });

    let effective_fast = overrides.fast.unwrap_or(inherited_fast);
    let fast_btn = fast_supported.then(|| {
        let fast_tip = if effective_fast {
            t.tr(
                "Fast mode on for side chat (click to toggle)",
                "侧聊极速模式已开启（点击切换）",
            )
        } else {
            t.tr(
                "Fast mode off for side chat (click to enable)",
                "侧聊极速模式已关闭（点击开启）",
            )
        };
        test_target(row(), "side-fast-toggle")
            .id("side-fast-toggle")
            .role(gpui::Role::Button)
            .aria_label(t.tr("Fast mode", "快速模式"))
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .flex_none()
            .h(px(24.))
            .gap(px(4.))
            .px(px(6.))
            .rounded(px(6.))
            .when(effective_fast, |d| d.bg(t.c("control-on-tint")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .tooltip(move |window, cx| Tooltip::new(fast_tip).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_side_fast_override(id, inherited_fast, cx);
            }))
            .child(icon(
                "FlashIcon",
                13.,
                if effective_fast {
                    t.c("control-on")
                } else {
                    t.c("text-secondary")
                },
            ))
            .when(width >= 340., |r| {
                r.child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(if effective_fast {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if effective_fast {
                            t.c("control-on")
                        } else {
                            t.c("text-secondary")
                        })
                        .child(t.tr("Fast", "快速")),
                )
            })
    });

    let attach_btn =
        images::render_attach_button(id, attachments.at_limit(), pending || !can_ask, t, cx);
    let controls = row()
        .w_full()
        .min_w_0()
        .gap(px(4.))
        .child(attach_btn)
        .child(model_control)
        .when_some(effort_btn, |d, btn| d.child(btn))
        .when_some(fast_btn, |d, btn| d.child(btn))
        .child(div().flex_1())
        .when_some(steer_btn, |d, btn| d.child(btn))
        .child(send);
    let mut card = col()
        .flex_none()
        .w_full()
        .gap(px(6.))
        .p(px(8.))
        .rounded(px(14.))
        .bg(t.c("thread-card"))
        .shadow(card_ring_shadow(t));
    if let Some(quote) = &side.quote {
        card = card.child(
            row()
                .w_full()
                .items_start()
                .gap(px(6.))
                .pl(px(4.))
                .child(quote_block(quote, t).flex_1())
                .child(
                    action(
                        "side-unquote",
                        "Cancel01Icon",
                        t.tr("Remove quote", "去掉引用"),
                        true,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.active == id
                            && let Some(side) = this.channels.side_sessions.get_mut(&id)
                        {
                            side.quote = None;
                            side.live.edited();
                            cx.notify();
                        }
                    })),
                ),
        );
    }
    if let Some(tray) = images::render_attachment_tray(id, &attachments.drafts, t, cx) {
        card = card.child(tray);
    }
    if let Some(notice) = attachment_notice {
        card = card.child(notice);
    }
    card.child(input(id, &side.input, height, t, cx))
        .child(controls)
}

#[allow(clippy::too_many_arguments)]
fn queue(
    id: usize,
    items: &[Queued],
    image_store: &mut images::SideAttachmentStore,
    enabled: bool,
    can_edit: bool,
    live_mode: bool,
    can_steer: bool,
    answering: bool,
    steering_entry: Option<&str>,
    steer_error: Option<&str>,
    sideagents: Option<&SideAgentsRow>,
    height: f32,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let count = items.len();
    let heading = if t.zh {
        format!("排队 {count} 条")
    } else {
        format!("{count} queued")
    };
    let mut list = col()
        .id(("side-queue-scroll", id))
        .w_full()
        .gap(px(2.))
        .max_h(px((height * 0.2).clamp(30., 152.)))
        .overflow_y_scroll();
    for (index, item) in items.iter().enumerate() {
        let display_label = if !item.question.trim().is_empty() {
            item.question.clone()
        } else if !item.images.is_empty() {
            images::image_count_label(item.images.len(), t)
        } else {
            String::new()
        };
        let mut tip = match &item.quote {
            Some(quote) => format!("> {quote}\n\n{display_label}"),
            None => display_label.clone(),
        };
        let mut meta_parts = Vec::new();
        if let Some(agent_id) = item.agent_id.as_deref() {
            meta_parts.push(side_agent_label(agent_id, sideagents));
        }
        meta_parts.extend(side_override_badges(
            item.model.as_deref(),
            item.effort.as_deref(),
            item.fast,
            t,
        ));
        if !meta_parts.is_empty() {
            tip = format!("[{}]\n{tip}", meta_parts.join(" · "));
        }
        let mini_thumbs = images::render_queued_mini_thumbs(&item.images, image_store, t);
        let mut line = row()
            .w_full()
            .flex_none()
            .gap(px(4.))
            .px(px(4.))
            .h(px(30.))
            .rounded(px(6.))
            .hover(|s| s.bg(t.c("bg-hover")))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(if index == 0 {
                        t.c("control-on")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child((index + 1).to_string()),
            )
            .when_some(item.agent_id.as_deref(), |d, agent_id| {
                d.child(icon(live::mark(agent_id), 12., t.c("text-tertiary")))
            })
            .when_some(mini_thumbs, |d, thumbs| d.child(thumbs))
            .child(
                div()
                    .id(("side-queued", index))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(t.c("text-secondary"))
                    .child(display_label)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
            );
        if live_mode && answering && (can_steer || index > 0) {
            let steer_id = item.id.clone();
            let this_steering = steering_entry == Some(item.id.as_str());
            let steer_usable = enabled && steering_entry.is_none();
            let steer_glyph = if this_steering {
                "Loading03Icon"
            } else {
                "ArrowTurnBackwardIcon"
            };
            let steer_label = if can_steer {
                t.tr("Steer now", "立即插队发送")
            } else {
                t.tr("Move to front", "移到队首")
            };
            line = line.child(
                action(
                    &format!("side-steer-{index}"),
                    steer_glyph,
                    steer_label,
                    steer_usable,
                    false,
                    t,
                )
                .when(steer_usable, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.steer_side_queue(id, &steer_id, cx);
                    }))
                }),
            );
        }
        for edit in [true, false] {
            let entry = item.id.clone();
            let (target, glyph, label) = if edit {
                (
                    format!("side-edit-{index}"),
                    "PencilEdit02Icon",
                    t.tr("Edit in the input", "放回输入框编辑"),
                )
            } else {
                (
                    format!("side-unqueue-{index}"),
                    "Cancel01Icon",
                    t.tr("Remove from queue", "移出队列"),
                )
            };
            let usable = enabled && steering_entry.is_none() && (!edit || can_edit);
            line = line.child(
                action(&target, glyph, label, usable, false, t).when(usable, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_side_queue(id, &entry, edit, cx)
                    }))
                }),
            );
        }
        list = list.child(line);
    }
    let mut card = col()
        .w_full()
        .flex_none()
        .gap(px(4.))
        .p(px(6.))
        .rounded(px(10.))
        .bg(t.c("thread-card"))
        .shadow(card_ring_shadow(t))
        .child(
            row()
                .gap(px(6.))
                .px(px(4.))
                .text_size(px(11.5))
                .child(icon("LeftToRightListNumberIcon", 13., t.c("text-tertiary")))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(heading),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Sent after this answer", "本轮答完后依次发出")),
                ),
        )
        .child(list);
    if let Some(code) = steer_error {
        card = card.child(
            row()
                .w_full()
                .min_w_0()
                .px(px(4.))
                .gap(px(6.))
                .child(icon("AlertCircleIcon", 12., t.c("danger")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(t.c("danger"))
                        .child(sideagents_live::error_label(code, t)),
                )
                .child(
                    action(
                        "side-steer-error-close",
                        "Cancel01Icon",
                        t.tr("Dismiss", "关闭提示"),
                        true,
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.clear_side_steer_error(id, cx);
                    })),
                ),
        );
    }
    card
}

fn restore_card(id: usize, restored: &Restored, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let preview = if !restored.item.question.trim().is_empty() {
        restored.item.question.clone()
    } else if !restored.item.images.is_empty() {
        images::image_count_label(restored.item.images.len(), t)
    } else {
        restored.item.quote.clone().unwrap_or_default()
    };
    let tip = match &restored.item.quote {
        Some(quote) if !restored.item.question.trim().is_empty() => {
            format!("> {quote}\n\n{}", restored.item.question)
        }
        Some(quote) => format!("> {quote}"),
        None => preview.clone(),
    };
    let (glyph, glyph_color, note) = match restored.interrupted {
        Some(Interrupted::Disconnected) => (
            "AlertCircleIcon",
            t.c("tone-amber"),
            t.tr(
                "Host disconnected before confirming queue edit. Restore draft to input (not resent).",
                "主机已断连，放回编辑未获确认。可恢复到输入框，不会自动重发。",
            ),
        ),
        Some(Interrupted::Detached) => (
            "AlertCircleIcon",
            t.c("tone-amber"),
            t.tr(
                "Queue edit was interrupted before confirmation. Restore draft to input (not resent).",
                "切换或重载中断了放回编辑，未收到确认。可恢复到输入框，不会自动重发。",
            ),
        ),
        None => (
            "PencilEdit02Icon",
            t.c("control-on"),
            t.tr(
                "Queued question ready to restore into the input.",
                "已移出队列，可放回输入框继续编辑。",
            ),
        ),
    };
    col()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .p(px(8.))
        .rounded(px(10.))
        .bg(t.c("thread-card"))
        .shadow(card_ring_shadow(t))
        .child(
            row()
                .w_full()
                .min_w_0()
                .items_start()
                .gap(px(6.))
                .child(
                    div()
                        .pt(px(2.))
                        .flex_none()
                        .child(icon(glyph, 13., glyph_color)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(t.c("text-secondary"))
                        .child(note),
                ),
        )
        .child(
            div()
                .id(("side-restore-preview", id))
                .w_full()
                .min_w_0()
                .truncate()
                .px(px(4.))
                .text_size(px(12.))
                .text_color(t.c("text-primary"))
                .child(preview)
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(px(4.))
                .child(
                    action(
                        "side-restore",
                        "PencilEdit02Icon",
                        t.tr("Restore queued question", "放回输入框编辑"),
                        true,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.restore_side_question(id, window, cx)
                    })),
                )
                .child(
                    action(
                        "side-restore-dismiss",
                        "Cancel01Icon",
                        t.tr("Dismiss", "丢弃"),
                        true,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.dismiss_restored_side_question(id, cx)
                    })),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn entry_row(
    id: usize,
    index: usize,
    entry: &Entry,
    image_store: &mut images::SideAttachmentStore,
    sideagents: Option<&SideAgentsRow>,
    enabled: bool,
    answering: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut bubble = col()
        .max_w(gpui::relative(0.88))
        .min_w_0()
        .gap(px(5.))
        .py(px(7.))
        .px(px(12.))
        .rounded(px(10.))
        .bg(t.c("thread-chip"))
        .text_size(px(t.ui))
        .line_height(px(t.ui * 1.5))
        .text_color(t.c("thread-ink"));
    if let Some(quote) = &entry.quote {
        bubble = bubble.child(quote_block(quote, t));
    }
    if let Some(thumbs) =
        images::render_sent_images(&entry.images, image_store, "side-entry-img", index, t, cx)
    {
        bubble = bubble.child(thumbs);
    }
    if !entry.question.is_empty() {
        bubble = bubble.child(entry.question.clone());
    }
    let mut block = test_target(col(), &format!("side-entry-{index}"))
        .w_full()
        .min_w_0()
        .flex_none()
        .gap(px(8.))
        .child(row().w_full().justify_end().child(bubble));
    let override_badges = side_override_badges(
        entry.model.as_deref(),
        entry.effort.as_deref(),
        entry.fast,
        t,
    );
    if entry.agent_id.is_some() || !override_badges.is_empty() {
        let mut meta = row().gap(px(6.)).min_w_0().flex_wrap().items_center();
        if let Some(agent_id) = entry.agent_id.as_deref() {
            let name = side_agent_label(agent_id, sideagents);
            let label = if t.zh {
                format!("由 {name} 回答")
            } else {
                format!("Answered by {name}")
            };
            meta = meta
                .child(icon(live::mark(agent_id), 12., t.c("text-tertiary")))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c("text-tertiary"))
                        .child(label),
                );
        }
        for badge in override_badges {
            meta = meta.child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded_full()
                    .bg(t.c("bg-subtle"))
                    .text_size(px(10.5))
                    .text_color(t.c("text-tertiary"))
                    .child(badge),
            );
        }
        block = block.child(meta);
    }
    if entry.saw_fork && entry.status != Status::Failed {
        block = block.child(
            row()
                .gap(px(6.))
                .min_w_0()
                .child(icon("File01Icon", 12., t.c("text-tertiary")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr(
                            "Saw the whole conversation · temporary fork",
                            "看到整段对话 · 临时副本",
                        )),
                ),
        );
    }
    if !entry.steers.is_empty() {
        let mut steers_col = col().w_full().gap(px(6.));
        for (steer_idx, steer) in entry.steers.iter().enumerate() {
            let mut sb = col()
                .max_w(gpui::relative(0.88))
                .min_w_0()
                .gap(px(5.))
                .py(px(6.))
                .px(px(10.))
                .rounded(px(10.))
                .bg(t.c("thread-chip"))
                .text_size(px(t.ui))
                .line_height(px(t.ui * 1.5))
                .text_color(t.c("thread-ink"));
            if let Some(q) = &steer.quote {
                sb = sb.child(quote_block(q, t));
            }
            if let Some(thumbs) = images::render_sent_images(
                &steer.images,
                image_store,
                "side-steer-img",
                index * 32 + steer_idx,
                t,
                cx,
            ) {
                sb = sb.child(thumbs);
            }
            if !steer.question.is_empty() {
                sb = sb.child(steer.question.clone());
            }
            steers_col = steers_col.child(
                col().w_full().items_end().gap(px(2.)).child(sb).child(
                    row()
                        .gap(px(4.))
                        .text_size(px(11.))
                        .text_color(t.c("text-tertiary"))
                        .child(icon("ArrowTurnDownIcon", 11., t.c("text-tertiary")))
                        .child(t.tr("Steered", "已插队引导")),
                ),
            );
        }
        block = block.child(steers_col);
    }
    if !entry.answer.is_empty() {
        block = block.child(
            crate::panes::side_markdown(&entry.answer, Theme { prose: t.ui, ..t }).p(px(0.)),
        );
    }
    let mut acts = row()
        .w_full()
        .min_w_0()
        .gap(px(2.))
        .flex_wrap()
        .text_size(px(12.))
        .text_color(t.c("text-tertiary"));
    let key = entry.id.clone();
    match entry.status {
        Status::Answering => {
            if entry.answer.is_empty() {
                acts = acts
                    .child(icon("Loading03Icon", 13., t.c("text-tertiary")))
                    .child(div().pl(px(5.)).child(t.tr("Answering…", "正在回答…")));
            }
            acts = acts.child(div().flex_1()).child(
                action(
                    "side-stop",
                    "StopCircleIcon",
                    t.tr("Stop", "停止"),
                    enabled,
                    true,
                    t,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if this.can_use_side(id)
                            && this.sessions[id]
                                .side_chat
                                .chat
                                .entries
                                .iter()
                                .any(|e| e.id == key && e.status == Status::Answering)
                        {
                            this.send_side(id, Command::Stop, cx);
                        }
                    }))
                }),
            );
        }
        Status::Failed | Status::Stopped => {
            let retry = enabled && !answering;
            let failed = entry.status == Status::Failed;
            acts = acts
                .child(
                    div()
                        .pr(px(4.))
                        .when(failed, |d| d.text_color(t.c("danger")))
                        .child(if failed {
                            t.tr("Answer failed", "回答失败")
                        } else {
                            t.tr("Stopped", "已停止")
                        }),
                )
                .child(
                    action(
                        &format!("side-retry-{index}"),
                        "RefreshIcon",
                        t.tr("Retry", "重试"),
                        retry,
                        true,
                        t,
                    )
                    .when(retry, |b| {
                        b.on_click(
                            cx.listener(move |this, _, _, cx| this.retry_side_answer(id, &key, cx)),
                        )
                    }),
                );
        }
        Status::Answered if !entry.answer.is_empty() => {
            let quote_key = key.clone();
            acts = acts
                .child(
                    action(
                        &format!("side-insert-{index}"),
                        "QuoteDownIcon",
                        t.tr("Quote in composer", "引用到输入框"),
                        true,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.use_side_answer(id, &quote_key, true, window, cx)
                    })),
                )
                .child(
                    action(
                        &format!("side-copy-{index}"),
                        "Copy01Icon",
                        t.tr("Copy", "复制"),
                        true,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.use_side_answer(id, &key, false, window, cx)
                    })),
                );
        }
        Status::Answered => return block,
    }
    if entry.status == Status::Answered
        && let Some(ms) = entry.elapsed_ms
    {
        acts = acts.child(
            div()
                .px(px(6.))
                .text_size(px(11.5))
                .child(elapsed_label(ms, t.zh)),
        );
    }
    block.child(acts)
}

impl Workbench {
    fn current_side_overrides(&self, id: usize) -> SideOverrides {
        if self.live_side_session_key(id).is_some() {
            self.effective_side_overrides(id)
        } else {
            self.channels
                .side_sessions
                .get(&id)
                .map(|side| side.live.local_overrides.clone())
                .unwrap_or_default()
        }
    }

    fn update_side_overrides(
        &mut self,
        id: usize,
        model: Option<Option<String>>,
        effort: Option<Option<String>>,
        fast: Option<Option<bool>>,
        cx: &mut Context<Self>,
    ) {
        if self.live_side_session_key(id).is_some() {
            self.set_side_overrides(id, model, effort, fast, cx);
            return;
        }
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        let mut changed = false;
        if let Some(next_model) = model {
            let normalized = next_model.and_then(|v| {
                let trimmed = v.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            });
            if side.live.local_overrides.model != normalized {
                side.live.local_overrides.model = normalized;
                changed = true;
            }
        }
        if let Some(next_effort) = effort {
            let normalized = next_effort.and_then(|v| {
                let trimmed = v.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            });
            if side.live.local_overrides.effort != normalized {
                side.live.local_overrides.effort = normalized;
                changed = true;
            }
        }
        if let Some(next_fast) = fast
            && side.live.local_overrides.fast != next_fast
        {
            side.live.local_overrides.fast = next_fast;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn close_side_pickers(&mut self, id: usize, cx: &mut Context<Self>) {
        self.close_side_agent_picker(id, cx);
        if let Some(side) = self.channels.side_sessions.get_mut(&id)
            && (side.live.effort_picker_open || side.live.model_picker_open)
        {
            side.live.effort_picker_open = false;
            side.live.model_picker_open = false;
            cx.notify();
        }
    }

    fn toggle_side_model_picker(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(side) = self.channels.side_sessions.get_mut(&id) {
            side.live.effort_picker_open = false;
        }
        if self.live_side_session_key(id).is_some() {
            if self
                .sessions
                .get(id)
                .is_some_and(|s| s.option_state().is_none())
            {
                self.load_options(cx);
            }
            self.toggle_side_agent_picker(id, cx);
        } else if let Some(side) = self.channels.side_sessions.get_mut(&id) {
            side.live.model_picker_open = !side.live.model_picker_open;
            cx.notify();
        }
    }

    fn toggle_side_effort_picker(&mut self, id: usize, cx: &mut Context<Self>) {
        self.close_side_agent_picker(id, cx);
        if self.live.is_some()
            && self
                .sessions
                .get(id)
                .is_some_and(|s| s.option_state().is_none())
        {
            self.load_options(cx);
        }
        if let Some(side) = self.channels.side_sessions.get_mut(&id) {
            side.live.model_picker_open = false;
            side.live.effort_picker_open = !side.live.effort_picker_open;
            cx.notify();
        }
    }

    fn follow_side_session_model(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.live_side_session_key(id).is_some() {
            self.select_side_agent(id, None, cx);
        }
        self.update_side_overrides(id, Some(None), None, None, cx);
        self.close_side_pickers(id, cx);
    }

    fn pick_side_model_override(&mut self, id: usize, model: String, cx: &mut Context<Self>) {
        self.update_side_overrides(id, Some(Some(model)), None, None, cx);
        self.close_side_pickers(id, cx);
    }

    fn pick_side_effort_override(
        &mut self,
        id: usize,
        effort: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.update_side_overrides(id, None, Some(effort), None, cx);
        self.close_side_pickers(id, cx);
    }

    fn toggle_side_fast_override(
        &mut self,
        id: usize,
        inherited_fast: bool,
        cx: &mut Context<Self>,
    ) {
        let current = self.current_side_overrides(id).fast;
        let next = match current {
            None => Some(!inherited_fast),
            Some(v) if v != inherited_fast => None,
            Some(_) => Some(!inherited_fast),
        };
        self.update_side_overrides(id, None, None, Some(next), cx);
    }

    fn clear_side_overrides(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.live_side_session_key(id).is_some() {
            self.select_side_agent(id, None, cx);
            self.reset_side_overrides(id, cx);
        } else if let Some(side) = self.channels.side_sessions.get_mut(&id) {
            side.live.local_overrides = SideOverrides::default();
        }
        self.close_side_pickers(id, cx);
        cx.notify();
    }

    fn side_model_choices_for(
        &self,
        session: &Session,
        effective_agent_id: Option<&str>,
        own_agent: bool,
    ) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        if let Some(live) = self.live.as_ref()
            && let Some(target_id) = effective_agent_id
            && let Some(agent) = live.agents().iter().find(|a| a.id == target_id)
        {
            for choice in &agent.models {
                if !choice.id.trim().is_empty()
                    && !out.iter().any(|(existing, _)| existing == &choice.id)
                {
                    out.push((choice.id.clone(), choice.name.clone()));
                }
            }
        }
        if out.is_empty()
            && own_agent
            && let Some(OptionPhase::Ready(menu)) = session.option_state().map(|s| &s.phase)
            && let Some(group) = menu.groups.iter().find(|g| g.kind == OptionKind::Model)
        {
            for choice in &group.choices {
                if !choice.name.trim().is_empty()
                    && !out.iter().any(|(existing, _)| existing == &choice.name)
                {
                    out.push((choice.name.clone(), choice.name.clone()));
                }
            }
        }
        out
    }

    fn retry_side_answer(&mut self, id: usize, entry: &str, cx: &mut Context<Self>) {
        if !self.can_use_side(id) {
            return;
        }
        let entries = &self.sessions[id].side_chat.chat.entries;
        if entries.iter().any(|e| e.status == Status::Answering) {
            return;
        }
        let Some(row) = entries
            .iter()
            .find(|e| e.id == entry && matches!(e.status, Status::Failed | Status::Stopped))
        else {
            return;
        };
        let question = row.question.clone();
        let quote = row.quote.clone();
        let retry_images = images::stored_image_inputs(&row.images);
        let entry_agent = row.agent_id.clone();
        let entry_model = row.model.clone();
        let entry_effort = row.effort.clone();
        let entry_fast = row.fast;
        let current = self.current_side_overrides(id);
        let agent = self.resolve_retry_side_agent(id, entry_agent.as_deref());
        if self.sessions[id].side_chat.chat.route == Route::None && agent.is_none() {
            return;
        }
        let command = Command::Ask {
            question,
            quote,
            images: retry_images,
            agent,
            model: entry_model.or(current.model),
            effort: entry_effort.or(current.effort),
            fast: entry_fast.or(current.fast),
            mode: None,
        };
        if let Some(side) = self.channels.side_sessions.get_mut(&id) {
            side.live.edited();
        }
        self.send_side(id, command, cx);
    }

    fn use_side_answer(
        &mut self,
        id: usize,
        entry: &str,
        quote: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != id || self.pane != Some(Pane::SideChat) {
            return;
        }
        let Some(row) = self.sessions[id]
            .side_chat
            .chat
            .entries
            .iter()
            .find(|e| e.id == entry && e.status == Status::Answered)
        else {
            return;
        };
        if quote {
            if self.composer.is_composing(cx) {
                self.notice(
                    self.theme.tr(
                        "Finish composing the current text first.",
                        "请先完成当前输入。",
                    ),
                    cx,
                );
                return;
            }
            let mut draft = self.composer.value(cx);
            if !draft.is_empty() {
                draft.push_str("\n\n");
            }
            draft.push_str(&quote_lines(&row.answer));
            draft.push_str("\n\n");
            self.sessions[id].draft = draft.clone();
            self.composer.set_value(draft, window, cx);
            self.reveal_composer(window, cx);
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(row.answer.clone()));
            self.notice(self.theme.tr("Copied", "已复制"), cx);
        }
    }
}

impl Workbench {
    pub(super) fn uses_host_side(&self, id: usize) -> bool {
        self.host.is_some()
            || self.live.is_some()
            || self.sessions.get(id).is_some_and(|s| s.agent == FAKE_AGENT)
    }

    fn side_snapshot_synced(&self, id: usize) -> bool {
        let host_ready = self
            .host
            .as_ref()
            .is_some_and(|host| host.ready && !host.disconnected());
        if !host_ready {
            return false;
        }
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        if self.live.is_some() {
            session.live.current() && !session.live.changing()
        } else {
            session.side_chat.chat.route != Route::None
        }
    }

    /// Reconciles an interrupted in-flight queue-edit draft against `side_chat`.
    /// Safe to invoke after `side_chat.detached()` / `side_chat.disconnected()` and during render.
    pub(crate) fn reconcile_side_editing(&mut self, id: usize) -> bool {
        let synced = self.side_snapshot_synced(id);
        let Some(session) = self.sessions.get_mut(id) else {
            return false;
        };
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            let _ = session.side_chat.take_interrupted_unqueue();
            return false;
        };
        side.live.reconcile(&mut session.side_chat, synced)
    }

    pub(crate) fn side_btw_available(&self, id: usize) -> bool {
        if self.live.is_none() {
            return false;
        }
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        if session.archived || session.messages.is_empty() {
            return false;
        }
        if session.side_chat.chat.route != Route::None {
            return true;
        }
        self.live_side_session_key(id).is_some()
            && (self.effective_side_ask_agent(id).is_some()
                || !session.side_chat.chat.entries.is_empty()
                || !session.side_chat.chat.queue.is_empty()
                || session.side_chat.can_undo)
    }

    /// Routes composer `/btw` through the existing side-chat channel without
    /// touching any unsent draft or quote in the side-chat input box.
    /// Returns `true` only for bare `/btw` (immediate open); questions wait for
    /// confirmed `side_ack` via `AskOrigin::ComposerBtw` before clearing the main draft.
    pub(crate) fn dispatch_btw_to_side(
        &mut self,
        id: usize,
        raw_draft: &str,
        question: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let t = self.theme;
        if self.active != id || self.page != Page::Chat || self.live.is_none() {
            return false;
        }
        let host_connected = self
            .host
            .as_ref()
            .is_some_and(|host| host.ready && !host.disconnected());
        if !host_connected || self.live.as_ref().is_some_and(|l| l.error.is_some()) {
            self.notice(
                t.tr(
                    "Side chat is unavailable while disconnected. Your draft was kept.",
                    "主机未连接，暂无法使用侧聊。已保留草稿。",
                ),
                cx,
            );
            return false;
        }
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        if session.archived {
            self.notice(
                t.tr(
                    "Side chat is unavailable in an archived session.",
                    "已归档会话无法使用侧聊。",
                ),
                cx,
            );
            return false;
        }
        let session_key = self.live_side_session_key(id);
        if session.messages.is_empty() || session_key.is_none() {
            self.notice(
                t.tr(
                    "Start the conversation first to use /btw side chat.",
                    "请先开始对话后再使用 /btw 侧聊。",
                ),
                cx,
            );
            return false;
        }
        if !self.side_btw_available(id) {
            self.notice(
                t.tr(
                    "Side chat is unavailable for this session.",
                    "当前会话暂不可用侧聊。",
                ),
                cx,
            );
            return false;
        }
        if question.is_empty() {
            self.show_pane(Some(Pane::SideChat), cx);
            return true;
        }
        if self.sessions[id].side_chat.pending() {
            self.show_pane(Some(Pane::SideChat), cx);
            self.notice(
                t.tr(
                    "A side chat request is already in progress. Wait for it to finish.",
                    "侧聊已有请求正在发送，请稍候再试。",
                ),
                cx,
            );
            return false;
        }
        let overrides = self.current_side_overrides(id);
        let agent = overrides
            .agent_id
            .or_else(|| self.effective_side_ask_agent(id));
        if self.sessions[id].side_chat.chat.route == Route::None && agent.is_none() {
            self.show_pane(Some(Pane::SideChat), cx);
            self.notice(
                t.tr(
                    "Choose a side chat agent before sending /btw.",
                    "请先在侧聊中选择智能体后再发送 /btw。",
                ),
                cx,
            );
            return false;
        }
        let command = Command::Ask {
            question: question.to_owned(),
            quote: None,
            images: Vec::new(),
            agent,
            model: overrides.model,
            effort: overrides.effort,
            fast: overrides.fast,
            mode: None,
        };
        let origin = sidechat::AskOrigin::ComposerBtw {
            raw_draft: raw_draft.to_owned(),
            session_key,
        };
        self.close_side_pickers(id, cx);
        if self.send_side_with_origin(id, command, origin, cx) {
            self.show_pane(Some(Pane::SideChat), cx);
            self.notice(t.tr("Sending to side chat…", "正在发送至侧聊…"), cx);
        }
        // Keep the main draft until `side_ack` confirms success so async failure,
        // disconnect, or session switch never drops the user's question.
        false
    }

    fn can_use_side(&self, id: usize) -> bool {
        if self.active != id || self.page != Page::Chat || self.pane != Some(Pane::SideChat) {
            return false;
        }
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        let live_ready = self.live.is_some() && session.live.current() && !session.is_draft();
        if (!live_ready && session.messages.is_empty()) || session.side_chat.pending() {
            return false;
        }
        if session.side_chat.chat.route != Route::None {
            return true;
        }
        self.live_side_session_key(id).is_some()
            && (self.effective_side_ask_agent(id).is_some()
                || !session.side_chat.chat.entries.is_empty()
                || !session.side_chat.chat.queue.is_empty()
                || session.side_chat.can_undo)
    }

    fn can_ask_side(&self, id: usize) -> bool {
        if !self.can_use_side(id) {
            return false;
        }
        self.sessions[id].side_chat.chat.route != Route::None
            || self.effective_side_ask_agent(id).is_some()
    }

    pub(super) fn submit_host_side(&mut self, id: usize, cx: &mut Context<Self>) {
        self.submit_host_side_with_mode(id, None, cx);
    }

    fn submit_host_side_with_mode(
        &mut self,
        id: usize,
        mode: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_ask_side(id) {
            return;
        }
        let overrides = self.current_side_overrides(id);
        let agent = overrides
            .agent_id
            .or_else(|| self.effective_side_ask_agent(id));
        let Some(side) = self.channels.side_sessions.get(&id) else {
            return;
        };
        let input = side.input.read(cx);
        let question = input.text();
        let attachments = &side.live.attachments;
        if input.is_composing()
            || (!has_question_text(question) && !attachments.has_attachments())
            || attachments.is_adding()
            || attachments.has_failed()
            || attachments.exceeds_wire_limit(question.len(), side.quote.as_deref())
        {
            return;
        }
        let Some((images, submitted_keys)) = attachments.capture_inputs(self.can_link_side_files())
        else {
            self.notice(images::local_files_only(self.theme), cx);
            return;
        };
        let command = Command::Ask {
            question: attachments.question_with_links(question.to_string()),
            quote: side.quote.clone(),
            images,
            agent,
            model: overrides.model,
            effort: overrides.effort,
            fast: overrides.fast,
            mode: mode.map(str::to_owned),
        };
        self.close_side_pickers(id, cx);
        let submitted = self.send_side(id, command, cx);
        if let Some(side) = self.channels.side_sessions.get_mut(&id) {
            side.live.submitted = submitted;
            side.live.attachments.submitted_keys = if submitted {
                submitted_keys
            } else {
                Vec::new()
            };
        }
    }

    pub(crate) fn side_accepted(
        &mut self,
        id: usize,
        question: &str,
        quote: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        let submitted = std::mem::take(&mut side.live.submitted);
        let input = side.input.read(cx);
        let clear_text = !input.is_composing()
            && can_clear_draft(
                submitted,
                &side
                    .live
                    .attachments
                    .question_with_links(input.value().to_string()),
                side.quote.as_deref(),
                question,
                quote,
            );
        let cleared_attachments = side.live.attachments.clear_submitted();
        if clear_text {
            side.quote = None;
            side.input
                .update(cx, |state, cx| state.set_value("", window, cx));
            cx.notify();
        } else if cleared_attachments {
            cx.notify();
        }
    }

    fn remove_side_queue(&mut self, id: usize, entry: &str, edit: bool, cx: &mut Context<Self>) {
        if self.reconcile_side_editing(id) {
            cx.notify();
        }
        if !self.can_use_side(id) {
            return;
        }
        let Some(item) = self.sessions[id]
            .side_chat
            .chat
            .queue
            .iter()
            .find(|q| q.id == entry)
        else {
            return;
        };
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        if edit && !side.live.can_edit_queue() {
            return;
        }
        side.live.editing = edit.then(|| item.clone());
        if !self.send_side(
            id,
            Command::Unqueue {
                entry: entry.to_owned(),
            },
            cx,
        ) && let Some(side) = self.channels.side_sessions.get_mut(&id)
        {
            side.live.editing = None;
        }
    }

    pub(crate) fn side_unqueued(
        &mut self,
        id: usize,
        entry: &str,
        ok: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        let Some(item) = side.live.editing.take_if(|q| q.id == entry) else {
            return;
        };
        if ok && side.live.restored.is_none() {
            side.live.restored = Some(Restored::confirmed(item));
            self.restore_side_question(id, window, cx);
        }
        cx.notify();
    }

    fn restore_side_question(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let composing = self
            .channels
            .side_sessions
            .get(&id)
            .is_some_and(|side| side.input.read(cx).is_composing());
        if composing {
            self.notice(
                self.theme.tr(
                    "Finish composing the current text first.",
                    "请先完成当前输入。",
                ),
                cx,
            );
            return;
        }
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        let input = side.input.read(cx);
        let Some(restored) = side.live.restored.take() else {
            return;
        };
        let (text, quote) = restore_question(&restored.item, &input.value(), side.quote.as_deref());
        side.quote = quote;
        let (_, dropped_images) = side
            .live
            .attachments
            .restore_from_queued(&restored.item.images);
        side.live.edited();
        let focus = id == self.active
            && self.page == Page::Chat
            && self.pane == Some(Pane::SideChat)
            && self.overlay.is_none();
        side.input.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            if focus {
                state.focus(window, cx);
            }
        });
        if dropped_images > 0 {
            let msg = if self.theme.zh {
                format!(
                    "已按 {} 个附件的上限恢复部分图片。",
                    sidechat::SIDE_IMAGE_LIMIT
                )
            } else {
                format!(
                    "Restored images up to the {}-attachment limit.",
                    sidechat::SIDE_IMAGE_LIMIT
                )
            };
            self.notice(msg, cx);
        }
        cx.notify();
    }

    fn dismiss_restored_side_question(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        if side.live.restored.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn render_host_side(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = self.active;
        let t = self.theme;
        let _ = self.reconcile_side_editing(id);
        self.ensure_sideagents_loaded(id, cx);
        let live_mode = self.live_side_session_key(id).is_some();
        let services_ready = self.services_ready();
        let sideagents = self.sideagents_row(id).cloned();
        let session = &self.sessions[id];
        let state = &session.side_chat;
        let chat = &state.chat;
        let overrides = self.current_side_overrides(id);
        let selected_agent = overrides.agent_id.clone();
        let selected_name = selected_agent
            .as_deref()
            .map(|agent_id| side_agent_label(agent_id, sideagents.as_ref()));
        let own_agent_id =
            (!session.live.agent_id.trim().is_empty()).then_some(session.live.agent_id.as_str());
        let effective_agent_id = selected_agent.as_deref().or(own_agent_id);
        let is_own_agent = selected_agent.is_none() && chat.route != Route::None;
        let model_choices = self.side_model_choices_for(session, effective_agent_id, is_own_agent);
        let effort_choices = side_effort_choices_for(session, effective_agent_id, is_own_agent, t);
        let (fast_supported, inherited_fast) = resolve_side_fast_info(
            session,
            effective_agent_id,
            overrides.model.as_deref(),
            is_own_agent,
        );
        let needs_agent_pick = live_mode
            && !session.messages.is_empty()
            && self.host.is_some()
            && chat.route == Route::None
            && selected_agent.is_none();
        let answering = chat.entries.iter().any(|e| e.status == Status::Answering);
        let live_ready = self.live.is_some() && session.live.current() && !session.is_draft();
        let unavailable = if !live_ready && session.messages.is_empty() {
            Some(t.tr(
                "Send a message in the main conversation first.",
                "请先在主会话发送一条消息。",
            ))
        } else if self.host.is_none() || (chat.route == Route::None && !live_mode) {
            Some(t.tr(
                "Side chat is unavailable for this session.",
                "此会话暂不支持侧聊。",
            ))
        } else {
            None
        };
        let can_ask = unavailable.is_none() && !needs_agent_pick && !state.pending();
        let enabled = unavailable.is_none()
            && !state.pending()
            && (chat.route != Route::None
                || selected_agent.is_some()
                || !chat.entries.is_empty()
                || !chat.queue.is_empty()
                || state.can_undo);
        let side = self
            .channels
            .side_sessions
            .get_mut(&id)
            .expect("side input initialized");
        let placeholder = if answering {
            t.tr("Queue a follow-up…", "排队一条追问…")
        } else if chat.entries.is_empty() {
            t.tr("Ask a question…", "问一句…")
        } else {
            t.tr("Ask a follow-up…", "追问…")
        };
        if side.input.read(cx).presentation().placeholder().as_ref() != placeholder {
            side.input.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx)
            });
        }
        let scroll = side.live.scroll.clone();
        let tail = chat
            .entries
            .last()
            .map(|e| (e.id.clone(), e.answer.len(), e.steers.len(), e.status));
        if tail != side.live.tail {
            let added = tail.as_ref().map(|e| &e.0) != side.live.tail.as_ref().map(|e| &e.0);
            if added || scroll.max_offset().y + scroll.offset().y < px(80.) {
                scroll.scroll_to_bottom();
            }
            side.live.tail = tail;
        }
        let mut body = col()
            .id(("side-history", id))
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(16.))
            .pt(px(4.))
            .pb(px(16.))
            .overflow_y_scroll()
            .track_scroll(&scroll);
        if chat.entries.is_empty() {
            if needs_agent_pick {
                body = body.child(pick_agent_empty(
                    id,
                    session.agent,
                    sideagents.as_ref(),
                    services_ready,
                    t,
                    cx,
                ));
            } else {
                let empty_mark = selected_agent
                    .as_deref()
                    .map(live::mark)
                    .unwrap_or(session.agent);
                let empty_route = if selected_agent.is_some() {
                    Route::Hidden
                } else {
                    chat.route
                };
                let mut blank = empty(empty_mark, empty_route, unavailable, t);
                let input = side.input.read(cx);
                if can_ask
                    && can_suggest(
                        chat,
                        &side.live,
                        input.text(),
                        side.quote.is_some(),
                        input.is_composing(),
                    )
                {
                    blank = blank.child(suggestions(id, t, cx));
                }
                body = body.child(blank);
            }
        } else {
            let mut history = col().w_full().flex_none().mt_auto().gap(px(20.));
            if chat.omitted > 0 {
                let count = chat.omitted;
                history = history.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("有 {count} 条更早的侧聊未显示")
                        } else {
                            format!("{count} earlier entries omitted")
                        }),
                );
            }
            for (index, entry) in chat.entries.iter().enumerate() {
                history = history.child(entry_row(
                    id,
                    index,
                    entry,
                    &mut side.live.attachments,
                    sideagents.as_ref(),
                    enabled,
                    answering,
                    t,
                    cx,
                ));
            }
            body = body.child(history);
        }

        let latest = latest_answer(&session.messages);
        let can_quote = latest.is_some() && latest != side.quote;
        let can_clear = enabled && (!chat.entries.is_empty() || !chat.queue.is_empty());
        let note = if let Some(reason) = unavailable {
            reason.to_owned()
        } else if let Some(name) = selected_name.as_deref() {
            if t.zh {
                format!("由 {name} 回答 · 临时会话")
            } else {
                format!("Answered by {name} · temporary session")
            }
        } else if needs_agent_pick {
            t.tr("Choose an agent for side chat", "选择用于侧聊的智能体")
                .to_owned()
        } else {
            route_note(chat.route, t).to_owned()
        };
        let note_tip = note.clone();
        let mut header = row()
            .w_full()
            .h(px(32.))
            .flex_none()
            .pl(px(12.))
            .pr(px(6.))
            .gap(px(2.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .id("side-note")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .child(note)
                    .tooltip(move |window, cx| Tooltip::new(note_tip.clone()).build(window, cx)),
            )
            .child(
                test_target(row(), "side-quote").child(
                    context_tool_button(
                        "side-quote-latest",
                        "QuoteDownIcon",
                        t.tr("Quote the latest reply", "引用主会话最近的回答"),
                        !can_quote,
                        t,
                    )
                    .when(can_quote, |button| {
                        button.on_click(cx.listener(move |this, _, window, cx| {
                            if this.active == id
                                && let Some(side) = this.channels.side_sessions.get_mut(&id)
                            {
                                side.quote = latest.clone();
                                side.live.edited();
                                side.input.update(cx, |state, cx| state.focus(window, cx));
                                cx.notify();
                            }
                        }))
                    }),
                ),
            );
        if !chat.entries.is_empty() {
            header = header.child(
                context_tool_button(
                    "side-export",
                    "Download04Icon",
                    t.tr("Export visible side chat…", "导出已显示的侧聊…"),
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.export_side_chat(id, cx))),
            );
        }
        if state.can_undo {
            header = header.child(
                action(
                    "side-undo",
                    "Undo02Icon",
                    t.tr("Undo clear", "撤销清空"),
                    enabled,
                    width >= 350.,
                    t,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if this.can_use_side(id) {
                            this.send_side(id, Command::Clear { undo: true }, cx);
                        }
                    }))
                }),
            );
        }
        header = header.child(
            test_target(row(), "side-clear").child(
                context_tool_button(
                    "side-clear",
                    "Delete02Icon",
                    t.tr("Clear side chat", "清空侧聊"),
                    !can_clear,
                    t,
                )
                .when(can_clear, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        if this.can_use_side(id) {
                            this.send_side(id, Command::Clear { undo: false }, cx);
                        }
                    }))
                }),
            ),
        );
        let mut foot = col()
            .w_full()
            .flex_none()
            .gap(px(8.))
            .px(px(12.))
            .pb(px(12.));
        let steering_entry = sideagents
            .as_ref()
            .and_then(|row| row.steering.as_ref().map(|(_, entry)| entry.as_str()));
        let steer_error = sideagents
            .as_ref()
            .and_then(|row| row.steer_error.as_deref());
        if !chat.queue.is_empty() {
            let can_edit = side.live.can_edit_queue();
            foot = foot.child(queue(
                id,
                &chat.queue,
                &mut side.live.attachments,
                enabled,
                can_edit,
                live_mode,
                chat.can_steer,
                answering,
                steering_entry,
                steer_error,
                sideagents.as_ref(),
                height,
                t,
                cx,
            ));
        }
        if let Some(restored) = side.live.restored.as_ref() {
            foot = foot.child(restore_card(id, restored, t, cx));
        }
        let own_model = session
            .host_info
            .model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| t.tr("Follow session", "跟随会话").to_owned());
        let effective_model_label = overrides
            .model
            .as_deref()
            .map(|m| side_model_display_label(m, &model_choices, Some(&own_model)))
            .unwrap_or_else(|| own_model.clone());
        let inherited_effort = session
            .host_info
            .effort
            .clone()
            .filter(|s| !s.trim().is_empty());
        let effective_effort_label = overrides
            .effort
            .as_deref()
            .map(|e| effort_display_label(e, t))
            .or_else(|| {
                is_own_agent
                    .then(|| {
                        inherited_effort
                            .as_deref()
                            .map(|e| effort_display_label(e, t))
                    })
                    .flatten()
            });
        let can_pick_model = live_mode || !model_choices.is_empty();
        let picker_open = if live_mode {
            sideagents.as_ref().is_some_and(|row| row.picker_open)
        } else {
            side.live.model_picker_open && can_pick_model
        };
        let effort_picker_open = side.live.effort_picker_open && !effort_choices.is_empty();
        if picker_open {
            foot = foot.child(agent_picker_card(
                id,
                chat.route,
                live_mode,
                session.agent,
                own_model,
                &model_choices,
                &overrides,
                sideagents.as_ref(),
                services_ready,
                height,
                t,
                cx,
            ));
        } else if effort_picker_open {
            foot = foot.child(effort_picker_card(
                id,
                inherited_effort.as_deref(),
                overrides.effort.as_deref(),
                &effort_choices,
                height,
                t,
                cx,
            ));
        }
        foot = foot.child(composer(
            id,
            side,
            width,
            height,
            session.agent,
            effective_model_label,
            effective_effort_label,
            !effort_choices.is_empty(),
            fast_supported,
            inherited_fast,
            &overrides,
            chat.route,
            can_pick_model,
            selected_name.as_deref(),
            picker_open,
            effort_picker_open,
            can_ask,
            answering,
            chat.can_steer,
            state.pending(),
            t,
            cx,
        ));
        let key = if self.settings.send_with_enter {
            "Enter"
        } else if cfg!(target_os = "macos") {
            "⌘↵"
        } else {
            "Ctrl+Enter"
        };
        let verb = if answering {
            t.tr("queues", "排队")
        } else {
            t.tr("asks", "问")
        };
        let hint = if height < 230. {
            None
        } else if let Some(reason) = unavailable {
            Some(reason.to_owned())
        } else if needs_agent_pick {
            Some(
                t.tr(
                    "Pick an agent above to ask a side question.",
                    "请先在上方选择一个智能体再提问。",
                )
                .to_owned(),
            )
        } else {
            Some(format!(
                "{key} {verb} · {}",
                t.tr("Esc back to the conversation", "Esc 回到对话")
            ))
        };
        if let Some(hint) = hint {
            let shortcut = self.settings.shortcuts.label("sideChat");
            foot = foot.child(
                row()
                    .gap(px(8.))
                    .w_full()
                    .px(px(4.))
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .text_color(t.c("text-tertiary"))
                    .child(div().min_w_0().flex_1().truncate().child(hint))
                    .when(width > 308., |d| {
                        d.child(
                            div()
                                .flex_none()
                                .child(format!("{shortcut} {}", t.tr("hides", "收起"))),
                        )
                    }),
            );
        }
        let footer = if height < 340. {
            col()
                .id(("side-footer-scroll", id))
                .w_full()
                .flex_none()
                .max_h(px((height - 64.).max(90.)))
                .overflow_y_scroll()
                .child(foot)
                .into_any_element()
        } else {
            foot.into_any_element()
        };
        col()
            .id(("host-side-chat", id))
            .w(px(width))
            .h(px(height))
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(t.c("bg-app"))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.attach_side_paths(id, paths.paths().to_vec(), cx);
            }))
            .child(header)
            .child(body)
            .child(footer)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unchanged_submitted_draft_is_consumed() {
        let matches = |submitted, current, quote| {
            can_clear_draft(submitted, current, quote, "  question\n", Some("original"))
        };
        assert!(matches(true, "  question\n", Some("original")));
        assert!(!matches(true, "question", Some("original")));
        assert!(!matches(true, "  question\nmore", Some("original")));
        assert!(!matches(true, "  question\n", None));
        assert!(!matches(true, "  question\n", Some("another quote")));
        let mut live = Live {
            submitted: true,
            ..Live::default()
        };
        live.edited();
        // Re-entering exactly the same text is still a new draft.
        assert!(!matches(live.submitted, "  question\n", Some("original")));
    }

    #[test]
    fn queue_edit_preserves_both_quotes_and_text_entered_during_the_request() {
        let queued = Queued {
            id: "item".into(),
            question: "What changed?".into(),
            quote: Some("first\nsecond".into()),
            images: Vec::new(),
            agent_id: None,
            model: None,
            effort: None,
            fast: None,
        };
        assert_eq!(
            restore_question(&queued, "", None),
            ("What changed?".into(), Some("first\nsecond".into()))
        );
        assert_eq!(
            restore_question(&queued, "  new question\n", Some("new quote")),
            (
                "> first\n> second\n\nWhat changed?\n  new question\n".into(),
                Some("new quote".into())
            )
        );
        assert_eq!(
            restore_question(&queued, "next", Some("first\nsecond")),
            ("What changed?\nnext".into(), Some("first\nsecond".into()))
        );
    }

    #[test]
    fn suggestions_only_fill_empty_side_chats_without_a_draft_or_composition() {
        let mut chat = sidechat::Chat::default();
        let live = Live::default();
        let empty = Rope::new();
        assert!(can_suggest(&chat, &live, &empty, false, false));
        for draft in ["draft", " ", "\n\t", "\u{3000}"] {
            assert!(!can_suggest(&chat, &live, &Rope::from(draft), false, false));
        }
        assert!(!can_suggest(&chat, &live, &empty, true, false));
        assert!(!can_suggest(&chat, &live, &empty, false, true));
        let item: Queued = serde_json::from_str(r#"{"id":"a","question":"queued"}"#).unwrap();
        chat.queue.push(item.clone());
        assert!(!can_suggest(&chat, &live, &empty, false, false));
        chat.queue.clear();
        let editing = Live {
            editing: Some(item),
            ..Default::default()
        };
        assert!(!can_suggest(&chat, &editing, &empty, false, false));
    }

    #[test]
    fn suggestions_place_the_caret_after_the_localized_question() {
        for zh in [false, true] {
            for prompt in suggested_questions(crate::channels::tests::test_theme(zh)) {
                assert!(prompt.ends_with(if zh { '？' } else { '?' }));
                assert_eq!(
                    suggestion_end(&Rope::from(prompt)),
                    Position::new(0, prompt.chars().count() as u32)
                );
            }
        }
    }

    #[test]
    fn side_question_text_checks_whitespace_across_chunks_and_counts_utf8_bytes() {
        let spaces = " \t\u{3000}\n".repeat(2048);
        let draft = Rope::from(spaces.as_str());
        assert!(draft.chunks().count() > 1);
        assert!(!has_question_text(&draft));
        let question = Rope::from(format!("{spaces}问🦊"));
        assert!(has_question_text(&question));
        assert_eq!(question.len(), spaces.len() + 7);
    }

    #[test]
    fn latest_quote_uses_the_last_nonempty_main_answer() {
        let messages = [
            Message::Assistant("Answer\n here".into()),
            Message::User("New question".into()),
            Message::Assistant(String::new()),
        ];
        assert_eq!(latest_answer(&messages).as_deref(), Some("Answer here"));
        assert_eq!(latest_answer(&messages[1..]), None);
    }

    #[test]
    fn elapsed_uses_tenths_for_short_answers() {
        assert_eq!(elapsed_label(0, true), "0.1 秒");
        assert_eq!(elapsed_label(1250, false), "1.3s");
        assert_eq!(elapsed_label(11550, false), "12s");
    }

    #[test]
    fn side_draft_detection_covers_text_quotes_and_pending_restores() {
        let mut live = Live {
            submitted: true,
            ..Live::default()
        };
        assert!(!side_draft_has_content("", None, &live));
        assert!(!side_draft_has_content(" \n\t ", Some("   "), &live));
        assert!(side_draft_has_content("question", None, &live));
        assert!(side_draft_has_content("", Some("quoted passage"), &live));

        let blank = Queued {
            id: "q0".into(),
            question: "  ".into(),
            quote: Some("\n".into()),
            images: Vec::new(),
            agent_id: None,
            model: None,
            effort: None,
            fast: None,
        };
        live.editing = Some(blank.clone());
        live.restored = Some(Restored::confirmed(blank));
        assert!(!side_draft_has_content("", None, &live));

        live.editing = Some(Queued {
            id: "q1".into(),
            question: "re-edit".into(),
            quote: None,
            images: Vec::new(),
            agent_id: None,
            model: None,
            effort: None,
            fast: None,
        });
        live.restored = None;
        assert!(side_draft_has_content("", None, &live));

        live.editing = None;
        live.restored = Some(Restored::confirmed(Queued {
            id: "q2".into(),
            question: " ".into(),
            quote: Some("kept quote".into()),
            images: Vec::new(),
            agent_id: None,
            model: None,
            effort: None,
            fast: None,
        }));
        assert!(side_draft_has_content("", None, &live));
    }

    #[test]
    fn detached_unqueue_promotes_editing_to_restored_and_reconciles_on_resync() {
        let mut state = sidechat::State::default();
        state.chat.route = Route::Fork;
        let item = Queued {
            id: "q-1".into(),
            question: "Keep my edit".into(),
            quote: Some("context".into()),
            images: Vec::new(),
            agent_id: None,
            model: None,
            effort: None,
            fast: None,
        };
        state.chat.queue.push(item.clone());
        state.begin_for_test_unqueue("q-1");

        let mut live = Live {
            editing: Some(item.clone()),
            ..Live::default()
        };
        assert!(!live.can_edit_queue());
        // Still pending: reconcile leaves editing intact.
        assert!(!live.reconcile(&mut state, true));
        assert_eq!(live.editing.as_ref().map(|q| q.id.as_str()), Some("q-1"));
        assert!(live.restored.is_none());

        // Switching away detaches side_chat and drops old-epoch acks.
        state.detached();
        assert!(live.reconcile(&mut state, false));
        assert!(live.editing.is_none());
        assert_eq!(
            live.restored,
            Some(Restored::interrupted(item.clone(), Interrupted::Detached))
        );
        assert!(live.has_pending_draft());
        assert!(!live.can_edit_queue());

        // Re-synced snapshot without q-1 keeps the recovery entry available.
        state.chat.route = Route::Fork;
        assert!(!live.reconcile(&mut state, true));
        assert!(live.restored.is_some());

        // Re-synced snapshot proving q-1 is still queued clears the uncertain duplicate.
        state.chat.queue.push(item.clone());
        assert!(live.reconcile(&mut state, true));
        assert!(live.restored.is_none());
        assert!(live.can_edit_queue());

        // Confirmed restore (waiting on IME) is never auto-cleared on resync.
        live.restored = Some(Restored::confirmed(item));
        assert!(!live.reconcile(&mut state, true));
        assert!(live.restored.is_some());
    }

    #[test]
    fn disconnected_unqueue_promotes_editing_without_overwriting_existing_restored() {
        let mut state = sidechat::State::default();
        state.chat.route = Route::Codex;
        let item = Queued {
            id: "q-disc".into(),
            question: "Disconnected edit".into(),
            quote: None,
            images: Vec::new(),
            agent_id: None,
            model: None,
            effort: None,
            fast: None,
        };
        state.chat.queue.push(item.clone());
        state.begin_for_test_unqueue("q-disc");

        let mut live = Live {
            submitted: true,
            editing: Some(item.clone()),
            ..Live::default()
        };
        state.disconnected();
        assert!(live.reconcile(&mut state, false));
        assert!(!live.submitted);
        assert!(live.editing.is_none());
        assert_eq!(
            live.restored,
            Some(Restored::interrupted(
                item.clone(),
                Interrupted::Disconnected
            ))
        );

        // Existing restored draft is never overwritten by a stray editing entry.
        let newer = Queued {
            id: "q-other".into(),
            question: "Other".into(),
            quote: None,
            images: Vec::new(),
            agent_id: None,
            model: None,
            effort: None,
            fast: None,
        };
        live.editing = Some(newer);
        assert!(live.reconcile(&mut state, false));
        assert!(live.editing.is_none());
        assert_eq!(
            live.restored,
            Some(Restored::interrupted(item, Interrupted::Disconnected))
        );
    }

    #[test]
    fn side_override_helpers_normalize_effort_and_format_badges() {
        assert_eq!(canonical_effort_value("Extra high"), "xhigh");
        assert_eq!(canonical_effort_value("极高"), "xhigh");
        assert_eq!(canonical_effort_value("MAX"), "max");
        assert_eq!(canonical_effort_value("Medium"), "medium");
        assert_eq!(canonical_effort_value("关闭"), "none");

        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(effort_display_label("xhigh", en), "Extra high");
        assert_eq!(effort_display_label("xhigh", zh), "极高");

        assert_eq!(
            side_override_badges(
                Some("kettu:provider:p1:deepseek-reasoner"),
                Some("high"),
                Some(true),
                en
            ),
            vec!["deepseek-reasoner", "High", "Fast"]
        );
        assert_eq!(
            side_override_badges(None, None, Some(false), zh),
            Vec::<String>::new()
        );
    }
}
