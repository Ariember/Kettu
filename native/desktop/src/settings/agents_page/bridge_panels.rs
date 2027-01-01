//! Agent session listing and Session Import 2.0 entry bridge (`agents.listSessions` paginated
//! list + one-click launch into `open_migration_cli_sessions`).
use super::*;
use crate::settings::controls::segmented_when;
use crate::settings_live::LiveAgentSessionsLoad;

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
