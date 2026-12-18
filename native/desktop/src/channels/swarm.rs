use gpui::{AnyElement, Context, FontWeight, Hsla, Window, div, prelude::*, px};

use crate::{
    Page, Pane, Workbench,
    session::{
        SwarmMember, SwarmMemberRole, SwarmMemberState, SwarmPost, SwarmPostKind, SwarmSnapshot,
        SwarmSource, SwarmStatus, SwarmWorkspaceMode, SwarmWorkstreamStatus,
    },
    ui::{Theme, col, icon, row},
};

use super::{MONO_FONT, card_ring_shadow, context_tool_button};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwarmOrigin {
    /// Connected to real local services (`--live` / `--local`).
    LiveHost,
    /// Connected to `--test-host` stdio harness running Kettu's Fake agent.
    FakeHost,
    /// Built-in synthetic showcase sessions (`self.demo == true`).
    DemoExample,
    /// Empty or local in-memory preview with no agent host connected.
    LocalIsolated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SwarmBanner {
    NoMessagesBlocked,
    DraftPrepared,
    DraftPreparedInIsolation,
}

pub(super) struct SwarmSessionState {
    pub(super) lanes_open: bool,
    pub(super) board_open: bool,
    pub(super) focused_member: Option<String>,
    pub(super) selected_channel: Option<String>,
    pub(super) banner: Option<SwarmBanner>,
}

impl Default for SwarmSessionState {
    fn default() -> Self {
        Self {
            lanes_open: true,
            board_open: true,
            focused_member: None,
            selected_channel: None,
            banner: None,
        }
    }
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

fn render_member_card(
    idx: usize,
    member: &SwarmMember,
    focused: bool,
    session_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let avatar_bg = t.c(member.color.token());
    let killed = member.state == SwarmMemberState::Killed;
    let (state_text, state_bg, state_fg) = member_state_badge(member.state, member.quota_paused, t);
    let click_name = member.name.clone();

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
                        .when(member.state == SwarmMemberState::Working, |r| {
                            r.child(div().size(px(5.)).rounded_full().bg(state_fg))
                        })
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

    card.into_any_element()
}

fn render_post_card(swarm: &SwarmSnapshot, post: &SwarmPost, t: Theme) -> AnyElement {
    let avatar_bg = member_color_for(swarm, &post.agent, t);
    let kind_badge = post_kind_badge(post.kind, t);
    let recipients = format_recipients(post, t);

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
            div()
                .font_family(MONO_FONT)
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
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
    header_right = header_right.child(
        div()
            .font_family(MONO_FONT)
            .text_size(px(10.5))
            .text_color(t.c("text-tertiary"))
            .child(format!("#{}", post.seq)),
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

    pub(super) fn prefill_swarm_into_composer(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self.swarm_origin();
        let (has_messages, supports_swarm) =
            self.sessions.get(session_idx).map_or((false, false), |s| {
                (!s.messages.is_empty(), s.supports_swarm())
            });

        if origin != SwarmOrigin::LiveHost && !has_messages {
            self.channels
                .swarm_sessions
                .entry(session_idx)
                .or_default()
                .banner = Some(SwarmBanner::NoMessagesBlocked);
            let msg = self.theme.tr(
                "Cannot start Swarm: this session has no messages yet.",
                "无法开启 Swarm：当前会话还没有任何消息。",
            );
            self.notice(msg, cx);
            return;
        }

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
                "已在主输入框填入 /swarm 草稿，确认目标后自行发送。",
            ),
            SwarmOrigin::LiveHost => self.theme.tr(
                "Drafted /swarm in main composer (not advertised by this agent; send only if supported).",
                "已在主输入框填入 /swarm 草稿（当前智能体未声明支持 /swarm，请按需发送）。",
            ),
            SwarmOrigin::FakeHost => self.theme.tr(
                "Drafted /swarm in main composer (Fake agent test-host does not spawn real Swarm workers).",
                "已在主输入框填入 /swarm 草稿（Fake agent 测试主机不派生真实 Swarm 成员）。",
            ),
            SwarmOrigin::DemoExample => self.theme.tr(
                "Drafted /swarm in main composer (example session; no agent-host connected).",
                "已在主输入框填入 /swarm 草稿（示例会话未连接 agent-host，无法启动真实 Swarm）。",
            ),
            SwarmOrigin::LocalIsolated => self.theme.tr(
                "Drafted /swarm in main composer (local preview; live Swarm requires agent-host).",
                "已在主输入框填入 /swarm 草稿（本地预览未连接 agent-host，无法启动真实 Swarm）。",
            ),
        };
        self.notice(msg, cx);
    }

    pub(super) fn render_swarm_channel(
        &mut self,
        w: f32,
        h: f32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let origin = self.swarm_origin();
        let session_idx = self.active;
        let state = self.channels.swarm_sessions.entry(session_idx).or_default();
        let lanes_open = state.lanes_open;
        let board_open = state.board_open;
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

        let (session_title, has_any_messages, supports_swarm, is_syncing, has_swarm) =
            if let Some(s) = self.sessions.get(session_idx) {
                let syncing = origin == SwarmOrigin::LiveHost
                    && !s.is_draft()
                    && !s.live.current()
                    && host_error.is_none();
                (
                    s.title.clone(),
                    !s.messages.is_empty(),
                    s.supports_swarm(),
                    syncing,
                    s.has_swarm(),
                )
            } else {
                (
                    t.tr("Untitled Swarm", "未命名 Swarm").to_string(),
                    false,
                    false,
                    false,
                    false,
                )
            };

        if let Some(swarm) = self
            .sessions
            .get(session_idx)
            .and_then(|s| s.host_info.swarm.as_ref())
        {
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

        if let Some(swarm) = self
            .sessions
            .get(session_idx)
            .and_then(|s| s.host_info.swarm.as_ref())
        {
            if let Some(worker) = swarm.worker.as_ref() {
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
                column = column.child(
                    col()
                        .w_full()
                        .gap(px(5.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .bg(t.c("thread-card"))
                        .shadow(card_ring_shadow(t))
                        .child(
                            row()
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
                        )
                        .child(worker_meta),
                );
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
            let (status_dot, status_text, status_color) = if active_count > 0 {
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
                .id("swarm-lanes-toggle")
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
                        .child(icon(
                            if lanes_open {
                                "ArrowDown01Icon"
                            } else {
                                "ArrowRight01Icon"
                            },
                            12.,
                            t.c("text-tertiary"),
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
                );

            let mut lanes_section = col().w_full().gap(px(6.)).child(lanes_toggle);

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
                        member_list = member_list.child(render_member_card(
                            idx,
                            member,
                            is_focused,
                            session_idx,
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
                        .child(icon(
                            if board_open {
                                "ArrowDown01Icon"
                            } else {
                                "ArrowRight01Icon"
                            },
                            12.,
                            t.c("text-tertiary"),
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
                    for post in filtered {
                        stream = stream.child(render_post_card(swarm, post, t));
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
                board_section = board_section.child(board_box.child(board_body));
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
                    "Draft /swarm in the main composer and send it when ready to coordinate multiple agents here.",
                    "可在主输入框预填 /swarm 草稿并自行发送，以在此会话启动多代理协同。",
                ),
                SwarmOrigin::LiveHost => t.tr(
                    "This session has no active Swarm snapshot. Real members and board messages appear automatically once a Swarm starts.",
                    "当前会话没有活跃的 Swarm 快照。启动 Swarm 后，真实成员与协作消息会自动显示在此处。",
                ),
                SwarmOrigin::FakeHost => t.tr(
                    "Connected to Fake agent (test-host); real Swarm worker spawning is not supported here.",
                    "当前连接为测试主机（Fake agent），不支持派生真实 Swarm 成员。",
                ),
                SwarmOrigin::DemoExample => t.tr(
                    "Built-in example session (demo mode) runs offline with no agent-host or fabricated Swarm state.",
                    "内置示例会话（demo 模式）离线运行，不连接 agent-host，也不伪造 Swarm 状态。",
                ),
                SwarmOrigin::LocalIsolated => t.tr(
                    "Local isolated preview has no agent-host connection, so live Swarm coordination is unavailable.",
                    "本地隔离预览未连接 agent-host，无法运行实时 Swarm 多代理协调。",
                ),
            };

            let can_prefill = match origin {
                SwarmOrigin::LiveHost => supports_swarm && host_error.is_none(),
                SwarmOrigin::FakeHost | SwarmOrigin::DemoExample | SwarmOrigin::LocalIsolated => {
                    has_any_messages
                }
            };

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

            if origin != SwarmOrigin::LiveHost || supports_swarm {
                card = card.child(
                    row().pt(px(2.)).justify_center().child(
                        row()
                            .id("swarm-prefill-composer")
                            .role(gpui::Role::Button)
                            .h(px(28.))
                            .px(px(11.))
                            .gap(px(6.))
                            .rounded(px(7.))
                            .focusable()
                            .tab_stop(can_prefill)
                            .when(can_prefill, |s| {
                                s.cursor_pointer()
                                    .bg(t.c("primary-from"))
                                    .text_color(t.c("primary-foreground"))
                                    .hover(|h| h.bg(t.c("primary-hover-from")))
                            })
                            .when(!can_prefill, |s| {
                                s.cursor_default()
                                    .opacity(0.45)
                                    .bg(t.c("bg-subtle"))
                                    .text_color(t.c("text-tertiary"))
                            })
                            .when(can_prefill, |s| {
                                s.on_click(cx.listener(move |this, _, window, cx| {
                                    this.prefill_swarm_into_composer(session_idx, window, cx);
                                }))
                            })
                            .child(icon(
                                "Share08Icon",
                                13.,
                                if can_prefill {
                                    t.c("primary-foreground")
                                } else {
                                    t.c("text-tertiary")
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(
                                        t.tr("Draft /swarm in composer", "在主输入框起草 /swarm"),
                                    ),
                            ),
                    ),
                );
            }

            column = column.child(card);
        }

        if let Some(active_banner) = banner {
            let is_error = matches!(active_banner, SwarmBanner::NoMessagesBlocked);
            let banner_text = match active_banner {
                SwarmBanner::NoMessagesBlocked => t.tr(
                    "Action blocked: this session has no messages yet.",
                    "操作已拦截：当前会话还没有任何消息。",
                ),
                SwarmBanner::DraftPrepared => t.tr(
                    "Placed /swarm draft in main composer — review and send manually when ready.",
                    "已在主输入框填入 /swarm 草稿，不会自动发送，请确认后手动发送。",
                ),
                SwarmBanner::DraftPreparedInIsolation => t.tr(
                    "Placed /swarm draft in main composer only — live worker spawning requires agent-host.",
                    "仅在主输入框填入 /swarm 草稿；派生真实 Swarm 成员需连接 agent-host。",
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
                    .bg(if is_error {
                        t.c("danger-tint")
                    } else {
                        t.c("bg-subtle")
                    })
                    .border_1()
                    .border_color(if is_error {
                        t.c("danger-border")
                    } else {
                        t.c("border-default")
                    })
                    .child(icon(
                        "Alert02Icon",
                        14.,
                        if is_error {
                            t.c("danger")
                        } else {
                            t.c("attention")
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(16.5))
                            .text_color(if is_error {
                                t.c("danger")
                            } else {
                                t.c("text-secondary")
                            })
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
}
