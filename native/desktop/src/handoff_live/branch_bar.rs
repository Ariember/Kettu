//! Inline multi-branch navigator bar and reusable native branch tree list
//! (mirrors upstream `branch-navigator.tsx` and `branch-navigator-model.ts`).
use gpui::{
    AnyElement, Context, Div, FontWeight, MouseButton, Role, ScrollHandle, Stateful, div,
    prelude::*, px,
};
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;

use super::{BranchNode, BranchesSection, error_label};
use crate::{
    Session, Workbench,
    host::live::Status as LiveStatus,
    ui::{Theme, col, icon, row, scrollbar},
};

const MAX_INDENT_DEPTH: u32 = 4;
const MAX_QUICK_PILLS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BranchBlockReason {
    Running,
    Starting,
    Rewound,
    Archived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SessionStatusTag {
    running: bool,
    waiting: bool,
    archived: bool,
    current: bool,
    host_status: Option<LiveStatus>,
}

impl SessionStatusTag {
    fn of(session: &Session) -> Self {
        Self {
            running: session.running,
            waiting: session.waiting,
            archived: session.archived,
            current: session.live.current(),
            host_status: session.host_info.status,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BranchesReply {
    pub action: String,
    pub version: u32,
    pub branches: BranchesSection,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DirectSwitchBranchReply {
    pub action: String,
    pub version: u32,
    pub branch_id: String,
    pub branches: BranchesSection,
}

#[derive(Default)]
pub(super) struct BranchBarState {
    pub row: Option<usize>,
    pub session_key: Option<String>,
    status_tag: Option<SessionStatusTag>,
    pub loaded: bool,
    pub loading: bool,
    pub dirty: bool,
    pub fetch_token: Option<u32>,
    pub version: u32,
    pub branches: BranchesSection,
    pub load_error: Option<String>,
    pub expanded: bool,
    pub switching_id: Option<String>,
    pub switch_token: Option<u32>,
    pub switch_error: Option<String>,
    pub scroll: ScrollHandle,
}

impl BranchBarState {
    pub(super) fn bind(
        &mut self,
        row: usize,
        session_key: Option<&str>,
        session: &Session,
    ) -> bool {
        let next_key = session_key.map(str::to_owned);
        let next_tag = Some(SessionStatusTag::of(session));
        if self.row != Some(row) || self.session_key != next_key {
            self.row = Some(row);
            self.session_key = next_key;
            self.status_tag = next_tag;
            self.loaded = false;
            self.loading = false;
            self.dirty = false;
            self.fetch_token = None;
            self.version = 0;
            self.branches = BranchesSection::default();
            self.load_error = None;
            self.expanded = false;
            self.switching_id = None;
            self.switch_token = None;
            self.switch_error = None;
            return true;
        }
        if self.status_tag != next_tag {
            self.status_tag = next_tag;
            if self.branches.supported || !self.loaded {
                self.dirty = true;
            }
        }
        false
    }

    pub(super) fn needs_fetch(&self) -> bool {
        !self.loading
            && self.switch_token.is_none()
            && (self.dirty || (!self.loaded && self.load_error.is_none()))
    }

    pub(super) fn sync_from_snapshot(
        &mut self,
        row: usize,
        session_key: Option<&str>,
        version: u32,
        branches: &BranchesSection,
    ) {
        if self.row == Some(row) && self.session_key.as_deref() == session_key {
            self.loaded = true;
            self.loading = false;
            self.dirty = false;
            self.fetch_token = None;
            self.version = version;
            self.branches = branches.clone();
            self.load_error = branches.error.clone();
        }
    }

    pub(super) fn mark_dirty_if_bound(&mut self, row: usize, session_key: Option<&str>) -> bool {
        if self.row != Some(row) || self.session_key.as_deref() != session_key {
            return false;
        }
        if self.branches.supported || !self.loaded {
            self.dirty = true;
            return true;
        }
        false
    }

    pub(super) fn receive_fetch(
        &mut self,
        row: usize,
        token: u32,
        session_key: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        if self.row != Some(row)
            || self.session_key.as_deref() != session_key
            || self.fetch_token != Some(token)
        {
            return false;
        }
        self.fetch_token = None;
        self.loading = false;
        self.dirty = false;
        self.loaded = true;
        match result {
            Ok(value) => match serde_json::from_value::<BranchesReply>(value) {
                Ok(reply) if reply.action == "branches" => {
                    self.version = reply.version;
                    self.load_error = reply.branches.error.clone();
                    self.branches = reply.branches;
                }
                _ => {
                    self.load_error = Some("request_failed".into());
                }
            },
            Err(code) => {
                self.load_error = Some(if code.trim().is_empty() {
                    "request_failed".into()
                } else {
                    code
                });
            }
        }
        true
    }

    pub(super) fn receive_switch(
        &mut self,
        row: usize,
        token: u32,
        session_key: Option<&str>,
        result: Result<Value, String>,
    ) -> Option<Result<String, String>> {
        if self.row != Some(row)
            || self.session_key.as_deref() != session_key
            || self.switch_token != Some(token)
        {
            return None;
        }
        self.switch_token = None;
        self.switching_id = None;
        match result {
            Ok(value) => match serde_json::from_value::<DirectSwitchBranchReply>(value) {
                Ok(reply) if reply.action == "switchBranch" && !reply.branch_id.is_empty() => {
                    self.version = reply.version;
                    self.branches = reply.branches;
                    self.load_error = None;
                    self.switch_error = None;
                    self.expanded = false;
                    Some(Ok(reply.branch_id))
                }
                _ => {
                    let code = "request_failed".to_owned();
                    self.switch_error = Some(code.clone());
                    Some(Err(code))
                }
            },
            Err(code) => {
                let code = if code.trim().is_empty() {
                    "request_failed".to_owned()
                } else {
                    code
                };
                if matches!(
                    code.as_str(),
                    "conflict" | "session_busy" | "session_closed"
                ) {
                    self.dirty = true;
                }
                self.switch_error = Some(code.clone());
                Some(Err(code))
            }
        }
    }

    pub(super) fn should_show_bar(&self) -> bool {
        if !self.branches.supported {
            return false;
        }
        self.branches.has_branches
            || self.branches.branch_count > 1
            || self.branches.nodes.len() > 1
            || self.expanded
            || self.switch_error.is_some()
    }
}

pub(super) fn block_reason(
    session: &Session,
    branches: &BranchesSection,
) -> Option<BranchBlockReason> {
    if session.archived || branches.reason.as_deref() == Some("archived") {
        return Some(BranchBlockReason::Archived);
    }
    if branches.reason.as_deref() == Some("rewound") {
        return Some(BranchBlockReason::Rewound);
    }
    if matches!(session.host_info.status, Some(LiveStatus::Starting))
        || branches.reason.as_deref() == Some("starting")
    {
        return Some(BranchBlockReason::Starting);
    }
    if session.running
        || session.waiting
        || session.queue.has_messages()
        || matches!(
            session.host_info.status,
            Some(LiveStatus::Running | LiveStatus::AwaitingPermission)
        )
        || branches.reason.as_deref() == Some("running")
    {
        return Some(BranchBlockReason::Running);
    }
    None
}

pub(super) fn blocked_message(reason: BranchBlockReason, t: Theme) -> &'static str {
    match reason {
        BranchBlockReason::Running => t.tr(
            "Switching branches is disabled while the agent is running.",
            "智能体运行中，暂时禁止切换分支。",
        ),
        BranchBlockReason::Starting => t.tr(
            "Wait until the session finishes starting before switching branches.",
            "请等待会话启动完成后再切换分支。",
        ),
        BranchBlockReason::Rewound => t.tr(
            "Finish or put back your message edit before switching branches.",
            "请先完成或撤销当前的重新编辑，再切换分支。",
        ),
        BranchBlockReason::Archived => t.tr(
            "Restore this session to switch branches.",
            "请先恢复会话，再切换分支。",
        ),
    }
}

pub(super) fn node_display_title(node: &BranchNode, t: Theme) -> String {
    if let Some(label) = node.label.as_deref().filter(|s| !s.trim().is_empty()) {
        return label.to_owned();
    }
    if !node.preview.trim().is_empty() {
        return node.preview.clone();
    }
    match node.preview_role.as_deref() {
        Some("assistant") => t.tr("Assistant reply", "助手回复").to_owned(),
        Some("summary") => t.tr("Branch summary", "分支摘要").to_owned(),
        Some("system") => t.tr("Session node", "会话节点").to_owned(),
        _ => t.tr("User message", "用户消息").to_owned(),
    }
}

pub(super) fn format_branch_time(timestamp_ms: Option<i64>) -> Option<String> {
    let ms = timestamp_ms?;
    if ms <= 0 {
        return None;
    }
    let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()?;
    let now = OffsetDateTime::now_utc();
    if dt.date() == now.date() {
        Some(format!("{:02}:{:02}", dt.hour(), dt.minute()))
    } else {
        Some(format!(
            "{:02}-{:02} {:02}:{:02}",
            u8::from(dt.month()),
            dt.day(),
            dt.hour(),
            dt.minute()
        ))
    }
}

impl Workbench {
    /// Renders the inline multi-branch navigator bar above the active conversation thread.
    /// Auto-fetches branch metadata once per session/status transition and renders nothing
    /// for non-branching harnesses or single-branch sessions.
    pub(crate) fn render_session_branch_bar(
        &mut self,
        index: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.live.is_none() || !self.services_ready() || index >= self.sessions.len() {
            return None;
        }
        let session = &self.sessions[index];
        if session.is_draft() || !session.live.current() {
            return None;
        }
        let session_key = session.live.session_key().map(str::to_owned)?;
        self.live_handoff
            .branch_bar
            .bind(index, Some(&session_key), session);

        if !self.native_host() && self.live_handoff.branch_bar.needs_fetch() {
            self.request_live_branches(index, cx);
        }

        if !self.live_handoff.branch_bar.should_show_bar() {
            return None;
        }

        Some(render_inline_bar(self, index, width, cx).into_any_element())
    }

    pub(super) fn request_live_branches(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || index >= self.sessions.len() {
            return;
        }
        if !self.sessions[index].live.current() {
            return;
        }
        if let Some(token) =
            self.send_service("handoff", index, json!({ "action": "branches" }), cx)
        {
            self.live_handoff.branch_bar.loading = true;
            self.live_handoff.branch_bar.dirty = false;
            self.live_handoff.branch_bar.fetch_token = Some(token);
            self.live_handoff.branch_bar.load_error = None;
            cx.notify();
        }
    }

    pub(super) fn toggle_branch_bar_expanded(&mut self, index: usize, cx: &mut Context<Self>) {
        self.live_handoff.branch_bar.expanded = !self.live_handoff.branch_bar.expanded;
        if self.live_handoff.branch_bar.expanded && !self.live_handoff.branch_bar.loading {
            self.request_live_branches(index, cx);
        }
        cx.notify();
    }

    /// Direct one-click native branch switch (matching upstream `BranchNavigator` without
    /// an extra confirmation dialog). Preserves composer draft and syncs history from host.
    pub(super) fn switch_branch_direct(
        &mut self,
        index: usize,
        branch_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || index >= self.sessions.len()
            || self.live_handoff.branch_bar.switch_token.is_some()
            || self.live_handoff.action_pending.is_some()
        {
            return;
        }
        let session = &self.sessions[index];
        let branches = self
            .live_handoff
            .snapshot
            .as_ref()
            .map(|s| &s.branches)
            .unwrap_or(&self.live_handoff.branch_bar.branches);
        if block_reason(session, branches).is_some() {
            return;
        }
        let version = if self.live_handoff.branch_bar.version > 0 {
            self.live_handoff.branch_bar.version
        } else if let Some(snap) = &self.live_handoff.snapshot {
            snap.version
        } else {
            return;
        };
        if let Some(token) = self.send_service(
            "handoff",
            index,
            json!({
                "action": "switchBranch",
                "version": version,
                "branchId": branch_id,
                "confirmed": true,
            }),
            cx,
        ) {
            self.live_handoff.branch_bar.switching_id = Some(branch_id);
            self.live_handoff.branch_bar.switch_token = Some(token);
            self.live_handoff.branch_bar.switch_error = None;
            self.live_handoff.action_error = None;
            cx.notify();
        }
    }
}

fn render_inline_bar(
    this: &Workbench,
    index: usize,
    width: f32,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let narrow = width < 520.;
    let bar_state = &this.live_handoff.branch_bar;
    let branches = &bar_state.branches;
    let session = &this.sessions[index];
    let blocked = block_reason(session, branches);
    let switching = bar_state.switching_id.is_some();

    let current_node = branches.nodes.iter().find(|n| n.is_current);
    let current_title = current_node
        .map(|n| node_display_title(n, t))
        .unwrap_or_else(|| t.tr("Current branch", "当前分支").to_owned());
    let count = branches.branch_count.max(branches.nodes.len() as u32);
    let count_label = if t.zh {
        format!("{count} 个分支")
    } else if count == 1 {
        "1 branch".to_owned()
    } else {
        format!("{count} branches")
    };

    // Up to 3 leaf branches shown as quick 1-click chips on wide viewports.
    let quick_leaves: Vec<&BranchNode> = if narrow {
        Vec::new()
    } else {
        let leaves: Vec<&BranchNode> = branches.nodes.iter().filter(|n| n.is_leaf).collect();
        let source = if leaves.len() > 1 {
            leaves
        } else {
            branches.nodes.iter().collect()
        };
        source.into_iter().take(MAX_QUICK_PILLS).collect()
    };

    let mut header = row()
        .id(("session-branch-bar", index))
        .w_full()
        .min_h(px(32.))
        .px(px(10.))
        .py(px(4.))
        .gap(px(8.))
        .rounded(px(9.))
        .bg(t.c("bg-subtle"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .items_center()
        .child(
            row()
                .min_w_0()
                .flex_1()
                .gap(px(6.))
                .items_center()
                .child(icon(
                    "GitBranchIcon",
                    13.5,
                    if blocked.is_some() {
                        t.c("text-tertiary")
                    } else {
                        t.c("control-on")
                    },
                ))
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(t.ui - 2.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(count_label),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 1.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(current_title),
                )
                .when(switching, |r| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("control-on"))
                            .child(t.tr("Switching…", "正在切换…")),
                    )
                }),
        );

    if !quick_leaves.is_empty() {
        let mut pills = row().gap(px(4.)).flex_shrink_0().items_center();
        for (pill_idx, node) in quick_leaves.iter().enumerate() {
            let label = node_display_title(node, t);
            let branch_id = node.id.clone();
            let is_switching = bar_state.switching_id.as_deref() == Some(node.id.as_str());
            let clickable = !node.is_current && blocked.is_none() && !switching;
            pills = pills.child(
                row()
                    .id(("session-branch-pill", pill_idx))
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .max_w(px(120.))
                    .h(px(22.))
                    .px(px(7.))
                    .gap(px(4.))
                    .rounded(px(6.))
                    .text_size(px(t.ui - 2.))
                    .font_weight(if node.is_current {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .bg(if node.is_current {
                        t.c("bg-selected")
                    } else {
                        t.c("bg-surface")
                    })
                    .border_1()
                    .border_color(if node.is_current {
                        t.c("control-on")
                    } else {
                        t.c("border-subtle")
                    })
                    .text_color(if node.is_current {
                        t.c("text-primary")
                    } else {
                        t.c("text-secondary")
                    })
                    .when(!clickable && !node.is_current, |d| d.opacity(0.55))
                    .when(clickable, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.switch_branch_direct(index, branch_id.clone(), cx);
                            }))
                    })
                    .child(div().size(px(6.)).rounded_full().flex_shrink_0().bg(
                        if node.is_current {
                            t.c("control-on")
                        } else if is_switching {
                            t.c("tone-amber")
                        } else {
                            t.c("text-tertiary")
                        },
                    ))
                    .child(div().min_w_0().truncate().child(label)),
            );
        }
        header = header.child(pills);
    }

    let toggle_label = if bar_state.expanded {
        t.tr("Hide", "收起")
    } else if narrow {
        t.tr("Tree", "分支")
    } else {
        t.tr("All branches", "全部分支")
    };

    header = header.child(
        row()
            .gap(px(4.))
            .flex_shrink_0()
            .items_center()
            .child(
                row()
                    .id(("session-branch-toggle", index))
                    .role(Role::Button)
                    .aria_label(toggle_label)
                    .h(px(22.))
                    .px(px(7.))
                    .gap(px(4.))
                    .rounded(px(6.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .text_size(px(t.ui - 2.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_branch_bar_expanded(index, cx);
                    }))
                    .child(toggle_label)
                    .child(icon(
                        if bar_state.expanded {
                            "ArrowUp01Icon"
                        } else {
                            "ArrowDown01Icon"
                        },
                        11.,
                        t.c("text-tertiary"),
                    )),
            )
            .child(
                row()
                    .id(("session-branch-refresh", index))
                    .role(Role::Button)
                    .aria_label(t.tr("Refresh branches", "刷新分支"))
                    .size(px(22.))
                    .justify_center()
                    .rounded(px(6.))
                    .when(bar_state.loading, |d| d.opacity(0.45))
                    .when(!bar_state.loading, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_live_branches(index, cx);
                            }))
                    })
                    .child(icon("RefreshIcon", 12., t.c("text-secondary"))),
            ),
    );

    let mut wrap = col().w_full().pb(px(6.)).gap(px(6.)).child(header);

    if let Some(err) = bar_state.switch_error.as_deref() {
        wrap = wrap.child(
            row()
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .gap(px(6.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("danger"))
                .child(icon("Alert02Icon", 13.5, t.c("danger")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("danger"))
                        .child(error_label(err, t)),
                ),
        );
    }

    if bar_state.expanded {
        let tree = render_branch_tree_list(
            BranchTreeSpec {
                index,
                branches,
                blocked,
                switching_id: bar_state.switching_id.as_deref(),
                load_error: bar_state.load_error.as_deref(),
                id_prefix: "inline-branch",
            },
            t,
            cx,
        );
        wrap = wrap.child(
            col()
                .relative()
                .w_full()
                .max_h(px(240.))
                .p(px(8.))
                .rounded(px(10.))
                .bg(t.c("shell-card"))
                .border_1()
                .border_color(t.c("border-default"))
                .overflow_hidden()
                .child(
                    col()
                        .id(("session-branch-tree-scroll", index))
                        .w_full()
                        .max_h(px(224.))
                        .overflow_y_scroll()
                        .track_scroll(&bar_state.scroll)
                        .child(tree),
                )
                .child(scrollbar("session-branch-tree-bar", &bar_state.scroll, t)),
        );
    }

    wrap
}

pub(super) struct BranchTreeSpec<'a> {
    pub index: usize,
    pub branches: &'a BranchesSection,
    pub blocked: Option<BranchBlockReason>,
    pub switching_id: Option<&'a str>,
    pub load_error: Option<&'a str>,
    pub id_prefix: &'static str,
}

/// Shared native branch tree list used both by the inline top-of-conversation Branch Bar
/// and by the Handoff dialog's Branches tab.
pub(super) fn render_branch_tree_list(
    spec: BranchTreeSpec<'_>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let index = spec.index;
    let branches = spec.branches;
    let id_prefix = spec.id_prefix;
    let mut wrap = col().w_full().gap(px(6.));

    if let Some(reason) = spec.blocked {
        wrap = wrap.child(
            row()
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .gap(px(7.))
                .rounded(px(8.))
                .bg(t.c("tray-warn-bg"))
                .border_1()
                .border_color(t.c("tone-amber-edge"))
                .child(icon("InformationCircleIcon", 13.5, t.c("tone-amber")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("text-primary"))
                        .child(blocked_message(reason, t)),
                ),
        );
    }

    if let Some(err) = spec.load_error.or(branches.error.as_deref()) {
        return wrap.child(
            row()
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .gap(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("danger"))
                .child(icon("Alert02Icon", 14., t.c("danger")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("text-primary"))
                        .child(error_label(err, t)),
                )
                .child(
                    row()
                        .id((id_prefix, 9999_usize))
                        .role(Role::Button)
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("text-primary"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_branches(index, cx);
                        }))
                        .child(t.tr("Retry", "重试")),
                ),
        );
    }

    if branches.nodes.is_empty() {
        return wrap.child(
            div()
                .w_full()
                .px(px(12.))
                .py(px(16.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .text_center()
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "No branches yet. Send a message or edit an earlier prompt to explore branches.",
                    "暂无分支记录。发送消息或从历史消息重新编辑后即可在此浏览分支。",
                )),
        );
    }

    let can_switch = spec.blocked.is_none() && spec.switching_id.is_none();
    let mut list = col().w_full().gap(px(4.));
    for (node_idx, node) in branches.nodes.iter().enumerate() {
        list = list.child(render_branch_node_row(
            BranchRowSpec {
                index,
                node,
                node_idx,
                can_switch,
                is_switching: spec.switching_id == Some(node.id.as_str()),
                id_prefix,
            },
            t,
            cx,
        ));
    }
    wrap.child(list)
}

struct BranchRowSpec<'a> {
    index: usize,
    node: &'a BranchNode,
    node_idx: usize,
    can_switch: bool,
    is_switching: bool,
    id_prefix: &'static str,
}

fn render_branch_node_row(
    spec: BranchRowSpec<'_>,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let index = spec.index;
    let node = spec.node;
    let node_idx = spec.node_idx;
    let is_switching = spec.is_switching;
    let id_prefix = spec.id_prefix;
    let indent = (node.depth.min(MAX_INDENT_DEPTH) as f32) * 14.;
    let interactive = spec.can_switch && !node.is_current;
    let title = node_display_title(node, t);
    let show_preview = node.label.as_deref().is_some_and(|l| !l.trim().is_empty())
        && !node.preview.trim().is_empty();

    let mut meta_parts: Vec<String> = Vec::new();
    if node.turn_count > 0 {
        if t.zh {
            meta_parts.push(format!("{} 轮", node.turn_count));
        } else if node.turn_count == 1 {
            meta_parts.push("1 turn".to_owned());
        } else {
            meta_parts.push(format!("{} turns", node.turn_count));
        }
    }
    if !node.is_leaf {
        meta_parts.push(t.tr("Branch point", "分叉点").to_owned());
    }
    if let Some(time) = format_branch_time(node.timestamp) {
        meta_parts.push(time);
    }
    let meta = meta_parts.join(" · ");
    let branch_id = node.id.clone();

    row()
        .id((id_prefix, node_idx))
        .role(Role::Button)
        .aria_label(title.clone())
        .w_full()
        .pl(px(10. + indent))
        .pr(px(10.))
        .py(px(6.))
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(if node.is_current {
            t.c("control-on")
        } else {
            t.c("border-subtle")
        })
        .bg(if node.is_current {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .when(!interactive && !node.is_current, |d| d.opacity(0.55))
        .when(interactive, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch_branch_direct(index, branch_id.clone(), cx);
                }))
        })
        .child(
            div()
                .size(px(7.))
                .rounded_full()
                .flex_shrink_0()
                .bg(if is_switching {
                    t.c("tone-amber")
                } else if node.is_current {
                    t.c("control-on")
                } else if node.on_active_path {
                    t.c("text-secondary")
                } else {
                    t.c("text-tertiary")
                }),
        )
        .child(
            col()
                .min_w_0()
                .flex_1()
                .gap(px(2.))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(if node.is_current {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(t.c("text-primary"))
                                .child(title),
                        )
                        .when(node.is_current, |r| {
                            r.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(t.c("bg-subtle"))
                                    .text_size(px(t.ui - 2.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("control-on"))
                                    .child(t.tr("Current", "当前")),
                            )
                        }),
                )
                .when(show_preview, |c| {
                    c.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("text-tertiary"))
                            .child(node.preview.clone()),
                    )
                })
                .when(!meta.is_empty(), |c| {
                    c.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("text-tertiary"))
                            .child(meta),
                    )
                }),
        )
        .when(is_switching, |r| {
            r.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("tone-amber"))
                    .child(t.tr("Switching…", "切换中…")),
            )
        })
}
