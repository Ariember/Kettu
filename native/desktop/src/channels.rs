mod side;

use std::collections::BTreeMap;

use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, Focusable as _, FontWeight, Hsla, KeyDownEvent,
    MouseButton, MouseDownEvent, Stateful, Subscription, Window, div, prelude::*, px,
};
use gpui_component::{
    input::{InputEvent, TextareaState},
    tooltip::Tooltip,
};

use crate::{
    Page, Pane, Workbench,
    session::Message,
    ui::{Theme, col, icon, row},
};

const MONO_FONT: &str = "JetBrains Mono";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionOrigin {
    /// Connected to `--test-host` stdio harness running Kettu's Fake agent.
    FakeHost,
    /// Built-in synthetic showcase sessions (`self.demo == true`).
    DemoExample,
    /// Empty or local in-memory preview with no agent host connected.
    LocalIsolated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SideRoute {
    Claude,
    Codex,
    Fork,
    Hidden,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SideEffort {
    Low,
    Medium,
    High,
    Max,
}

impl SideEffort {
    const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Max];

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Low => t.tr("Low", "低"),
            Self::Medium => t.tr("Medium", "中"),
            Self::High => t.tr("High", "高"),
            Self::Max => t.tr("Max", "极高"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SideModelOption {
    agent_mark: &'static str,
    full_name: &'static str,
    short_name: &'static str,
    qualifier_en: &'static str,
    qualifier_zh: &'static str,
}

const SIDE_MODELS: [SideModelOption; 6] = [
    SideModelOption {
        agent_mark: "ClaudeMark",
        full_name: "Claude Opus 4.6",
        short_name: "Opus 4.6",
        qualifier_en: "Deep reasoning",
        qualifier_zh: "深度推理",
    },
    SideModelOption {
        agent_mark: "ClaudeMark",
        full_name: "Claude Sonnet 4.6",
        short_name: "Sonnet 4.6",
        qualifier_en: "Balanced speed and coding",
        qualifier_zh: "日常编码与均衡速度",
    },
    SideModelOption {
        agent_mark: "ClaudeMark",
        full_name: "Claude Haiku 4.5",
        short_name: "Haiku 4.5",
        qualifier_en: "Fast lightweight answers",
        qualifier_zh: "轻量快速问答",
    },
    SideModelOption {
        agent_mark: "CodexMark",
        full_name: "GPT-5.3 Codex",
        short_name: "5.3 Codex",
        qualifier_en: "Read-only code analysis",
        qualifier_zh: "只读代码检索与分析",
    },
    SideModelOption {
        agent_mark: "CodexMark",
        full_name: "GPT-5.4",
        short_name: "GPT-5.4",
        qualifier_en: "Architecture and edge cases",
        qualifier_zh: "架构与边界条件推演",
    },
    SideModelOption {
        agent_mark: "OpenCodeMark",
        full_name: "DeepSeek R1",
        short_name: "DeepSeek R1",
        qualifier_en: "Open-weights reasoning",
        qualifier_zh: "开源长思维链推理",
    },
];

const ANSWER_AGENTS: [&str; 3] = ["ClaudeMark", "CodexMark", "OpenCodeMark"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SideOverride {
    agent_mark: Option<&'static str>,
    model_index: Option<usize>,
    effort: Option<SideEffort>,
    fast: Option<bool>,
}

impl SideOverride {
    fn is_overridden(self) -> bool {
        self.agent_mark.is_some()
            || self.model_index.is_some()
            || self.effort.is_some()
            || self.fast.is_some()
    }

    fn has_model_override(self) -> bool {
        self.agent_mark.is_some() || self.model_index.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SideMenu {
    Model,
    Effort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SideBanner {
    NoMessagesBlocked,
    HostUnavailable,
    ImagesUnavailable,
}

struct SideSessionState {
    input: Entity<TextareaState>,
    live: side::Live,
    quote: Option<String>,
    override_cfg: SideOverride,
    picked_fallback: &'static str,
    changing_fallback: bool,
    banner: Option<SideBanner>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwarmBanner {
    NoMessagesBlocked,
    HostUnavailable,
    DraftPreparedInIsolation,
}

struct SwarmSessionState {
    lanes_open: bool,
    board_open: bool,
    board_only_you: bool,
    banner: Option<SwarmBanner>,
}

impl Default for SwarmSessionState {
    fn default() -> Self {
        Self {
            lanes_open: true,
            board_open: true,
            board_only_you: false,
            banner: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RealSwarmPost {
    seq: usize,
    tool: String,
    summary: String,
}

#[derive(Default)]
pub(crate) struct Channels {
    side_sessions: BTreeMap<usize, SideSessionState>,
    swarm_sessions: BTreeMap<usize, SwarmSessionState>,
    open_menu: Option<SideMenu>,
    subscriptions: Vec<Subscription>,
    last_zh: Option<bool>,
}

fn route_for_agent(agent_mark: &str, origin: SessionOrigin) -> SideRoute {
    if origin == SessionOrigin::FakeHost {
        return SideRoute::Hidden;
    }
    match agent_mark {
        "ClaudeMark" => SideRoute::Claude,
        "CodexMark" => SideRoute::Codex,
        "OpenCodeMark" => SideRoute::Fork,
        "AntigravityMark" => SideRoute::Hidden,
        _ => SideRoute::None,
    }
}

fn agent_display_name(
    agent_mark: &str,
    origin: SessionOrigin,
    is_own: bool,
    t: Theme,
) -> &'static str {
    if is_own && origin == SessionOrigin::FakeHost {
        return t.tr("Fake agent", "模拟智能体");
    }
    match agent_mark {
        "ClaudeMark" => "Claude Code",
        "CodexMark" => "Codex",
        "OpenCodeMark" => "OpenCode",
        "AntigravityMark" => "Antigravity",
        "CopilotMark" => "GitHub Copilot",
        _ => t.tr("Agent", "智能体"),
    }
}

fn agent_mark_color(mark: &str, origin: SessionOrigin, is_own: bool, t: Theme) -> Hsla {
    if is_own && origin == SessionOrigin::FakeHost {
        return t.c("text-secondary");
    }
    match mark {
        "ClaudeMark" => t.c("brand-claude"),
        "CodexMark" => t.c("brand-codex-2"),
        "AntigravityMark" => t.c("brand-antigravity-blue"),
        _ => t.c("composer-ink"),
    }
}

fn default_model_index(agent_mark: &str, origin: SessionOrigin, is_own: bool) -> Option<usize> {
    if is_own && origin == SessionOrigin::FakeHost {
        return None;
    }
    match agent_mark {
        "ClaudeMark" => Some(0),
        "CodexMark" => Some(3),
        "OpenCodeMark" => Some(5),
        _ => None,
    }
}

fn models_for_agent(
    agent_mark: &str,
    origin: SessionOrigin,
    is_own: bool,
) -> Vec<(usize, SideModelOption)> {
    if is_own && origin == SessionOrigin::FakeHost {
        return Vec::new();
    }
    SIDE_MODELS
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, m)| m.agent_mark == agent_mark)
        .collect()
}

fn effective_route_note(
    own_agent: &str,
    origin: SessionOrigin,
    route: SideRoute,
    override_cfg: SideOverride,
    fallback_agent: &str,
    t: Theme,
) -> String {
    if let Some(other) = override_cfg.agent_mark
        && (origin == SessionOrigin::FakeHost || other != own_agent)
    {
        let name = agent_display_name(other, origin, false, t);
        return if t.zh {
            format!("由 {name} 回答 · 临时会话")
        } else {
            format!("Answered by {name} · temporary session")
        };
    }

    if route == SideRoute::None {
        let name = agent_display_name(fallback_agent, origin, false, t);
        return if t.zh {
            format!("由 {name} 回答 · 临时会话")
        } else {
            format!("Answered by {name} · temporary session")
        };
    }

    let claude_forked = route == SideRoute::Claude
        && (override_cfg
            .model_index
            .is_some_and(|idx| Some(idx) != default_model_index(own_agent, origin, true))
            || override_cfg
                .effort
                .is_some_and(|eff| eff != SideEffort::High)
            || override_cfg.fast.is_some());

    if claude_forked || route == SideRoute::Fork {
        t.tr(
            "Not in the conversation · temporary fork, removed after",
            "不进对话 · 临时副本，用完即删",
        )
        .to_string()
    } else {
        match route {
            SideRoute::Claude => t
                .tr("Not in the conversation · no tools", "不进对话 · 不用工具")
                .to_string(),
            SideRoute::Codex => t
                .tr(
                    "Not in the conversation · read only, no approvals",
                    "不进对话 · 只读，不问授权",
                )
                .to_string(),
            SideRoute::Hidden => t
                .tr(
                    "Not in the conversation · temporary session, removed after",
                    "不进对话 · 临时会话，用完即删",
                )
                .to_string(),
            SideRoute::Fork | SideRoute::None => unreachable!(),
        }
    }
}

fn side_placeholder(has_messages: bool, session_running: bool, t: Theme) -> &'static str {
    if !has_messages {
        t.tr(
            "Draft a question for the main composer…",
            "起草问题以回填至主会话…",
        )
    } else if session_running {
        t.tr("Queue a follow-up…", "排队一条追问…")
    } else {
        t.tr("Ask a question…", "问一句…")
    }
}

fn clean_quote_excerpt(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("~~~") && !line.starts_with("```"))
        .collect();
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join(" ");
    let clipped: String = joined.chars().take(220).collect();
    if joined.chars().count() > 220 {
        Some(format!("{clipped}…"))
    } else {
        Some(clipped)
    }
}

fn latest_quotable_passage(messages: &[Message]) -> Option<String> {
    for message in messages.iter().rev() {
        match message {
            Message::Assistant(text) | Message::User(text) => {
                if let Some(clean) = clean_quote_excerpt(text) {
                    return Some(clean);
                }
            }
            _ => {}
        }
    }
    None
}

fn compose_backfill_draft(
    existing_composer: &str,
    quote: Option<&str>,
    side_draft: &str,
) -> Option<String> {
    let trimmed_draft = side_draft.trim();
    let trimmed_quote = quote.map(str::trim).filter(|q| !q.is_empty());
    if trimmed_draft.is_empty() && trimmed_quote.is_none() {
        return None;
    }

    let quoted_block = trimmed_quote.map(|q| {
        q.lines()
            .map(|line| format!("> {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    });

    let piece = match (quoted_block, trimmed_draft.is_empty()) {
        (Some(q), true) => format!("{q}\n\n"),
        (Some(q), false) => format!("{q}\n\n{trimmed_draft}"),
        (None, false) => trimmed_draft.to_string(),
        (None, true) => return None,
    };

    let existing_trimmed = existing_composer.trim();
    if existing_trimmed.is_empty() {
        Some(piece)
    } else {
        Some(format!("{}\n\n{}", existing_composer.trim_end(), piece))
    }
}

fn prefill_swarm_command(existing_composer: &str) -> String {
    let trimmed = existing_composer.trim();
    if trimmed.is_empty() {
        "/swarm ".to_string()
    } else if trimmed.to_ascii_lowercase().starts_with("/swarm") {
        existing_composer.to_string()
    } else {
        format!("/swarm {trimmed}")
    }
}

fn is_swarm_tool_title(title: &str) -> bool {
    let rest = title.trim();
    let rest = rest
        .strip_prefix("Run ")
        .or_else(|| rest.strip_prefix("run "))
        .unwrap_or(rest)
        .trim_start();
    let head = rest
        .split(|c: char| c.is_whitespace() || c == '(' || c == ':')
        .next()
        .unwrap_or("");
    matches!(
        head.to_ascii_lowercase().as_str(),
        "swarm" | "post_message" | "read_board" | "swarm_wait"
    )
}

fn real_swarm_posts(messages: &[Message]) -> Vec<RealSwarmPost> {
    let mut posts = Vec::new();
    for msg in messages {
        if let Message::Tool { title, body, .. } = msg
            && is_swarm_tool_title(title)
        {
            let seq = posts.len() + 1;
            let summary = clean_quote_excerpt(body).unwrap_or_else(|| title.trim().to_string());
            posts.push(RealSwarmPost {
                seq,
                tool: title.trim().to_string(),
                summary,
            });
        }
    }
    posts
}

fn card_ring_shadow(t: Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), t.c("border-subtle")).spread_radius(px(0.5)),
        BoxShadow::new(px(0.), px(1.), t.c("border-subtle")).blur_radius(px(2.)),
    ]
}

fn context_tool_button(
    id: &'static str,
    icon_name: &'static str,
    label: &'static str,
    disabled: bool,
    t: Theme,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .size(px(24.))
        .flex_shrink_0()
        .justify_center()
        .rounded(px(6.))
        .focusable()
        .tab_stop(!disabled)
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .when(!disabled, |s| {
            s.cursor_pointer()
                .text_color(t.c("pane-muted"))
                .hover(|h| h.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                .active(|a| a.bg(t.c("bg-selected")))
                .focus_visible(|f| f.bg(t.c("control-on-tint")))
        })
        .when(disabled, |s| {
            s.cursor_default()
                .opacity(0.38)
                .text_color(t.c("pane-muted"))
        })
        .child(icon(
            icon_name,
            14.,
            if disabled {
                t.c("text-disabled")
            } else {
                t.c("pane-muted")
            },
        ))
}

impl Workbench {
    fn session_origin(&self) -> SessionOrigin {
        if self.host.is_some() {
            SessionOrigin::FakeHost
        } else if self.demo {
            SessionOrigin::DemoExample
        } else {
            SessionOrigin::LocalIsolated
        }
    }

    pub(crate) fn render_channel(
        &mut self,
        pane: Pane,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let safe_w = w.max(220.0);
        let safe_h = h.max(160.0);
        self.sync_channel_locale(window, cx);

        match pane {
            Pane::SideChat => self.render_side_chat_channel(safe_w, safe_h, window, cx),
            Pane::Swarm => self.render_swarm_channel(safe_w, safe_h, window, cx),
            _ => div()
                .w(px(safe_w))
                .h(px(safe_h))
                .bg(self.theme.c("bg-app"))
                .into_any_element(),
        }
    }

    fn sync_channel_locale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let zh = self.theme.zh;
        if self.channels.last_zh == Some(zh) {
            return;
        }
        self.channels.last_zh = Some(zh);
        let t = self.theme;
        let entries: Vec<(usize, Entity<TextareaState>)> = self
            .channels
            .side_sessions
            .iter()
            .map(|(&idx, s)| (idx, s.input.clone()))
            .collect();
        for (idx, input) in entries {
            let (has_msgs, running) = self
                .sessions
                .get(idx)
                .map_or((false, false), |s| (!s.messages.is_empty(), s.running));
            let ph = side_placeholder(has_msgs, running, t);
            input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
    }

    pub(crate) fn ensure_side_session(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        if let Some(existing) = self.channels.side_sessions.get(&session_idx) {
            return existing.input.clone();
        }
        let (has_msgs, running) = self
            .sessions
            .get(session_idx)
            .map_or((false, false), |s| (!s.messages.is_empty(), s.running));
        let ph = side_placeholder(has_msgs, running, self.theme);
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .indent_with_tab(false)
                .placeholder(ph)
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            move |this: &mut Self, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    if let Some(side) = this.channels.side_sessions.get_mut(&session_idx) {
                        side.live.edited();
                    }
                    cx.notify();
                }
                // The textarea captures Enter before GPUI inserts a line break.
                InputEvent::PressEnter { .. } => {}
                InputEvent::Focus | InputEvent::Blur => {
                    cx.notify();
                }
            },
        );
        self.channels.subscriptions.push(sub);
        self.channels.side_sessions.insert(
            session_idx,
            SideSessionState {
                input: input.clone(),
                live: side::Live::default(),
                quote: None,
                override_cfg: SideOverride::default(),
                picked_fallback: "ClaudeMark",
                changing_fallback: false,
                banner: None,
            },
        );
        input
    }

    fn submit_side_question(
        &mut self,
        session_idx: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != session_idx || self.pane != Some(Pane::SideChat) {
            return;
        }
        if self.uses_host_side(session_idx) {
            self.submit_host_side(session_idx, cx);
            return;
        }
        let origin = self.session_origin();
        let has_messages = self
            .sessions
            .get(session_idx)
            .is_some_and(|s| !s.messages.is_empty());
        let Some(side) = self.channels.side_sessions.get_mut(&session_idx) else {
            return;
        };
        let draft = side.input.read(cx).value().to_string();
        if draft.trim().is_empty() && side.quote.is_none() {
            return;
        }
        self.channels.open_menu = None;

        if !has_messages {
            side.banner = Some(SideBanner::NoMessagesBlocked);
            let msg = self.theme.tr(
                "Cannot ask a side question: this session has no messages yet.",
                "无法发送侧聊：当前会话还没有任何消息。",
            );
            self.notice(msg, cx);
            return;
        }

        side.banner = Some(SideBanner::HostUnavailable);
        let msg = match origin {
            SessionOrigin::FakeHost => return,
            SessionOrigin::DemoExample => self.theme.tr(
                "Built-in example session (demo mode) has no agent-host connection. Draft kept — move it to the main composer.",
                "内置示例会话（demo 模式）未连接 agent-host，无法生成侧聊回复；草稿已保留，可回填至主输入框。",
            ),
            SessionOrigin::LocalIsolated => self.theme.tr(
                "Local isolated preview has no agent-host connection (sessions.sideAsk). Draft kept — move it to the main composer.",
                "本地隔离预览未连接 agent-host（sessions.sideAsk）；草稿已保留，可回填至主输入框。",
            ),
        };
        self.notice(msg, cx);
    }

    fn backfill_side_to_composer(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self.session_origin();
        let Some(side) = self.channels.side_sessions.get_mut(&session_idx) else {
            return;
        };
        let draft_val = side.input.read(cx).value().to_string();
        let quote_val = side.quote.clone();
        let current_main = self.composer.value(cx);
        let Some(merged) = compose_backfill_draft(&current_main, quote_val.as_deref(), &draft_val)
        else {
            return;
        };

        let input = side.input.clone();
        side.quote = None;
        side.banner = None;
        self.channels.open_menu = None;
        input.update(cx, |state, cx| state.set_value(String::new(), window, cx));

        if session_idx != self.active && session_idx < self.sessions.len() {
            self.open_session(session_idx, window, cx);
        }
        if self.page != Page::Chat {
            self.navigate(Page::Chat, window, cx);
        }
        if let Some(active_session) = self.sessions.get_mut(self.active) {
            active_session.draft = merged.clone();
        }
        self.composer.set_value(merged, window, cx);
        self.composer.focus(window, cx);
        let msg = match origin {
            SessionOrigin::FakeHost => self.theme.tr(
                "Draft placed in main composer (Fake agent test-host).",
                "侧聊草稿已回填至主输入框（Fake agent 测试主机）。",
            ),
            SessionOrigin::DemoExample => self.theme.tr(
                "Draft placed in main composer (example session).",
                "侧聊草稿已回填至主输入框（示例会话）。",
            ),
            SessionOrigin::LocalIsolated => self.theme.tr(
                "Draft placed in main composer (local preview, no host connected).",
                "侧聊草稿已回填至主输入框（本地隔离预览，未连接主机）。",
            ),
        };
        self.notice(msg, cx);
    }

    fn quote_latest_into_side(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let passage = self
            .sessions
            .get(session_idx)
            .filter(|s| !s.messages.is_empty())
            .and_then(|s| latest_quotable_passage(&s.messages));
        let Some(passage) = passage else {
            return;
        };
        let input = self.ensure_side_session(session_idx, window, cx);
        if let Some(side) = self.channels.side_sessions.get_mut(&session_idx) {
            side.quote = Some(passage);
            side.banner = None;
        }
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn clear_side_session(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = self.channels.side_sessions.get_mut(&session_idx) else {
            return;
        };
        let has_anything = !side.input.read(cx).value().trim().is_empty()
            || side.quote.is_some()
            || side.banner.is_some()
            || side.override_cfg.is_overridden();
        if !has_anything {
            return;
        }
        let input = side.input.clone();
        side.quote = None;
        side.banner = None;
        side.override_cfg = SideOverride::default();
        self.channels.open_menu = None;
        input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        let msg = self
            .theme
            .tr("Side chat draft cleared", "已清空侧聊草稿与覆盖项");
        self.notice(msg, cx);
    }

    fn render_side_chat_channel(
        &mut self,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let origin = self.session_origin();
        let session_idx = self.active;
        let input = self.ensure_side_session(session_idx, window, cx);
        if self.uses_host_side(session_idx) {
            return self.render_host_side(w, h, window, cx);
        }

        let (
            own_agent,
            session_title,
            session_running,
            has_any_messages,
            turn_count,
            latest_passage,
        ) = if let Some(s) = self.sessions.get(session_idx) {
            let turns = s
                .messages
                .iter()
                .filter(|m| matches!(m, Message::User(_) | Message::Assistant(_)))
                .count();
            (
                s.agent,
                s.title.clone(),
                s.running,
                !s.messages.is_empty(),
                turns,
                latest_quotable_passage(&s.messages),
            )
        } else {
            (
                "ClaudeMark",
                t.tr("New session", "新建会话").to_string(),
                false,
                false,
                0,
                None,
            )
        };

        let side_snapshot = self
            .channels
            .side_sessions
            .get(&session_idx)
            .expect("side session initialized");
        let quote = side_snapshot.quote.clone();
        let override_cfg = side_snapshot.override_cfg;
        let picked_fallback = side_snapshot.picked_fallback;
        let changing_fallback = side_snapshot.changing_fallback;
        let banner = side_snapshot.banner;
        let open_menu = self.channels.open_menu;

        let draft_text = input.read(cx).value().to_string();
        let has_text = !draft_text.trim().is_empty();
        let has_quote = quote.is_some();
        let has_payload = has_text || has_quote;
        let can_clear = has_payload || banner.is_some() || override_cfg.is_overridden();
        let can_quote_latest =
            has_any_messages && latest_passage.is_some() && quote != latest_passage;

        let base_route = route_for_agent(own_agent, origin);
        let needs_pick =
            base_route == SideRoute::None && override_cfg.agent_mark.is_none() && changing_fallback;
        let effective_agent = override_cfg
            .agent_mark
            .unwrap_or(if base_route == SideRoute::None {
                picked_fallback
            } else {
                own_agent
            });
        let is_own_agent = base_route != SideRoute::None
            && override_cfg.agent_mark.is_none()
            && effective_agent == own_agent;
        let note = effective_route_note(
            own_agent,
            origin,
            base_route,
            override_cfg,
            picked_fallback,
            t,
        );

        let context_bar = row()
            .h(px(32.))
            .w_full()
            .flex_shrink_0()
            .pl(px(8.))
            .pr(px(6.))
            .gap(px(4.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(4.))
                    .text_size(px(12.))
                    .text_color(t.c("text-tertiary"))
                    .truncate()
                    .child(note),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .gap(px(2.))
                    .child(
                        context_tool_button(
                            "side-quote-latest",
                            "QuoteDownIcon",
                            if can_quote_latest {
                                t.tr("Quote latest message", "引用最近一条消息")
                            } else {
                                t.tr("No message available to quote", "暂无可引用的会话消息")
                            },
                            !can_quote_latest,
                            t,
                        )
                        .when(can_quote_latest, |btn| {
                            btn.on_click(cx.listener(move |this, _, window, cx| {
                                this.quote_latest_into_side(session_idx, window, cx);
                            }))
                        }),
                    )
                    .child(
                        context_tool_button(
                            "side-clear",
                            "Delete02Icon",
                            t.tr("Clear", "清空"),
                            !can_clear,
                            t,
                        )
                        .when(can_clear, |btn| {
                            btn.on_click(cx.listener(move |this, _, window, cx| {
                                this.clear_side_session(session_idx, window, cx);
                            }))
                        }),
                    ),
            );

        let scroll_body = if needs_pick {
            self.render_side_pick_agent(session_idx, own_agent, origin, picked_fallback, t, cx)
        } else {
            self.render_side_empty_state(
                session_idx,
                own_agent,
                effective_agent,
                is_own_agent,
                origin,
                base_route,
                override_cfg,
                &session_title,
                has_any_messages,
                turn_count,
                t,
                cx,
            )
        };

        let target_ph = side_placeholder(has_any_messages, session_running, t);
        if input.read(cx).presentation().placeholder().as_ref() != target_ph {
            input.update(cx, |state, cx| state.set_placeholder(target_ph, window, cx));
        }

        let input_el = side::input(session_idx, &input, h, t, cx);

        let controls_bar = self.render_side_controls_bar(
            session_idx,
            w,
            own_agent,
            effective_agent,
            is_own_agent,
            origin,
            override_cfg,
            open_menu,
            has_payload,
            has_any_messages,
            t,
            cx,
        );

        let mut box_card = col()
            .w_full()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(14.))
            .bg(t.c("thread-card"))
            .shadow(card_ring_shadow(t));

        if let Some(quoted) = quote.as_ref() {
            box_card = box_card.child(
                row()
                    .w_full()
                    .items_start()
                    .gap(px(6.))
                    .pl(px(4.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .items_stretch()
                            .child(
                                div()
                                    .w(px(2.))
                                    .flex_shrink_0()
                                    .rounded(px(1.))
                                    .bg(t.c("border-strong")),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .pl(px(8.))
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(t.c("text-secondary"))
                                    .line_clamp(2)
                                    .child(quoted.clone()),
                            ),
                    )
                    .child(
                        context_tool_button(
                            "side-remove-quote",
                            "Cancel01Icon",
                            t.tr("Remove the quote", "去掉引用"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                                s.quote = None;
                                cx.notify();
                            }
                        })),
                    ),
            );
        }

        box_card = box_card
            .child(
                div()
                    .w_full()
                    .min_h(px(30.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .child(input_el),
            )
            .child(controls_bar);

        let shortcut_close = if t.zh {
            format!("{} 收起", self.settings.shortcuts.label("sideChat"))
        } else {
            format!("{} hides", self.settings.shortcuts.label("sideChat"))
        };

        let mut footer = col()
            .w_full()
            .flex_shrink_0()
            .gap(px(8.))
            .px(px(12.))
            .pb(px(12.))
            .child(box_card);

        if let Some(active_banner) = banner {
            footer = footer.child(self.render_side_banner(
                session_idx,
                origin,
                active_banner,
                has_payload,
                t,
                cx,
            ));
        }

        footer = footer.child(
            row()
                .w_full()
                .justify_between()
                .gap(px(8.))
                .px(px(4.))
                .text_size(px(11.))
                .line_height(px(15.))
                .text_color(t.c("text-tertiary"))
                .child(div().min_w_0().truncate().child(t.tr(
                    "Enter asks · Esc back to the conversation",
                    "Enter 问 · Esc 回到对话",
                )))
                .child(div().flex_shrink_0().child(shortcut_close)),
        );

        let input_for_esc = input.clone();
        let mut root = col()
            .id("side-chat-rail")
            .relative()
            .w(px(w))
            .h(px(h))
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(t.c("bg-app"))
            .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    let focused = input_for_esc.read(cx).focus_handle(cx).is_focused(window);
                    if this.channels.open_menu.is_some() {
                        cx.stop_propagation();
                        this.channels.open_menu = None;
                        cx.notify();
                    } else if focused {
                        cx.stop_propagation();
                        this.composer.focus(window, cx);
                    }
                }
            }))
            .child(context_bar)
            .child(
                col()
                    .id("side-chat-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(16.))
                    .pt(px(4.))
                    .pb(px(16.))
                    .overflow_y_scroll()
                    .child(scroll_body),
            )
            .child(footer);

        if let Some(menu_kind) = open_menu {
            root = root
                .child(
                    div()
                        .id("side-menu-backdrop")
                        .absolute()
                        .inset_0()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.channels.open_menu = None;
                                cx.notify();
                            }),
                        ),
                )
                .child(self.render_side_popover(
                    session_idx,
                    menu_kind,
                    w,
                    h,
                    own_agent,
                    is_own_agent,
                    origin,
                    override_cfg,
                    t,
                    cx,
                ));
        }

        root.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_side_empty_state(
        &self,
        session_idx: usize,
        own_agent: &'static str,
        effective_agent: &'static str,
        is_own_agent: bool,
        origin: SessionOrigin,
        base_route: SideRoute,
        override_cfg: SideOverride,
        session_title: &str,
        has_any_messages: bool,
        turn_count: usize,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let effective_name = agent_display_name(effective_agent, origin, is_own_agent, t);
        let own_name = agent_display_name(own_agent, origin, true, t);
        let is_cross = override_cfg.agent_mark.is_some() && !is_own_agent;
        let claude_forked = !is_cross
            && base_route == SideRoute::Claude
            && (override_cfg
                .model_index
                .is_some_and(|idx| Some(idx) != default_model_index(own_agent, origin, true))
                || override_cfg
                    .effort
                    .is_some_and(|eff| eff != SideEffort::High));

        let display_route = if is_cross || base_route == SideRoute::None {
            SideRoute::Hidden
        } else if claude_forked {
            SideRoute::Fork
        } else {
            base_route
        };

        let title = if t.zh {
            format!("问 {effective_name} 一句")
        } else {
            format!("Ask {effective_name}")
        };

        let bullets: [String; 4] = match display_route {
            SideRoute::Claude => [
                t.tr(
                    "Sees this session's whole conversation so far, the running turn included; only the reply still being written is missing",
                    "看得到这个会话到现在的全部对话，连正在跑的这一轮，只缺还在写的那条回复",
                )
                .to_string(),
                t.tr(
                    "Does not interrupt it, and nothing enters the conversation",
                    "不打断它，问答也不进对话",
                )
                .to_string(),
                t.tr(
                    "No tools; to read files or run commands, ask in the main conversation",
                    "不用工具；要查文件、跑命令，请在主对话里说",
                )
                .to_string(),
                t.tr(
                    "Uses this session's plan and its prompt cache; Claude Code does not report side chat usage, so the Usage page leaves it out",
                    "用这个会话的额度、和主会话共用缓存；Claude Code 不单独报侧聊的用量，用量页里没有这部分",
                )
                .to_string(),
            ],
            SideRoute::Codex => [
                t.tr(
                    "Sees the whole conversation so far, the finished parts of the running turn included",
                    "看得到这个会话到现在的全部对话，连正在跑的这一轮已做完的部分",
                )
                .to_string(),
                t.tr(
                    "Does not interrupt it, and nothing enters the conversation",
                    "不打断它，问答也不进对话",
                )
                .to_string(),
                t.tr(
                    "Can read files and run read-only commands; changes nothing and asks for no approval",
                    "能读文件、跑只读命令，不改东西、不问授权",
                )
                .to_string(),
                t.tr(
                    "Uses this session's plan and shares its prompt cache",
                    "用这个会话的额度、和主会话共用缓存",
                )
                .to_string(),
            ],
            SideRoute::Fork => [
                if t.zh {
                    format!("{effective_name} 把这个会话复制一份来答，Kettu 答完就删掉这份副本")
                } else {
                    format!(
                        "{effective_name} forks this session to answer, and Kettu removes the fork after"
                    )
                },
                t.tr(
                    "Sees the whole conversation so far; a tool call still running may be missing",
                    "看得到到现在的全部对话；还在跑的那个工具调用不一定带上",
                )
                .to_string(),
                t.tr(
                    "Shares part of the session's prompt cache; the fork takes a few seconds to open",
                    "和主会话共用一部分缓存；复制要几秒",
                )
                .to_string(),
                t.tr(
                    "Does not interrupt it, and nothing enters the conversation",
                    "不打断它，问答也不进对话",
                )
                .to_string(),
            ],
            SideRoute::Hidden | SideRoute::None => {
                let subject = if base_route == SideRoute::None {
                    own_name
                } else {
                    effective_name
                };
                [
                    if t.zh {
                        format!(
                            "{subject} 没有自带的侧问，也不能复制会话，Kettu 开一个用完即删的临时会话来答"
                        )
                    } else {
                        format!(
                            "{subject} has no side question or fork of its own: Kettu opens a temporary session to answer and removes it after"
                        )
                    },
                    t.tr(
                        "It gets the whole conversation when it fits the model's window, else the first request and the latest turns, and says which",
                        "放得下模型的窗口就带上全部对话，放不下带第一条请求和最近的几轮，并写明带了多少",
                    )
                    .to_string(),
                    t.tr(
                        "It shares no cache with the session: the first question pays for that conversation in full and takes a few seconds; follow-ups get cheaper",
                        "和主会话不共用缓存，第一问要全价付这段对话、慢几秒，追问会便宜下来",
                    )
                    .to_string(),
                    t.tr(
                        "Does not interrupt it, and nothing enters the conversation",
                        "不打断它，问答也不进对话",
                    )
                    .to_string(),
                ]
            }
        };

        let mut list = col().gap(px(7.)).pl(px(2.));
        for line in bullets {
            list = list.child(
                row()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div()
                            .mt(px(7.))
                            .size(px(4.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(t.c("text-tertiary")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(t.c("text-secondary"))
                            .child(line),
                    ),
            );
        }

        let context_summary = if !has_any_messages {
            t.tr("The session has no conversation yet", "会话还没有对话")
                .to_string()
        } else {
            match origin {
                SessionOrigin::FakeHost => {
                    if t.zh {
                        format!("测试主机（Fake agent）· 当前会话共 {turn_count} 条消息")
                    } else {
                        format!("Fake agent (test-host) · {turn_count} messages in session")
                    }
                }
                SessionOrigin::DemoExample => {
                    if t.zh {
                        format!("示例会话「{session_title}」· {turn_count} 条示例消息")
                    } else {
                        format!("Example session “{session_title}” · {turn_count} demo messages")
                    }
                }
                SessionOrigin::LocalIsolated => {
                    if t.zh {
                        format!("本地内存预览 · {turn_count} 条本地消息（未连接主机）")
                    } else {
                        format!(
                            "Local in-memory preview · {turn_count} local messages (no host connected)"
                        )
                    }
                }
            }
        };

        let mut empty = col()
            .my_auto()
            .w_full()
            .gap(px(12.))
            .px(px(4.))
            .py(px(20.))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon(
                        effective_agent,
                        16.,
                        agent_mark_color(effective_agent, origin, is_own_agent, t),
                    ))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    ),
            )
            .child(list)
            .child(
                div()
                    .pt(px(2.))
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(t.c("text-tertiary"))
                    .child(context_summary),
            );

        if base_route == SideRoute::None && override_cfg.agent_mark.is_none() {
            let by_line = if t.zh {
                format!("由 {effective_name} 回答")
            } else {
                format!("Answered by {effective_name}")
            };
            empty = empty
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.c("text-secondary"))
                        .child(by_line),
                )
                .child(
                    row().child(
                        div()
                            .id("side-change-fallback-agent")
                            .cursor_pointer()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("control-on"))
                            .hover(|s| s.opacity(0.82))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                                    s.changing_fallback = true;
                                    cx.notify();
                                }
                            }))
                            .child(t.tr("Answer with another agent", "换一个智能体来答")),
                    ),
                );
        }

        empty
    }

    fn render_side_pick_agent(
        &self,
        session_idx: usize,
        own_agent: &'static str,
        origin: SessionOrigin,
        picked: &'static str,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let own_name = agent_display_name(own_agent, origin, true, t);
        let picked_name = agent_display_name(picked, origin, false, t);
        let title = if t.zh {
            format!("{own_name} 还不能侧聊")
        } else {
            format!("{own_name} cannot side chat yet")
        };
        let cost = if t.zh {
            format!(
                "花的是 {picked_name} 的额度；放得下就带上全部对话，放不下带第一条请求和最近的几轮。"
            )
        } else {
            format!(
                "Uses {picked_name}'s plan; it carries the whole conversation when it fits, else the first request and the latest turns."
            )
        };

        let mut choices = row().flex_wrap().gap(px(6.));
        for (idx, candidate) in ANSWER_AGENTS.into_iter().enumerate() {
            let selected = candidate == picked;
            choices = choices.child(
                row()
                    .id(("side-pick-agent", idx))
                    .h(px(28.))
                    .px(px(9.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(selected, |s| {
                        s.bg(t.c("control-on-tint"))
                            .border_1()
                            .border_color(t.c("control-on").opacity(0.32))
                            .text_color(t.c("control-on"))
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |s| {
                        s.bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .text_color(t.c("text-primary"))
                            .hover(|h| h.bg(t.c("bg-hover")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                            s.picked_fallback = candidate;
                            s.changing_fallback = false;
                            cx.notify();
                        }
                    }))
                    .child(icon(
                        candidate,
                        14.,
                        agent_mark_color(candidate, origin, false, t),
                    ))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .child(agent_display_name(candidate, origin, false, t)),
                    ),
            );
        }

        col()
            .my_auto()
            .w_full()
            .gap(px(12.))
            .px(px(4.))
            .py(px(20.))
            .child(
                row()
                    .gap(px(8.))
                    .child(icon(
                        own_agent,
                        16.,
                        agent_mark_color(own_agent, origin, true, t),
                    ))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Its temporary sessions are not removed cleanly and would stay in its own history. Another agent can answer, given this session's conversation.",
                        "它开的临时会话现在删不干净，会留在它自己的会话历史里。可以换一个智能体来答，Kettu 带上这个会话的对话。",
                    )),
            )
            .child(
                col()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(px(12.))
                    .bg(t.c("thread-card"))
                    .shadow(card_ring_shadow(t))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-secondary"))
                            .child(t.tr("Answer with", "选择回答智能体")),
                    )
                    .child(choices)
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(t.c("text-tertiary"))
                            .child(cost),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_side_controls_bar(
        &self,
        session_idx: usize,
        pane_w: f32,
        own_agent: &'static str,
        effective_agent: &'static str,
        is_own_agent: bool,
        origin: SessionOrigin,
        override_cfg: SideOverride,
        open_menu: Option<SideMenu>,
        has_payload: bool,
        has_any_messages: bool,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let model_overridden = override_cfg.has_model_override();
        let resolved_model_idx = override_cfg
            .model_index
            .or_else(|| default_model_index(effective_agent, origin, is_own_agent));
        let model_label = if is_own_agent && origin == SessionOrigin::FakeHost && !model_overridden
        {
            t.tr("Fake", "模拟")
        } else if let Some(idx) = resolved_model_idx {
            SIDE_MODELS[idx].short_name
        } else if !model_overridden {
            t.tr("Follow session", "跟随会话")
        } else {
            agent_display_name(effective_agent, origin, is_own_agent, t)
        };

        let effort_overridden = override_cfg.effort.is_some();
        let effort_label = override_cfg
            .effort
            .map_or_else(|| SideEffort::High.label(t), |e| e.label(t));
        let compact_controls = pane_w < 355.0;

        let attach_label = t.tr("Add image", "添加图片");
        let attach_btn = row()
            .id("side-attach-image")
            .role(gpui::Role::Button)
            .aria_label(attach_label)
            .size(px(26.))
            .flex_shrink_0()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .hover(|s| s.bg(t.c("bg-hover")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .tooltip(move |window, cx| Tooltip::new(attach_label).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                    s.banner = Some(if has_any_messages {
                        SideBanner::ImagesUnavailable
                    } else {
                        SideBanner::NoMessagesBlocked
                    });
                }
                this.notice(
                    if has_any_messages {
                        t.tr(
                            "Image attachments in side chat require the host image store (unavailable in preview).",
                            "侧聊图片编码与存储需要完整 agent-host 支持（当前预览未启用）。",
                        )
                    } else {
                        t.tr(
                            "Start a conversation first; side-chat image storage is unavailable without agent-host.",
                            "当前会话尚无消息且未接入 agent-host 图片存储。",
                        )
                    },
                    cx,
                );
            }))
            .child(icon("Image01Icon", 15., t.c("text-tertiary")));

        let model_tip = if !model_overridden && is_own_agent {
            if t.zh {
                format!("模型：{model_label}（跟随当前会话）")
            } else {
                format!("Model: {model_label} (following current session)")
            }
        } else if !is_own_agent {
            let agent_name = agent_display_name(effective_agent, origin, false, t);
            if t.zh {
                format!("{agent_name} · {model_label}（临时会话）")
            } else {
                format!("{agent_name} · {model_label} (temporary session)")
            }
        } else {
            let agent_name = agent_display_name(own_agent, origin, true, t);
            if t.zh {
                format!("模型：{agent_name} · {model_label}")
            } else {
                format!("Model: {agent_name} · {model_label}")
            }
        };

        let model_btn = row()
            .id("side-ctrl-model")
            .role(gpui::Role::Button)
            .h(px(24.))
            .max_w(px(if compact_controls { 126. } else { 164. }))
            .min_w_0()
            .px(px(7.))
            .gap(px(4.))
            .rounded(px(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .tooltip(move |window, cx| Tooltip::new(model_tip.clone()).build(window, cx))
            .when(model_overridden, |s| {
                s.bg(t.c("control-on-tint"))
                    .border_1()
                    .border_color(t.c("control-on").opacity(0.28))
                    .text_color(t.c("control-on"))
            })
            .when(!model_overridden, |s| {
                s.text_color(t.c("text-secondary"))
                    .when(open_menu == Some(SideMenu::Model), |o| {
                        o.bg(t.c("bg-hover")).text_color(t.c("text-primary"))
                    })
                    .hover(|h| h.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.channels.open_menu = if this.channels.open_menu == Some(SideMenu::Model) {
                        None
                    } else {
                        Some(SideMenu::Model)
                    };
                    cx.notify();
                }),
            )
            .child(icon(
                effective_agent,
                13.,
                if model_overridden {
                    t.c("control-on")
                } else {
                    agent_mark_color(effective_agent, origin, is_own_agent, t)
                },
            ))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .child(model_label),
            )
            .child(icon(
                "ArrowDown01Icon",
                12.,
                if model_overridden {
                    t.c("control-on").opacity(0.75)
                } else {
                    t.c("text-tertiary")
                },
            ));

        let effort_tip = if effort_overridden {
            if t.zh {
                format!("思考深度：{effort_label}")
            } else {
                format!("Reasoning effort: {effort_label}")
            }
        } else if t.zh {
            format!("思考深度：{effort_label}（跟随当前会话）")
        } else {
            format!("Reasoning effort: {effort_label} (following current session)")
        };

        let effort_btn = row()
            .id("side-ctrl-effort")
            .role(gpui::Role::Button)
            .h(px(24.))
            .px(px(7.))
            .gap(px(4.))
            .rounded(px(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .tooltip(move |window, cx| Tooltip::new(effort_tip.clone()).build(window, cx))
            .when(effort_overridden, |s| {
                s.bg(t.c("control-on-tint"))
                    .border_1()
                    .border_color(t.c("control-on").opacity(0.28))
                    .text_color(t.c("control-on"))
            })
            .when(!effort_overridden, |s| {
                s.text_color(t.c("text-secondary"))
                    .when(open_menu == Some(SideMenu::Effort), |o| {
                        o.bg(t.c("bg-hover")).text_color(t.c("text-primary"))
                    })
                    .hover(|h| h.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.channels.open_menu = if this.channels.open_menu == Some(SideMenu::Effort) {
                        None
                    } else {
                        Some(SideMenu::Effort)
                    };
                    cx.notify();
                }),
            )
            .child(icon(
                "AiBrain01Icon",
                13.,
                if effort_overridden {
                    t.c("control-on")
                } else {
                    t.c("text-secondary")
                },
            ))
            .when(!compact_controls, |s| {
                s.child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(effort_label),
                )
            })
            .child(icon(
                "ArrowDown01Icon",
                12.,
                if effort_overridden {
                    t.c("control-on").opacity(0.75)
                } else {
                    t.c("text-tertiary")
                },
            ));

        let mut ctrls = row()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(model_btn)
            .child(effort_btn);

        if effective_agent == "CodexMark" && (!is_own_agent || origin != SessionOrigin::FakeHost) {
            let fast_on = override_cfg.fast == Some(true);
            let fast_tip = if fast_on {
                t.tr("Fast mode: On", "快速模式：已开启")
            } else {
                t.tr("Fast mode: Off", "快速模式：已关闭")
            };
            ctrls = ctrls.child(
                row()
                    .id("side-ctrl-fast")
                    .role(gpui::Role::Button)
                    .h(px(24.))
                    .px(px(6.))
                    .gap(px(3.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .tooltip(move |window, cx| Tooltip::new(fast_tip).build(window, cx))
                    .when(fast_on, |s| {
                        s.bg(t.c("control-on-tint"))
                            .border_1()
                            .border_color(t.c("control-on").opacity(0.28))
                            .text_color(t.c("control-on"))
                    })
                    .when(!fast_on, |s| {
                        s.text_color(t.c("text-secondary"))
                            .hover(|h| h.bg(t.c("bg-hover")).text_color(t.c("text-primary")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                            s.override_cfg.fast = if s.override_cfg.fast == Some(true) {
                                None
                            } else {
                                Some(true)
                            };
                            cx.notify();
                        }
                    }))
                    .child(icon(
                        "FlashIcon",
                        13.,
                        if fast_on {
                            t.c("control-on")
                        } else {
                            t.c("text-secondary")
                        },
                    ))
                    .when(pane_w >= 410.0, |s| {
                        s.child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .child(t.tr("Fast", "快速")),
                        )
                    }),
            );
        }

        let backfill_label = t.tr(
            "Quote in composer (move draft to main session)",
            "回填到主会话输入框",
        );
        let backfill_btn = row()
            .id("side-backfill-composer")
            .role(gpui::Role::Button)
            .aria_label(backfill_label)
            .h(px(26.))
            .px(px(7.))
            .gap(px(4.))
            .flex_shrink_0()
            .rounded(px(8.))
            .focusable()
            .tab_stop(has_payload)
            .tooltip(move |window, cx| Tooltip::new(backfill_label).build(window, cx))
            .when(has_payload, |s| {
                s.cursor_pointer()
                    .bg(t.c("bg-subtle"))
                    .text_color(t.c("text-secondary"))
                    .hover(|h| h.bg(t.c("bg-selected")).text_color(t.c("text-primary")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.backfill_side_to_composer(session_idx, window, cx);
                    }))
            })
            .when(!has_payload, |s| {
                s.cursor_default()
                    .opacity(0.38)
                    .text_color(t.c("text-tertiary"))
            })
            .child(icon(
                "QuoteDownIcon",
                13.,
                if has_payload {
                    t.c("text-secondary")
                } else {
                    t.c("text-disabled")
                },
            ))
            .when(pane_w >= 400.0, |s| {
                s.child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(t.tr("To composer", "回填主会话")),
                )
            });

        let send_label = t.tr("Ask", "问");
        let send_btn = row()
            .id("side-send-btn")
            .role(gpui::Role::Button)
            .aria_label(send_label)
            .size(px(28.))
            .flex_shrink_0()
            .justify_center()
            .rounded_full()
            .focusable()
            .tab_stop(has_payload)
            .tooltip(move |window, cx| Tooltip::new(send_label).build(window, cx))
            .when(has_payload, |s| {
                s.cursor_pointer()
                    .bg(t.c("switch-on"))
                    .hover(|h| h.bg(t.c("control-on")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.submit_side_question(session_idx, window, cx);
                    }))
            })
            .when(!has_payload, |s| s.cursor_default().bg(t.c("bg-subtle")))
            .child(icon(
                "ArrowUp02Icon",
                15.,
                if has_payload {
                    t.c("on-fill")
                } else {
                    t.c("text-tertiary").opacity(0.52)
                },
            ));

        row()
            .w_full()
            .min_w_0()
            .gap(px(4.))
            .child(attach_btn)
            .child(ctrls)
            .child(backfill_btn)
            .child(send_btn)
    }

    fn render_side_banner(
        &self,
        session_idx: usize,
        origin: SessionOrigin,
        banner: SideBanner,
        has_payload: bool,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_error = matches!(banner, SideBanner::NoMessagesBlocked);
        let text = match banner {
            SideBanner::NoMessagesBlocked => t.tr(
                "This session has no conversation messages yet; side chat cannot run.",
                "当前会话尚无对话消息，无法执行侧聊提问。",
            ),
            SideBanner::HostUnavailable => match origin {
                SessionOrigin::FakeHost => t.tr("Side chat is unavailable.", "侧聊暂不可用。"),
                SessionOrigin::DemoExample => t.tr(
                    "Example session (demo mode) is not connected to agent-host. No fake answer was generated.",
                    "当前为内置示例会话（demo 模式），未连接 agent-host，未生成任何伪造回复。",
                ),
                SessionOrigin::LocalIsolated => t.tr(
                    "Local isolated preview is not connected to agent-host (sessions.sideAsk).",
                    "本地隔离预览未连接 agent-host（sessions.sideAsk）。",
                ),
            },
            SideBanner::ImagesUnavailable => t.tr(
                "Image encoding and blob storage require agent-host in non-isolated mode.",
                "侧聊图片编码与存储需要非隔离模式的 agent-host 支持。",
            ),
        };

        row()
            .w_full()
            .items_start()
            .gap(px(8.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(10.))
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
            .child(div().mt(px(2.)).flex_shrink_0().child(icon(
                "Alert02Icon",
                14.,
                if is_error {
                    t.c("danger")
                } else {
                    t.c("attention")
                },
            )))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(if is_error {
                                t.c("danger")
                            } else {
                                t.c("text-secondary")
                            })
                            .child(text),
                    )
                    .when(has_payload, |c| {
                        c.child(
                            row().child(
                                div()
                                    .id("side-banner-backfill")
                                    .cursor_pointer()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .hover(|s| s.opacity(0.82))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.backfill_side_to_composer(session_idx, window, cx);
                                    }))
                                    .child(
                                        t.tr("Move draft to main composer", "将草稿回填到主输入框"),
                                    ),
                            ),
                        )
                    }),
            )
            .child(
                context_tool_button(
                    "side-dismiss-banner",
                    "Cancel01Icon",
                    t.tr("Dismiss", "关闭提示"),
                    false,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                        s.banner = None;
                        cx.notify();
                    }
                })),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_side_popover(
        &self,
        session_idx: usize,
        menu_kind: SideMenu,
        pane_w: f32,
        pane_h: f32,
        own_agent: &'static str,
        is_own_agent: bool,
        origin: SessionOrigin,
        override_cfg: SideOverride,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let width = (pane_w - 24.0).clamp(188.0, 256.0);
        let max_height = (pane_h - 116.0).max(140.0);

        let mut menu = col()
            .id("side-popover-card")
            .occlude()
            .absolute()
            .left(px(12.))
            .bottom(px(82.))
            .w(px(width))
            .max_h(px(max_height))
            .p(px(5.))
            .gap(px(2.))
            .overflow_y_scroll()
            .rounded(px(12.))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        match menu_kind {
            SideMenu::Model => {
                let following = !override_cfg.has_model_override();
                let own_default_short = if origin == SessionOrigin::FakeHost {
                    Some(t.tr("Fake agent", "模拟智能体"))
                } else {
                    default_model_index(own_agent, origin, true)
                        .map(|idx| SIDE_MODELS[idx].short_name)
                };

                menu = menu.child(
                    row()
                        .id("side-model-follow")
                        .w_full()
                        .min_h(px(32.))
                        .px(px(8.))
                        .py(px(4.))
                        .gap(px(8.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                                s.override_cfg.agent_mark = None;
                                s.override_cfg.model_index = None;
                            }
                            this.channels.open_menu = None;
                            cx.notify();
                        }))
                        .child(
                            row()
                                .size(px(14.))
                                .justify_center()
                                .flex_shrink_0()
                                .when(following, |c| {
                                    c.child(icon("Tick02Icon", 13., t.c("control-on")))
                                }),
                        )
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(t.c("text-primary"))
                                        .truncate()
                                        .child(t.tr("Follow current session", "跟随当前会话")),
                                )
                                .when_some(own_default_short, |c, sub| {
                                    c.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(t.c("text-tertiary"))
                                            .truncate()
                                            .child(sub),
                                    )
                                }),
                        ),
                );

                let own_models = models_for_agent(own_agent, origin, true);
                if !own_models.is_empty() {
                    menu = menu
                        .child(div().my(px(3.)).h(px(1.)).w_full().bg(t.c("border-subtle")))
                        .child(
                            div()
                                .px(px(8.))
                                .py(px(3.))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-tertiary"))
                                .child(agent_display_name(own_agent, origin, true, t)),
                        );

                    for (idx, opt) in own_models {
                        let selected = is_own_agent && override_cfg.model_index == Some(idx);
                        menu = menu.child(
                            row()
                                .id(("side-own-model", idx))
                                .w_full()
                                .min_h(px(34.))
                                .px(px(8.))
                                .py(px(4.))
                                .gap(px(8.))
                                .rounded(px(7.))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(s) =
                                        this.channels.side_sessions.get_mut(&session_idx)
                                    {
                                        s.override_cfg.agent_mark = None;
                                        s.override_cfg.model_index = Some(idx);
                                    }
                                    this.channels.open_menu = None;
                                    cx.notify();
                                }))
                                .child(
                                    row()
                                        .size(px(14.))
                                        .justify_center()
                                        .flex_shrink_0()
                                        .when(selected, |c| {
                                            c.child(icon("Tick02Icon", 13., t.c("control-on")))
                                        }),
                                )
                                .child(icon(
                                    own_agent,
                                    14.,
                                    agent_mark_color(own_agent, origin, true, t),
                                ))
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .text_color(t.c("text-primary"))
                                                .truncate()
                                                .child(opt.full_name),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(t.c("text-tertiary"))
                                                .truncate()
                                                .child(t.tr(opt.qualifier_en, opt.qualifier_zh)),
                                        ),
                                ),
                        );
                    }
                }

                menu = menu
                    .child(div().my(px(3.)).h(px(1.)).w_full().bg(t.c("border-subtle")))
                    .child(
                        row()
                            .justify_between()
                            .px(px(8.))
                            .py(px(3.))
                            .text_size(px(11.))
                            .text_color(t.c("text-tertiary"))
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t.tr("Other agents", "其他智能体")),
                            )
                            .child(div().child(t.tr("Temporary session", "临时会话"))),
                    );

                for (idx, candidate) in ANSWER_AGENTS.into_iter().enumerate() {
                    if origin != SessionOrigin::FakeHost && candidate == own_agent {
                        continue;
                    }
                    let selected = override_cfg.agent_mark == Some(candidate);
                    let default_idx = default_model_index(candidate, origin, false);
                    menu = menu.child(
                        row()
                            .id(("side-other-agent", idx))
                            .w_full()
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                                    s.override_cfg.agent_mark = Some(candidate);
                                    s.override_cfg.model_index = default_idx;
                                    if candidate != "CodexMark" {
                                        s.override_cfg.fast = None;
                                    }
                                }
                                this.channels.open_menu = None;
                                cx.notify();
                            }))
                            .child(
                                row()
                                    .size(px(14.))
                                    .justify_center()
                                    .flex_shrink_0()
                                    .when(selected, |c| {
                                        c.child(icon("Tick02Icon", 13., t.c("control-on")))
                                    }),
                            )
                            .child(icon(
                                candidate,
                                14.,
                                agent_mark_color(candidate, origin, false, t),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(agent_display_name(candidate, origin, false, t)),
                            ),
                    );
                }
            }
            SideMenu::Effort => {
                let follow_label = if is_own_agent && override_cfg.model_index.is_none() {
                    if t.zh {
                        format!("跟随会话（{}）", SideEffort::High.label(t))
                    } else {
                        format!("Follow session ({})", SideEffort::High.label(t))
                    }
                } else {
                    t.tr("Agent default", "智能体默认").to_string()
                };

                menu = menu
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Reasoning effort", "思考深度")),
                    )
                    .child(
                        row()
                            .id("side-effort-follow")
                            .w_full()
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                                    s.override_cfg.effort = None;
                                }
                                this.channels.open_menu = None;
                                cx.notify();
                            }))
                            .child(
                                row()
                                    .size(px(14.))
                                    .justify_center()
                                    .flex_shrink_0()
                                    .when(override_cfg.effort.is_none(), |c| {
                                        c.child(icon("Tick02Icon", 13., t.c("control-on")))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(follow_label),
                            ),
                    )
                    .child(div().my(px(3.)).h(px(1.)).w_full().bg(t.c("border-subtle")));

                for (idx, level) in SideEffort::ALL.into_iter().enumerate() {
                    let selected = override_cfg.effort == Some(level);
                    menu = menu.child(
                        row()
                            .id(("side-effort-level", idx))
                            .w_full()
                            .h(px(30.))
                            .px(px(8.))
                            .gap(px(8.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(s) = this.channels.side_sessions.get_mut(&session_idx) {
                                    s.override_cfg.effort = Some(level);
                                }
                                this.channels.open_menu = None;
                                cx.notify();
                            }))
                            .child(
                                row()
                                    .size(px(14.))
                                    .justify_center()
                                    .flex_shrink_0()
                                    .when(selected, |c| {
                                        c.child(icon("Tick02Icon", 13., t.c("control-on")))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(level.label(t)),
                            ),
                    );
                }
            }
        }

        menu
    }

    fn prefill_swarm_into_composer(
        &mut self,
        session_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self.session_origin();
        let has_messages = self
            .sessions
            .get(session_idx)
            .is_some_and(|s| !s.messages.is_empty());

        if !has_messages {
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
            .banner = Some(SwarmBanner::DraftPreparedInIsolation);
        let msg = match origin {
            SessionOrigin::FakeHost => self.theme.tr(
                "Drafted /swarm in main composer (Fake agent test-host does not spawn real Swarm workers).",
                "已在主输入框填入 /swarm 草稿（Fake agent 测试主机不派生真实 Swarm 成员）。",
            ),
            SessionOrigin::DemoExample => self.theme.tr(
                "Drafted /swarm in main composer (example session; no agent-host connected).",
                "已在主输入框填入 /swarm 草稿（示例会话未连接 agent-host，无法启动真实 Swarm）。",
            ),
            SessionOrigin::LocalIsolated => self.theme.tr(
                "Drafted /swarm in main composer (local preview; live Swarm requires agent-host).",
                "已在主输入框填入 /swarm 草稿（本地预览未连接 agent-host，无法启动真实 Swarm）。",
            ),
        };
        self.notice(msg, cx);
    }

    fn render_swarm_channel(
        &mut self,
        w: f32,
        h: f32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let origin = self.session_origin();
        let session_idx = self.active;
        let state = self.channels.swarm_sessions.entry(session_idx).or_default();
        let lanes_open = state.lanes_open;
        let board_open = state.board_open;
        let board_only_you = state.board_only_you;
        let banner = state.banner;

        let (session_title, current_project, has_any_messages, posts) =
            if let Some(s) = self.sessions.get(session_idx) {
                (
                    s.title.clone(),
                    s.project.clone(),
                    !s.messages.is_empty(),
                    real_swarm_posts(&s.messages),
                )
            } else {
                (
                    t.tr("Untitled Swarm", "未命名 Swarm").to_string(),
                    String::new(),
                    false,
                    Vec::new(),
                )
            };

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

        let wide = w >= 680.0;
        let pad_x = if wide { 20.0 } else { 12.0 };
        let pad_top = if wide { 10.0 } else { 6.0 };
        let pad_bottom = if wide { 16.0 } else { 12.0 };
        let inner_w = (w - pad_x * 2.0).clamp(196.0, 880.0);

        let member_count_label = t.tr("0 members", "0 名成员");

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
                            .child(if session_title.trim().is_empty() {
                                t.tr("Untitled Swarm", "未命名 Swarm").to_string()
                            } else {
                                session_title
                            }),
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
                            .child(member_count_label),
                    ),
            )
            .child(
                row()
                    .flex_shrink_0()
                    .gap(px(5.))
                    .child(div().size(px(6.)).rounded_full().bg(t.c("text-tertiary")))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Idle", "空闲")),
                    ),
            );

        let empty_primary = match (has_any_messages, origin) {
            (false, _) => t.tr(
                "No Swarm is active — this session has no messages yet.",
                "当前会话尚无消息，未开启 Swarm 多代理协作。",
            ),
            (true, SessionOrigin::FakeHost) => t.tr(
                "No Swarm is active in this Fake agent session.",
                "当前模拟智能体（Fake）会话尚未开启 Swarm 多代理协作。",
            ),
            (true, SessionOrigin::DemoExample) => t.tr(
                "No Swarm is active in this example session.",
                "当前示例会话尚未开启 Swarm 多代理协作。",
            ),
            (true, SessionOrigin::LocalIsolated) => t.tr(
                "No Swarm is active in this session.",
                "当前会话尚未开启 Swarm 多代理协作。",
            ),
        };

        let empty_detail = match origin {
            SessionOrigin::FakeHost => t.tr(
                "Connected to Fake agent (test-host); real Swarm worker spawning is not supported here.",
                "当前连接为测试主机（Fake agent），不支持派生真实 Swarm 成员。",
            ),
            SessionOrigin::DemoExample => t.tr(
                "Built-in example session (demo mode) runs offline with no agent-host or Swarm workers.",
                "内置示例会话（demo 模式）在本地离线展示，不连接 agent-host，也不伪造 Swarm 成员。",
            ),
            SessionOrigin::LocalIsolated => t.tr(
                "Local isolated preview has no agent-host connection, so live Swarm coordination is unavailable.",
                "本地隔离预览未连接 agent-host，无法运行实时 Swarm 多代理协调。",
            ),
        };

        let mut lanes_section = col().w_full().gap(px(6.)).child(lanes_toggle);

        if lanes_open {
            lanes_section = lanes_section.child(
                col()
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
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .justify_center()
                            .gap(px(8.))
                            .pt(px(2.))
                            .child(
                                row()
                                    .id("swarm-prefill-composer")
                                    .role(gpui::Role::Button)
                                    .h(px(28.))
                                    .px(px(11.))
                                    .gap(px(6.))
                                    .rounded(px(7.))
                                    .focusable()
                                    .tab_stop(has_any_messages)
                                    .when(has_any_messages, |s| {
                                        s.cursor_pointer()
                                            .bg(t.c("primary-from"))
                                            .text_color(t.c("primary-foreground"))
                                            .hover(|h| h.bg(t.c("primary-hover-from")))
                                    })
                                    .when(!has_any_messages, |s| {
                                        s.cursor_default()
                                            .opacity(0.45)
                                            .bg(t.c("bg-subtle"))
                                            .text_color(t.c("text-tertiary"))
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.prefill_swarm_into_composer(session_idx, window, cx);
                                    }))
                                    .child(icon(
                                        "Share08Icon",
                                        13.,
                                        if has_any_messages {
                                            t.c("primary-foreground")
                                        } else {
                                            t.c("text-tertiary")
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(t.tr(
                                                "Draft /swarm in composer",
                                                "在主输入框起草 /swarm",
                                            )),
                                    ),
                            )
                            .child(
                                row()
                                    .id("swarm-sync-check")
                                    .role(gpui::Role::Button)
                                    .h(px(28.))
                                    .px(px(10.))
                                    .gap(px(6.))
                                    .rounded(px(7.))
                                    .cursor_pointer()
                                    .focusable()
                                    .tab_stop(true)
                                    .bg(t.c("bg-surface"))
                                    .border_1()
                                    .border_color(t.c("border-default"))
                                    .text_color(t.c("text-secondary"))
                                    .hover(|s| {
                                        s.bg(t.c("bg-hover")).text_color(t.c("text-primary"))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.channels
                                            .swarm_sessions
                                            .entry(session_idx)
                                            .or_default()
                                            .banner = Some(if has_any_messages {
                                            SwarmBanner::HostUnavailable
                                        } else {
                                            SwarmBanner::NoMessagesBlocked
                                        });
                                        this.notice(
                                            if !has_any_messages {
                                                t.tr(
                                                    "No messages in this session; Swarm sync unavailable.",
                                                    "当前会话无消息，无法同步 Swarm 状态。",
                                                )
                                            } else {
                                                match origin {
                                                    SessionOrigin::FakeHost => t.tr(
                                                        "Fake agent test-host does not expose sessions.swarm.",
                                                        "测试主机（Fake agent）未提供 sessions.swarm 接口。",
                                                    ),
                                                    SessionOrigin::DemoExample => t.tr(
                                                        "Example session (demo mode) is not connected to agent-host.",
                                                        "内置示例会话（demo 模式）未连接 agent-host。",
                                                    ),
                                                    SessionOrigin::LocalIsolated => t.tr(
                                                        "Swarm RPC (sessions.swarm) is unavailable without agent-host.",
                                                        "未连接 agent-host，无法调用 Swarm 接口（sessions.swarm）。",
                                                    ),
                                                }
                                            },
                                            cx,
                                        );
                                    }))
                                    .child(icon(
                                        "ArrowDataTransferHorizontalIcon",
                                        13.,
                                        t.c("text-tertiary"),
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(t.tr("Host status", "查看主机限制")),
                                    ),
                            ),
                    ),
            );
        }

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
                            .child(posts.len().to_string()),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(t.c("text-tertiary"))
                    .child(self.settings.shortcuts.label("toggleSwarm")),
            );

        let mut board_section = col().w_full().gap(px(6.)).child(board_toggle);

        if board_open {
            let filter_bar = row()
                .w_full()
                .gap(px(6.))
                .px(px(4.))
                .pb(px(4.))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .id("swarm-filter-everyone")
                        .h(px(24.))
                        .px(px(8.))
                        .rounded_full()
                        .cursor_pointer()
                        .when(!board_only_you, |s| {
                            s.bg(t.c("control-on-tint"))
                                .text_color(t.c("control-on"))
                                .font_weight(FontWeight::MEDIUM)
                        })
                        .when(board_only_you, |s| {
                            s.text_color(t.c("text-secondary"))
                                .hover(|h| h.bg(t.c("bg-hover")))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.channels
                                .swarm_sessions
                                .entry(session_idx)
                                .or_default()
                                .board_only_you = false;
                            cx.notify();
                        }))
                        .child(div().text_size(px(11.5)).child(t.tr("Everyone", "全部"))),
                )
                .child(
                    row()
                        .id("swarm-filter-you")
                        .h(px(24.))
                        .pl(px(5.))
                        .pr(px(8.))
                        .gap(px(5.))
                        .rounded_full()
                        .cursor_pointer()
                        .when(board_only_you, |s| {
                            s.bg(t.c("control-on-tint"))
                                .text_color(t.c("control-on"))
                                .font_weight(FontWeight::MEDIUM)
                        })
                        .when(!board_only_you, |s| {
                            s.text_color(t.c("text-secondary"))
                                .hover(|h| h.bg(t.c("bg-hover")))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.channels
                                .swarm_sessions
                                .entry(session_idx)
                                .or_default()
                                .board_only_you = true;
                            cx.notify();
                        }))
                        .child(
                            row()
                                .size(px(16.))
                                .justify_center()
                                .rounded_full()
                                .bg(t.c("control-on"))
                                .child(icon("UserIcon", 10., t.c("swarm-you-ink"))),
                        )
                        .child(div().text_size(px(11.5)).child(t.tr("You", "你"))),
                );

            let board_body = if posts.is_empty() || board_only_you {
                col().w_full().py(px(26.)).px(px(12.)).items_center().child(
                    div()
                        .text_center()
                        .text_size(px(12.5))
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("No messages yet.", "暂无消息。")),
                )
            } else {
                let mut stream = col().w_full().gap(px(6.)).pt(px(4.));
                for post in posts {
                    stream = stream.child(
                        col()
                            .w_full()
                            .gap(px(3.))
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(t.c("bg-subtle"))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-secondary"))
                                            .child(post.tool),
                                    )
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .text_color(t.c("text-tertiary"))
                                            .child(format!("#{}", post.seq)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(t.c("text-primary"))
                                    .child(post.summary),
                            ),
                    );
                }
                stream
            };

            board_section = board_section.child(
                col()
                    .w_full()
                    .gap(px(4.))
                    .p(px(8.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .bg(t.c("bg-app"))
                    .child(filter_bar)
                    .child(board_body),
            );
        }

        let mut column = col()
            .w(px(inner_w))
            .mx_auto()
            .gap(px(10.))
            .child(lanes_section)
            .child(board_section);

        if let Some(active_banner) = banner {
            let is_error = matches!(active_banner, SwarmBanner::NoMessagesBlocked);
            let banner_text = match active_banner {
                SwarmBanner::NoMessagesBlocked => t.tr(
                    "Action blocked: this session has no messages yet.",
                    "操作已拦截：当前会话还没有任何消息。",
                ),
                SwarmBanner::HostUnavailable => match origin {
                    SessionOrigin::FakeHost => t.tr(
                        "Fake agent (test-host) does not implement Swarm coordination RPC (sessions.swarm).",
                        "测试主机（Fake agent）未实现 Swarm 协调接口（sessions.swarm）。",
                    ),
                    SessionOrigin::DemoExample => t.tr(
                        "Example session (demo mode) runs without agent-host; no Swarm state exists.",
                        "内置示例会话（demo 模式）未连接 agent-host，不存在实时 Swarm 状态。",
                    ),
                    SessionOrigin::LocalIsolated => t.tr(
                        "Local isolated preview has no agent-host connection (sessions.swarm).",
                        "本地隔离预览未连接 agent-host（sessions.swarm）。",
                    ),
                },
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

        if sibling_sessions.len() > 1 {
            let section_kind = match origin {
                SessionOrigin::DemoExample => t.tr("Example sessions", "示例会话"),
                SessionOrigin::FakeHost | SessionOrigin::LocalIsolated => {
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
                        .child(icon(
                            agent_mark,
                            14.,
                            agent_mark_color(agent_mark, origin, true, t),
                        ))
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

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn route_and_note_follow_agent_origin_and_overrides() {
        assert_eq!(
            route_for_agent("ClaudeMark", SessionOrigin::DemoExample),
            SideRoute::Claude
        );
        assert_eq!(
            route_for_agent("CodexMark", SessionOrigin::LocalIsolated),
            SideRoute::Codex
        );
        assert_eq!(
            route_for_agent("OpenCodeMark", SessionOrigin::DemoExample),
            SideRoute::Fork
        );
        assert_eq!(
            route_for_agent("ClaudeMark", SessionOrigin::FakeHost),
            SideRoute::Hidden
        );
        assert_eq!(
            route_for_agent("CopilotMark", SessionOrigin::DemoExample),
            SideRoute::None
        );

        let en = test_theme(false);
        assert_eq!(
            effective_route_note(
                "ClaudeMark",
                SessionOrigin::DemoExample,
                SideRoute::Claude,
                SideOverride::default(),
                "ClaudeMark",
                en,
            ),
            "Not in the conversation · no tools"
        );
        assert_eq!(
            effective_route_note(
                "ClaudeMark",
                SessionOrigin::FakeHost,
                SideRoute::Hidden,
                SideOverride::default(),
                "ClaudeMark",
                en,
            ),
            "Not in the conversation · temporary session, removed after"
        );

        let forked = SideOverride {
            model_index: Some(1),
            ..Default::default()
        };
        assert_eq!(
            effective_route_note(
                "ClaudeMark",
                SessionOrigin::DemoExample,
                SideRoute::Claude,
                forked,
                "ClaudeMark",
                en,
            ),
            "Not in the conversation · temporary fork, removed after"
        );

        let cross = SideOverride {
            agent_mark: Some("CodexMark"),
            model_index: Some(3),
            ..Default::default()
        };
        assert_eq!(
            effective_route_note(
                "ClaudeMark",
                SessionOrigin::DemoExample,
                SideRoute::Claude,
                cross,
                "ClaudeMark",
                en,
            ),
            "Answered by Codex · temporary session"
        );
    }

    #[test]
    fn backfill_draft_formats_quotes_and_preserves_existing_text() {
        assert_eq!(compose_backfill_draft("", None, "   "), None);
        assert_eq!(
            compose_backfill_draft("", None, "Why UTC?"),
            Some("Why UTC?".to_string())
        );
        assert_eq!(
            compose_backfill_draft("", Some("Use local dates"), "Does DST break this?"),
            Some("> Use local dates\n\nDoes DST break this?".to_string())
        );
        assert_eq!(
            compose_backfill_draft("Existing draft", Some("Line 1\nLine 2"), "Check edge case"),
            Some("Existing draft\n\n> Line 1\n> Line 2\n\nCheck edge case".to_string())
        );
    }

    #[test]
    fn swarm_prefill_and_tool_detection_stay_accurate() {
        assert_eq!(prefill_swarm_command(""), "/swarm ");
        assert_eq!(
            prefill_swarm_command("audit timezone edge cases"),
            "/swarm audit timezone edge cases"
        );
        assert_eq!(
            prefill_swarm_command("/swarm existing brief"),
            "/swarm existing brief"
        );

        assert!(is_swarm_tool_title("swarm"));
        assert!(is_swarm_tool_title("Run post_message"));
        assert!(is_swarm_tool_title("read_board #general"));
        assert!(is_swarm_tool_title("swarm_wait"));
        assert!(!is_swarm_tool_title("Read  src/report.ts"));
        assert!(!is_swarm_tool_title("pnpm test"));
    }
}
