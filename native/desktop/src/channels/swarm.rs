use std::{collections::BTreeSet, sync::Arc};

use gpui::{
    AnyElement, Context, Entity, FontWeight, Hsla, Subscription, Window, div, prelude::*, px,
};
use gpui_component::{
    Sizable as _,
    input::{Input, InputEvent, InputState},
};

use crate::{
    Page, Pane, Workbench,
    composer::Submission,
    host::{Request, review::Review},
    session::{
        Message, SwarmMember, SwarmMemberColor, SwarmMemberRole, SwarmMemberState, SwarmPost,
        SwarmPostKind, SwarmSnapshot, SwarmSource, SwarmStatus, SwarmWorkspaceMode,
        SwarmWorkstreamStatus,
    },
    ui::{Theme, col, icon, row},
};

use super::{MONO_FONT, card_ring_shadow, context_tool_button};

const MAX_COORDINATOR_DEPTH: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwarmOrigin {
    /// Connected to real local or remote services (`--live` / `--local`).
    LiveHost,
    /// Connected to `--test-host` stdio harness running Kettu's Fake agent.
    FakeHost,
    /// Built-in synthetic showcase sessions (`self.demo == true`).
    DemoExample,
    /// Empty or local in-memory preview with no agent host connected.
    LocalIsolated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwarmCoordinatorAction {
    SwitchModel,
    Kill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwarmBanner {
    DraftPrepared,
    DraftPreparedInIsolation,
}

pub(super) struct SwarmSessionState {
    pub(super) lanes_open: bool,
    pub(super) board_open: bool,
    pub(super) focused_member: Option<String>,
    pub(super) selected_channel: Option<String>,
    pub(super) reply_to: Option<(u64, String)>,
    pub(super) add_member_open: bool,
    pub(super) post_input: Option<Entity<InputState>>,
    pub(super) post_sub: Option<Subscription>,
    pub(super) add_member_input: Option<Entity<InputState>>,
    pub(super) add_member_sub: Option<Subscription>,
    pub(super) start_input: Option<Entity<InputState>>,
    pub(super) start_sub: Option<Subscription>,
    pub(super) banner: Option<SwarmBanner>,
}

impl Default for SwarmSessionState {
    fn default() -> Self {
        Self {
            lanes_open: true,
            board_open: true,
            focused_member: None,
            selected_channel: None,
            reply_to: None,
            add_member_open: false,
            post_input: None,
            post_sub: None,
            add_member_input: None,
            add_member_sub: None,
            start_input: None,
            start_sub: None,
            banner: None,
        }
    }
}

struct SwarmApprovalRow {
    member_name: String,
    member_color: SwarmMemberColor,
    session_idx: usize,
    msg_idx: usize,
    title: String,
    detail: String,
    painted: Option<Arc<Review>>,
}

pub(super) fn prefill_swarm_command(existing_composer: &str) -> String {
    let trimmed = existing_composer.trim();
    if trimmed.is_empty() {
        "/swarm ".to_string()
    } else if trimmed.to_ascii_lowercase().starts_with("/swarm") {
        existing_composer.to_string()
    } else {
        format!("/swarm {trimmed}")
    }
}

fn build_coordinator_action_draft(
    action: SwarmCoordinatorAction,
    member_name: &str,
    current_model: Option<&str>,
    zh: bool,
) -> String {
    let clean_name = member_name.trim().trim_start_matches('@');
    let clean_model = current_model.map(str::trim).filter(|s| !s.is_empty());
    match action {
        SwarmCoordinatorAction::SwitchModel => {
            if zh {
                match clean_model {
                    Some(model) => format!(
                        "请将 Swarm 成员 @{clean_name}（当前模型：{model}）切换到更合适的可用模型，并在切换后继续未完成的工作。"
                    ),
                    None => format!(
                        "请将 Swarm 成员 @{clean_name} 切换到合适的可用模型，并在切换后继续未完成的工作。"
                    ),
                }
            } else {
                match clean_model {
                    Some(model) => format!(
                        "Please switch Swarm member @{clean_name} (currently on {model}) to another available model and resume any unfinished work."
                    ),
                    None => format!(
                        "Please switch Swarm member @{clean_name} to another available model and resume any unfinished work."
                    ),
                }
            }
        }
        SwarmCoordinatorAction::Kill => {
            if zh {
                format!(
                    "请先确认 Swarm 成员 @{clean_name} 的改动已合入或不再需要，再调用原生 swarm(action=\"kill\") 移除 @{clean_name} 并清理其工作区。"
                )
            } else {
                format!(
                    "Please verify @{clean_name}'s work is landed or no longer needed, then remove @{clean_name} via swarm(action=\"kill\") and clean up its workspace."
                )
            }
        }
    }
}

fn append_composer_draft(existing: &str, addition: &str) -> String {
    let trimmed_add = addition.trim();
    if trimmed_add.is_empty() {
        return existing.to_string();
    }
    if existing.trim().is_empty() {
        trimmed_add.to_string()
    } else {
        format!("{}\n\n{trimmed_add}", existing.trim_end())
    }
}

fn compose_swarm_post_text(
    body: &str,
    target_member: Option<&str>,
    channel: Option<&str>,
    reply_to: Option<(u64, &str)>,
    direct_dm: bool,
) -> String {
    let text = body.trim();
    if text.is_empty() {
        return String::new();
    }
    if direct_dm {
        if let Some((seq, author)) = reply_to {
            return format!("(re: #{seq} @{author}) {text}");
        }
        return text.to_string();
    }
    let mut prefix: Vec<String> = Vec::new();
    if let Some(member) = target_member.map(str::trim).filter(|s| !s.is_empty()) {
        let mention = format!("@{}", member.trim_start_matches('@'));
        if !text
            .to_ascii_lowercase()
            .starts_with(&mention.to_ascii_lowercase())
        {
            prefix.push(mention);
        }
    } else if let Some((_, author)) = reply_to {
        let mention = format!("@{}", author.trim().trim_start_matches('@'));
        if !text
            .to_ascii_lowercase()
            .starts_with(&mention.to_ascii_lowercase())
        {
            prefix.push(mention);
        }
    }
    if let Some(ch) = channel
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("general"))
    {
        prefix.push(format!("#{}", ch.trim_start_matches('#')));
    }
    if let Some((seq, _)) = reply_to {
        prefix.push(format!("(re: #{seq})"));
    }
    if prefix.is_empty() {
        text.to_string()
    } else {
        format!("{} {text}", prefix.join(" "))
    }
}

fn compose_add_member_prompt(spec: &str, zh: bool) -> String {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if zh {
        format!("请使用 swarm(action=\"add\") 加入一名新成员并分配以下任务：{trimmed}")
    } else {
        format!(
            "Please add a new Swarm worker via swarm(action=\"add\") with this assignment: {trimmed}"
        )
    }
}

fn resolve_coordinator_in_chain<'a>(
    start_idx: usize,
    nodes: &[(usize, Option<&'a str>, Option<&'a str>, bool)],
) -> Option<usize> {
    let entry = nodes.iter().find(|&&(idx, _, _, _)| idx == start_idx)?;
    if entry.3 {
        return Some(start_idx);
    }
    let mut cursor = entry.2;
    let mut visited = BTreeSet::new();
    if let Some(k) = entry.1 {
        visited.insert(k);
    }
    for _ in 0..MAX_COORDINATOR_DEPTH {
        let parent_key = cursor?;
        if !visited.insert(parent_key) {
            break;
        }
        let parent = nodes
            .iter()
            .find(|&&(_, key, _, _)| key == Some(parent_key))?;
        if parent.3 {
            return Some(parent.0);
        }
        cursor = parent.2;
    }
    None
}

fn member_initial(name: &str) -> String {
    let cleaned = name.trim().trim_start_matches('@');
    let ch = cleaned
        .chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| cleaned.chars().next())
        .unwrap_or('?');
    ch.to_uppercase().collect()
}

fn role_label(role: SwarmMemberRole, t: Theme) -> &'static str {
    match role {
        SwarmMemberRole::Coordinator => t.tr("Coordinator", "协调者"),
        SwarmMemberRole::Worker => t.tr("Worker", "执行"),
        SwarmMemberRole::Verifier => t.tr("Verifier", "验证"),
        SwarmMemberRole::Monitor => t.tr("Monitor", "监控"),
    }
}

fn workspace_label(mode: SwarmWorkspaceMode, t: Theme) -> &'static str {
    match mode {
        SwarmWorkspaceMode::Inherit => t.tr("Shared workspace", "共享工作区"),
        SwarmWorkspaceMode::Share => t.tr("Isolated copy", "独立副本"),
        SwarmWorkspaceMode::Branch => t.tr("Isolated clone", "独立克隆"),
    }
}

fn member_state_badge(
    state: SwarmMemberState,
    quota_paused: bool,
    t: Theme,
) -> (&'static str, Hsla, Hsla) {
    if quota_paused && state != SwarmMemberState::Killed {
        return (
            t.tr("Quota paused", "配额暂停"),
            t.c("attention-dot").opacity(0.14),
            t.c("attention"),
        );
    }
    match state {
        SwarmMemberState::Working => (
            t.tr("Running", "运行中"),
            t.c("control-on-tint"),
            t.c("control-on"),
        ),
        SwarmMemberState::Waiting => (
            t.tr("Waiting", "等待中"),
            t.c("bg-subtle"),
            t.c("text-secondary"),
        ),
        SwarmMemberState::Stopped => (
            t.tr("Stopped", "已停止"),
            t.c("bg-subtle"),
            t.c("text-tertiary"),
        ),
        SwarmMemberState::Killed => (
            t.tr("Removed", "已移除"),
            t.c("bg-subtle"),
            t.c("text-disabled"),
        ),
    }
}

fn post_kind_badge(kind: SwarmPostKind, t: Theme) -> Option<(&'static str, Hsla, Hsla)> {
    match kind {
        SwarmPostKind::Brief => Some((
            t.tr("Brief", "简报"),
            t.c("control-on-tint"),
            t.c("control-on"),
        )),
        SwarmPostKind::Done => Some((t.tr("Done", "完成"), t.c("success-tint"), t.c("success"))),
        SwarmPostKind::Stall => Some((t.tr("Stalled", "阻塞"), t.c("danger-tint"), t.c("danger"))),
        SwarmPostKind::Normal => None,
    }
}

fn format_member_count(count: usize, t: Theme) -> String {
    if t.zh {
        format!("{count} 名成员")
    } else if count == 1 {
        "1 member".to_string()
    } else {
        format!("{count} members")
    }
}

fn format_running_count(count: usize, t: Theme) -> String {
    if t.zh {
        format!("{count} 运行中")
    } else {
        format!("{count} running")
    }
}

fn format_recipients(post: &SwarmPost, t: Theme) -> String {
    let mut targets: Vec<String> = Vec::new();
    let mut broadcast = false;
    for mention in &post.mentions {
        let trimmed = mention.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("all") {
            broadcast = true;
            break;
        }
        if !trimmed.eq_ignore_ascii_case(&post.agent) {
            targets.push(format!("@{trimmed}"));
        }
    }
    if broadcast || targets.is_empty() {
        t.tr("to everyone", "发给所有人").to_string()
    } else if t.zh {
        format!("发给 {}", targets.join(" "))
    } else {
        format!("to {}", targets.join(", "))
    }
}

pub(super) fn post_matches_filter(
    post: &SwarmPost,
    focused_member: Option<&str>,
    selected_channel: Option<&str>,
) -> bool {
    if let Some(ch) = selected_channel
        && !post.channel.eq_ignore_ascii_case(ch)
    {
        return false;
    }
    if let Some(focus) = focused_member {
        let by_author = post.agent.eq_ignore_ascii_case(focus);
        let by_mention = post
            .mentions
            .iter()
            .any(|m| m.eq_ignore_ascii_case(focus) || m.eq_ignore_ascii_case("all"));
        if !by_author && !by_mention {
            return false;
        }
    }
    true
}

fn member_color_for(swarm: &SwarmSnapshot, name: &str, t: Theme) -> Hsla {
    if let Some(member) = swarm
        .members
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(name))
    {
        return t.c(member.color.token());
    }
    t.c("swarm-member-purple")
}

#[allow(clippy::too_many_arguments)]
fn render_member_card(
    idx: usize,
    member: &SwarmMember,
    member_session_idx: Option<usize>,
    coordinator_idx: usize,
    pending_approvals: usize,
    live_running: bool,
    focused: bool,
    session_idx: usize,
    can_split: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let avatar_bg = t.c(member.color.token());
    let killed = member.state == SwarmMemberState::Killed;
    let effective_state = if !killed && live_running {
        SwarmMemberState::Working
    } else {
        member.state
    };
    let (state_text, state_bg, state_fg) = if pending_approvals > 0 && !killed {
        (
            t.tr("Needs you", "待你确认"),
            t.c("attention-dot").opacity(0.16),
            t.c("attention"),
        )
    } else {
        member_state_badge(effective_state, member.quota_paused, t)
    };
    let click_name = member.name.clone();
    let mention_name = member.name.clone();
    let switch_name = member.name.clone();
    let switch_model = member.model.clone();
    let kill_name = member.name.clone();
    let kill_model = member.model.clone();
    let is_worker = member.role != SwarmMemberRole::Coordinator;

    let mut meta = row().flex_wrap().gap(px(6.)).items_center();
    meta = meta.child(
        row()
            .h(px(17.))
            .px(px(6.))
            .rounded_full()
            .bg(t.c("bg-subtle"))
            .text_size(px(10.5))
            .text_color(t.c("text-secondary"))
            .child(role_label(member.role, t)),
    );
    if let Some(model) = member.model.as_deref().filter(|s| !s.trim().is_empty()) {
        meta = meta.child(
            div()
                .max_w(px(180.))
                .truncate()
                .font_family(MONO_FONT)
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(model.to_string()),
        );
    }
    if member.workspace_mode != SwarmWorkspaceMode::Inherit {
        meta = meta.child(
            row()
                .h(px(17.))
                .px(px(6.))
                .rounded_full()
                .bg(t.c("bg-subtle"))
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(workspace_label(member.workspace_mode, t)),
        );
    }
    if member.last_post_seq > 0 {
        meta = meta.child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(format!("#{}", member.last_post_seq)),
        );
    }

    let mut actions = row().flex_wrap().gap(px(4.)).pt(px(2.)).items_center();
    if let Some(target_idx) = member_session_idx
        && target_idx != session_idx
    {
        actions = actions.child(
            row()
                .id(("swarm-member-open", idx))
                .role(gpui::Role::Button)
                .h(px(22.))
                .px(px(7.))
                .gap(px(4.))
                .rounded(px(5.))
                .cursor_pointer()
                .bg(t.c("bg-subtle"))
                .hover(|s| s.bg(t.c("bg-hover")))
                .text_size(px(11.))
                .text_color(t.c("text-secondary"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_session(target_idx, window, cx);
                    this.show_pane(Some(Pane::Swarm), cx);
                }))
                .child(icon("ArrowUpRight01Icon", 11., t.c("text-secondary")))
                .child(t.tr("Open", "打开会话")),
        );
        if can_split {
            actions = actions.child(
                row()
                    .id(("swarm-member-split", idx))
                    .role(gpui::Role::Button)
                    .h(px(22.))
                    .px(px(7.))
                    .gap(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .bg(t.c("bg-subtle"))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(11.))
                    .text_color(t.c("text-secondary"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_session_in_split(target_idx, false, window, cx);
                    }))
                    .child(icon("Layout2ColumnIcon", 11., t.c("text-secondary")))
                    .child(t.tr("Split", "分屏")),
            );
        }
    }
    if !killed {
        let msg_label = if member.state == SwarmMemberState::Stopped || member.quota_paused {
            t.tr("Message / wake", "发消息唤醒")
        } else {
            t.tr("Message", "发消息")
        };
        actions = actions.child(
            row()
                .id(("swarm-member-msg", idx))
                .role(gpui::Role::Button)
                .h(px(22.))
                .px(px(7.))
                .gap(px(4.))
                .rounded(px(5.))
                .cursor_pointer()
                .bg(t.c("bg-subtle"))
                .hover(|s| s.bg(t.c("bg-hover")))
                .text_size(px(11.))
                .text_color(t.c("text-secondary"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let st = this.channels.swarm_sessions.entry(session_idx).or_default();
                    st.focused_member = Some(mention_name.clone());
                    st.board_open = true;
                    if let Some(inp) = st.post_input.clone() {
                        inp.update(cx, |state, cx| state.focus(window, cx));
                    }
                    cx.notify();
                }))
                .child(icon("SentIcon", 11., t.c("text-secondary")))
                .child(msg_label),
        );
    }
    if is_worker && !killed {
        actions = actions
            .child(
                row()
                    .id(("swarm-member-model", idx))
                    .role(gpui::Role::Button)
                    .h(px(22.))
                    .px(px(7.))
                    .gap(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .bg(t.c("bg-subtle"))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .text_size(px(11.))
                    .text_color(t.c("text-secondary"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.prefill_swarm_coordinator_action(
                            coordinator_idx,
                            SwarmCoordinatorAction::SwitchModel,
                            &switch_name,
                            switch_model.as_deref(),
                            window,
                            cx,
                        );
                    }))
                    .child(icon("RefreshIcon", 11., t.c("text-secondary")))
                    .child(t.tr("Switch model", "切模型")),
            )
            .child(
                row()
                    .id(("swarm-member-kill", idx))
                    .role(gpui::Role::Button)
                    .h(px(22.))
                    .px(px(7.))
                    .gap(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .bg(t.c("bg-subtle"))
                    .hover(|s| s.bg(t.c("danger-tint")))
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.prefill_swarm_coordinator_action(
                            coordinator_idx,
                            SwarmCoordinatorAction::Kill,
                            &kill_name,
                            kill_model.as_deref(),
                            window,
                            cx,
                        );
                    }))
                    .child(icon("Delete02Icon", 11., t.c("text-tertiary")))
                    .child(t.tr("Remove", "移除")),
            );
    }

    let mut card = col()
        .id(("swarm-member-card", idx))
        .role(gpui::Role::Button)
        .w_full()
        .gap(px(5.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .bg(if focused {
            t.c("control-on-tint")
        } else {
            t.c("thread-card")
        })
        .border_1()
        .border_color(if focused {
            t.c("control-on").opacity(0.45)
        } else if pending_approvals > 0 && !killed {
            t.c("attention").opacity(0.4)
        } else {
            t.c("border-subtle")
        })
        .when(killed, |s| s.opacity(0.62))
        .hover(|s| s.bg(t.c("bg-hover")))
        .focus_visible(|s| s.border_color(t.c("focus-ring-color")))
        .on_click(cx.listener(move |this, _, _, cx| {
            let st = this.channels.swarm_sessions.entry(session_idx).or_default();
            if st
                .focused_member
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(&click_name))
            {
                st.focused_member = None;
            } else {
                st.focused_member = Some(click_name.clone());
            }
            cx.notify();
        }))
        .child(
            row()
                .w_full()
                .justify_between()
                .gap(px(8.))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .gap(px(7.))
                        .child(
                            row()
                                .size(px(20.))
                                .flex_shrink_0()
                                .justify_center()
                                .rounded_full()
                                .bg(avatar_bg)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("swarm-av-bright"))
                                .child(member_initial(&member.name)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(format!("@{}", member.name)),
                        ),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .h(px(18.))
                        .px(px(6.))
                        .gap(px(4.))
                        .rounded_full()
                        .bg(state_bg)
                        .when(
                            effective_state == SwarmMemberState::Working || pending_approvals > 0,
                            |r| r.child(div().size(px(5.)).rounded_full().bg(state_fg)),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(state_fg)
                                .child(state_text),
                        ),
                ),
        )
        .child(meta);

    if let Some(summary) = member.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        card = card.child(
            div()
                .w_full()
                .text_size(px(11.5))
                .line_height(px(16.))
                .text_color(t.c("text-secondary"))
                .child(summary.to_string()),
        );
    }

    card.child(actions).into_any_element()
}

fn render_post_card(
    idx: usize,
    session_idx: usize,
    swarm: &SwarmSnapshot,
    post: &SwarmPost,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let avatar_bg = member_color_for(swarm, &post.agent, t);
    let kind_badge = post_kind_badge(post.kind, t);
    let recipients = format_recipients(post, t);
    let reply_seq = post.seq;
    let reply_author = post.agent.clone();
    let author_focus = post.agent.clone();

    let mut header_left = row()
        .min_w_0()
        .flex_1()
        .flex_wrap()
        .gap(px(6.))
        .items_center()
        .child(
            row()
                .size(px(16.))
                .flex_shrink_0()
                .justify_center()
                .rounded_full()
                .bg(avatar_bg)
                .text_size(px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("swarm-av-bright"))
                .child(member_initial(&post.agent)),
        )
        .child(
            row()
                .id(("swarm-post-author", idx))
                .cursor_pointer()
                .rounded(px(4.))
                .px(px(2.))
                .hover(|s| s.bg(t.c("bg-hover")))
                .font_family(MONO_FONT)
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let st = this.channels.swarm_sessions.entry(session_idx).or_default();
                    st.focused_member = Some(author_focus.clone());
                    cx.notify();
                }))
                .child(post.agent.clone()),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(t.c("text-tertiary"))
                .child(recipients),
        );

    if let Some((badge_text, badge_bg, badge_fg)) = kind_badge {
        header_left = header_left.child(
            row()
                .h(px(16.))
                .px(px(5.))
                .rounded_full()
                .bg(badge_bg)
                .text_size(px(10.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(badge_fg)
                .child(badge_text),
        );
    }

    if !post.channel.is_empty() && !post.channel.eq_ignore_ascii_case("general") {
        header_left = header_left.child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(format!("#{}", post.channel)),
        );
    }

    let mut header_right = row().flex_shrink_0().gap(px(5.)).items_center();
    if let Some(at) = post.at.as_deref().filter(|s| !s.is_empty()) {
        header_right = header_right.child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(at.to_string()),
        );
    }
    header_right = header_right
        .child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(format!("#{}", post.seq)),
        )
        .child(
            row()
                .id(("swarm-post-reply", idx))
                .role(gpui::Role::Button)
                .h(px(20.))
                .px(px(6.))
                .gap(px(3.))
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let st = this.channels.swarm_sessions.entry(session_idx).or_default();
                    st.reply_to = Some((reply_seq, reply_author.clone()));
                    st.board_open = true;
                    if let Some(inp) = st.post_input.clone() {
                        inp.update(cx, |state, cx| state.focus(window, cx));
                    }
                    cx.notify();
                }))
                .child(icon("ArrowTurnBackwardIcon", 10.5, t.c("text-tertiary")))
                .child(t.tr("Reply", "回复")),
        );

    let mut card = col()
        .w_full()
        .gap(px(5.))
        .p(px(9.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .child(
            row()
                .w_full()
                .justify_between()
                .items_start()
                .gap(px(6.))
                .child(header_left)
                .child(header_right),
        );

    if !post.refs.is_empty() {
        let refs_text = post
            .refs
            .iter()
            .map(|r| format!("#{r}"))
            .collect::<Vec<_>>()
            .join(" ");
        card = card.child(
            div()
                .font_family(MONO_FONT)
                .text_size(px(10.5))
                .text_color(t.c("text-tertiary"))
                .child(if t.zh {
                    format!("引用 {refs_text}")
                } else {
                    format!("Refs {refs_text}")
                }),
        );
    }

    card.child(
        div()
            .w_full()
            .text_size(px(12.))
            .line_height(px(17.5))
            .text_color(t.c("text-primary"))
            .child(post.text.clone()),
    )
    .into_any_element()
}

fn render_approval_card(
    idx: usize,
    approval: &SwarmApprovalRow,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let avatar_bg = t.c(approval.member_color.token());
    let target_session = approval.session_idx;
    let msg_idx = approval.msg_idx;
    let approve_painted = approval.painted.clone();
    let reject_painted = approval.painted.clone();

    col()
        .id(("swarm-approval-card", idx))
        .w_full()
        .gap(px(6.))
        .px(px(10.))
        .py(px(9.))
        .rounded(px(8.))
        .bg(t.c("attention-dot").opacity(0.08))
        .border_1()
        .border_color(t.c("attention").opacity(0.35))
        .child(
            row()
                .w_full()
                .justify_between()
                .gap(px(8.))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .gap(px(6.))
                        .child(
                            row()
                                .size(px(18.))
                                .flex_shrink_0()
                                .justify_center()
                                .rounded_full()
                                .bg(avatar_bg)
                                .text_size(px(9.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("swarm-av-bright"))
                                .child(member_initial(&approval.member_name)),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(format!("@{}", approval.member_name)),
                        ),
                )
                .child(
                    row()
                        .id(("swarm-approval-open", idx))
                        .role(gpui::Role::Button)
                        .h(px(20.))
                        .px(px(6.))
                        .gap(px(3.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(10.5))
                        .text_color(t.c("text-secondary"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_session(target_session, window, cx);
                            this.show_pane(Some(Pane::Swarm), cx);
                        }))
                        .child(icon("ArrowUpRight01Icon", 10.5, t.c("text-secondary")))
                        .child(t.tr("Open", "查看")),
                ),
        )
        .child(
            div()
                .w_full()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(approval.title.clone()),
        )
        .when(!approval.detail.trim().is_empty(), |c| {
            c.child(
                div()
                    .w_full()
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .line_height(px(15.5))
                    .text_color(t.c("text-secondary"))
                    .child(approval.detail.clone()),
            )
        })
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .pt(px(2.))
                .child(
                    row()
                        .id(("swarm-approval-allow", idx))
                        .role(gpui::Role::Button)
                        .h(px(24.))
                        .px(px(10.))
                        .gap(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(t.c("primary-from"))
                        .text_color(t.c("primary-foreground"))
                        .hover(|s| s.bg(t.c("primary-hover-from")))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_review(
                                target_session,
                                msg_idx,
                                approve_painted.as_ref(),
                                true,
                                None,
                                cx,
                            );
                        }))
                        .child(icon("Tick02Icon", 12., t.c("primary-foreground")))
                        .child(t.tr("Approve", "批准")),
                )
                .child(
                    row()
                        .id(("swarm-approval-reject", idx))
                        .role(gpui::Role::Button)
                        .h(px(24.))
                        .px(px(10.))
                        .gap(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .hover(|s| s.bg(t.c("danger-tint")))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer_review(
                                target_session,
                                msg_idx,
                                reject_painted.as_ref(),
                                false,
                                None,
                                cx,
                            );
                        }))
                        .child(icon("Cancel01Icon", 11., t.c("text-secondary")))
                        .child(t.tr("Reject", "拒绝")),
                ),
        )
        .into_any_element()
}

impl Workbench {
    pub(super) fn swarm_origin(&self) -> SwarmOrigin {
        if self.live.is_some() {
            SwarmOrigin::LiveHost
        } else if self.host.is_some() {
            SwarmOrigin::FakeHost
        } else if self.demo {
            SwarmOrigin::DemoExample
        } else {
            SwarmOrigin::LocalIsolated
        }
    }

    fn resolve_swarm_coordinator_idx(&self, session_idx: usize) -> Option<usize> {
        let nodes: Vec<(usize, Option<&str>, Option<&str>, bool)> = self
            .sessions
            .iter()
            .enumerate()
            .map(|(idx, s)| {
                let is_coord = s.host_info.swarm.as_ref().is_some_and(|sw| {
                    !sw.members.is_empty() || !sw.posts.is_empty() || sw.worker.is_none()
                });
                (idx, s.live.session_key(), s.live.parent_key(), is_coord)
            })
            .collect();
        resolve_coordinator_in_chain(session_idx, &nodes)
    }

    fn resolve_swarm_member_session_idx(
        &self,
        coordinator_idx: usize,
        member: &SwarmMember,
    ) -> Option<usize> {
        if member.role == SwarmMemberRole::Coordinator {
            return Some(coordinator_idx);
        }
        let coord_key = self
            .sessions
            .get(coordinator_idx)
            .and_then(|s| s.live.session_key());
        let wanted = member.name.trim().trim_start_matches('@');
        if wanted.is_empty() {
            return None;
        }
        for (idx, candidate) in self.sessions.iter().enumerate() {
            if idx == coordinator_idx || candidate.archived {
                continue;
            }
            let linked_parent = coord_key.is_some_and(|ck| {
                candidate.live.parent_key() == Some(ck)
                    || self.resolve_swarm_coordinator_idx(idx) == Some(coordinator_idx)
            });
            let matches_worker = candidate
                .host_info
                .swarm
                .as_ref()
                .and_then(|sw| sw.worker.as_ref())
                .is_some_and(|w| {
                    w.name
                        .trim()
                        .trim_start_matches('@')
                        .eq_ignore_ascii_case(wanted)
                });
            let matches_title = candidate
                .title
                .trim()
                .trim_start_matches('@')
                .eq_ignore_ascii_case(wanted);
            if linked_parent && (matches_worker || matches_title) {
                return Some(idx);
            }
        }
        None
    }

    fn collect_swarm_approvals(
        &self,
        coordinator_idx: usize,
        swarm: &SwarmSnapshot,
    ) -> Vec<SwarmApprovalRow> {
        let mut seen_sessions = BTreeSet::new();
        let mut bindings: Vec<(usize, String, SwarmMemberColor)> = Vec::new();
        for member in &swarm.members {
            if let Some(s_idx) = self.resolve_swarm_member_session_idx(coordinator_idx, member)
                && seen_sessions.insert(s_idx)
            {
                bindings.push((s_idx, member.name.clone(), member.color));
            }
        }
        if seen_sessions.insert(coordinator_idx) {
            bindings.push((
                coordinator_idx,
                "coordinator".to_string(),
                SwarmMemberColor::Blue,
            ));
        }
        if let Some(coord_key) = self
            .sessions
            .get(coordinator_idx)
            .and_then(|s| s.live.session_key())
        {
            for (idx, candidate) in self.sessions.iter().enumerate() {
                if candidate.archived || !seen_sessions.insert(idx) {
                    continue;
                }
                if candidate.live.parent_key() == Some(coord_key)
                    || self.resolve_swarm_coordinator_idx(idx) == Some(coordinator_idx)
                {
                    let name = candidate
                        .host_info
                        .swarm
                        .as_ref()
                        .and_then(|sw| sw.worker.as_ref())
                        .map(|w| w.name.clone())
                        .unwrap_or_else(|| {
                            candidate.title.trim().trim_start_matches('@').to_owned()
                        });
                    bindings.push((idx, name, SwarmMemberColor::Purple));
                }
            }
        }

        let mut out = Vec::new();
        for (s_idx, member_name, member_color) in bindings {
            let Some(session) = self.sessions.get(s_idx) else {
                continue;
            };
            if session.archived {
                continue;
            }
            for (msg_idx, msg) in session.messages.iter().enumerate() {
                if let Message::Permission {
                    title,
                    detail,
                    approved: None,
                } = msg
                {
                    let painted = self
                        .host
                        .as_ref()
                        .and_then(|h| h.review(s_idx, msg_idx))
                        .cloned();
                    out.push(SwarmApprovalRow {
                        member_name: member_name.clone(),
                        member_color,
                        session_idx: s_idx,
                        msg_idx,
                        title: title.clone(),
                        detail: detail.clone(),
                        painted,
                    });
                }
            }
        }
        out
    }

    fn send_swarm_prompt(
        &mut self,
        target_idx: usize,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() || self.turn_undo_blocking_chat() {
            return false;
        }
        if target_idx >= self.sessions.len() || self.sessions[target_idx].archived {
            return false;
        }
        if let Some(reason) = self.live_reason(target_idx) {
            self.notice(crate::host::live::label(reason, self.theme), cx);
            return false;
        }
        let submission = Submission::from(trimmed);
        let busy = self.sessions[target_idx].running
            || self.sessions[target_idx].queue.has_messages()
            || (self.live.is_some()
                && self
                    .host
                    .as_ref()
                    .is_some_and(|host| host.sending(target_idx)));
        if self.sessions[target_idx].waiting && !self.sessions[target_idx].running {
            self.notice(
                self.theme.tr(
                    "Answer the pending approval first.",
                    "请先处理待确认的审批请求。",
                ),
                cx,
            );
            return false;
        }
        if busy {
            if self.active != target_idx {
                self.open_session(target_idx, window, cx);
                self.show_pane(Some(Pane::Swarm), cx);
            }
            if !self.enqueue(submission, false, cx) {
                return false;
            }
            cx.notify();
            return true;
        }
        if self.host.is_some() {
            if !self.send_host_for(target_idx, Request::Prompt { text: submission }, cx) {
                return false;
            }
            self.sessions[target_idx].running = true;
            cx.notify();
            true
        } else {
            self.start_preview(target_idx, submission.text, cx);
            cx.notify();
            true
        }
    }

    fn prefill_swarm_coordinator_action(
        &mut self,
        coordinator_idx: usize,
        action: SwarmCoordinatorAction,
        member_name: &str,
        current_model: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if coordinator_idx >= self.sessions.len() {
            return;
        }
        let addition =
            build_coordinator_action_draft(action, member_name, current_model, self.theme.zh);
        if self.active != coordinator_idx || self.page != Page::Chat {
            self.open_session(coordinator_idx, window, cx);
            self.show_pane(Some(Pane::Swarm), cx);
        }
        let existing = self.composer.value(cx);
        let next = append_composer_draft(&existing, &addition);
        self.sessions[coordinator_idx].draft = next.clone();
        self.composer.set_value(next, window, cx);
        self.composer.focus(window, cx);
        let msg = match action {
            SwarmCoordinatorAction::SwitchModel => {
                if self.theme.zh {
                    format!("已将切换 @{member_name} 模型的指令添加到协调者输入框。")
                } else {
                    format!(
                        "Added model switch instruction for @{member_name} to the Coordinator composer."
                    )
                }
            }
            SwarmCoordinatorAction::Kill => {
                if self.theme.zh {
                    format!("已将移除 @{member_name} 的指令添加到协调者输入框。")
                } else {
                    format!(
                        "Added removal instruction for @{member_name} to the Coordinator composer."
                    )
                }
            }
        };
        self.notice(msg, cx);
        cx.notify();
    }

    fn ensure_swarm_inputs(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let needs_post = self
            .channels
            .swarm_sessions
            .get(&session_idx)
            .is_none_or(|st| st.post_input.is_none());
        if needs_post {
            let ph = t.tr("Message the Swarm or @member…", "向协作群或 @成员发消息…");
            let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &entity,
                window,
                move |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.submit_swarm_board_post(session_idx, window, cx);
                    }
                    _ => {}
                },
            );
            let st = self.channels.swarm_sessions.entry(session_idx).or_default();
            st.post_input = Some(entity);
            st.post_sub = Some(sub);
        }

        let needs_add = self
            .channels
            .swarm_sessions
            .get(&session_idx)
            .is_some_and(|st| st.add_member_open && st.add_member_input.is_none());
        if needs_add {
            let ph = t.tr(
                "Describe role & task for new member…",
                "输入新成员的角色与任务…",
            );
            let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &entity,
                window,
                move |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.submit_swarm_add_member(session_idx, window, cx);
                    }
                    _ => {}
                },
            );
            let st = self.channels.swarm_sessions.entry(session_idx).or_default();
            st.add_member_input = Some(entity);
            st.add_member_sub = Some(sub);
        }

        let needs_start = self
            .channels
            .swarm_sessions
            .get(&session_idx)
            .is_none_or(|st| st.start_input.is_none());
        if needs_start {
            let ph = t.tr(
                "Describe the goal to start /swarm…",
                "输入协作目标以直接启动 /swarm…",
            );
            let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &entity,
                window,
                move |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.submit_swarm_start(session_idx, window, cx);
                    }
                    _ => {}
                },
            );
            let st = self.channels.swarm_sessions.entry(session_idx).or_default();
            st.start_input = Some(entity);
            st.start_sub = Some(sub);
        }
    }

    fn submit_swarm_board_post(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((input, focused, channel, reply_to)) = self
            .channels
            .swarm_sessions
            .get(&session_idx)
            .and_then(|st| {
                Some((
                    st.post_input.clone()?,
                    st.focused_member.clone(),
                    st.selected_channel.clone(),
                    st.reply_to.clone(),
                ))
            })
        else {
            return;
        };
        let raw = input.read(cx).value().to_string();
        if raw.trim().is_empty() {
            return;
        }
        let coordinator_idx = self
            .resolve_swarm_coordinator_idx(session_idx)
            .unwrap_or(session_idx);
        let mut target_idx = coordinator_idx;
        let mut direct_dm = false;
        if let Some(target_name) = focused.as_deref()
            && let Some(swarm) = self
                .sessions
                .get(coordinator_idx)
                .and_then(|s| s.host_info.swarm.as_ref())
            && let Some(member) = swarm
                .members
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(target_name))
            && member.role != SwarmMemberRole::Coordinator
            && member.state != SwarmMemberState::Killed
            && let Some(member_idx) = self.resolve_swarm_member_session_idx(coordinator_idx, member)
            && self
                .sessions
                .get(member_idx)
                .and_then(|s| s.host_info.swarm.as_ref())
                .and_then(|sw| sw.worker.as_ref())
                .is_some_and(|w| w.direct_promptable && !w.killed)
            && self.live_reason(member_idx).is_none()
        {
            target_idx = member_idx;
            direct_dm = true;
        }
        let payload = compose_swarm_post_text(
            &raw,
            focused.as_deref(),
            channel.as_deref(),
            reply_to
                .as_ref()
                .map(|(seq, author)| (*seq, author.as_str())),
            direct_dm,
        );
        if self.send_swarm_prompt(target_idx, payload, window, cx) {
            input.update(cx, |state, cx| state.set_value("", window, cx));
            if let Some(st) = self.channels.swarm_sessions.get_mut(&session_idx) {
                st.reply_to = None;
            }
            cx.notify();
        }
    }

    fn submit_swarm_add_member(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self
            .channels
            .swarm_sessions
            .get(&session_idx)
            .and_then(|st| st.add_member_input.clone())
        else {
            return;
        };
        let spec = input.read(cx).value().to_string();
        let prompt = compose_add_member_prompt(&spec, self.theme.zh);
        if prompt.is_empty() {
            return;
        }
        let coordinator_idx = self
            .resolve_swarm_coordinator_idx(session_idx)
            .unwrap_or(session_idx);
        if self.send_swarm_prompt(coordinator_idx, prompt, window, cx) {
            input.update(cx, |state, cx| state.set_value("", window, cx));
            if let Some(st) = self.channels.swarm_sessions.get_mut(&session_idx) {
                st.add_member_open = false;
            }
            cx.notify();
        }
    }

    fn submit_swarm_start(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let goal = self
            .channels
            .swarm_sessions
            .get(&session_idx)
            .and_then(|st| st.start_input.as_ref())
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();
        let trimmed = goal.trim();
        if trimmed.is_empty() {
            self.prefill_swarm_into_composer(session_idx, window, cx);
            return;
        }
        let cmd = prefill_swarm_command(trimmed);
        if self.send_swarm_prompt(session_idx, cmd, window, cx) {
            if let Some(inp) = self
                .channels
                .swarm_sessions
                .get(&session_idx)
                .and_then(|st| st.start_input.clone())
            {
                inp.update(cx, |state, cx| state.set_value("", window, cx));
            }
            cx.notify();
        }
    }

    pub(super) fn prefill_swarm_into_composer(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self.swarm_origin();
        let supports_swarm = self
            .sessions
            .get(session_idx)
            .is_some_and(|s| s.supports_swarm());

        let current = self.composer.value(cx);
        let next = prefill_swarm_command(&current);
        if self.page != Page::Chat {
            self.navigate(Page::Chat, window, cx);
        }
        if let Some(active) = self.sessions.get_mut(self.active) {
            active.draft = next.clone();
        }
        self.composer.set_value(next, window, cx);
        self.composer.focus(window, cx);
        self.channels
            .swarm_sessions
            .entry(session_idx)
            .or_default()
            .banner = Some(if origin == SwarmOrigin::LiveHost {
            SwarmBanner::DraftPrepared
        } else {
            SwarmBanner::DraftPreparedInIsolation
        });
        let msg = match origin {
            SwarmOrigin::LiveHost if supports_swarm => self.theme.tr(
                "Drafted /swarm in main composer — review and send when ready.",
                "已在主输入框填入 /swarm 草稿，确认目标后发送。",
            ),
            SwarmOrigin::LiveHost => self.theme.tr(
                "Drafted /swarm in main composer.",
                "已在主输入框填入 /swarm 草稿。",
            ),
            SwarmOrigin::FakeHost => self.theme.tr(
                "Drafted /swarm in main composer (Fake agent test-host).",
                "已在主输入框填入 /swarm 草稿（Fake agent 测试主机）。",
            ),
            SwarmOrigin::DemoExample => self.theme.tr(
                "Drafted /swarm in main composer (example session).",
                "已在主输入框填入 /swarm 草稿（示例会话）。",
            ),
            SwarmOrigin::LocalIsolated => self.theme.tr(
                "Drafted /swarm in main composer (local preview).",
                "已在主输入框填入 /swarm 草稿（本地预览）。",
            ),
        };
        self.notice(msg, cx);
    }

    pub(super) fn render_swarm_channel(
        &mut self,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let origin = self.swarm_origin();
        let session_idx = self.active;
        self.ensure_swarm_inputs(session_idx, window, cx);
        let state = self.channels.swarm_sessions.entry(session_idx).or_default();
        let lanes_open = state.lanes_open;
        let board_open = state.board_open;
        let add_member_open = state.add_member_open;
        let post_input = state.post_input.clone();
        let add_member_input = state.add_member_input.clone();
        let start_input = state.start_input.clone();
        let reply_to = state.reply_to.clone();
        let mut focused_member = state.focused_member.clone();
        let mut selected_channel = state.selected_channel.clone();
        let banner = state.banner;

        let wide = w >= 680.0;
        let pad_x = if wide { 20.0 } else { 12.0 };
        let pad_top = if wide { 10.0 } else { 6.0 };
        let pad_bottom = if wide { 16.0 } else { 12.0 };
        let inner_w = (w - pad_x * 2.0).clamp(196.0, 880.0);

        let host_error = if origin == SwarmOrigin::LiveHost {
            self.live
                .as_ref()
                .and_then(|live| live.error.as_deref())
                .or_else(|| {
                    self.sessions
                        .get(session_idx)
                        .and_then(|s| s.live.error.as_deref())
                })
                .or_else(|| {
                    self.host
                        .as_ref()
                        .is_some_and(|h| h.disconnected())
                        .then_some("host_start_failed")
                })
                .map(|code| crate::host::live::label(code, t))
        } else {
            None
        };

        let coordinator_idx = self.resolve_swarm_coordinator_idx(session_idx);
        let viewing_worker = coordinator_idx.is_some_and(|c| c != session_idx);
        let snapshot_owner_idx = coordinator_idx.unwrap_or(session_idx);
        let own_worker = self
            .sessions
            .get(session_idx)
            .and_then(|s| s.host_info.swarm.as_ref())
            .and_then(|sw| sw.worker.clone());

        let (session_title, supports_swarm, is_syncing, has_swarm) =
            if let Some(s) = self.sessions.get(session_idx) {
                let syncing = origin == SwarmOrigin::LiveHost
                    && !s.is_draft()
                    && !s.live.current()
                    && host_error.is_none();
                let active_swarm = s.has_swarm()
                    || coordinator_idx.is_some_and(|c| {
                        self.sessions
                            .get(c)
                            .is_some_and(|coord| coord.host_info.swarm.is_some())
                    });
                (s.title.clone(), s.supports_swarm(), syncing, active_swarm)
            } else {
                (
                    t.tr("Untitled Swarm", "未命名 Swarm").to_string(),
                    false,
                    false,
                    false,
                )
            };

        let resolved_swarm = self
            .sessions
            .get(snapshot_owner_idx)
            .and_then(|s| s.host_info.swarm.as_ref())
            .or_else(|| {
                self.sessions
                    .get(session_idx)
                    .and_then(|s| s.host_info.swarm.as_ref())
            })
            .cloned();

        if let Some(swarm) = resolved_swarm.as_ref() {
            if let Some(focus) = focused_member.as_deref()
                && !swarm
                    .members
                    .iter()
                    .any(|m| m.name.eq_ignore_ascii_case(focus))
            {
                focused_member = None;
            }
            if let Some(ch) = selected_channel.as_deref()
                && !swarm.channels.iter().any(|c| c.eq_ignore_ascii_case(ch))
            {
                selected_channel = None;
            }
        } else {
            focused_member = None;
            selected_channel = None;
        }

        let mut column = col().w(px(inner_w)).mx_auto().gap(px(10.));

        if let Some(err_label) = host_error {
            column = column.child(
                col()
                    .w_full()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .bg(t.c("danger-tint"))
                    .border_1()
                    .border_color(t.c("danger-border"))
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(px(8.))
                            .child(icon("Alert02Icon", 14., t.c("danger")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(t.c("danger"))
                                    .child(err_label),
                            ),
                    )
                    .child(
                        row().child(
                            row()
                                .id("swarm-retry-live")
                                .role(gpui::Role::Button)
                                .h(px(26.))
                                .px(px(10.))
                                .gap(px(5.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("danger-border"))
                                .text_color(t.c("danger"))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.retry_live(session_idx, window, cx);
                                }))
                                .child(icon("ArrowDataTransferHorizontalIcon", 12., t.c("danger")))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(t.tr("Retry", "重试")),
                                ),
                        ),
                    ),
            );
        }

        if let Some(swarm) = resolved_swarm.as_ref() {
            let approvals = self.collect_swarm_approvals(snapshot_owner_idx, swarm);

            if let Some(worker) = own_worker.as_ref().or(swarm.worker.as_ref()) {
                let status_label = if worker.killed {
                    t.tr("Removed", "已移除")
                } else if worker.direct_promptable {
                    t.tr("Direct message available", "可直接私信")
                } else {
                    t.tr("Worker session", "成员会话")
                };
                let mut worker_meta = row().flex_wrap().gap(px(6.)).items_center();
                worker_meta = worker_meta
                    .child(
                        row()
                            .h(px(17.))
                            .px(px(6.))
                            .rounded_full()
                            .bg(t.c("bg-subtle"))
                            .text_size(px(10.5))
                            .text_color(t.c("text-secondary"))
                            .child(role_label(worker.role, t)),
                    )
                    .child(
                        row()
                            .h(px(17.))
                            .px(px(6.))
                            .rounded_full()
                            .bg(t.c("bg-subtle"))
                            .text_size(px(10.5))
                            .text_color(t.c("text-tertiary"))
                            .child(workspace_label(worker.workspace_mode, t)),
                    );
                if let Some(model) = worker.model.as_deref().filter(|s| !s.trim().is_empty()) {
                    worker_meta = worker_meta.child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(t.c("text-tertiary"))
                            .child(model.to_string()),
                    );
                }
                let worker_header = row()
                    .w_full()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(format!("@{}", worker.name)),
                    )
                    .child(
                        row()
                            .gap(px(6.))
                            .items_center()
                            .when(viewing_worker, |r| {
                                r.child(
                                    row()
                                        .id("swarm-back-coordinator")
                                        .role(gpui::Role::Button)
                                        .h(px(20.))
                                        .px(px(7.))
                                        .gap(px(4.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .bg(t.c("bg-subtle"))
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(10.5))
                                        .text_color(t.c("text-secondary"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_session(snapshot_owner_idx, window, cx);
                                            this.show_pane(Some(Pane::Swarm), cx);
                                        }))
                                        .child(icon(
                                            "ArrowTurnBackwardIcon",
                                            10.5,
                                            t.c("text-secondary"),
                                        ))
                                        .child(t.tr("Coordinator", "返回协调者")),
                                )
                            })
                            .child(
                                row()
                                    .h(px(18.))
                                    .px(px(6.))
                                    .rounded_full()
                                    .bg(if worker.killed {
                                        t.c("bg-subtle")
                                    } else {
                                        t.c("control-on-tint")
                                    })
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if worker.killed {
                                        t.c("text-tertiary")
                                    } else {
                                        t.c("control-on")
                                    })
                                    .child(status_label),
                            ),
                    );
                column = column.child(
                    col()
                        .w_full()
                        .gap(px(5.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .bg(t.c("thread-card"))
                        .shadow(card_ring_shadow(t))
                        .child(worker_header)
                        .child(worker_meta),
                );
            }

            if !approvals.is_empty() {
                let mut approvals_section = col().w_full().gap(px(6.)).child(
                    row().w_full().justify_between().px(px(4.)).child(
                        row()
                            .gap(px(6.))
                            .items_center()
                            .child(div().size(px(6.)).rounded_full().bg(t.c("attention")))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("attention"))
                                    .child(if t.zh {
                                        format!("待你确认 ({})", approvals.len())
                                    } else {
                                        format!("Needs you ({})", approvals.len())
                                    }),
                            ),
                    ),
                );
                for (idx, approval) in approvals.iter().enumerate() {
                    approvals_section =
                        approvals_section.child(render_approval_card(idx, approval, t, cx));
                }
                column = column.child(approvals_section);
            }

            let swarm_title = if !swarm.title.trim().is_empty() {
                swarm.title.clone()
            } else if !session_title.trim().is_empty() {
                session_title.clone()
            } else {
                t.tr("Untitled Swarm", "未命名 Swarm").to_string()
            };
            let displayed_members = if swarm.total_members > swarm.members.len() {
                swarm.total_members
            } else {
                swarm.live_member_count()
            };
            let active_count = swarm.active_count();
            let (status_dot, status_text, status_color) = if !approvals.is_empty() {
                (
                    t.c("attention"),
                    if t.zh {
                        format!("{} 待审批", approvals.len())
                    } else {
                        format!("{} needs you", approvals.len())
                    },
                    t.c("attention"),
                )
            } else if active_count > 0 {
                (
                    t.c("control-on"),
                    format_running_count(active_count, t),
                    t.c("control-on"),
                )
            } else if swarm.status == SwarmStatus::Done {
                (
                    t.c("success"),
                    t.tr("Done", "已完成").to_string(),
                    t.c("success"),
                )
            } else if swarm.is_active() {
                (
                    t.c("control-on"),
                    t.tr("Active", "活跃中").to_string(),
                    t.c("control-on"),
                )
            } else {
                (
                    t.c("text-tertiary"),
                    t.tr("Idle", "空闲").to_string(),
                    t.c("text-tertiary"),
                )
            };

            let lanes_toggle = row()
                .w_full()
                .gap(px(6.))
                .items_center()
                .child(
                    row()
                        .id("swarm-lanes-toggle")
                        .role(gpui::Role::Button)
                        .flex_1()
                        .min_w_0()
                        .h(px(30.))
                        .px(px(10.))
                        .justify_between()
                        .gap(px(8.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .when(!lanes_open, |s| {
                            s.border_1().border_color(t.c("border-subtle"))
                        })
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let st = this.channels.swarm_sessions.entry(session_idx).or_default();
                            st.lanes_open = !st.lanes_open;
                            cx.notify();
                        }))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(6.))
                                .child(crate::ui::chevron(
                                    ("swarm-lanes-chev", session_idx),
                                    lanes_open,
                                    12.,
                                    t.c("text-tertiary"),
                                    t,
                                ))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(swarm_title),
                                )
                                .child(
                                    row()
                                        .h(px(16.))
                                        .px(px(6.))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(t.c("bg-subtle"))
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-tertiary"))
                                        .child(format_member_count(displayed_members, t)),
                                ),
                        )
                        .child(
                            row()
                                .flex_shrink_0()
                                .gap(px(5.))
                                .child(div().size(px(6.)).rounded_full().bg(status_dot))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(status_color)
                                        .child(status_text),
                                ),
                        ),
                )
                .child(
                    row()
                        .id("swarm-add-member-toggle")
                        .role(gpui::Role::Button)
                        .flex_shrink_0()
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(if add_member_open {
                            t.c("control-on-tint")
                        } else {
                            t.c("bg-subtle")
                        })
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if add_member_open {
                            t.c("control-on")
                        } else {
                            t.c("text-secondary")
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let st = this.channels.swarm_sessions.entry(session_idx).or_default();
                            st.add_member_open = !st.add_member_open;
                            if st.add_member_open {
                                st.lanes_open = true;
                            }
                            let open_now = st.add_member_open;
                            if open_now {
                                this.ensure_swarm_inputs(session_idx, window, cx);
                                if let Some(inp) = this
                                    .channels
                                    .swarm_sessions
                                    .get(&session_idx)
                                    .and_then(|s| s.add_member_input.clone())
                                {
                                    inp.update(cx, |state, cx| state.focus(window, cx));
                                }
                            }
                            cx.notify();
                        }))
                        .child(icon(
                            "PlusSignIcon",
                            11.5,
                            if add_member_open {
                                t.c("control-on")
                            } else {
                                t.c("text-secondary")
                            },
                        ))
                        .child(t.tr("Add member", "加入成员")),
                );

            let mut lanes_section = col().w_full().gap(px(6.)).child(lanes_toggle);

            if add_member_open && let Some(add_inp) = add_member_input.as_ref() {
                let can_add = !add_inp.read(cx).value().trim().is_empty();
                lanes_section = lanes_section.child(
                    row()
                        .w_full()
                        .gap(px(6.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("thread-card"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(div().flex_1().min_w_0().child(Input::new(add_inp).small()))
                        .child(
                            row()
                                .id("swarm-add-member-submit")
                                .role(gpui::Role::Button)
                                .h(px(26.))
                                .px(px(10.))
                                .gap(px(4.))
                                .rounded(px(6.))
                                .when(can_add, |s| {
                                    s.cursor_pointer()
                                        .bg(t.c("primary-from"))
                                        .text_color(t.c("primary-foreground"))
                                        .hover(|h| h.bg(t.c("primary-hover-from")))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.submit_swarm_add_member(session_idx, window, cx);
                                        }))
                                })
                                .when(!can_add, |s| {
                                    s.bg(t.c("bg-subtle"))
                                        .text_color(t.c("text-tertiary"))
                                        .opacity(0.6)
                                })
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(t.tr("Join", "加入")),
                        ),
                );
            }

            if lanes_open {
                if swarm.overview.goal.is_some() || !swarm.overview.streams.is_empty() {
                    let mut overview_card = col()
                        .w_full()
                        .gap(px(6.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"));
                    if let Some(goal) = swarm
                        .overview
                        .goal
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                    {
                        overview_card = overview_card.child(
                            row()
                                .w_full()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(11.5))
                                        .line_height(px(16.))
                                        .text_color(t.c("text-primary"))
                                        .child(goal.to_string()),
                                )
                                .when(swarm.overview.total_count > 0, |r| {
                                    r.child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!(
                                                "{}/{}",
                                                swarm.overview.done_count,
                                                swarm.overview.total_count
                                            )),
                                    )
                                }),
                        );
                    }
                    if !swarm.overview.streams.is_empty() {
                        let mut chips = row().w_full().flex_wrap().gap(px(5.));
                        for stream in &swarm.overview.streams {
                            let dot = match stream.status {
                                SwarmWorkstreamStatus::Done => t.c("success"),
                                SwarmWorkstreamStatus::Active => t.c("control-on"),
                                SwarmWorkstreamStatus::Pending => t.c("text-disabled"),
                            };
                            chips = chips.child(
                                row()
                                    .h(px(20.))
                                    .px(px(7.))
                                    .gap(px(5.))
                                    .rounded_full()
                                    .bg(t.c("bg-surface"))
                                    .border_1()
                                    .border_color(t.c("border-subtle"))
                                    .child(div().size(px(5.)).rounded_full().bg(dot))
                                    .child(
                                        div()
                                            .max_w(px(160.))
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(t.c("text-secondary"))
                                            .child(stream.title.clone()),
                                    )
                                    .when(stream.total_count > 0, |r| {
                                        r.child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.))
                                                .text_color(t.c("text-tertiary"))
                                                .child(format!(
                                                    "{}/{}",
                                                    stream.done_count, stream.total_count
                                                )),
                                        )
                                    }),
                            );
                        }
                        overview_card = overview_card.child(chips);
                    }
                    lanes_section = lanes_section.child(overview_card);
                }

                if swarm.members.is_empty() {
                    lanes_section = lanes_section.child(
                        div()
                            .w_full()
                            .px(px(12.))
                            .py(px(14.))
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle"))
                            .text_size(px(12.))
                            .text_color(t.c("text-tertiary"))
                            .child(if swarm.worker.is_some() {
                                t.tr(
                                    "Full member list and shared board live on the root Coordinator session.",
                                    "完整成员列表与共享消息板位于根协调者会话中。",
                                )
                            } else {
                                t.tr("No members reported yet.", "暂未同步到成员信息。")
                            }),
                    );
                } else {
                    let mut member_list = col().w_full().gap(px(6.));
                    for (idx, member) in swarm.members.iter().enumerate() {
                        let is_focused = focused_member
                            .as_deref()
                            .is_some_and(|f| f.eq_ignore_ascii_case(&member.name));
                        let member_session_idx =
                            self.resolve_swarm_member_session_idx(snapshot_owner_idx, member);
                        let pending_for_member = approvals
                            .iter()
                            .filter(|a| {
                                a.member_name.eq_ignore_ascii_case(&member.name)
                                    || member_session_idx.is_some_and(|s| s == a.session_idx)
                            })
                            .count();
                        let live_running = member_session_idx
                            .and_then(|s_idx| self.sessions.get(s_idx))
                            .is_some_and(|s| s.running);
                        let can_split = member_session_idx.is_some_and(|target_idx| {
                            target_idx != session_idx && !self.split.contains(target_idx)
                        });
                        member_list = member_list.child(render_member_card(
                            idx,
                            member,
                            member_session_idx,
                            snapshot_owner_idx,
                            pending_for_member,
                            live_running,
                            is_focused,
                            session_idx,
                            can_split,
                            t,
                            cx,
                        ));
                    }
                    if swarm.total_members > swarm.members.len() {
                        member_list = member_list.child(
                            div()
                                .px(px(4.))
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(if t.zh {
                                    format!(
                                        "当前展示 {} / {} 名成员",
                                        swarm.members.len(),
                                        swarm.total_members
                                    )
                                } else {
                                    format!(
                                        "Showing {} of {} members",
                                        swarm.members.len(),
                                        swarm.total_members
                                    )
                                }),
                        );
                    }
                    lanes_section = lanes_section.child(member_list);
                }
            }

            let displayed_posts = swarm.total_posts.max(swarm.posts.len());
            let board_toggle = row()
                .id("swarm-board-toggle")
                .role(gpui::Role::Button)
                .w_full()
                .h(px(30.))
                .px(px(10.))
                .justify_between()
                .gap(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .when(!board_open, |s| {
                    s.border_1().border_color(t.c("border-subtle"))
                })
                .hover(|s| s.bg(t.c("bg-hover")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let st = this.channels.swarm_sessions.entry(session_idx).or_default();
                    st.board_open = !st.board_open;
                    cx.notify();
                }))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(crate::ui::chevron(
                            ("swarm-board-chev", session_idx),
                            board_open,
                            12.,
                            t.c("text-tertiary"),
                            t,
                        ))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if board_open {
                                    t.c("text-primary")
                                } else {
                                    t.c("text-secondary")
                                })
                                .child(t.tr("Board", "消息板")),
                        )
                        .child(
                            row()
                                .min_w(px(18.))
                                .h(px(16.))
                                .px(px(5.))
                                .justify_center()
                                .rounded_full()
                                .bg(t.c("bg-subtle"))
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-tertiary"))
                                .child(displayed_posts.to_string()),
                        ),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .gap(px(6.))
                        .when(!board_open && focused_member.is_some(), |r| {
                            r.child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.))
                                    .text_color(t.c("control-on"))
                                    .child(format!("@{}", focused_member.as_deref().unwrap_or(""))),
                            )
                        })
                        .when(swarm.source == SwarmSource::AcpFallback, |r| {
                            r.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(t.tr("Fallback", "兼容")),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(self.settings.shortcuts.label("toggleSwarm")),
                        ),
                );

            let mut board_section = col().w_full().gap(px(6.)).child(board_toggle);

            if board_open {
                let mut filter_bar = row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(5.))
                    .px(px(4.))
                    .pb(px(6.))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .id("swarm-filter-everyone")
                            .role(gpui::Role::Button)
                            .h(px(22.))
                            .px(px(8.))
                            .rounded_full()
                            .cursor_pointer()
                            .when(focused_member.is_none(), |s| {
                                s.bg(t.c("control-on-tint"))
                                    .text_color(t.c("control-on"))
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .when(focused_member.is_some(), |s| {
                                s.text_color(t.c("text-secondary"))
                                    .hover(|h| h.bg(t.c("bg-hover")))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.channels
                                    .swarm_sessions
                                    .entry(session_idx)
                                    .or_default()
                                    .focused_member = None;
                                cx.notify();
                            }))
                            .child(div().text_size(px(11.)).child(t.tr("Everyone", "全部"))),
                    );

                for (idx, member) in swarm.members.iter().enumerate() {
                    let is_selected = focused_member
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case(&member.name));
                    let m_name = member.name.clone();
                    let dot_color = t.c(member.color.token());
                    filter_bar = filter_bar.child(
                        row()
                            .id(("swarm-filter-member", idx))
                            .role(gpui::Role::Button)
                            .h(px(22.))
                            .px(px(7.))
                            .gap(px(5.))
                            .rounded_full()
                            .cursor_pointer()
                            .when(is_selected, |s| {
                                s.bg(t.c("control-on-tint"))
                                    .text_color(t.c("control-on"))
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .when(!is_selected, |s| {
                                s.text_color(t.c("text-secondary"))
                                    .hover(|h| h.bg(t.c("bg-hover")))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let st =
                                    this.channels.swarm_sessions.entry(session_idx).or_default();
                                if st
                                    .focused_member
                                    .as_deref()
                                    .is_some_and(|cur| cur.eq_ignore_ascii_case(&m_name))
                                {
                                    st.focused_member = None;
                                } else {
                                    st.focused_member = Some(m_name.clone());
                                }
                                cx.notify();
                            }))
                            .child(div().size(px(6.)).rounded_full().bg(dot_color))
                            .child(
                                div()
                                    .max_w(px(120.))
                                    .truncate()
                                    .text_size(px(11.))
                                    .child(member.name.clone()),
                            ),
                    );
                }

                let mut channel_bar = None;
                if swarm.channels.len() > 1 {
                    let mut bar = row()
                        .w_full()
                        .flex_wrap()
                        .gap(px(4.))
                        .px(px(4.))
                        .pt(px(2.))
                        .child(
                            row()
                                .id("swarm-channel-all")
                                .role(gpui::Role::Button)
                                .h(px(20.))
                                .px(px(7.))
                                .rounded_full()
                                .cursor_pointer()
                                .bg(if selected_channel.is_none() {
                                    t.c("bg-selected")
                                } else {
                                    t.c("bg-subtle")
                                })
                                .text_size(px(10.5))
                                .text_color(if selected_channel.is_none() {
                                    t.c("text-primary")
                                } else {
                                    t.c("text-tertiary")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.channels
                                        .swarm_sessions
                                        .entry(session_idx)
                                        .or_default()
                                        .selected_channel = None;
                                    cx.notify();
                                }))
                                .child(t.tr("All channels", "全部频道")),
                        );
                    for (idx, ch) in swarm.channels.iter().enumerate() {
                        let active_ch = selected_channel
                            .as_deref()
                            .is_some_and(|c| c.eq_ignore_ascii_case(ch));
                        let ch_name = ch.clone();
                        bar = bar.child(
                            row()
                                .id(("swarm-channel", idx))
                                .role(gpui::Role::Button)
                                .h(px(20.))
                                .px(px(7.))
                                .rounded_full()
                                .cursor_pointer()
                                .bg(if active_ch {
                                    t.c("bg-selected")
                                } else {
                                    t.c("bg-subtle")
                                })
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(if active_ch {
                                    t.c("text-primary")
                                } else {
                                    t.c("text-tertiary")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let st = this
                                        .channels
                                        .swarm_sessions
                                        .entry(session_idx)
                                        .or_default();
                                    if st
                                        .selected_channel
                                        .as_deref()
                                        .is_some_and(|c| c.eq_ignore_ascii_case(&ch_name))
                                    {
                                        st.selected_channel = None;
                                    } else {
                                        st.selected_channel = Some(ch_name.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(format!("#{ch}")),
                        );
                    }
                    channel_bar = Some(bar);
                }

                let filtered: Vec<&SwarmPost> = swarm
                    .posts
                    .iter()
                    .filter(|post| {
                        post_matches_filter(
                            post,
                            focused_member.as_deref(),
                            selected_channel.as_deref(),
                        )
                    })
                    .collect();

                let board_body = if filtered.is_empty() {
                    let is_filtered = focused_member.is_some() || selected_channel.is_some();
                    let empty_text = if is_filtered {
                        t.tr("No messages match this filter.", "当前筛选下暂无消息。")
                    } else if swarm.is_active() {
                        t.tr(
                            "No messages yet — they'll appear here as the team works.",
                            "暂无消息——团队开始协作后会在这里出现。",
                        )
                    } else {
                        t.tr("No messages yet.", "暂无消息。")
                    };
                    let mut empty = col()
                        .w_full()
                        .py(px(22.))
                        .px(px(12.))
                        .gap(px(8.))
                        .items_center()
                        .child(
                            div()
                                .text_center()
                                .text_size(px(12.))
                                .text_color(t.c("text-tertiary"))
                                .child(empty_text),
                        );
                    if is_filtered {
                        empty = empty.child(
                            row()
                                .id("swarm-clear-filters")
                                .role(gpui::Role::Button)
                                .h(px(24.))
                                .px(px(9.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .bg(t.c("bg-subtle"))
                                .text_size(px(11.))
                                .text_color(t.c("text-secondary"))
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let st = this
                                        .channels
                                        .swarm_sessions
                                        .entry(session_idx)
                                        .or_default();
                                    st.focused_member = None;
                                    st.selected_channel = None;
                                    cx.notify();
                                }))
                                .child(t.tr("Show all", "显示全部")),
                        );
                    }
                    empty
                } else {
                    let mut stream = col().w_full().gap(px(6.)).pt(px(4.));
                    if swarm.total_posts > swarm.posts.len() {
                        stream = stream.child(
                            div()
                                .px(px(4.))
                                .text_size(px(11.))
                                .text_color(t.c("text-tertiary"))
                                .child(if t.zh {
                                    format!(
                                        "仅展示最近 {} / {} 条动态",
                                        swarm.posts.len(),
                                        swarm.total_posts
                                    )
                                } else {
                                    format!(
                                        "Showing latest {} of {} messages",
                                        swarm.posts.len(),
                                        swarm.total_posts
                                    )
                                }),
                        );
                    }
                    for (post_idx, post) in filtered.iter().enumerate() {
                        stream = stream.child(render_post_card(
                            post_idx,
                            session_idx,
                            swarm,
                            post,
                            t,
                            cx,
                        ));
                    }
                    stream
                };

                let mut board_box = col()
                    .w_full()
                    .gap(px(4.))
                    .p(px(8.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(filter_bar);
                if let Some(ch_bar) = channel_bar {
                    board_box = board_box.child(ch_bar);
                }
                board_box = board_box.child(board_body);

                if let Some(post_inp) = post_input.as_ref() {
                    let can_post = !post_inp.read(cx).value().trim().is_empty();
                    let target_pill = if let Some(member) = focused_member.as_deref() {
                        format!("@{member}")
                    } else {
                        t.tr("@everyone", "@所有人").to_owned()
                    };
                    let mut post_bar = col()
                        .w_full()
                        .gap(px(5.))
                        .pt(px(8.))
                        .mt(px(4.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"));
                    let mut meta_bar = row().w_full().flex_wrap().gap(px(5.)).items_center().child(
                        row()
                            .h(px(19.))
                            .px(px(6.))
                            .rounded_full()
                            .bg(t.c("bg-subtle"))
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(t.c("text-secondary"))
                            .child(target_pill),
                    );
                    if let Some(ch) = selected_channel
                        .as_deref()
                        .filter(|c| !c.eq_ignore_ascii_case("general"))
                    {
                        meta_bar = meta_bar.child(
                            row()
                                .h(px(19.))
                                .px(px(6.))
                                .rounded_full()
                                .bg(t.c("bg-subtle"))
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(t.c("text-tertiary"))
                                .child(format!("#{ch}")),
                        );
                    }
                    if let Some((seq, author)) = reply_to.as_ref() {
                        meta_bar = meta_bar.child(
                            row()
                                .h(px(19.))
                                .px(px(6.))
                                .gap(px(4.))
                                .rounded_full()
                                .bg(t.c("control-on-tint"))
                                .text_size(px(10.5))
                                .text_color(t.c("control-on"))
                                .child(if t.zh {
                                    format!("回复 #{seq} @{author}")
                                } else {
                                    format!("Replying to #{seq} @{author}")
                                })
                                .child(
                                    row()
                                        .id("swarm-clear-reply")
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(st) =
                                                this.channels.swarm_sessions.get_mut(&session_idx)
                                            {
                                                st.reply_to = None;
                                                cx.notify();
                                            }
                                        }))
                                        .child(icon("Cancel01Icon", 10., t.c("control-on"))),
                                ),
                        );
                    }
                    post_bar = post_bar.child(meta_bar).child(
                        row()
                            .w_full()
                            .gap(px(6.))
                            .items_center()
                            .child(div().flex_1().min_w_0().child(Input::new(post_inp).small()))
                            .child(
                                row()
                                    .id("swarm-post-send")
                                    .role(gpui::Role::Button)
                                    .size(px(26.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .rounded_full()
                                    .when(can_post, |s| {
                                        s.cursor_pointer()
                                            .bg(t.c("switch-on"))
                                            .hover(|h| h.bg(t.c("control-on")))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.submit_swarm_board_post(
                                                    session_idx,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                    })
                                    .when(!can_post, |s| s.bg(t.c("bg-subtle")))
                                    .child(icon(
                                        "ArrowUp02Icon",
                                        14.,
                                        if can_post {
                                            t.c("on-fill")
                                        } else {
                                            t.c("text-tertiary").opacity(0.5)
                                        },
                                    )),
                            ),
                    );
                    board_box = board_box.child(post_bar);
                }

                board_section = board_section.child(board_box);
            }

            column = column.child(lanes_section).child(board_section);
        } else if is_syncing {
            column = column.child(
                col()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .px(px(16.))
                    .py(px(28.))
                    .rounded(px(10.))
                    .bg(t.c("thread-card"))
                    .shadow(card_ring_shadow(t))
                    .child(
                        row()
                            .size(px(32.))
                            .justify_center()
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle"))
                            .child(icon("Share08Icon", 16., t.c("control-on"))),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Syncing Swarm state…", "正在同步 Swarm 协作状态…")),
                    ),
            );
        } else {
            let empty_primary = match origin {
                SwarmOrigin::LiveHost => t.tr(
                    "No Swarm is active in this session.",
                    "当前会话尚未开启 Swarm 多代理协作。",
                ),
                SwarmOrigin::FakeHost => t.tr(
                    "No Swarm is active in this Fake agent session.",
                    "当前模拟智能体（Fake）会话尚未开启 Swarm 多代理协作。",
                ),
                SwarmOrigin::DemoExample => t.tr(
                    "No Swarm is active in this example session.",
                    "当前示例会话尚未开启 Swarm 多代理协作。",
                ),
                SwarmOrigin::LocalIsolated => t.tr(
                    "No Swarm is active in this session.",
                    "当前会话尚未开启 Swarm 多代理协作。",
                ),
            };

            let empty_detail = match origin {
                SwarmOrigin::LiveHost if supports_swarm => t.tr(
                    "Enter a goal below to start /swarm directly, or prefill /swarm in the main composer.",
                    "在下方输入协作目标即可直接启动 /swarm，或预填到主输入框。",
                ),
                SwarmOrigin::LiveHost => t.tr(
                    "This session has no active Swarm snapshot yet. You can start /swarm below or wait for members to join.",
                    "当前会话尚未有活跃 Swarm 快照。可在下方直接启动 /swarm，启动后成员与消息会自动同步。",
                ),
                SwarmOrigin::FakeHost => t.tr(
                    "Connected to Fake agent (test-host). Starting /swarm sends the prompt to the test host.",
                    "当前连接为测试主机（Fake agent），启动 /swarm 会向测试主机发送对应提示词。",
                ),
                SwarmOrigin::DemoExample => t.tr(
                    "Built-in example session runs in preview mode; starting /swarm previews the turn locally.",
                    "内置示例会话运行在本地预览模式，启动 /swarm 会在本地预览中运行。",
                ),
                SwarmOrigin::LocalIsolated => t.tr(
                    "Local preview session; connect a host for live multi-agent workers.",
                    "本地预览会话；连接主机后可派生真实多代理成员。",
                ),
            };

            let can_start = host_error.is_none();

            let mut card = col()
                .w_full()
                .items_center()
                .gap(px(10.))
                .px(px(16.))
                .py(px(24.))
                .rounded(px(10.))
                .bg(t.c("thread-card"))
                .shadow(card_ring_shadow(t))
                .child(
                    row()
                        .size(px(32.))
                        .justify_center()
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .child(icon("Share08Icon", 16., t.c("text-tertiary"))),
                )
                .child(
                    div()
                        .text_center()
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(empty_primary),
                )
                .child(
                    div()
                        .max_w(px(360.))
                        .text_center()
                        .text_size(px(11.5))
                        .line_height(px(17.))
                        .text_color(t.c("text-tertiary"))
                        .child(empty_detail),
                );

            if let Some(s_inp) = start_input.as_ref() {
                let has_goal = !s_inp.read(cx).value().trim().is_empty();
                card = card.child(
                    col()
                        .w_full()
                        .max_w(px(380.))
                        .gap(px(8.))
                        .pt(px(4.))
                        .child(Input::new(s_inp).small())
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .justify_center()
                                .gap(px(8.))
                                .child(
                                    row()
                                        .id("swarm-start-submit")
                                        .role(gpui::Role::Button)
                                        .h(px(28.))
                                        .px(px(12.))
                                        .gap(px(6.))
                                        .rounded(px(7.))
                                        .focusable()
                                        .tab_stop(can_start)
                                        .when(can_start, |s| {
                                            s.cursor_pointer()
                                                .bg(t.c("primary-from"))
                                                .text_color(t.c("primary-foreground"))
                                                .hover(|h| h.bg(t.c("primary-hover-from")))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.submit_swarm_start(
                                                            session_idx,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                        })
                                        .when(!can_start, |s| {
                                            s.opacity(0.45)
                                                .bg(t.c("bg-subtle"))
                                                .text_color(t.c("text-tertiary"))
                                        })
                                        .child(icon(
                                            "Share08Icon",
                                            13.,
                                            if can_start {
                                                t.c("primary-foreground")
                                            } else {
                                                t.c("text-tertiary")
                                            },
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(if has_goal {
                                                    t.tr("Start /swarm", "启动 /swarm")
                                                } else {
                                                    t.tr("Draft /swarm", "起草 /swarm")
                                                }),
                                        ),
                                )
                                .when(has_goal && can_start, |r| {
                                    r.child(
                                        row()
                                            .id("swarm-prefill-composer")
                                            .role(gpui::Role::Button)
                                            .h(px(28.))
                                            .px(px(10.))
                                            .rounded(px(7.))
                                            .cursor_pointer()
                                            .bg(t.c("bg-subtle"))
                                            .hover(|h| h.bg(t.c("bg-hover")))
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-secondary"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.prefill_swarm_into_composer(
                                                    session_idx,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(t.tr("Edit in composer", "放入主输入框")),
                                    )
                                }),
                        ),
                );
            }

            column = column.child(card);
        }

        if let Some(active_banner) = banner {
            let banner_text = match active_banner {
                SwarmBanner::DraftPrepared => t.tr(
                    "Placed /swarm draft in main composer.",
                    "已在主输入框填入 /swarm 草稿。",
                ),
                SwarmBanner::DraftPreparedInIsolation => t.tr(
                    "Placed /swarm draft in main composer (isolated preview).",
                    "已在主输入框填入 /swarm 草稿（本地预览模式）。",
                ),
            };
            column = column.child(
                row()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .child(icon("Alert02Icon", 14., t.c("attention")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(16.5))
                            .text_color(t.c("text-secondary"))
                            .child(banner_text),
                    )
                    .child(
                        context_tool_button(
                            "swarm-dismiss-banner",
                            "Cancel01Icon",
                            t.tr("Dismiss", "关闭提示"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(st) = this.channels.swarm_sessions.get_mut(&session_idx) {
                                st.banner = None;
                                cx.notify();
                            }
                        })),
                    ),
            );
        }

        // In isolated demo / fake-host previews, keep quick switching among sibling sessions
        // that already belong to the same project; never invent fake Swarm memberships.
        if origin != SwarmOrigin::LiveHost && !has_swarm {
            let current_project = self
                .sessions
                .get(session_idx)
                .map(|s| s.project.clone())
                .unwrap_or_default();
            let sibling_sessions: Vec<(usize, String, &'static str, bool, bool)> = self
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    !s.archived
                        && !s.messages.is_empty()
                        && (current_project.is_empty() || s.project == current_project)
                })
                .map(|(idx, s)| (idx, s.title.clone(), s.agent, s.running, s.waiting))
                .collect();

            if sibling_sessions.len() > 1 {
                let section_kind = match origin {
                    SwarmOrigin::DemoExample => t.tr("Example sessions", "示例会话"),
                    SwarmOrigin::FakeHost | SwarmOrigin::LocalIsolated | SwarmOrigin::LiveHost => {
                        t.tr("Existing sessions", "已有会话")
                    }
                };
                let header_title = if current_project.is_empty() {
                    section_kind.to_string()
                } else {
                    format!("{current_project} · {section_kind}")
                };

                let mut list = col().w_full().gap(px(2.));
                for (idx, title, agent_mark, running, waiting) in sibling_sessions {
                    let is_current = idx == session_idx;
                    list = list.child(
                        row()
                            .id(("swarm-project-session", idx))
                            .w_full()
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(7.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .when(is_current, |s| {
                                s.bg(t.c("bg-selected")).font_weight(FontWeight::MEDIUM)
                            })
                            .when(!is_current, |s| s.hover(|h| h.bg(t.c("bg-hover"))))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if idx != this.active {
                                    this.open_session(idx, window, cx);
                                    this.show_pane(Some(Pane::Swarm), cx);
                                }
                            }))
                            .child(icon(agent_mark, 14., t.c("text-secondary")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .when(waiting, |r| {
                                r.child(
                                    row()
                                        .h(px(18.))
                                        .px(px(6.))
                                        .rounded_full()
                                        .bg(t.c("attention-dot").opacity(0.14))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("attention"))
                                        .child(t.tr("Needs you", "需要你")),
                                )
                            })
                            .when(!waiting && running, |r| {
                                r.child(
                                    row()
                                        .h(px(18.))
                                        .px(px(6.))
                                        .rounded_full()
                                        .bg(t.c("control-on-tint"))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("control-on"))
                                        .child(t.tr("Running", "运行中")),
                                )
                            })
                            .when(!waiting && !running && is_current, |r| {
                                r.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.c("text-tertiary"))
                                        .child(t.tr("Current", "当前")),
                                )
                            }),
                    );
                }

                column = column.child(
                    col()
                        .w_full()
                        .gap(px(4.))
                        .pt(px(4.))
                        .child(
                            row()
                                .w_full()
                                .px(px(4.))
                                .min_w_0()
                                .gap(px(5.))
                                .child(icon("FolderMark", 13., t.c("text-tertiary")))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-tertiary"))
                                        .child(header_title),
                                ),
                        )
                        .child(list),
                );
            }
        }

        col()
            .id("swarm-pane")
            .w(px(w))
            .h(px(h))
            .min_w_0()
            .min_h_0()
            .px(px(pad_x))
            .pt(px(pad_top))
            .pb(px(pad_bottom))
            .overflow_y_scroll()
            .bg(t.c("bg-app"))
            .text_color(t.c("text-primary"))
            .child(column)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swarm_prefill_adds_slash_command_without_duplicating() {
        assert_eq!(prefill_swarm_command(""), "/swarm ");
        assert_eq!(
            prefill_swarm_command("audit timezone edge cases"),
            "/swarm audit timezone edge cases"
        );
        assert_eq!(
            prefill_swarm_command("/swarm existing brief"),
            "/swarm existing brief"
        );
        assert_eq!(
            prefill_swarm_command("  /SWARM keep case "),
            "  /SWARM keep case "
        );
    }

    #[test]
    fn post_filtering_matches_author_mentions_broadcast_and_channel() {
        let post = SwarmPost {
            seq: 2,
            agent: "coordinator".into(),
            text: "@auditor verify bounds".into(),
            at: Some("10:15".into()),
            kind: SwarmPostKind::Brief,
            channel: "review".into(),
            mentions: vec!["auditor".into()],
            refs: vec![],
        };
        assert!(post_matches_filter(&post, None, None));
        assert!(post_matches_filter(&post, Some("coordinator"), None));
        assert!(post_matches_filter(&post, Some("AUDITOR"), Some("review")));
        assert!(!post_matches_filter(&post, Some("worker-2"), None));
        assert!(!post_matches_filter(&post, None, Some("general")));

        let broadcast = SwarmPost {
            mentions: vec!["all".into()],
            ..post
        };
        assert!(post_matches_filter(
            &broadcast,
            Some("worker-2"),
            Some("review")
        ));
    }

    #[test]
    fn member_initial_skips_leading_at_and_punctuation() {
        assert_eq!(member_initial("coordinator"), "C");
        assert_eq!(member_initial("@worker-1"), "W");
        assert_eq!(member_initial("  "), "?");
    }

    #[test]
    fn coordinator_action_drafts_and_append_preserve_existing_input() {
        let switch_en = build_coordinator_action_draft(
            SwarmCoordinatorAction::SwitchModel,
            "@auditor",
            Some("claude-sonnet"),
            false,
        );
        assert!(switch_en.contains("@auditor"));
        assert!(switch_en.contains("claude-sonnet"));

        let kill_zh =
            build_coordinator_action_draft(SwarmCoordinatorAction::Kill, "worker-2", None, true);
        assert!(kill_zh.contains("@worker-2"));
        assert!(kill_zh.contains("swarm(action=\"kill\")"));

        assert_eq!(
            append_composer_draft("existing note", "new line"),
            "existing note\n\nnew line"
        );
        assert_eq!(append_composer_draft("  ", "only line"), "only line");
    }

    #[test]
    fn swarm_post_composition_handles_mentions_channels_replies_and_direct_dm() {
        assert_eq!(
            compose_swarm_post_text(
                "check auth",
                Some("auditor"),
                Some("review"),
                Some((4, "auditor")),
                false
            ),
            "@auditor #review (re: #4) check auth"
        );
        assert_eq!(
            compose_swarm_post_text(
                "direct note",
                Some("auditor"),
                None,
                Some((4, "auditor")),
                true
            ),
            "(re: #4 @auditor) direct note"
        );
        assert_eq!(
            compose_swarm_post_text("broadcast update", None, Some("general"), None, false),
            "broadcast update"
        );
        assert!(
            compose_add_member_prompt("tester verify edge cases", false)
                .contains("swarm(action=\"add\")")
        );
    }

    #[test]
    fn coordinator_chain_resolves_nested_workers_and_breaks_cycles() {
        let nodes = [
            (0, Some("coord"), None, true),
            (1, Some("worker-1"), Some("coord"), false),
            (2, Some("helper-1"), Some("worker-1"), false),
            (3, Some("cyc-a"), Some("cyc-b"), false),
            (4, Some("cyc-b"), Some("cyc-a"), false),
        ];
        assert_eq!(resolve_coordinator_in_chain(0, &nodes), Some(0));
        assert_eq!(resolve_coordinator_in_chain(1, &nodes), Some(0));
        assert_eq!(resolve_coordinator_in_chain(2, &nodes), Some(0));
        assert_eq!(resolve_coordinator_in_chain(3, &nodes), None);
    }
}
