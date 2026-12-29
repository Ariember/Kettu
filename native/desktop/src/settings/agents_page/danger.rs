use super::*;

fn remove_preview(this: &mut Workbench, id: &str, cx: &mut Context<Workbench>) {
    if let Some(profile) = this.settings.preview_agents.iter().find(|a| a.id == id) {
        this.settings.harness.registered(profile.harness_id);
    }
    this.settings.preview_agents.retain(|a| a.id != id);
    if this.settings.default_agent_id.as_deref() == Some(id) {
        this.settings.default_agent_id = None;
    }
    let extra = &mut this.live_settings.agents_extra;
    extra.preview_proxy.remove(id);
    extra.preview_pinned.remove(id);
    extra.shared_preview.remove(id);
    if let Some(snapshot) = &mut this.live_providers.snapshot {
        snapshot.agents.retain(|a| a.agent_id != id);
    }
    this.settings.confirm_remove_agent = false;
    this.settings.subpage = None;
    this.settings.scroll_epoch += 1;
    cx.notify();
}

pub(super) fn removal(
    this: &Workbench,
    live: bool,
    agent: &AgentViewItem,
    first: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let controls = &this.live_settings.agents_extra.controls;
    let page = &controls.page;
    let panel = controls.panels.get(&agent.id);
    let created = live && !agent.is_default && panel.is_some_and(|p| p.config_created);
    let fallback = created && page.remove_fallback;
    let confirming = this.settings.confirm_remove_agent;
    let busy = page.remove_token.is_some() || this.live_settings.agents_action_token.is_some();
    let action = if busy {
        status_pill(t, PillTone::Neutral, t.tr("Working…", "处理中…")).into_any_element()
    } else if confirming {
        secondary_btn(
            t,
            "btn-remove-agent-cancel",
            t.tr("Cancel", "取消"),
            None,
            cx,
            |this, _, cx| {
                this.settings.confirm_remove_agent = false;
                this.live_settings.agents_extra.controls.page.trash_folder = false;
                cx.notify();
            },
        )
        .into_any_element()
    } else {
        danger_btn(
            t,
            "btn-remove-agent",
            t.setting(if fallback {
                "agents.remove.chooseFallback"
            } else {
                "agents.remove.buttonEllipsis"
            }),
            false,
            cx,
            move |this, _, cx| {
                if !fallback {
                    this.live_settings
                        .agents_extra
                        .controls
                        .page
                        .clear_removal();
                }
                this.settings.confirm_remove_agent = true;
                cx.notify();
            },
        )
        .into_any_element()
    };
    let mut body = col().child(setting_row(
        t,
        "agent-detail-remove",
        this.settings.row_state(),
        first,
        t.setting("agents.remove.name"),
        Some(t.setting("agents.remove.description")),
        action,
    ));
    if live && page.panel_failed.as_ref() == Some(&agent.id) {
        let id = agent.id.clone();
        body = body.child(
            row()
                .px(px(16.))
                .pb(px(10.))
                .gap(px(8.))
                .child(row_label(
                    t,
                    t.tr(
                        "Couldn’t read the agent’s configuration.",
                        "无法读取智能体配置。",
                    ),
                    None,
                ))
                .child(secondary_btn(
                    t,
                    "retry-agent-panel",
                    t.tr("Retry", "重试"),
                    None,
                    cx,
                    move |this, _, cx| this.load_live_agent_panel(&id, cx),
                )),
        );
    }
    if let Some(error) = &page.remove_error {
        let key = if fallback {
            "agents.remove.trashFailedTitle"
        } else {
            "agents.remove.failedTitle"
        };
        body = body.child(
            col()
                .px(px(16.))
                .pb(px(10.))
                .gap(px(4.))
                .text_color(t.c("danger"))
                .text_size(px(t.ui - 1.))
                .child(t.setting(key).replace("{{name}}", &agent.name))
                .child(error.clone()),
        );
    }
    if busy || !confirming {
        return body;
    }
    let id = agent.id.clone();
    let mut details = col()
        .gap(px(10.))
        .px(px(16.))
        .pb(px(14.))
        .text_size(px(t.ui - 0.5))
        .text_color(t.c("shell-muted"));
    if fallback {
        details = details
            .child(
                t.setting("agents.remove.trashFailedBody")
                    .replace("{{name}}", &agent.name),
            )
            .when_some(panel.and_then(|p| p.config_folder.clone()), |el, folder| {
                el.child(
                    div()
                        .font_family(this.settings.code_family())
                        .text_color(t.c("shell-ink"))
                        .child(folder),
                )
            })
            .child(
                div()
                    .text_color(t.c("settings-warn-ink"))
                    .child(t.setting("agents.remove.trashFailedWarning")),
            );
    } else {
        let body_key = if created {
            "agents.remove.bodyCreated"
        } else {
            "agents.remove.body"
        };
        details = details
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(
                        t.setting("agents.remove.title")
                            .replace("{{name}}", &agent.name),
                    ),
            )
            .child(t.setting(body_key));
        if created {
            details = details.child(
                row()
                    .gap(px(12.))
                    .justify_between()
                    .child(row_label(
                        t,
                        t.setting("agents.remove.trash"),
                        Some(t.setting("agents.remove.trashHint")),
                    ))
                    .child(switch_btn(
                        t,
                        "sw-remove-agent-trash",
                        page.trash_folder,
                        false,
                        cx,
                        |this, _, cx| {
                            let page = &mut this.live_settings.agents_extra.controls.page;
                            page.trash_folder = !page.trash_folder;
                            cx.notify();
                        },
                    )),
            );
            if page.trash_folder && agent.harness_id == "antigravity" {
                details = details.child(
                    t.setting("agents.antigravity.removeSafeHint")
                        .replace("<code>", "")
                        .replace("</code>", ""),
                );
            }
        } else {
            let lines = if agent.is_default {
                vec![
                    "agents.remove.keepsSessions",
                    "agents.remove.keepsDefaultConfig",
                    "agents.remove.keepsDefaultProgram",
                ]
            } else if !live || panel.is_some() {
                vec![
                    "agents.remove.keepsSessions",
                    "agents.remove.keepsOwnFolder",
                ]
            } else {
                vec!["agents.remove.keepsSessions"]
            };
            for key in lines {
                details = details.child(
                    row()
                        .gap(px(8.))
                        .child(icon("Tick02Icon", 14., t.c("shell-muted")))
                        .child(
                            div()
                                .flex_1()
                                .child(t.setting(key).replace("{{name}}", &agent.harness_name)),
                        ),
                );
            }
        }
    }
    let keep = id.clone();
    let trash = created && (page.trash_folder || fallback);
    let label = if fallback {
        "agents.remove.deletePermanently"
    } else {
        "agents.remove.button"
    };
    body.child(
        details.child(
            row()
                .flex_wrap()
                .justify_end()
                .gap(px(8.))
                .when(fallback, |el| {
                    el.child(secondary_btn(
                        t,
                        "btn-remove-keep-folder",
                        t.setting("agents.remove.keepFolderAndRemove"),
                        None,
                        cx,
                        move |this, _, cx| this.request_agent_removal(&keep, false, false, cx),
                    ))
                })
                .child(danger_btn(
                    t,
                    "btn-remove-agent-confirm",
                    t.setting(label),
                    true,
                    cx,
                    move |this, _, cx| {
                        if live {
                            this.request_agent_removal(&id, trash, fallback, cx);
                        } else {
                            remove_preview(this, &id, cx);
                        }
                    },
                )),
        ),
    )
}
