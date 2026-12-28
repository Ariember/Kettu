//! Read-only Context Drawer for live Overview items (Inbox & Tasks).
//! Reads already-loaded session, task, and artifact summaries without issuing per-frame RPCs
//! or clearing in-progress inbox reply drafts.
use gpui::{AnyElement, Context, FontWeight, Hsla, Window, div, prelude::*, px};
use gpui_component::scroll::ScrollableElement as _;

use super::OverviewTaskCard;
use crate::{
    Page, Pane, Workbench,
    inbox_live::InboxItem,
    pages::{
        kit::{action_btn, mix, pill_badge, seg_btn, seg_track, status_dot, surface_card},
        overview::DrawerTab,
    },
    session::Message,
    ui::{Theme, col, icon, row},
};

const MAX_DRAWER_MESSAGES: usize = 12;
const MAX_MESSAGE_CHARS: usize = 320;

pub(super) fn step_state_visual(state: &str, t: Theme) -> (&'static str, Hsla, Hsla) {
    match state {
        "done" => (t.tr("Done", "已完成"), t.c("success-tint"), t.c("success")),
        "needs_you" => (
            t.tr("Needs you", "等你处理"),
            t.c("warning-tint"),
            t.c("warning"),
        ),
        "error" => (t.tr("Error", "异常"), t.c("danger-tint"), t.c("danger")),
        "running" => (t.tr("Running", "运行中"), t.c("info-tint"), t.c("info")),
        "waiting" => (
            t.tr("Waiting", "等待中"),
            t.c("bg-subtle"),
            t.c("text-secondary"),
        ),
        _ => (
            t.tr("Pending", "未开始"),
            t.c("bg-subtle"),
            t.c("text-tertiary"),
        ),
    }
}

fn truncate_preview(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let clipped: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{clipped}…")
}

fn drawer_shell(inline: bool, head: gpui::Div, body: gpui::Div, t: Theme) -> AnyElement {
    if inline {
        return surface_card(t)
            .w_full()
            .overflow_hidden()
            .child(head)
            .child(body)
            .into_any_element();
    }

    col()
        .flex_none()
        .w(px(330.0))
        .h_full()
        .border_l_1()
        .border_color(t.c("border-subtle"))
        .bg(mix(t.c("bg-app"), t.c("bg-subtle"), 0.35))
        .child(head)
        .child(
            div()
                .id("ov-live-drawer-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(body),
        )
        .into_any_element()
}

fn render_step_row(name: &str, state: &str, rounds: usize, t: Theme) -> gpui::Div {
    let (label, bg, fg) = step_state_visual(state, t);
    row()
        .justify_between()
        .gap(px(8.0))
        .py(px(4.0))
        .child(
            row()
                .min_w_0()
                .flex_1()
                .gap(px(6.0))
                .child(status_dot(fg, 6.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(t.c("text-primary"))
                        .child(name.to_owned()),
                ),
        )
        .child(
            row()
                .flex_none()
                .gap(px(6.0))
                .when(rounds > 1, |el| {
                    el.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(format!("×{rounds}")),
                    )
                })
                .child(pill_badge(label, bg, fg)),
        )
}

impl Workbench {
    pub(super) fn open_overview_live_artifact(
        &mut self,
        artifact_id: String,
        session_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            self.notice(
                self.theme.tr(
                    "Reconnect to open this artifact.",
                    "请先重新连接本机服务后再打开该产物。",
                ),
                cx,
            );
            return;
        }
        let trimmed = artifact_id.trim().to_owned();
        if !trimmed.is_empty() {
            self.navigate(Page::Artifacts, window, cx);
            self.ensure_live_artifacts_loaded(cx);
            self.open_live_artifact(trimmed, cx);
            return;
        }
        if let Some(s_idx) = self
            .sessions
            .iter()
            .position(|s| !s.archived && s.live.session_key() == Some(session_id.as_str()))
        {
            self.open_session(s_idx, window, cx);
            self.show_pane(Some(Pane::Artifacts), cx);
        } else if !self.open_linked_session(&session_id, window, cx) {
            self.open_inbox_session(&session_id, window, cx);
        }
    }

    pub(super) fn render_live_inbox_context_drawer(
        &self,
        item: &InboxItem,
        inline: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let dtab = self.pages.overview.drawer_tab;
        let head = row()
            .justify_between()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                seg_track(t)
                    .child(
                        seg_btn(
                            "ov-live-drw-thread",
                            t.tr("Thread", "对话记录"),
                            None,
                            dtab == DrawerTab::Thread,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.overview.drawer_tab = DrawerTab::Thread;
                            cx.notify();
                        })),
                    )
                    .child(
                        seg_btn(
                            "ov-live-drw-context",
                            t.tr("Details", "关联详情"),
                            None,
                            dtab == DrawerTab::Target,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.overview.drawer_tab = DrawerTab::Target;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                row()
                    .id("ov-live-drw-close")
                    .justify_center()
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pages.overview.drawer_open = false;
                        cx.notify();
                    }))
                    .child(icon("Cancel01Icon", 14.0, t.c("text-tertiary"))),
            );

        let mut body = col().p(px(14.0)).gap(px(10.0));
        let linked_session = self
            .sessions
            .iter()
            .find(|s| !s.archived && s.live.session_key() == Some(item.session_id.as_str()));

        if dtab == DrawerTab::Thread {
            let item_open = item.clone();
            let sess_title = linked_session
                .map(|s| s.title.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| t.tr("Linked session", "关联会话").to_owned());

            body = body.child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(sess_title),
                    )
                    .child(
                        action_btn(
                            "ov-drw-open-sess",
                            Some("ArrowUpRight01Icon"),
                            t.tr("Open session", "打开会话"),
                            false,
                            t,
                        )
                        .flex_none()
                        .h(px(24.0))
                        .text_size(px(11.5))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_overview_inbox_item(&item_open, window, cx);
                            },
                        )),
                    ),
            );

            if let Some(s) = linked_session {
                if s.messages.is_empty() {
                    body = body.child(
                        surface_card(t).p(px(12.0)).child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "Recent messages load once you open this session.",
                                    "打开该会话后可查看完整对话历史。",
                                )),
                        ),
                    );
                } else {
                    let show_all = self.pages.overview.drawer_show_all_messages;
                    let start = if show_all {
                        0
                    } else {
                        s.messages.len().saturating_sub(MAX_DRAWER_MESSAGES)
                    };
                    if s.messages.len() > MAX_DRAWER_MESSAGES {
                        let total = s.messages.len();
                        let toggle_lbl = if show_all {
                            t.tr("Show recent only", "仅显示最近消息").to_owned()
                        } else if t.zh {
                            format!("显示全部 {total} 条消息")
                        } else {
                            format!("Show all {total} messages")
                        };
                        body = body.child(
                            row()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.c("text-tertiary"))
                                        .child(if show_all {
                                            if t.zh {
                                                format!("共 {total} 条消息")
                                            } else {
                                                format!("{total} messages")
                                            }
                                        } else if t.zh {
                                            format!("最近 {} / {total} 条消息", total - start)
                                        } else {
                                            format!("Latest {} of {total} messages", total - start)
                                        }),
                                )
                                .child(
                                    action_btn(
                                        "ov-drw-toggle-all-msgs",
                                        None,
                                        toggle_lbl,
                                        false,
                                        t,
                                    )
                                    .flex_none()
                                    .h(px(22.0))
                                    .text_size(px(11.0))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.pages.overview.drawer_show_all_messages =
                                                !this.pages.overview.drawer_show_all_messages;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        );
                    }
                    for msg in &s.messages[start..] {
                        let format_body = |raw: &str| {
                            if show_all {
                                raw.trim().to_owned()
                            } else {
                                truncate_preview(raw, MAX_MESSAGE_CHARS)
                            }
                        };
                        let (role, content) = match msg {
                            Message::User(txt) => (t.tr("User", "用户"), format_body(txt)),
                            Message::Assistant(txt) => (t.tr("Agent", "智能体"), format_body(txt)),
                            Message::Tool { title, body, .. } => {
                                let combined = if body.trim().is_empty() {
                                    title.clone()
                                } else {
                                    format!("{title}\n{body}")
                                };
                                (t.tr("Tool", "工具"), format_body(&combined))
                            }
                            Message::Permission { title, detail, .. } => (
                                t.tr("Approval", "审批"),
                                format_body(&format!("{title}: {detail}")),
                            ),
                            Message::Marker { .. } | Message::Subagent { .. } => continue,
                            Message::Deck => (
                                t.tr("Artifact", "产物"),
                                t.tr("Artifact update", "产物更新").to_owned(),
                            ),
                        };
                        body = body.child(
                            surface_card(t)
                                .p(px(10.0))
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-tertiary"))
                                        .child(role),
                                )
                                .child(
                                    div()
                                        .whitespace_normal()
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(content),
                                ),
                        );
                    }
                }
            } else {
                body = body.child(
                    surface_card(t).p(px(12.0)).child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(t.c("text-secondary"))
                            .child(t.tr(
                                "This session is archived or not loaded in the sidebar.",
                                "关联会话已归档或尚未加载到侧栏中。",
                            )),
                    ),
                );
            }
        } else {
            let mut has_detail = false;

            if let Some(task_id) = item.task_id.as_deref() {
                has_detail = true;
                let open_tid = task_id.to_owned();
                let open_sid = item.session_id.clone();
                let mut task_card = surface_card(t).p(px(12.0)).gap(px(8.0)).child(
                    row()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr("Linked task", "关联任务")),
                        )
                        .child(
                            action_btn(
                                "ov-drw-open-task",
                                Some("Layers01Icon"),
                                t.tr("Open task", "打开任务"),
                                false,
                                t,
                            )
                            .flex_none()
                            .h(px(24.0))
                            .text_size(px(11.5))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_inbox_task(&open_tid, &open_sid, window, cx);
                                },
                            )),
                        ),
                );

                if self.live_tasks.task_exists(task_id) {
                    let title = self
                        .live_tasks
                        .task_title(task_id)
                        .unwrap_or(task_id)
                        .to_owned();
                    let wf = self
                        .live_tasks
                        .task_workflow_name(task_id)
                        .unwrap_or("")
                        .to_owned();
                    let status = self.live_tasks.task_status_label(task_id, t);
                    let progress = self.live_tasks.task_progress(task_id);
                    task_card = task_card.child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .whitespace_normal()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            )
                            .when_some(status, |el, st| {
                                let (bg, fg) = if self.live_tasks.task_is_error(task_id) {
                                    (t.c("danger-tint"), t.c("danger"))
                                } else if self.live_tasks.task_is_needs_you(task_id) {
                                    (t.c("warning-tint"), t.c("warning"))
                                } else {
                                    (t.c("info-tint"), t.c("info"))
                                };
                                el.child(pill_badge(st, bg, fg))
                            }),
                    );
                    let mut meta_parts = Vec::new();
                    if !wf.is_empty() {
                        meta_parts.push(wf);
                    }
                    if let Some((done, total)) = progress
                        && total > 0
                    {
                        meta_parts.push(if t.zh {
                            format!("{done}/{total} 步")
                        } else {
                            format!("{done}/{total} steps")
                        });
                    }
                    if !meta_parts.is_empty() {
                        task_card = task_card.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.c("text-tertiary"))
                                .child(meta_parts.join(" · ")),
                        );
                    }
                    for (name, state, rounds) in self.live_tasks.task_steps_summary(task_id) {
                        task_card = task_card.child(render_step_row(name, state, rounds, t));
                    }
                } else {
                    let hint = if !self.live_tasks.is_loaded() && self.live_tasks.is_list_loading()
                    {
                        t.tr("Loading task summary…", "正在加载任务摘要…")
                    } else if let Some(err) = self.live_tasks.list_error_label(t) {
                        err
                    } else {
                        t.tr(
                            "Open the task to inspect its workflow steps.",
                            "打开任务详情查看完整步骤状态。",
                        )
                    };
                    task_card = task_card.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(hint),
                    );
                }
                body = body.child(task_card);
            }

            if !item.artifacts.is_empty() {
                has_detail = true;
                let mut art_card = surface_card(t).p(px(12.0)).gap(px(8.0)).child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Artifacts", "关联产物")),
                );
                for (idx, art) in item.artifacts.iter().enumerate() {
                    let art_id = art.id.clone();
                    let art_sess = item.session_id.clone();
                    let live_match = self
                        .live_artifacts
                        .items
                        .iter()
                        .find(|a| a.id == art.id && a.deleted_at.is_none());
                    let ver = art.version.or_else(|| live_match.map(|a| a.version));
                    let kind_lbl = live_match
                        .map(|a| a.kind.label(t).to_owned())
                        .or_else(|| art.kind.clone());
                    let mut sub_parts = Vec::new();
                    if let Some(k) = kind_lbl {
                        sub_parts.push(k);
                    }
                    if let Some(v) = ver {
                        sub_parts.push(format!("v{v}"));
                    }
                    art_card = art_card.child(
                        row()
                            .id(("ov-drw-art", idx))
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_overview_live_artifact(
                                    art_id.clone(),
                                    art_sess.clone(),
                                    window,
                                    cx,
                                );
                            }))
                            .child(
                                row()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(8.0))
                                    .child(icon(
                                        live_match.map_or("File01Icon", |a| a.kind.icon_name()),
                                        14.0,
                                        t.c("text-secondary"),
                                    ))
                                    .child(
                                        col()
                                            .min_w_0()
                                            .flex_1()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.c("text-primary"))
                                                    .child(art.title.clone()),
                                            )
                                            .when(!sub_parts.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(11.0))
                                                        .text_color(t.c("text-tertiary"))
                                                        .child(sub_parts.join(" · ")),
                                                )
                                            }),
                                    ),
                            )
                            .child(icon("ArrowUpRight01Icon", 13.0, t.c("text-tertiary"))),
                    );
                }
                body = body.child(art_card);
            }

            if !item.facts.is_empty() {
                has_detail = true;
                let mut facts_card = surface_card(t).p(px(12.0)).gap(px(6.0)).child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Facts", "关键信息")),
                );
                for fact in &item.facts {
                    let mut val = div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(12.0))
                        .text_color(t.c("text-primary"))
                        .child(fact.value.clone());
                    if fact.mono {
                        val = val.font_family("JetBrains Mono");
                    }
                    facts_card = facts_card.child(
                        row()
                            .gap(px(8.0))
                            .items_start()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(76.0))
                                    .text_size(px(11.0))
                                    .text_color(t.c("text-tertiary"))
                                    .child(fact.label.clone()),
                            )
                            .child(val),
                    );
                }
                body = body.child(facts_card);
            }

            if let Some(link) = &item.link {
                has_detail = true;
                let url = link.url.clone();
                body = body.child(
                    row()
                        .id("ov-drw-link")
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-surface"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.request_link(&url, window, cx);
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(link.label.clone()),
                        )
                        .child(icon("ArrowUpRight01Icon", 13.0, t.c("text-tertiary"))),
                );
            }

            if !has_detail {
                let item_open = item.clone();
                body = body.child(
                    surface_card(t)
                        .p(px(12.0))
                        .gap(px(8.0))
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(t.c("text-secondary"))
                                .child(t.tr(
                                    "No linked task or artifacts attached to this item.",
                                    "该收件条目暂无关联任务或产物。",
                                )),
                        )
                        .child(
                            action_btn(
                                "ov-drw-empty-open-sess",
                                Some("ArrowUpRight01Icon"),
                                t.tr("Open session", "打开会话"),
                                false,
                                t,
                            )
                            .h(px(24.0))
                            .text_size(px(11.5))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_overview_inbox_item(&item_open, window, cx);
                                },
                            )),
                        ),
                );
            }
        }

        drawer_shell(inline, head, body, t)
    }

    pub(super) fn render_live_task_context_drawer(
        &self,
        task: &OverviewTaskCard,
        inline: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let head = row()
            .justify_between()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Workflow steps", "工作流步骤")),
            )
            .child(
                row()
                    .id("ov-live-task-drw-close")
                    .justify_center()
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pages.overview.drawer_open = false;
                        cx.notify();
                    }))
                    .child(icon("Cancel01Icon", 14.0, t.c("text-tertiary"))),
            );

        let open_id = task.id.clone();
        let steps = self.live_tasks.task_steps_summary(&task.id);
        let mut steps_card = surface_card(t).p(px(12.0)).gap(px(6.0));
        if steps.is_empty() {
            steps_card = steps_card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Open the task to view all step rounds and deliverables.",
                        "打开任务详情查看完整步骤轮次与交付物。",
                    )),
            );
        } else {
            for (name, state, rounds) in steps {
                steps_card = steps_card.child(render_step_row(name, state, rounds, t));
            }
        }

        let body = col()
            .p(px(14.0))
            .gap(px(10.0))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(t.c("text-tertiary"))
                            .child(format!(
                                "{} · {}/{}",
                                task.workflow_name, task.step_done, task.step_total
                            )),
                    )
                    .child(
                        action_btn(
                            "ov-task-drw-open",
                            Some("Layers01Icon"),
                            t.tr("Open task", "打开任务"),
                            true,
                            t,
                        )
                        .flex_none()
                        .h(px(24.0))
                        .text_size(px(11.5))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_live_tasks(Some(open_id.clone()), window, cx);
                            },
                        )),
                    ),
            )
            .child(steps_card);

        drawer_shell(inline, head, body, t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_preview_respects_unicode_boundaries_and_ellipsis() {
        assert_eq!(truncate_preview("  hello  ", 10), "hello");
        assert_eq!(truncate_preview("一二三四五六", 4), "一二三…");
        assert_eq!(truncate_preview("abcdef", 6), "abcdef");
    }

    #[test]
    fn step_state_visual_covers_all_states_bilingually() {
        for zh in [false, true] {
            let t = Theme {
                dark: false,
                zh,
                ui: 13.0,
                prose: 14.0,
                reduce_motion: false,
                reduce_transparency: false,
            };
            for state in [
                "done",
                "needs_you",
                "error",
                "running",
                "waiting",
                "not_reached",
            ] {
                let (label, _, _) = step_state_visual(state, t);
                assert!(!label.is_empty());
            }
        }
    }
}
