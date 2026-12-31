//! Live message rewind and put-back state, service responses, inline confirmation card,
//! and composer tray UI for GPUI `--live` mode (`sessions.rewind`, `sessions.putBack`).
//!
//! Real message entry IDs and host session records stay inside Node (`preview/live-rewind.ts`).
//! Demo and `--test-host` modes never enter this module.
use std::collections::BTreeMap;

use gpui::{
    Context, Div, FontWeight, MouseButton, Role, SharedString, Stateful, Window, div, prelude::*,
    px,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Message, Page, Session, Workbench,
    host::{
        MAX_PROMPT_UNITS, draft_limit_notice,
        live::{self, Status as LiveStatus},
    },
    ui::{Theme, col, icon, row},
};

const NARROW_TRAY_WIDTH: f32 = 460.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RewindReason {
    Archived,
    Subagent,
    WorktreeUnavailable,
    OlderThread,
    AgentUnsupported,
    AuthRequired,
    SessionBusy,
    QueuePending,
    Interrupted,
    TargetUnavailable,
    NotEditable,
    NonTextContent,
    TextTooLong,
    // Local composer preconditions (never sent over the wire).
    #[serde(skip)]
    ComposerHasAttachments,
    #[serde(skip)]
    ComposerDraftTooLong,
    #[serde(skip)]
    SendingInProgress,
    #[serde(skip)]
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRewoundState {
    turns: usize,
}

struct RewoundApply<'a> {
    id: usize,
    session_key: &'a str,
    msg_ix: usize,
    captured_draft: String,
    payload: WireRewoundPayload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PutBackBlockedReason {
    NonTextDraft,
    DraftTooLong,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRewoundPayload {
    anchor: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    rewound_turns: usize,
    #[serde(default)]
    turns_authoritative: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePutBackPayload {
    #[serde(default)]
    draft_text: String,
    #[serde(default)]
    already_cleared: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum WireRewindResponse {
    #[serde(rename_all = "camelCase")]
    Status {
        rewound: Option<WireRewoundState>,
        #[serde(default)]
        can_put_back: bool,
        #[serde(default)]
        put_back_reason: Option<RewindReason>,
    },
    #[serde(rename_all = "camelCase")]
    Inspect {
        anchor: String,
        #[serde(default)]
        eligible: bool,
        #[serde(default)]
        reason: Option<RewindReason>,
        #[serde(default)]
        files_back: bool,
        #[serde(default)]
        already_rewound_turns: usize,
    },
    Rewound(WireRewoundPayload),
    #[serde(rename = "putBack")]
    PutBack(WirePutBackPayload),
    #[serde(rename = "putBackBlocked", rename_all = "camelCase")]
    PutBackBlocked {
        reason: PutBackBlockedReason,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SyncKey {
    history_revision: u64,
    message_count: usize,
    running: bool,
    waiting: bool,
    queued: bool,
    status: Option<LiveStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RewoundInfo {
    turns: usize,
    can_put_back: bool,
    put_back_reason: Option<RewindReason>,
    turns_authoritative: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingOp {
    Status {
        explicit: bool,
    },
    Inspect {
        msg_ix: usize,
        anchor: String,
    },
    Rewind {
        msg_ix: usize,
        anchor: String,
        captured_draft: String,
    },
    PutBack,
}

impl PendingOp {
    fn is_mutation(&self) -> bool {
        matches!(self, Self::Rewind { .. } | Self::PutBack)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingRequest {
    token: u32,
    op: PendingOp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum EditPhase {
    Inspecting,
    Confirm {
        files_back: bool,
        already_rewound_turns: usize,
        has_existing_draft: bool,
    },
    Rewinding,
    Ineligible {
        reason: RewindReason,
    },
    Failed {
        code: String,
        can_retry_inspect: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveEdit {
    msg_ix: usize,
    anchor: Option<String>,
    source: String,
    visible_turns: usize,
    phase: EditPhase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TrayAlert {
    Error { code: String, from_put_back: bool },
    Warning(String),
}

#[derive(Clone, Debug)]
struct RowState {
    session_key: String,
    last_sync_key: Option<SyncKey>,
    rewound: Option<RewoundInfo>,
    placed_draft: Option<String>,
    confirming_put_back: bool,
    pending: Option<PendingRequest>,
    active_edit: Option<ActiveEdit>,
    tray_alert: Option<TrayAlert>,
}

impl RowState {
    fn new(session_key: String) -> Self {
        Self {
            session_key,
            last_sync_key: None,
            rewound: None,
            placed_draft: None,
            confirming_put_back: false,
            pending: None,
            active_edit: None,
            tray_alert: None,
        }
    }

    fn is_mutating(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.op.is_mutation())
    }
}

#[derive(Default)]
pub(crate) struct State {
    rows: BTreeMap<usize, RowState>,
}

impl State {
    fn row_for(&self, id: usize, session_key: &str) -> Option<&RowState> {
        self.rows
            .get(&id)
            .filter(|row| row.session_key == session_key)
    }

    fn row_for_mut(&mut self, id: usize, session_key: &str) -> &mut RowState {
        let reset = self
            .rows
            .get(&id)
            .is_none_or(|row| row.session_key != session_key);
        if reset {
            self.rows.insert(id, RowState::new(session_key.to_owned()));
        }
        self.rows.get_mut(&id).expect("row inserted above")
    }

    fn is_mutating(&self, id: usize, session_key: &str) -> bool {
        self.row_for(id, session_key)
            .is_some_and(RowState::is_mutating)
    }

    fn can_confirm_put_back(&self, id: usize, session_key: &str, expected_turns: usize) -> bool {
        expected_turns > 0
            && !self.is_mutating(id, session_key)
            && self.row_for(id, session_key).is_some_and(|row| {
                row.rewound
                    .as_ref()
                    .is_some_and(|info| info.can_put_back && info.turns == expected_turns)
            })
    }

    fn take_matching_pending(
        &mut self,
        id: usize,
        token: u32,
        bound_session_key: Option<&str>,
    ) -> Option<PendingOp> {
        let session_key = bound_session_key?;
        let row = self.rows.get_mut(&id)?;
        if row.session_key != session_key {
            return None;
        }
        if row
            .pending
            .as_ref()
            .is_none_or(|pending| pending.token != token)
        {
            return None;
        }
        row.pending.take().map(|pending| pending.op)
    }
}

pub(crate) struct MessagePanelContext<'a> {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub session_key: Option<&'a str>,
    pub anchor: Option<&'a str>,
    pub source: &'a str,
    pub width: f32,
    pub focused: bool,
    pub ready: bool,
    pub t: Theme,
}

fn is_valid_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn sync_key_for(session: &Session) -> SyncKey {
    SyncKey {
        history_revision: session.history_revision,
        message_count: session.messages.len(),
        running: session.running,
        waiting: session.waiting,
        queued: session.queue.has_messages(),
        status: session.host_info.status,
    }
}

#[derive(Clone, Copy, Debug)]
struct SessionOperability {
    archived: bool,
    available: bool,
    live_ready: bool,
    worktree_unavailable: bool,
    interrupted: bool,
    sending: bool,
    queued: bool,
    running: bool,
    waiting: bool,
    pending_permission: bool,
    status: Option<LiveStatus>,
}

fn status_block_reason(status: Option<LiveStatus>) -> Option<RewindReason> {
    match status {
        Some(LiveStatus::Starting | LiveStatus::Running | LiveStatus::AwaitingPermission) => {
            Some(RewindReason::SessionBusy)
        }
        Some(LiveStatus::AuthRequired) => Some(RewindReason::AuthRequired),
        // `Closed` is a normal detached/cold idle session (including immediately after
        // `sessions.rewind`), which the host revives on demand for edit and put-back.
        Some(LiveStatus::Ready | LiveStatus::Closed | LiveStatus::Failed) | None => None,
    }
}

fn operability_block(op: SessionOperability) -> Option<RewindReason> {
    if op.archived {
        return Some(RewindReason::Archived);
    }
    if !op.available || !op.live_ready {
        return Some(RewindReason::TargetUnavailable);
    }
    if op.worktree_unavailable {
        return Some(RewindReason::WorktreeUnavailable);
    }
    if op.interrupted {
        return Some(RewindReason::Interrupted);
    }
    if op.sending {
        return Some(RewindReason::SendingInProgress);
    }
    if op.queued {
        return Some(RewindReason::QueuePending);
    }
    if op.running || op.waiting || op.pending_permission {
        return Some(RewindReason::SessionBusy);
    }
    status_block_reason(op.status)
}

fn visible_turns_from(session: &Session, msg_ix: usize) -> usize {
    session
        .messages
        .get(msg_ix..)
        .map_or(0, |slice| {
            slice
                .iter()
                .filter(|msg| matches!(msg, Message::User(_)))
                .count()
        })
        .max(1)
}

fn session_worktree_unavailable(session: &Session) -> bool {
    session
        .worktree
        .as_ref()
        .is_some_and(|wt| wt.state == "gone" || wt.state == "removed")
}

fn copy_text_to_draft(text: &str, draft: &str) -> Option<String> {
    let already_there = draft == text
        || draft
            .strip_prefix(text)
            .is_some_and(|rest| rest.starts_with("\n\n"));
    let (first, gap, last) = if already_there {
        (draft, "", "")
    } else if draft.is_empty() {
        (text, "", "")
    } else {
        (text, "\n\n", draft)
    };
    let length = first.encode_utf16().count() + gap.len() + last.encode_utf16().count();
    (length <= MAX_PROMPT_UNITS).then(|| [first, gap, last].concat())
}

fn combine_rewound_draft(rewound_text: &str, current_draft: &str) -> Option<String> {
    if rewound_text.is_empty() {
        return (current_draft.encode_utf16().count() <= MAX_PROMPT_UNITS)
            .then(|| current_draft.to_owned());
    }
    if current_draft.trim().is_empty() {
        return (rewound_text.encode_utf16().count() <= MAX_PROMPT_UNITS)
            .then(|| rewound_text.to_owned());
    }
    copy_text_to_draft(rewound_text, current_draft)
}

fn draft_has_unsaved_edits(current_draft: &str, placed_draft: Option<&str>) -> bool {
    if current_draft.trim().is_empty() {
        return false;
    }
    match placed_draft {
        Some(placed) => current_draft != placed,
        None => true,
    }
}

fn reason_label(reason: RewindReason, t: Theme) -> &'static str {
    match reason {
        RewindReason::Archived => t.tr(
            "Archived sessions cannot be rewound.",
            "已归档会话无法回退历史。",
        ),
        RewindReason::Subagent => t.tr(
            "Subagent and child sessions do not support editing history.",
            "子代理或派生会话不支持历史回退编辑。",
        ),
        RewindReason::WorktreeUnavailable => t.tr(
            "This session’s worktree is no longer available.",
            "当前会话关联的工作树已不可用。",
        ),
        RewindReason::OlderThread => t.tr(
            "This older conversation format cannot be cut safely.",
            "该旧版对话格式不支持安全回退。",
        ),
        RewindReason::AgentUnsupported => t.tr(
            "This agent does not support rewinding conversation history.",
            "当前智能体不支持历史对话回退。",
        ),
        RewindReason::AuthRequired => t.tr(
            "Sign in using the agent’s CLI before rewinding or putting back.",
            "请先在智能体命令行中完成登录，再执行回退或放回。",
        ),
        RewindReason::SessionBusy => t.tr(
            "Wait until the active turn, permission prompt, or background work settles.",
            "请等待当前运行、审批请求或后台任务完成后再操作。",
        ),
        RewindReason::QueuePending => t.tr(
            "Clear pending queued prompts before rewinding history.",
            "请先处理队列中的待发送消息，再执行历史回退。",
        ),
        RewindReason::Interrupted => t.tr(
            "Resolve the interrupted-session banner before rewinding.",
            "请先处理会话中断恢复提示，再执行历史回退。",
        ),
        RewindReason::TargetUnavailable => t.tr(
            "This message cannot be matched to a settled history entry.",
            "无法定位该消息对应的稳定历史记录。",
        ),
        RewindReason::NotEditable => t.tr(
            "Only your own turn-starting messages can be rewound.",
            "仅支持从你自己发起回合的消息处回退。",
        ),
        RewindReason::NonTextContent => t.tr(
            "This message includes attachments, commands, or non-text items that cannot round-trip losslessly as plain text.",
            "该消息包含附件、命令或非纯文本内容，无法在纯文本输入框中无损恢复。",
        ),
        RewindReason::TextTooLong => t.tr(
            "This message exceeds the plain-text composer length limit.",
            "该消息超出纯文本输入框的长度限制。",
        ),
        RewindReason::ComposerHasAttachments => t.tr(
            "Remove or finish composer attachments and returned drafts before rewinding.",
            "请先清理或完成输入框中的附件与待恢复草稿，再执行历史回退。",
        ),
        RewindReason::ComposerDraftTooLong => draft_limit_notice(t),
        RewindReason::SendingInProgress => t.tr(
            "A message is currently being sent. Wait for it to settle first.",
            "正在发送消息，请等待完成后再操作。",
        ),
        RewindReason::Disconnected => t.tr(
            "Local services are disconnected. Reconnect before rewinding.",
            "本机服务已断开，请重新连接后再操作。",
        ),
    }
}

fn put_back_blocked_label(reason: PutBackBlockedReason, t: Theme) -> &'static str {
    match reason {
        PutBackBlockedReason::NonTextDraft => t.tr(
            "Put back was refused to avoid data loss: the saved draft contains attachments, commands, or non-text content. The session and draft stayed unchanged. Put back from a client that supports attachments, or send a new message to replace the stashed turns.",
            "为避免数据丢失，已拒绝放回：原暂存草稿包含附件、命令或非纯文本内容，原会话与草稿保持不变。请在支持附件的客户端放回原处，或继续发送新消息覆盖暂存回合。",
        ),
        PutBackBlockedReason::DraftTooLong => t.tr(
            "Put back was refused to avoid truncation: the saved draft exceeds the plain-text composer limit. The session and draft stayed unchanged. Put back from a client with a higher limit, or send a new message to replace the stashed turns.",
            "为避免内容截断，已拒绝放回：原暂存草稿超出纯文本输入框长度上限，原会话与草稿保持不变。请在支持更长草稿的客户端放回原处，或继续发送新消息覆盖暂存回合。",
        ),
    }
}

fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "Conversation state changed. Re-check status before retrying.",
            "会话状态已变化，请先回读最新状态后再试。",
        ),
        "operation_restricted" => t.tr(
            "This message or session cannot be rewound right now.",
            "当前消息或会话暂时无法执行回退操作。",
        ),
        "session_not_started" | "session_closed" => t.tr(
            "Session is not ready. Reopen it before continuing.",
            "会话尚未就绪，请重新打开后再操作。",
        ),
        "session_busy" => t.tr(
            "The session is busy or has queued work. Try again once idle.",
            "当前会话正忙或存在排队任务，请待空闲后重试。",
        ),
        "text_too_long" => draft_limit_notice(t),
        "disconnected" => t.tr(
            "Local services are disconnected. Reconnect before retrying.",
            "本机服务已断开，请重新连接后再试。",
        ),
        "invalid_response" => t.tr(
            "Received an unexpected rewind response. Re-check status to verify.",
            "收到异常的回退响应，请先回读状态以确认结果。",
        ),
        other => live::label(other, t),
    }
}

fn turns_summary(turns: usize, t: Theme) -> String {
    if t.zh {
        format!("已暂存 {turns} 轮对话")
    } else if turns == 1 {
        "Rewound 1 turn".to_owned()
    } else {
        format!("Rewound {turns} turns")
    }
}

fn confirm_body(visible_turns: usize, t: Theme) -> String {
    if t.zh {
        format!(
            "这条消息及后续共 {visible_turns} 轮对话将被暂存，消息会回到输入框。继续发送后会生效；发送前可随时“放回原处”。"
        )
    } else if visible_turns == 1 {
        "This message and its turn will be stashed and moved to the composer. Continuing to send makes the edit take effect; before sending you can Put back anytime.".to_owned()
    } else {
        format!(
            "This message and {visible_turns} turns from here will be stashed and moved to the composer. Continuing to send makes the edit take effect; before sending you can Put back anytime."
        )
    }
}

fn put_back_confirm_note(turns: usize, has_unsaved_edits: bool, t: Theme) -> String {
    if has_unsaved_edits {
        if t.zh {
            format!(
                "确认放回暂存的 {turns} 轮对话？当前输入框中编辑的内容会先存入草稿暂存箱，再恢复回退前的原草稿。"
            )
        } else {
            format!(
                "Put back {turns} stashed turn(s)? Your current composer edits will be saved to the draft stash before restoring the previous draft."
            )
        }
    } else if t.zh {
        format!("确认放回暂存的 {turns} 轮对话，并恢复回退前的原草稿？")
    } else {
        format!("Put back {turns} stashed turn(s) and restore your previous draft?")
    }
}

fn action_button(
    id: (&'static str, usize),
    glyph: Option<&'static str>,
    label: &'static str,
    primary: bool,
    enabled: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(26.))
        .px(px(9.))
        .gap(px(4.))
        .rounded(px(6.))
        .flex_shrink_0()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .border_1()
        .border_color(t.c(if primary {
            "primary-from"
        } else {
            "border-default"
        }))
        .bg(t.c(if primary {
            "primary-from"
        } else {
            "bg-surface"
        }))
        .text_color(t.c(if primary {
            "primary-foreground"
        } else {
            "text-primary"
        }))
        .when(enabled, |el| {
            el.role(Role::Button)
                .aria_label(label)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(|s| {
                    s.bg(t.c(if primary {
                        "primary-hover-from"
                    } else {
                        "bg-hover"
                    }))
                })
                .focus_visible(|s| s.border_color(t.c("focus")))
        })
        .when(!enabled, |el| el.opacity(0.48))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .when_some(glyph, |el, name| {
            el.child(icon(
                name,
                12.,
                t.c(if primary {
                    "primary-foreground"
                } else {
                    "thread-muted"
                }),
            ))
        })
        .child(label)
}

impl State {
    pub(crate) fn render_message_panel(
        &self,
        ctx: MessagePanelContext<'_>,
        cx: &mut Context<Workbench>,
    ) -> Option<Div> {
        let session_key = ctx.session_key?;
        let row_state = self.row_for(ctx.session_ix, session_key)?;
        let active = row_state.active_edit.as_ref()?;
        if active.msg_ix != ctx.msg_ix || active.source != ctx.source {
            return None;
        }
        if active.anchor.as_deref() != ctx.anchor {
            return None;
        }
        let t = ctx.t;
        let session_ix = ctx.session_ix;
        let msg_ix = ctx.msg_ix;
        let expected_key = session_key.to_owned();
        let copy_source: SharedString = active.source.clone().into();
        let panel_w = (ctx.width * 0.84).max(300.).min(ctx.width.max(0.));

        let mut card = col()
            .id(("rewind-msg-panel", ((session_ix << 20) ^ msg_ix)))
            .w(px(panel_w))
            .max_w_full()
            .min_w_0()
            .mt(px(4.))
            .px(px(12.))
            .py(px(10.))
            .gap(px(8.))
            .rounded(px(10.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-default"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        match &active.phase {
            EditPhase::Inspecting => {
                let close_key = expected_key;
                card = card
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(icon("ArrowTurnBackwardIcon", 13.5, t.c("thread-muted")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("thread-ink"))
                                    .child(t.tr("Checking message…", "正在核验消息…")),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .text_color(t.c("composer-muted"))
                            .child(t.tr(
                                "Verifying that history and your current draft can be restored losslessly.",
                                "正在确认该消息与当前草稿可无损回退及放回原处。",
                            )),
                    )
                    .child(row().w_full().justify_end().flex_wrap().gap(px(6.)).child(
                        action_button(
                            ("rewind-cancel", msg_ix),
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            ctx.focused,
                            t,
                        )
                        .when(ctx.focused, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_live_rewind_panel(session_ix, &close_key, cx);
                            }))
                        }),
                    ));
            }
            EditPhase::Confirm {
                files_back,
                already_rewound_turns,
                has_existing_draft,
            } => {
                let close_key = expected_key.clone();
                let confirm_key = expected_key;
                let anchor = active.anchor.clone();
                let interactive = ctx.focused && ctx.ready && !row_state.is_mutating();
                let mut notes = col()
                    .min_w_0()
                    .gap(px(4.))
                    .text_size(px(11.5))
                    .line_height(px(16.5))
                    .text_color(t.c("composer-muted"))
                    .child(div().min_w_0().child(confirm_body(active.visible_turns, t)))
                    .child(div().min_w_0().child(if *files_back {
                        t.tr(
                            "Files changed by the agent after this message will also revert until Put back.",
                            "此后由智能体改动的文件也会暂退，放回原处后可恢复。",
                        )
                    } else {
                        t.tr(
                            "Files already changed on disk remain unchanged.",
                            "磁盘上已改动的文件保持原样。",
                        )
                    }));
                if *has_existing_draft {
                    notes = notes.child(div().min_w_0().child(t.tr(
                        "Your current plain-text draft stays below the message and is saved for Put back.",
                        "当前输入框草稿会保留在消息下方，并在放回原处时恢复。",
                    )));
                }
                if *already_rewound_turns > 0 {
                    let existing = *already_rewound_turns;
                    notes = notes.child(div().min_w_0().child(if t.zh {
                        format!("此前已暂存的 {existing} 轮对话会一并保留在放回原处中。")
                    } else {
                        format!(
                            "{existing} previously stashed turn(s) remain included in Put back."
                        )
                    }));
                }
                if !ctx.ready {
                    notes = notes.child(div().min_w_0().text_color(t.c("danger")).child(t.tr(
                        "Local services are disconnected. Reconnect before confirming.",
                        "本机服务已断开，请重新连接后再确认。",
                    )));
                }
                card = card
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(icon("ArrowTurnBackwardIcon", 13.5, t.c("tone-amber")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("thread-ink"))
                                    .child(t.tr("Edit from here?", "从这里重新编辑？")),
                            ),
                    )
                    .child(notes)
                    .child(
                        row()
                            .w_full()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                action_button(
                                    ("rewind-cancel", msg_ix),
                                    None,
                                    t.tr("Cancel", "取消"),
                                    false,
                                    ctx.focused,
                                    t,
                                )
                                .when(ctx.focused, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close_live_rewind_panel(session_ix, &close_key, cx);
                                    }))
                                }),
                            )
                            .child(
                                action_button(
                                    ("rewind-copy-only", msg_ix),
                                    Some("Copy01Icon"),
                                    t.tr("Copy to composer", "仅复制到输入框"),
                                    false,
                                    ctx.focused,
                                    t,
                                )
                                .when(ctx.focused, |el| {
                                    el.on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.copy_live_message_to_composer(
                                            session_ix,
                                            copy_source.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                }),
                            )
                            .when_some(anchor, |el, anchor| {
                                el.child(
                                    action_button(
                                        ("rewind-confirm", msg_ix),
                                        Some("ArrowTurnBackwardIcon"),
                                        t.tr("Confirm edit", "确认重新编辑"),
                                        true,
                                        interactive,
                                        t,
                                    )
                                    .when(interactive, |btn| {
                                        btn.on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.confirm_live_rewind(
                                                session_ix,
                                                msg_ix,
                                                confirm_key.clone(),
                                                anchor.clone(),
                                                cx,
                                            );
                                        }))
                                    }),
                                )
                            }),
                    );
            }
            EditPhase::Rewinding => {
                card = card
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(icon("ArrowTurnBackwardIcon", 13.5, t.c("tone-amber")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("thread-ink"))
                                    .child(t.tr("Stashing turns…", "正在暂存后续回合…")),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .text_color(t.c("composer-muted"))
                            .child(t.tr(
                                "Waiting for host confirmation. Your composer draft is preserved.",
                                "正在等待本机服务确认，当前输入框草稿保持不变。",
                            )),
                    );
            }
            EditPhase::Ineligible { reason } => {
                let close_key = expected_key;
                card = card
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(icon("AlertCircleIcon", 13.5, t.c("tone-amber")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("thread-ink"))
                                    .child(t.tr(
                                        "Cannot edit history from here",
                                        "此处暂不支持回退历史编辑",
                                    )),
                            ),
                    )
                    .child(
                        col()
                            .min_w_0()
                            .gap(px(3.))
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .text_color(t.c("composer-muted"))
                            .child(div().min_w_0().child(reason_label(*reason, t)))
                            .child(div().min_w_0().child(t.tr(
                                "You can copy the text to the composer without changing conversation history.",
                                "你仍可将内容复制到输入框，原对话历史保持不变。",
                            ))),
                    )
                    .child(
                        row()
                            .w_full()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                action_button(
                                    ("rewind-close", msg_ix),
                                    None,
                                    t.tr("Close", "关闭"),
                                    false,
                                    ctx.focused,
                                    t,
                                )
                                .when(ctx.focused, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close_live_rewind_panel(session_ix, &close_key, cx);
                                    }))
                                }),
                            )
                            .child(
                                action_button(
                                    ("rewind-fallback-copy", msg_ix),
                                    Some("Copy01Icon"),
                                    t.tr("Copy to composer", "复制到输入框"),
                                    true,
                                    ctx.focused,
                                    t,
                                )
                                .when(ctx.focused, |el| {
                                    el.on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.copy_live_message_to_composer(
                                            session_ix,
                                            copy_source.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                }),
                            ),
                    );
            }
            EditPhase::Failed {
                code,
                can_retry_inspect,
            } => {
                let close_key = expected_key.clone();
                let sync_key = expected_key;
                let retry_source = copy_source.clone();
                let can_retry = *can_retry_inspect && ctx.focused && ctx.ready;
                card = card
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(icon("AlertCircleIcon", 13.5, t.c("danger")))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("thread-ink"))
                                    .child(t.tr("Edit from here failed", "历史回退失败")),
                            ),
                    )
                    .child(
                        col()
                            .min_w_0()
                            .gap(px(3.))
                            .text_size(px(11.5))
                            .line_height(px(16.5))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_color(t.c("danger"))
                                    .child(error_label(code, t)),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .text_color(t.c("composer-muted"))
                                    .child(t.tr(
                                        "Your composer draft was kept unchanged. Re-check status or copy to the composer instead.",
                                        "当前输入框草稿已保留。可先回读会话状态，或仅复制到输入框。",
                                    )),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                action_button(
                                    ("rewind-close", msg_ix),
                                    None,
                                    t.tr("Close", "关闭"),
                                    false,
                                    ctx.focused,
                                    t,
                                )
                                .when(ctx.focused, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close_live_rewind_panel(session_ix, &close_key, cx);
                                    }))
                                }),
                            )
                            .child(
                                action_button(
                                    ("rewind-recheck", msg_ix),
                                    Some("RefreshIcon"),
                                    t.tr("Check status", "回读状态"),
                                    false,
                                    ctx.focused && ctx.ready,
                                    t,
                                )
                                .when(ctx.focused && ctx.ready, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.request_rewind_status(session_ix, &sync_key, true, cx);
                                    }))
                                }),
                            )
                            .when(can_retry, |el| {
                                el.child(
                                    action_button(
                                        ("rewind-retry", msg_ix),
                                        Some("RefreshIcon"),
                                        t.tr("Retry", "重试"),
                                        false,
                                        true,
                                        t,
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.begin_live_rewind(
                                            session_ix,
                                            msg_ix,
                                            retry_source.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                                )
                            })
                            .child(
                                action_button(
                                    ("rewind-failed-copy", msg_ix),
                                    Some("Copy01Icon"),
                                    t.tr("Copy to composer", "复制到输入框"),
                                    false,
                                    ctx.focused,
                                    t,
                                )
                                .when(ctx.focused, |el| {
                                    el.on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.copy_live_message_to_composer(
                                            session_ix,
                                            copy_source.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                }),
                            ),
                    );
            }
        }

        Some(col().w_full().min_w_0().items_end().child(card))
    }
}

impl Workbench {
    fn remeasure_rewind_row(&mut self, session_ix: usize, msg_ix: usize) {
        if let Some(session) = self.sessions.get_mut(session_ix)
            && msg_ix < session.messages.len()
        {
            session.list.remeasure_items(msg_ix..msg_ix + 1);
        }
    }

    fn current_row_draft(&self, id: usize, cx: &Context<Self>) -> String {
        if self.active == id {
            self.composer.value(cx)
        } else {
            self.sessions
                .get(id)
                .map(|session| session.draft.clone())
                .unwrap_or_default()
        }
    }

    fn write_row_draft(
        &mut self,
        id: usize,
        text: String,
        focus_if_active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active == id {
            self.composer.set_value(text, window, cx);
            if focus_if_active && self.page == Page::Chat && self.overlay.is_none() {
                self.composer.focus(window, cx);
            }
        } else if let Some(session) = self.sessions.get_mut(id) {
            session.draft = text;
        }
    }

    fn local_rewind_block(&self, id: usize, cx: &Context<Self>) -> Option<RewindReason> {
        let session = self.sessions.get(id)?;
        let op = SessionOperability {
            archived: session.archived,
            available: session.session_available(),
            live_ready: session.live.current()
                && !session.live.changing()
                && session.live.session_key().is_some(),
            worktree_unavailable: session_worktree_unavailable(session),
            interrupted: session.host_info.interruption.is_some(),
            sending: self.host.as_ref().is_some_and(|host| host.sending(id)),
            queued: session.queue.has_messages(),
            running: session.running,
            waiting: session.waiting,
            pending_permission: session.messages.iter().any(Message::pending),
            status: session.host_info.status,
        };
        if let Some(reason) = operability_block(op) {
            return Some(reason);
        }
        if self.composer.has_session_draft(self.active, id) {
            return Some(RewindReason::ComposerHasAttachments);
        }
        if self.current_row_draft(id, cx).encode_utf16().count() > MAX_PROMPT_UNITS {
            return Some(RewindReason::ComposerDraftTooLong);
        }
        None
    }

    fn request_rewind_status(
        &mut self,
        id: usize,
        expected_session_key: &str,
        explicit: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            if explicit
                && let Some(row_state) = self
                    .live_rewind
                    .rows
                    .get_mut(&id)
                    .filter(|row| row.session_key == expected_session_key)
            {
                row_state.tray_alert = Some(TrayAlert::Error {
                    code: "disconnected".to_owned(),
                    from_put_back: false,
                });
                cx.notify();
            }
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if session.live.session_key() != Some(expected_session_key)
            || !session.session_available()
            || !session.live.current()
            || session.live.changing()
        {
            return;
        }
        if self.live_rewind.is_mutating(id, expected_session_key) {
            return;
        }
        let sync_key = sync_key_for(session);
        let Some(token) = self.send_service("rewind", id, json!({ "action": "status" }), cx) else {
            if explicit {
                let row_state = self.live_rewind.row_for_mut(id, expected_session_key);
                row_state.last_sync_key = Some(sync_key);
                row_state.tray_alert = Some(TrayAlert::Error {
                    code: "disconnected".to_owned(),
                    from_put_back: false,
                });
                cx.notify();
            }
            return;
        };
        let row_state = self.live_rewind.row_for_mut(id, expected_session_key);
        row_state.last_sync_key = Some(sync_key);
        row_state.pending = Some(PendingRequest {
            token,
            op: PendingOp::Status { explicit },
        });
        if explicit {
            row_state.tray_alert = None;
            cx.notify();
        }
    }

    fn close_live_rewind_panel(
        &mut self,
        session_ix: usize,
        expected_session_key: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(row_state) = self
            .live_rewind
            .rows
            .get_mut(&session_ix)
            .filter(|row| row.session_key == expected_session_key)
        else {
            return;
        };
        if row_state.is_mutating() {
            return;
        }
        let old_msg = row_state.active_edit.take().map(|edit| edit.msg_ix);
        if matches!(
            row_state.pending,
            Some(PendingRequest {
                op: PendingOp::Inspect { .. },
                ..
            })
        ) {
            row_state.pending = None;
        }
        if let Some(msg_ix) = old_msg {
            self.remeasure_rewind_row(session_ix, msg_ix);
        }
        cx.notify();
    }

    pub(crate) fn copy_live_message_to_composer(
        &mut self,
        session_ix: usize,
        source: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.composer.is_composing(cx) {
            self.notice(t.tr("Finish composing first.", "请先完成输入法组字。"), cx);
            return;
        }
        let current = self.current_row_draft(session_ix, cx);
        let Some(draft) = copy_text_to_draft(&source, &current) else {
            self.notice(draft_limit_notice(t), cx);
            return;
        };
        if let Some(key) = self
            .sessions
            .get(session_ix)
            .and_then(|session| session.live.session_key())
            .map(str::to_owned)
        {
            self.close_live_rewind_panel(session_ix, &key, cx);
        }
        self.write_row_draft(session_ix, draft, true, window, cx);
        self.notice(
            t.tr(
                "Copied to the composer. The original conversation is unchanged.",
                "已复制到输入框，原对话保持不变。",
            ),
            cx,
        );
        cx.notify();
    }

    pub(crate) fn begin_live_rewind(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        source: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self.page != Page::Chat
            || self.overlay.is_some()
            || (session_ix != self.active && !self.split.contains(session_ix))
        {
            return;
        }
        let t = self.theme;
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        let Some(session_key) = session.live.session_key().map(str::to_owned) else {
            self.copy_live_message_to_composer(session_ix, source, window, cx);
            return;
        };
        if self.live_rewind.is_mutating(session_ix, &session_key) {
            self.notice(
                t.tr(
                    "Wait for the current rewind operation to finish.",
                    "请等待当前历史回退操作完成。",
                ),
                cx,
            );
            return;
        }

        let visible_turns = visible_turns_from(session, msg_ix);
        let anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix))
            .filter(|anchor| is_valid_hex64(anchor))
            .map(str::to_owned);

        let previous_msg = self
            .live_rewind
            .row_for(session_ix, &session_key)
            .and_then(|row| row.active_edit.as_ref())
            .map(|edit| edit.msg_ix);

        if let Some(reason) = self.local_rewind_block(session_ix, cx) {
            let row_state = self.live_rewind.row_for_mut(session_ix, &session_key);
            row_state.active_edit = Some(ActiveEdit {
                msg_ix,
                anchor,
                source: source.to_string(),
                visible_turns,
                phase: EditPhase::Ineligible { reason },
            });
            if let Some(prev) = previous_msg
                && prev != msg_ix
            {
                self.remeasure_rewind_row(session_ix, prev);
            }
            self.remeasure_rewind_row(session_ix, msg_ix);
            self.sessions[session_ix].reveal(msg_ix);
            cx.notify();
            return;
        }

        let Some(valid_anchor) = anchor else {
            let row_state = self.live_rewind.row_for_mut(session_ix, &session_key);
            row_state.active_edit = Some(ActiveEdit {
                msg_ix,
                anchor: None,
                source: source.to_string(),
                visible_turns,
                phase: EditPhase::Ineligible {
                    reason: RewindReason::TargetUnavailable,
                },
            });
            if let Some(prev) = previous_msg
                && prev != msg_ix
            {
                self.remeasure_rewind_row(session_ix, prev);
            }
            self.remeasure_rewind_row(session_ix, msg_ix);
            self.sessions[session_ix].reveal(msg_ix);
            cx.notify();
            return;
        };

        if !self.services_ready() {
            let row_state = self.live_rewind.row_for_mut(session_ix, &session_key);
            row_state.active_edit = Some(ActiveEdit {
                msg_ix,
                anchor: Some(valid_anchor),
                source: source.to_string(),
                visible_turns,
                phase: EditPhase::Ineligible {
                    reason: RewindReason::Disconnected,
                },
            });
            if let Some(prev) = previous_msg
                && prev != msg_ix
            {
                self.remeasure_rewind_row(session_ix, prev);
            }
            self.remeasure_rewind_row(session_ix, msg_ix);
            self.sessions[session_ix].reveal(msg_ix);
            cx.notify();
            return;
        }

        let payload = json!({
            "action": "inspect",
            "anchor": valid_anchor,
        });
        let Some(token) = self.send_service("rewind", session_ix, payload, cx) else {
            let row_state = self.live_rewind.row_for_mut(session_ix, &session_key);
            row_state.active_edit = Some(ActiveEdit {
                msg_ix,
                anchor: Some(valid_anchor),
                source: source.to_string(),
                visible_turns,
                phase: EditPhase::Failed {
                    code: "disconnected".to_owned(),
                    can_retry_inspect: true,
                },
            });
            if let Some(prev) = previous_msg
                && prev != msg_ix
            {
                self.remeasure_rewind_row(session_ix, prev);
            }
            self.remeasure_rewind_row(session_ix, msg_ix);
            self.sessions[session_ix].reveal(msg_ix);
            cx.notify();
            return;
        };

        let row_state = self.live_rewind.row_for_mut(session_ix, &session_key);
        row_state.pending = Some(PendingRequest {
            token,
            op: PendingOp::Inspect {
                msg_ix,
                anchor: valid_anchor.clone(),
            },
        });
        row_state.active_edit = Some(ActiveEdit {
            msg_ix,
            anchor: Some(valid_anchor),
            source: source.to_string(),
            visible_turns,
            phase: EditPhase::Inspecting,
        });
        if let Some(prev) = previous_msg
            && prev != msg_ix
        {
            self.remeasure_rewind_row(session_ix, prev);
        }
        self.remeasure_rewind_row(session_ix, msg_ix);
        self.sessions[session_ix].reveal(msg_ix);
        cx.notify();
    }

    fn confirm_live_rewind(
        &mut self,
        session_ix: usize,
        msg_ix: usize,
        expected_session_key: String,
        anchor: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || self.page != Page::Chat || self.overlay.is_some() {
            return;
        }
        let t = self.theme;
        if self.active == session_ix && self.composer.is_composing(cx) {
            self.notice(t.tr("Finish composing first.", "请先完成输入法组字。"), cx);
            return;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return;
        };
        if session.live.session_key() != Some(expected_session_key.as_str()) {
            return;
        }
        if self
            .live_rewind
            .is_mutating(session_ix, &expected_session_key)
        {
            return;
        }
        if let Some(reason) = self.local_rewind_block(session_ix, cx) {
            let remeasure = self
                .live_rewind
                .rows
                .get_mut(&session_ix)
                .filter(|row| row.session_key == expected_session_key)
                .and_then(|row_state| {
                    let active = row_state.active_edit.as_mut()?;
                    active.phase = EditPhase::Ineligible { reason };
                    Some(active.msg_ix)
                });
            if let Some(target_ix) = remeasure {
                self.remeasure_rewind_row(session_ix, target_ix);
            }
            cx.notify();
            return;
        }
        if self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix))
            != Some(anchor.as_str())
        {
            let remeasure = self
                .live_rewind
                .rows
                .get_mut(&session_ix)
                .filter(|row| row.session_key == expected_session_key)
                .and_then(|row_state| {
                    let active = row_state.active_edit.as_mut()?;
                    active.phase = EditPhase::Failed {
                        code: "conflict".to_owned(),
                        can_retry_inspect: true,
                    };
                    Some(active.msg_ix)
                });
            if let Some(target_ix) = remeasure {
                self.remeasure_rewind_row(session_ix, target_ix);
            }
            cx.notify();
            return;
        }

        let captured_draft = self.current_row_draft(session_ix, cx);
        let payload = json!({
            "action": "rewind",
            "anchor": anchor,
            "draftText": captured_draft,
            "confirmed": true,
        });
        let Some(token) = self.send_service("rewind", session_ix, payload, cx) else {
            let remeasure = self
                .live_rewind
                .rows
                .get_mut(&session_ix)
                .filter(|row| row.session_key == expected_session_key)
                .and_then(|row_state| {
                    let active = row_state.active_edit.as_mut()?;
                    active.phase = EditPhase::Failed {
                        code: "disconnected".to_owned(),
                        can_retry_inspect: true,
                    };
                    Some(active.msg_ix)
                });
            if let Some(target_ix) = remeasure {
                self.remeasure_rewind_row(session_ix, target_ix);
            }
            cx.notify();
            return;
        };

        let row_state = self
            .live_rewind
            .row_for_mut(session_ix, &expected_session_key);
        row_state.pending = Some(PendingRequest {
            token,
            op: PendingOp::Rewind {
                msg_ix,
                anchor,
                captured_draft,
            },
        });
        if let Some(active) = row_state.active_edit.as_mut() {
            active.phase = EditPhase::Rewinding;
        }
        row_state.tray_alert = None;
        self.remeasure_rewind_row(session_ix, msg_ix);
        cx.notify();
    }

    fn begin_put_back_confirm(
        &mut self,
        index: usize,
        expected_session_key: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(row_state) = self
            .live_rewind
            .rows
            .get_mut(&index)
            .filter(|row| row.session_key == expected_session_key)
        else {
            return;
        };
        if row_state.is_mutating()
            || !row_state
                .rewound
                .as_ref()
                .is_some_and(|info| info.can_put_back)
        {
            return;
        }
        row_state.confirming_put_back = true;
        row_state.tray_alert = None;
        cx.notify();
    }

    fn cancel_put_back_confirm(
        &mut self,
        index: usize,
        expected_session_key: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(row_state) = self
            .live_rewind
            .rows
            .get_mut(&index)
            .filter(|row| row.session_key == expected_session_key)
        else {
            return;
        };
        if row_state.is_mutating() || !row_state.confirming_put_back {
            return;
        }
        row_state.confirming_put_back = false;
        cx.notify();
    }

    fn confirm_put_back(
        &mut self,
        index: usize,
        expected_session_key: String,
        expected_turns: usize,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            return;
        }
        let t = self.theme;
        if self.active == index && self.composer.is_composing(cx) {
            self.notice(t.tr("Finish composing first.", "请先完成输入法组字。"), cx);
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        if session.live.session_key() != Some(expected_session_key.as_str()) {
            return;
        }
        if !self
            .live_rewind
            .can_confirm_put_back(index, &expected_session_key, expected_turns)
        {
            return;
        }
        if let Some(reason) = self.local_rewind_block(index, cx) {
            let row_state = self.live_rewind.row_for_mut(index, &expected_session_key);
            row_state.confirming_put_back = false;
            row_state.tray_alert = Some(TrayAlert::Warning(reason_label(reason, t).to_owned()));
            cx.notify();
            return;
        }
        let payload = json!({
            "action": "putBack",
            "confirmed": true,
            "expectedTurns": expected_turns,
        });
        let Some(token) = self.send_service("rewind", index, payload, cx) else {
            let row_state = self.live_rewind.row_for_mut(index, &expected_session_key);
            row_state.confirming_put_back = false;
            row_state.tray_alert = Some(TrayAlert::Error {
                code: "disconnected".to_owned(),
                from_put_back: true,
            });
            cx.notify();
            return;
        };
        let row_state = self.live_rewind.row_for_mut(index, &expected_session_key);
        row_state.confirming_put_back = false;
        row_state.tray_alert = None;
        row_state.pending = Some(PendingRequest {
            token,
            op: PendingOp::PutBack,
        });
        cx.notify();
    }

    pub(crate) fn receive_rewind(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || token == 0 || id >= self.sessions.len() {
            return;
        }
        let bound_key = self.sessions[id].live.session_key().map(str::to_owned);
        let Some(op) = self
            .live_rewind
            .take_matching_pending(id, token, bound_key.as_deref())
        else {
            return;
        };
        let session_key = bound_key.expect("matched above");

        match result {
            Err(code) => match op {
                PendingOp::Status { explicit } => {
                    let row_state = self.live_rewind.row_for_mut(id, &session_key);
                    if explicit || row_state.rewound.is_some() {
                        row_state.tray_alert = Some(TrayAlert::Error {
                            code,
                            from_put_back: false,
                        });
                        cx.notify();
                    }
                }
                PendingOp::Inspect { msg_ix, anchor } => {
                    let should_remeasure = {
                        let row_state = self.live_rewind.row_for_mut(id, &session_key);
                        if let Some(active) = row_state.active_edit.as_mut()
                            && active.msg_ix == msg_ix
                            && active.anchor.as_deref() == Some(anchor.as_str())
                        {
                            active.phase = EditPhase::Failed {
                                code,
                                can_retry_inspect: true,
                            };
                            true
                        } else {
                            false
                        }
                    };
                    if should_remeasure {
                        self.remeasure_rewind_row(id, msg_ix);
                    }
                    cx.notify();
                }
                PendingOp::Rewind { msg_ix, anchor, .. } => {
                    let should_remeasure = {
                        let row_state = self.live_rewind.row_for_mut(id, &session_key);
                        let matched = if let Some(active) = row_state.active_edit.as_mut()
                            && active.msg_ix == msg_ix
                            && active.anchor.as_deref() == Some(anchor.as_str())
                        {
                            active.phase = EditPhase::Failed {
                                code: code.clone(),
                                can_retry_inspect: true,
                            };
                            true
                        } else {
                            false
                        };
                        row_state.tray_alert = Some(TrayAlert::Error {
                            code,
                            from_put_back: false,
                        });
                        matched
                    };
                    if should_remeasure {
                        self.remeasure_rewind_row(id, msg_ix);
                    }
                    cx.notify();
                }
                PendingOp::PutBack => {
                    let row_state = self.live_rewind.row_for_mut(id, &session_key);
                    row_state.confirming_put_back = false;
                    row_state.tray_alert = Some(TrayAlert::Error {
                        code,
                        from_put_back: true,
                    });
                    cx.notify();
                }
            },
            Ok(value) => {
                let parsed: WireRewindResponse = match serde_json::from_value(value) {
                    Ok(response) => response,
                    Err(_) => {
                        self.record_invalid_rewind_response(id, &session_key, op, cx);
                        return;
                    }
                };
                match (op, parsed) {
                    (
                        PendingOp::Status { .. },
                        WireRewindResponse::Status {
                            rewound,
                            can_put_back,
                            put_back_reason,
                        },
                    ) => {
                        let row_state = self.live_rewind.row_for_mut(id, &session_key);
                        row_state.tray_alert = None;
                        if let Some(info) = rewound.filter(|item| item.turns > 0) {
                            row_state.rewound = Some(RewoundInfo {
                                turns: info.turns,
                                can_put_back,
                                put_back_reason,
                                turns_authoritative: true,
                            });
                        } else {
                            row_state.rewound = None;
                            row_state.placed_draft = None;
                            row_state.confirming_put_back = false;
                        }
                        cx.notify();
                    }
                    (
                        PendingOp::Inspect { msg_ix, anchor },
                        WireRewindResponse::Inspect {
                            anchor: resp_anchor,
                            eligible,
                            reason,
                            files_back,
                            already_rewound_turns,
                        },
                    ) if resp_anchor == anchor => {
                        let has_existing_draft = !self.current_row_draft(id, cx).trim().is_empty();
                        let should_remeasure = {
                            let row_state = self.live_rewind.row_for_mut(id, &session_key);
                            if already_rewound_turns > 0 && row_state.rewound.is_none() {
                                row_state.rewound = Some(RewoundInfo {
                                    turns: already_rewound_turns,
                                    can_put_back: true,
                                    put_back_reason: None,
                                    turns_authoritative: true,
                                });
                            }
                            if let Some(active) = row_state.active_edit.as_mut()
                                && active.msg_ix == msg_ix
                                && active.anchor.as_deref() == Some(anchor.as_str())
                            {
                                active.phase = if eligible {
                                    EditPhase::Confirm {
                                        files_back,
                                        already_rewound_turns,
                                        has_existing_draft,
                                    }
                                } else {
                                    EditPhase::Ineligible {
                                        reason: reason.unwrap_or(RewindReason::NotEditable),
                                    }
                                };
                                true
                            } else {
                                false
                            }
                        };
                        if should_remeasure {
                            self.remeasure_rewind_row(id, msg_ix);
                        }
                        cx.notify();
                    }
                    (
                        PendingOp::Rewind {
                            msg_ix,
                            anchor,
                            captured_draft,
                        },
                        WireRewindResponse::Rewound(payload),
                    ) if payload.anchor == anchor => {
                        self.apply_rewound_result(
                            RewoundApply {
                                id,
                                session_key: &session_key,
                                msg_ix,
                                captured_draft,
                                payload,
                            },
                            window,
                            cx,
                        );
                    }
                    (PendingOp::PutBack, WireRewindResponse::PutBack(payload)) => {
                        self.apply_put_back_result(id, &session_key, payload, window, cx);
                    }
                    (PendingOp::PutBack, WireRewindResponse::PutBackBlocked { reason }) => {
                        let message = put_back_blocked_label(reason, self.theme);
                        {
                            let row_state = self.live_rewind.row_for_mut(id, &session_key);
                            row_state.confirming_put_back = false;
                            row_state.tray_alert = Some(TrayAlert::Warning(message.to_owned()));
                        }
                        self.notice(message, cx);
                        cx.notify();
                    }
                    (other_op, _) => {
                        self.record_invalid_rewind_response(id, &session_key, other_op, cx);
                    }
                }
            }
        }
    }

    fn record_invalid_rewind_response(
        &mut self,
        id: usize,
        session_key: &str,
        op: PendingOp,
        cx: &mut Context<Self>,
    ) {
        let code = "invalid_response".to_owned();
        let mut remeasure_ix = None;
        {
            let row_state = self.live_rewind.row_for_mut(id, session_key);
            match op {
                PendingOp::Status { explicit } => {
                    if explicit || row_state.rewound.is_some() {
                        row_state.tray_alert = Some(TrayAlert::Error {
                            code,
                            from_put_back: false,
                        });
                    }
                }
                PendingOp::Inspect { msg_ix, .. } | PendingOp::Rewind { msg_ix, .. } => {
                    if let Some(active) = row_state.active_edit.as_mut()
                        && active.msg_ix == msg_ix
                    {
                        active.phase = EditPhase::Failed {
                            code: code.clone(),
                            can_retry_inspect: true,
                        };
                        remeasure_ix = Some(msg_ix);
                    }
                    row_state.tray_alert = Some(TrayAlert::Error {
                        code,
                        from_put_back: false,
                    });
                }
                PendingOp::PutBack => {
                    row_state.confirming_put_back = false;
                    row_state.tray_alert = Some(TrayAlert::Error {
                        code,
                        from_put_back: true,
                    });
                }
            }
        }
        if let Some(msg_ix) = remeasure_ix {
            self.remeasure_rewind_row(id, msg_ix);
        }
        cx.notify();
    }

    fn apply_rewound_result(
        &mut self,
        apply: RewoundApply<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let RewoundApply {
            id,
            session_key,
            msg_ix,
            captured_draft,
            payload,
        } = apply;
        let WireRewoundPayload {
            text: rewound_text,
            rewound_turns,
            turns_authoritative,
            ..
        } = payload;
        let rewound_turns = rewound_turns.max(1);
        let t = self.theme;
        let current_draft = self.current_row_draft(id, cx);
        let composing = self.active == id && self.composer.is_composing(cx);
        let user_edited_in_flight = current_draft != captured_draft;

        let mut warning: Option<String> = None;
        let placed_draft = if composing {
            let stashed = self.sessions[id].stash.stash_returned_text(rewound_text);
            let notice = if stashed {
                t.tr(
                    "Turns stashed. The rewound message was saved to the draft stash until IME finishes.",
                    "后续回合已暂存；为避免打断组字，回退的消息已存入草稿暂存箱。",
                )
            } else {
                t.tr(
                    "Turns stashed. The rewound message will return to your draft after composition.",
                    "后续回合已暂存，回退的消息将在组字结束后放回草稿。",
                )
            };
            self.notice(notice, cx);
            warning = Some(notice.to_owned());
            None
        } else if let Some(combined) = combine_rewound_draft(&rewound_text, &current_draft) {
            self.write_row_draft(id, combined.clone(), true, window, cx);
            if user_edited_in_flight {
                let msg = t.tr(
                    "Rewound message was placed above your updated draft.",
                    "回退的消息已放在你刚才继续编辑的草稿上方。",
                );
                self.notice(msg, cx);
                None
            } else {
                Some(combined)
            }
        } else {
            let _ = self.sessions[id].stash.stash_returned_text(rewound_text);
            let msg = t.tr(
                "Combined draft exceeded the length limit. Your current draft stayed intact and the rewound message was stashed.",
                "合并后的草稿超出长度限制；当前草稿已保留，回退消息已存入暂存箱。",
            );
            self.notice(msg, cx);
            warning = Some(msg.to_owned());
            None
        };

        {
            let row_state = self.live_rewind.row_for_mut(id, session_key);
            row_state.active_edit = None;
            row_state.confirming_put_back = false;
            row_state.placed_draft = placed_draft;
            row_state.rewound = Some(RewoundInfo {
                turns: rewound_turns,
                can_put_back: true,
                put_back_reason: None,
                turns_authoritative,
            });
            row_state.tray_alert = warning.map(TrayAlert::Warning);
            if !turns_authoritative {
                // Re-read authoritative turn count once the host replica settles.
                row_state.last_sync_key = None;
            }
        }
        self.remeasure_rewind_row(id, msg_ix);
        cx.notify();
    }

    fn apply_put_back_result(
        &mut self,
        id: usize,
        session_key: &str,
        payload: WirePutBackPayload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let WirePutBackPayload {
            draft_text,
            already_cleared,
        } = payload;
        let t = self.theme;
        let previous_placed = self
            .live_rewind
            .row_for(id, session_key)
            .and_then(|row| row.placed_draft.clone());

        {
            let row_state = self.live_rewind.row_for_mut(id, session_key);
            row_state.rewound = None;
            row_state.placed_draft = None;
            row_state.confirming_put_back = false;
            row_state.tray_alert = None;
        }

        if already_cleared {
            self.notice(
                t.tr(
                    "Stashed turns were already cleared. Your current composer draft was kept.",
                    "暂存状态已清除，当前输入框草稿已保留。",
                ),
                cx,
            );
            cx.notify();
            return;
        }

        let composing = self.active == id && self.composer.is_composing(cx);
        if composing {
            if !draft_text.is_empty() {
                let _ = self.sessions[id].stash.stash_returned_text(draft_text);
            }
            self.notice(
                t.tr(
                    "Turns were put back. Your previous draft was stashed until IME finishes.",
                    "对话已放回原处，原草稿已暂存至组字结束。",
                ),
                cx,
            );
            cx.notify();
            return;
        }

        let current_draft = self.current_row_draft(id, cx);
        let stashed_edited = if draft_has_unsaved_edits(&current_draft, previous_placed.as_deref())
            && current_draft != draft_text
        {
            let _ = self.sessions[id].stash.stash_returned_text(current_draft);
            true
        } else {
            false
        };

        self.write_row_draft(id, draft_text, false, window, cx);

        if stashed_edited {
            self.notice(
                t.tr(
                    "Turns were put back. Your edited text was saved to the draft stash.",
                    "已放回原处，你刚才编辑的内容已存入草稿暂存箱。",
                ),
                cx,
            );
        } else {
            self.notice(
                t.tr(
                    "Put back the stashed turns and previous draft.",
                    "已放回暂存的对话并恢复原草稿。",
                ),
                cx,
            );
        }
        cx.notify();
    }

    pub(crate) fn rewind_tray(
        &mut self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.live.as_ref()?;
        let session = self.sessions.get(index)?;
        if session.archived
            || !session.session_available()
            || !session.live.current()
            || session.live.changing()
        {
            return None;
        }
        let session_key = session.live.session_key()?.to_owned();
        let sync_key = sync_key_for(session);
        let ready = self.services_ready();

        // Read back persisted or updated `.rewound` state on initial open, reconnect,
        // or history changes without polling during streaming.
        let needs_sync = ready
            && !self.native_host()
            && !session.running
            && !self.live_rewind.is_mutating(index, &session_key)
            && self
                .live_rewind
                .row_for(index, &session_key)
                .is_none_or(|row| {
                    row.pending.is_none()
                        && (row.last_sync_key != Some(sync_key)
                            || row
                                .rewound
                                .as_ref()
                                .is_some_and(|info| !info.turns_authoritative))
                });
        if needs_sync {
            self.request_rewind_status(index, &session_key, false, cx);
        }

        let row_state = self.live_rewind.row_for(index, &session_key)?;
        let pending_put_back = matches!(
            row_state.pending,
            Some(PendingRequest {
                op: PendingOp::PutBack,
                ..
            })
        );
        let pending_status = matches!(
            row_state.pending,
            Some(PendingRequest {
                op: PendingOp::Status { explicit: true },
                ..
            })
        );
        let rewound = row_state.rewound.clone();
        let alert = row_state.tray_alert.clone();
        if rewound.is_none() && !pending_put_back && !pending_status && alert.is_none() {
            return None;
        }

        let t = self.theme;
        let focused = index == self.active;
        let busy = row_state.pending.is_some();
        let confirming = row_state.confirming_put_back && !busy;
        let local_block = self.local_rewind_block(index, cx);
        let has_unsaved_edits = draft_has_unsaved_edits(
            &self.current_row_draft(index, cx),
            row_state.placed_draft.as_deref(),
        );
        let narrow = width < NARROW_TRAY_WIDTH;
        let interactive = focused && ready && !busy;

        let title = if let Some(info) = rewound.as_ref() {
            turns_summary(info.turns, t)
        } else if pending_status {
            t.tr("Checking rewind status…", "正在核对回退状态…")
                .to_owned()
        } else {
            t.tr("Message edit status", "消息回退状态").to_owned()
        };

        let (note_text, is_danger) = if !ready {
            (
                t.tr(
                    "Local services are disconnected. Reconnect to verify or put back stashed turns.",
                    "本机服务已断开，请重新连接后再核对或放回暂存对话。",
                )
                .to_owned(),
                true,
            )
        } else if let Some(TrayAlert::Error { code, .. }) = alert.as_ref() {
            (error_label(code, t).to_owned(), true)
        } else if let Some(TrayAlert::Warning(msg)) = alert.as_ref() {
            (msg.clone(), false)
        } else if confirming && let Some(info) = rewound.as_ref() {
            (
                put_back_confirm_note(info.turns, has_unsaved_edits, t),
                false,
            )
        } else if let Some(info) = rewound.as_ref() {
            if let Some(reason) = local_block.or(info.put_back_reason) {
                (reason_label(reason, t).to_owned(), false)
            } else {
                (
                    t.tr(
                        "Subsequent turns are stashed. Continuing to send makes the edit take effect; before sending you can Put back.",
                        "后续回合已暂存，继续发送会生效；发送前可随时放回原处。",
                    )
                    .to_owned(),
                    false,
                )
            }
        } else {
            (
                t.tr(
                    "Syncing session rewind state with the host.",
                    "正在与本机服务同步回退状态。",
                )
                .to_owned(),
                false,
            )
        };

        let note_color = if is_danger {
            t.c("danger")
        } else if confirming {
            t.c("tone-amber")
        } else {
            t.c("composer-muted")
        };

        let make_ghost = |id: (&'static str, usize), label: &'static str, enabled: bool| {
            row()
                .id(id)
                .h(px(24.))
                .px(px(8.))
                .gap(px(4.))
                .rounded(px(6.))
                .flex_shrink_0()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if enabled {
                    t.c("composer-muted")
                } else {
                    t.c("composer-muted").opacity(0.55)
                })
                .when(enabled, |el| {
                    el.role(Role::Button)
                        .aria_label(label)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(t.c("composer-chip-hover"))
                                .text_color(t.c("composer-ink"))
                        })
                        .focus_visible(|s| {
                            s.bg(t.c("control-on-tint"))
                                .border_1()
                                .border_color(t.c("focus-ring-color"))
                        })
                })
                .child(label)
        };

        let make_amber = |id: (&'static str, usize),
                          glyph: Option<&'static str>,
                          label: &'static str,
                          enabled: bool| {
            row()
                .id(id)
                .h(px(24.))
                .px(px(9.))
                .gap(px(4.))
                .rounded(px(6.))
                .flex_shrink_0()
                .bg(if enabled {
                    t.c("tray-warn-bg")
                } else {
                    t.c("tray-warn-bg").opacity(0.6)
                })
                .border_1()
                .border_color(t.c("tone-amber-edge"))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if enabled {
                    t.c("tray-warn-ink")
                } else {
                    t.c("tray-warn-ink").opacity(0.6)
                })
                .when(enabled, |el| {
                    el.role(Role::Button)
                        .aria_label(label)
                        .tab_stop(true)
                        .focusable()
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("tray-warn-hover")))
                        .focus_visible(|s| s.border_1().border_color(t.c("focus-ring-color")))
                })
                .when_some(glyph, |el, name| {
                    el.child(icon(name, 12., t.c("tray-warn-ink")))
                })
                .child(label)
        };

        let actions = if confirming && let Some(info) = rewound.as_ref() {
            let cancel_key = session_key.clone();
            let confirm_key = session_key.clone();
            let turns = info.turns;
            let can_confirm = interactive && info.can_put_back && local_block.is_none();
            row()
                .gap(px(6.))
                .flex_shrink_0()
                .justify_end()
                .child(
                    make_ghost(
                        ("rewind-putback-cancel", index),
                        t.tr("Cancel", "取消"),
                        interactive,
                    )
                    .when(interactive, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.cancel_put_back_confirm(index, &cancel_key, cx);
                        }))
                    }),
                )
                .child(
                    make_amber(
                        ("rewind-putback-confirm", index),
                        Some("ArrowTurnBackwardIcon"),
                        t.tr("Confirm put back", "确认放回"),
                        can_confirm,
                    )
                    .when(can_confirm, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_put_back(index, confirm_key.clone(), turns, cx);
                        }))
                    }),
                )
        } else {
            let sync_key_str = session_key.clone();
            let put_back_key = session_key;
            let failed_put_back = matches!(
                alert,
                Some(TrayAlert::Error {
                    from_put_back: true,
                    ..
                })
            );
            let show_recheck = alert.is_some() || rewound.is_none();
            let can_open_put_back = interactive
                && rewound
                    .as_ref()
                    .is_some_and(|info| info.can_put_back && local_block.is_none());
            let put_back_label = if pending_put_back {
                t.tr("Putting back…", "正在放回…")
            } else if failed_put_back {
                t.tr("Retry put back", "重试放回")
            } else {
                t.tr("Put back", "放回原处")
            };
            let put_back_icon = if pending_put_back {
                None
            } else if failed_put_back {
                Some("RefreshIcon")
            } else {
                Some("ArrowTurnBackwardIcon")
            };
            row()
                .gap(px(6.))
                .flex_shrink_0()
                .justify_end()
                .when(show_recheck, |el| {
                    el.child(
                        make_ghost(
                            ("rewind-tray-sync", index),
                            if pending_status {
                                t.tr("Checking…", "核对中…")
                            } else {
                                t.tr("Check status", "回读状态")
                            },
                            interactive,
                        )
                        .when(interactive, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.request_rewind_status(index, &sync_key_str, true, cx);
                            }))
                        }),
                    )
                })
                .when(rewound.is_some(), |el| {
                    el.child(
                        make_amber(
                            ("rewind-tray-putback", index),
                            put_back_icon,
                            put_back_label,
                            can_open_put_back,
                        )
                        .when(can_open_put_back, |btn| {
                            btn.on_click(cx.listener(move |this, _, _, cx| {
                                this.begin_put_back_confirm(index, &put_back_key, cx);
                            }))
                        }),
                    )
                })
        };

        let summary = row()
            .flex_1()
            .min_w_0()
            .items_start()
            .gap(px(8.))
            .child(div().pt(px(2.)).flex_shrink_0().child(icon(
                if is_danger {
                    "AlertCircleIcon"
                } else {
                    "ArrowTurnBackwardIcon"
                },
                15.,
                if is_danger {
                    t.c("danger")
                } else {
                    t.c("tone-amber")
                },
            )))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("composer-ink"))
                            .child(title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(note_color)
                            .child(note_text),
                    ),
            );

        let card = col()
            .id(("rewind-tray", index))
            .min_w_0()
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(10.))
            .bg(t.c("tone-amber-fill"))
            .border_1()
            .border_color(t.c("tone-amber-edge"))
            .child(if narrow {
                col()
                    .min_w_0()
                    .w_full()
                    .gap(px(8.))
                    .child(summary)
                    .child(row().w_full().justify_end().child(actions))
            } else {
                row()
                    .min_w_0()
                    .w_full()
                    .justify_between()
                    .gap(px(10.))
                    .child(summary)
                    .child(actions)
            });

        Some(col().min_w_0().w_full().p(px(4.)).child(card))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_responses_deserialize_strictly() {
        let status: WireRewindResponse = serde_json::from_value(json!({
            "kind": "status",
            "rewound": { "turns": 3 },
            "canPutBack": true,
            "putBackReason": null
        }))
        .unwrap();
        assert!(matches!(
            status,
            WireRewindResponse::Status {
                rewound: Some(WireRewoundState { turns: 3 }),
                can_put_back: true,
                put_back_reason: None,
            }
        ));

        let inspect: WireRewindResponse = serde_json::from_value(json!({
            "kind": "inspect",
            "anchor": "a".repeat(64),
            "eligible": false,
            "reason": "non_text_content",
            "filesBack": false,
            "alreadyRewoundTurns": 1
        }))
        .unwrap();
        assert!(matches!(
            inspect,
            WireRewindResponse::Inspect {
                eligible: false,
                reason: Some(RewindReason::NonTextContent),
                already_rewound_turns: 1,
                ..
            }
        ));

        let put_back: WireRewindResponse = serde_json::from_value(json!({
            "kind": "putBack",
            "draftText": "  keep draft  ",
            "alreadyCleared": false
        }))
        .unwrap();
        assert!(matches!(
            put_back,
            WireRewindResponse::PutBack(WirePutBackPayload {
                ref draft_text,
                already_cleared: false,
            }) if draft_text == "  keep draft  "
        ));

        let blocked_non_text: WireRewindResponse = serde_json::from_value(json!({
            "kind": "putBackBlocked",
            "reason": "non_text_draft"
        }))
        .unwrap();
        assert!(matches!(
            blocked_non_text,
            WireRewindResponse::PutBackBlocked {
                reason: PutBackBlockedReason::NonTextDraft,
            }
        ));

        let blocked_too_long: WireRewindResponse = serde_json::from_value(json!({
            "kind": "putBackBlocked",
            "reason": "draft_too_long"
        }))
        .unwrap();
        assert!(matches!(
            blocked_too_long,
            WireRewindResponse::PutBackBlocked {
                reason: PutBackBlockedReason::DraftTooLong,
            }
        ));
    }

    #[test]
    fn pending_token_validation_ignores_wrong_row_token_or_session_key() {
        let mut state = State::default();
        let row = state.row_for_mut(2, "sess-alpha");
        row.pending = Some(PendingRequest {
            token: 17,
            op: PendingOp::PutBack,
        });

        assert!(
            state
                .take_matching_pending(1, 17, Some("sess-alpha"))
                .is_none()
        );
        assert!(
            state
                .take_matching_pending(2, 18, Some("sess-alpha"))
                .is_none()
        );
        assert!(
            state
                .take_matching_pending(2, 17, Some("sess-beta"))
                .is_none()
        );
        assert!(state.take_matching_pending(2, 17, None).is_none());
        assert!(state.is_mutating(2, "sess-alpha"));

        let matched = state.take_matching_pending(2, 17, Some("sess-alpha"));
        assert_eq!(matched, Some(PendingOp::PutBack));
        assert!(!state.is_mutating(2, "sess-alpha"));
    }

    #[test]
    fn combine_rewound_draft_preserves_existing_text_and_respects_utf16_limit() {
        assert_eq!(
            combine_rewound_draft("earlier", "").as_deref(),
            Some("earlier")
        );
        assert_eq!(
            combine_rewound_draft("earlier", "   ").as_deref(),
            Some("earlier")
        );
        assert_eq!(
            combine_rewound_draft("earlier", "  new draft").as_deref(),
            Some("earlier\n\n  new draft")
        );
        assert_eq!(
            combine_rewound_draft("earlier", "earlier\n\n  new draft").as_deref(),
            Some("earlier\n\n  new draft")
        );
        let huge = "中".repeat(MAX_PROMPT_UNITS);
        assert!(combine_rewound_draft("earlier", &huge).is_none());
    }

    #[test]
    fn unsaved_edit_detection_protects_modified_or_reopened_drafts() {
        assert!(!draft_has_unsaved_edits("", None));
        assert!(!draft_has_unsaved_edits("   ", Some("placed")));
        assert!(!draft_has_unsaved_edits("placed", Some("placed")));
        assert!(draft_has_unsaved_edits("placed + edits", Some("placed")));
        assert!(draft_has_unsaved_edits("draft after reopen", None));
    }

    #[test]
    fn closed_idle_session_allows_rewind_and_put_back_while_active_or_invalid_states_block() {
        let base = SessionOperability {
            archived: false,
            available: true,
            live_ready: true,
            worktree_unavailable: false,
            interrupted: false,
            sending: false,
            queued: false,
            running: false,
            waiting: false,
            pending_permission: false,
            status: Some(LiveStatus::Closed),
        };
        // Cold / post-rewind `Closed`, `Ready`, and `Failed` are operable idle states.
        assert_eq!(operability_block(base), None);
        assert_eq!(
            operability_block(SessionOperability {
                status: Some(LiveStatus::Ready),
                ..base
            }),
            None
        );
        assert_eq!(
            operability_block(SessionOperability {
                status: Some(LiveStatus::Failed),
                ..base
            }),
            None
        );

        // Active / pending / auth / archived / missing states must stay blocked.
        assert_eq!(
            operability_block(SessionOperability {
                status: Some(LiveStatus::Running),
                ..base
            }),
            Some(RewindReason::SessionBusy)
        );
        assert_eq!(
            operability_block(SessionOperability {
                running: true,
                ..base
            }),
            Some(RewindReason::SessionBusy)
        );
        assert_eq!(
            operability_block(SessionOperability {
                status: Some(LiveStatus::Starting),
                ..base
            }),
            Some(RewindReason::SessionBusy)
        );
        assert_eq!(
            operability_block(SessionOperability {
                status: Some(LiveStatus::AwaitingPermission),
                ..base
            }),
            Some(RewindReason::SessionBusy)
        );
        assert_eq!(
            operability_block(SessionOperability {
                pending_permission: true,
                ..base
            }),
            Some(RewindReason::SessionBusy)
        );
        assert_eq!(
            operability_block(SessionOperability {
                status: Some(LiveStatus::AuthRequired),
                ..base
            }),
            Some(RewindReason::AuthRequired)
        );
        assert_eq!(
            operability_block(SessionOperability {
                archived: true,
                ..base
            }),
            Some(RewindReason::Archived)
        );
        assert_eq!(
            operability_block(SessionOperability {
                available: false,
                ..base
            }),
            Some(RewindReason::TargetUnavailable)
        );
        assert_eq!(
            operability_block(SessionOperability {
                live_ready: false,
                ..base
            }),
            Some(RewindReason::TargetUnavailable)
        );
        assert_eq!(
            operability_block(SessionOperability {
                sending: true,
                ..base
            }),
            Some(RewindReason::SendingInProgress)
        );
        assert_eq!(
            operability_block(SessionOperability {
                queued: true,
                ..base
            }),
            Some(RewindReason::QueuePending)
        );

        // Simulate post-rewind `closed` state -> `putBack` confirmation allowed,
        // while missing rewound state, wrong turn count, or drifted session key refuses.
        let mut state = State::default();
        assert!(!state.can_confirm_put_back(0, "sess-1", 1));
        {
            let row = state.row_for_mut(0, "sess-1");
            row.rewound = Some(RewoundInfo {
                turns: 2,
                can_put_back: true,
                put_back_reason: None,
                turns_authoritative: true,
            });
        }
        assert!(state.can_confirm_put_back(0, "sess-1", 2));
        assert!(!state.can_confirm_put_back(0, "sess-1", 1));
        assert!(!state.can_confirm_put_back(0, "sess-1", 0));
        assert!(!state.can_confirm_put_back(0, "sess-drifted", 2));
    }
}
