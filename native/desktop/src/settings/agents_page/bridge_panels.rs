//! Bridge UI panels for Settings > Agents and external callers:
//! 1. AI-drafted problem report bridge (`agents.draftReport` -> editable draft + handoff to
//!    Settings > Advanced > Problem Report via `open_full_problem_report_with_draft`).
//! 2. Agent session listing & Session Import 2.0 entry bridge (`agents.listSessions` paginated
//!    list + one-click launch into `open_migration_cli_sessions`).
use super::*;
use crate::settings::controls::segmented_when;
use crate::settings_live::{LiveAgentSessionsLoad, LiveDraftReportLoad};
use gpui::{ClipboardItem, MouseButton};
use gpui_component::input::Textarea;

impl Workbench {
    /// Renders the inline Problem Report Draft bridge panel when open.
    /// Mounted in Settings > Agents, Settings > Agents > [Agent], and Settings > Advanced.
    pub(crate) fn render_live_draft_report_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        render_draft_report_card(self, window, cx)
    }
}

fn render_draft_report_card(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if !this
        .live_settings
        .agents_extra
        .controls
        .draft_report_panel_open
    {
        return None;
    }

    if let Some(input) = this
        .live_settings
        .agents_extra
        .controls
        .draft_report_input
        .clone()
    {
        let current = input.read(cx).value().to_string();
        if let Some(next) = this
            .live_settings
            .agents_extra
            .controls
            .take_draft_fill(&current)
        {
            input.update(cx, |state, cx| state.set_value(next, window, cx));
        }
    }

    let t = this.theme;
    let controls = &this.live_settings.agents_extra.controls;
    let loading = matches!(controls.draft_report, Some(LiveDraftReportLoad::Loading))
        || controls.draft_report_token.is_some();
    let ctx_info = controls.draft_report_context.clone();
    let heading = match ctx_info
        .as_ref()
        .and_then(|c| c.agent_name.as_deref().or(c.agent_id.as_deref()))
    {
        Some(name) if t.zh => format!("问题报告草稿 · {name}"),
        Some(name) => format!("Problem report draft · {name}"),
        None => t.tr("Problem report draft", "问题报告草稿").to_owned(),
    };

    let (status_tone, status_text): (Option<PillTone>, Option<String>) =
        match &controls.draft_report {
            Some(LiveDraftReportLoad::Loading) => (
                Some(PillTone::Neutral),
                Some(
                    t.tr(
                        "Drafting problem summary with agent…",
                        "正在由智能体起草问题描述…",
                    )
                    .to_owned(),
                ),
            ),
            Some(LiveDraftReportLoad::Ready(report)) => match (&report.draft, &report.agent) {
                (Some(_), Some(by)) => {
                    let text = match report.fallback_from.as_deref() {
                        Some(from) if t.zh => format!("由 {by} 起草（{from} 当前不可用）"),
                        Some(from) => format!("Drafted by {by} ({from} was unavailable)"),
                        None if t.zh => format!("由 {by} 起草"),
                        None => format!("Drafted by {by}"),
                    };
                    (Some(PillTone::Success), Some(text))
                }
                (Some(_), None) => (
                    Some(PillTone::Success),
                    Some(t.tr("Draft ready", "草稿已生成").to_owned()),
                ),
                (None, _) => (
                    Some(PillTone::Neutral),
                    Some(
                        t.tr(
                            "No automatic draft was available; describe the problem below or open the full report.",
                            "暂无可自动生成的草稿，可在下方直接填写或打开完整报告。",
                        )
                        .to_owned(),
                    ),
                ),
            },
            Some(LiveDraftReportLoad::Failed(err)) => (Some(PillTone::Warning), Some(err.clone())),
            None => (None, None),
        };

    let input_opt = controls.draft_report_input.clone();
    let current_text = input_opt
        .as_ref()
        .map(|inp| inp.read(cx).value().trim().to_owned())
        .unwrap_or_default();
    let can_copy = !current_text.is_empty();

    let mut panel = card(t, false)
        .p(px(14.))
        .gap(px(10.))
        .border_1()
        .border_color(t.c("border-strong"))
        .child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            div()
                                .text_size(px(t.ui + 0.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-strong"))
                                .child(SharedString::from(heading)),
                        )
                        .when_some(status_tone.zip(status_text), |el, (tone, msg)| {
                            el.child(status_pill(t, tone, &msg))
                        }),
                )
                .child(ghost_btn(
                    t,
                    "btn-draft-report-close",
                    t.tr("Close", "关闭"),
                    cx,
                    |this, _, cx| this.close_live_draft_report(cx),
                )),
        );

    if let Some(input) = input_opt {
        panel = panel.child(
            div()
                .px(px(10.))
                .py(px(8.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-default"))
                .rounded(px(8.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Textarea::new(&input)
                        .appearance(false)
                        .bordered(false)
                        .h(px(86.))
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink")),
                ),
        );
    }

    let copy_text = current_text;
    let regen_ctx = ctx_info;
    panel = panel.child(
        row()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(
                row()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(
                        secondary_btn(
                            t,
                            "btn-draft-report-copy",
                            t.tr("Copy draft", "复制草稿"),
                            None,
                            cx,
                            move |this, _, cx| {
                                if can_copy {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_text.clone(),
                                    ));
                                    this.notice(this.theme.tr("Draft copied.", "已复制草稿。"), cx);
                                }
                            },
                        )
                        .when(!can_copy, |el| el.opacity(0.5).cursor_default()),
                    )
                    .child(
                        ghost_btn(
                            t,
                            "btn-draft-report-regen",
                            if loading {
                                t.tr("Drafting…", "起草中…")
                            } else {
                                t.tr("Regenerate", "重新起草")
                            },
                            cx,
                            move |this, _, cx| {
                                if !loading {
                                    this.live_settings
                                        .agents_extra
                                        .controls
                                        .draft_report_user_edited = false;
                                    this.live_settings
                                        .agents_extra
                                        .controls
                                        .draft_report_pending_fill = None;
                                    let origin =
                                        regen_ctx.as_ref().and_then(|c| c.origin.as_deref());
                                    let session_id =
                                        regen_ctx.as_ref().and_then(|c| c.session_id.as_deref());
                                    let agent_id =
                                        regen_ctx.as_ref().and_then(|c| c.agent_id.as_deref());
                                    let error = regen_ctx.as_ref().and_then(|c| c.error.as_deref());
                                    this.request_live_draft_report(
                                        origin, session_id, agent_id, error, cx,
                                    );
                                }
                            },
                        )
                        .when(loading, |el| el.opacity(0.5)),
                    ),
            )
            .child(primary_btn(
                t,
                "btn-draft-report-open-full",
                t.tr("Open full problem report…", "打开完整问题报告…"),
                None,
                cx,
                |this, window, cx| this.open_full_problem_report_with_draft(window, cx),
            )),
    );

    Some(panel)
}

pub(super) fn render_diagnostics_row(
    this: &Workbench,
    agent: &AgentViewItem,
    flashed: super::super::controls::RowState<'_>,
    cx: &mut Context<Workbench>,
) -> gpui::Stateful<Div> {
    let t = this.theme;
    let error_context = agent
        .detail
        .clone()
        .filter(|_| agent.state == "failed")
        .or_else(|| agent.limits_error.clone());
    let origin = if agent.state == "failed" {
        Some("error")
    } else if agent.limits_error.is_some() {
        Some("usage")
    } else {
        None
    };
    let aid = agent.id.clone();
    let aname = agent.name.clone();
    let err_for_draft = error_context;
    let busy = this
        .live_settings
        .agents_extra
        .controls
        .draft_report_token
        .is_some();

    setting_row(
        t,
        "agent-detail-draft-report",
        flashed,
        false,
        t.tr("Problem report", "问题报告"),
        Some(t.tr(
            "Ask an agent to draft a problem summary from recent host logs, then hand it to the full report page.",
            "由智能体根据近期主机日志起草问题描述，再转入完整问题报告页保存或提交。",
        )),
        row()
            .flex_wrap()
            .gap(px(6.))
            .child(
                secondary_btn(
                    t,
                    "btn-agent-draft-report",
                    if busy {
                        t.tr("Drafting…", "起草中…")
                    } else {
                        t.tr("Draft with agent", "智能体起草")
                    },
                    None,
                    cx,
                    move |this, window, cx| {
                        if !busy {
                            this.open_live_draft_report(
                                origin,
                                None,
                                Some(&aid),
                                Some(&aname),
                                err_for_draft.as_deref(),
                                window,
                                cx,
                            );
                        }
                    },
                )
                .when(busy, |el| el.opacity(0.5)),
            )
            .child(ghost_btn(
                t,
                "btn-agent-open-full-report",
                t.tr("Full report…", "完整报告…"),
                cx,
                |this, window, cx| this.show_problem_report(false, window, cx),
            )),
    )
}

pub(super) fn render_sessions_bridge_section(
    this: &Workbench,
    agent: &AgentViewItem,
    flashed: super::super::controls::RowState<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let controls = &this.live_settings.agents_extra.controls;
    let can_list = controls
        .panels
        .get(&agent.id)
        .is_some_and(|p| p.can_list_sessions);
    if !can_list || agent.disabled {
        return None;
    }

    let t = this.theme;
    let project_path = this.active_agent_sessions_project_path();
    let all_folders = controls
        .sessions_all_folders
        .get(&agent.id)
        .copied()
        .unwrap_or(project_path.is_none());
    let loading = controls
        .sessions_token
        .as_ref()
        .is_some_and(|(_, id)| id == &agent.id);
    let loading_more = controls
        .sessions_loading_more
        .as_ref()
        .is_some_and(|(_, id)| id == &agent.id);
    let state = controls.sessions.get(&agent.id);

    let aid_load = agent.id.clone();
    let project_for_load = project_path.clone();
    let project_for_import = project_path.clone();

    let has_project = project_path.is_some();
    let scope_toggle = segmented_when(
        t,
        "seg-agent-sessions-scope",
        all_folders,
        &[
            (false, t.tr("Current project", "当前项目")),
            (true, t.tr("All folders", "全部目录")),
        ],
        move |is_all| is_all || has_project,
        cx,
        move |this, next_all, _, cx| {
            let Some(SubPage::AgentDetail(id)) = this.settings.subpage.clone() else {
                return;
            };
            this.live_settings
                .agents_extra
                .controls
                .sessions_all_folders
                .insert(id.clone(), next_all);
            let loaded = matches!(
                this.live_settings.agents_extra.controls.sessions.get(&id),
                Some(LiveAgentSessionsLoad::Ready(_) | LiveAgentSessionsLoad::Failed(_))
            );
            if loaded {
                let project = this.active_agent_sessions_project_path();
                this.load_live_agent_sessions(&id, project.as_deref(), None, next_all, cx);
            } else {
                cx.notify();
            }
        },
    );

    let actions = row()
        .flex_wrap()
        .gap(px(6.))
        .child(scope_toggle)
        .child(
            secondary_btn(
                t,
                "btn-agent-list-sessions",
                if loading {
                    t.tr("Loading…", "读取中…")
                } else {
                    t.tr("List sessions", "读取会话")
                },
                Some("RefreshIcon"),
                cx,
                move |this, _, cx| {
                    if !loading {
                        this.load_live_agent_sessions(
                            &aid_load,
                            project_for_load.as_deref(),
                            None,
                            all_folders,
                            cx,
                        );
                    }
                },
            )
            .when(loading, |el| el.opacity(0.5)),
        )
        .child(primary_btn(
            t,
            "btn-agent-open-session-importer",
            t.tr("Open Session Importer…", "打开会话导入器…"),
            None,
            cx,
            move |this, window, cx| {
                this.open_live_agent_sessions_import(
                    project_for_import.clone(),
                    all_folders,
                    window,
                    cx,
                );
            },
        ));

    let mut body = card(t, false).child(setting_row(
        t,
        "agent-detail-sessions-bridge",
        flashed,
        true,
        t.tr("Importable CLI sessions", "可导入 CLI 会话"),
        Some(t.tr(
            "Inspect sessions reported by this agent or launch the Session Importer to preview and import them.",
            "查看该智能体汇报的历史会话，或直接打开会话导入器进行预览与批量导入。",
        )),
        actions,
    ));

    match state {
        Some(LiveAgentSessionsLoad::Loading) => {
            body = body.child(
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr("Reading sessions from agent…", "正在从智能体读取会话…")),
            );
        }
        Some(LiveAgentSessionsLoad::Unsupported) => {
            body = body.child(
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("shell-muted"))
                    .child(t.tr(
                        "This agent does not report sessions on the current host.",
                        "当前主机上该智能体暂不支持读取会话列表。",
                    )),
            );
        }
        Some(LiveAgentSessionsLoad::Failed(err)) => {
            body = body.child(
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("danger"))
                    .child(SharedString::from(err.clone())),
            );
        }
        Some(LiveAgentSessionsLoad::Ready(page)) => {
            if page.sessions.is_empty() {
                body = body.child(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .border_t(px(0.5))
                        .border_color(t.c("border-subtle"))
                        .text_size(px(t.ui - 0.5))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("No importable sessions found.", "未找到可导入会话。")),
                );
            } else {
                for (idx, item) in page.sessions.iter().enumerate() {
                    let title = if item.title.trim().is_empty() {
                        item.first_prompt
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| t.tr("Untitled session", "未命名会话"))
                    } else {
                        item.title.as_str()
                    };
                    let mut meta_parts: Vec<String> = Vec::new();
                    if let Some(model) = item.model.as_deref().filter(|s| !s.is_empty()) {
                        meta_parts.push(model.to_owned());
                    }
                    if let Some(count) = item.message_count {
                        meta_parts.push(if t.zh {
                            format!("{count} 条消息")
                        } else if count == 1 {
                            "1 message".to_owned()
                        } else {
                            format!("{count} messages")
                        });
                    }
                    if let Some(cwd) = item.cwd.as_deref().filter(|s| !s.is_empty()) {
                        meta_parts.push(cwd.to_owned());
                    }
                    if let Some(updated) = item.updated_at.as_deref().filter(|s| !s.is_empty()) {
                        meta_parts.push(updated.to_owned());
                    }
                    let meta = (!meta_parts.is_empty()).then(|| meta_parts.join(" · "));
                    let mut badges = row().gap(px(6.)).flex_shrink_0();
                    if item.imported {
                        badges = badges.child(status_pill(
                            t,
                            PillTone::Success,
                            t.tr("Imported", "已导入"),
                        ));
                    }
                    if item.held {
                        badges = badges.child(status_pill(
                            t,
                            PillTone::Warning,
                            t.tr("In use", "使用中"),
                        ));
                    }
                    body = body.child(
                        row()
                            .id(("agent-importable-session", idx))
                            .justify_between()
                            .gap(px(10.))
                            .px(px(16.))
                            .py(px(10.))
                            .border_t(px(0.5))
                            .border_color(t.c("border-subtle"))
                            .child(row_label(t, title, meta.as_deref()))
                            .child(badges),
                    );
                }
                if let Some(cursor) = page.next_cursor.clone() {
                    let aid_more = agent.id.clone();
                    let proj_more = project_path;
                    body = body.child(
                        row()
                            .justify_end()
                            .px(px(16.))
                            .py(px(10.))
                            .border_t(px(0.5))
                            .border_color(t.c("border-subtle"))
                            .child(
                                secondary_btn(
                                    t,
                                    "btn-agent-sessions-more",
                                    if loading_more {
                                        t.tr("Loading more…", "正在加载更多…")
                                    } else {
                                        t.tr("Load more", "加载更多")
                                    },
                                    None,
                                    cx,
                                    move |this, _, cx| {
                                        if !loading_more {
                                            this.load_live_agent_sessions(
                                                &aid_more,
                                                proj_more.as_deref(),
                                                Some(&cursor),
                                                all_folders,
                                                cx,
                                            );
                                        }
                                    },
                                )
                                .when(loading_more, |el| el.opacity(0.5)),
                            ),
                    );
                }
            }
        }
        None => {}
    }

    Some(
        col()
            .child(group_head(
                t,
                t.tr("Sessions & import", "会话与导入"),
                None,
                None,
                None,
            ))
            .child(body),
    )
}
