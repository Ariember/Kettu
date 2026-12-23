use super::*;
use crate::pages::kit::{chip_btn, pill_badge};

fn role_access_label(access: &str, t: Theme) -> &'static str {
    match access {
        "act" => t.tr("Act without asking", "直接执行"),
        "ask" => t.tr("Ask first", "先问你"),
        _ => t.tr("Ignore", "忽略"),
    }
}

fn role_title_label(role: &ChannelRole, t: Theme) -> String {
    if !role.title.is_empty() {
        role.title.clone()
    } else if role.id == "owner" {
        t.tr("You (owner)", "你（主人）").to_owned()
    } else {
        t.tr("Everyone else", "其他人").to_owned()
    }
}

fn max_level_label(level: &str, t: Theme) -> &'static str {
    match level {
        "write" => t.tr("Read-write", "读写文件"),
        "commands" => t.tr("+ Commands", "读写 + 命令"),
        "full" => t.tr("Full access", "完全访问"),
        _ => t.tr("Read only", "只读"),
    }
}

fn format_reply_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn format_reply_duration(ms: u64, zh: bool) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        let secs = ms / 1000;
        if zh {
            format!("{secs} 秒")
        } else {
            format!("{secs}s")
        }
    } else {
        let mins = ms / 60_000;
        let secs = (ms % 60_000) / 1000;
        if zh {
            format!("{mins} 分 {secs} 秒")
        } else {
            format!("{mins}m {secs}s")
        }
    }
}

fn reply_file_problem_label(problem: &str, t: Theme) -> &'static str {
    match problem {
        "missing" | "not_found" => t.tr("File missing", "文件不存在"),
        "changed" => t.tr("File changed", "文件已变更"),
        "too_large" => t.tr("Too large", "文件过大"),
        "unsupported" => t.tr("Unsupported type", "类型不支持"),
        _ => t.tr("Cannot send", "无法发送"),
    }
}

fn channel_status_pill(channel: &Channel, t: Theme) -> Div {
    if channel.mode == "legacy" {
        return pill_badge(
            t.tr("Needs update", "需更新插件"),
            t.c("warning-tint"),
            t.c("warning"),
        );
    }
    if channel.missing {
        return pill_badge(
            t.tr("Needs setup", "要先设置"),
            t.c("warning-tint"),
            t.c("warning"),
        );
    }
    let (bg, fg) = match channel.state.as_str() {
        "connected" => (t.c("success-tint"), t.c("success")),
        "connecting" | "reconnecting" => (t.c("info-tint"), t.c("info")),
        "error" => (t.c("danger-tint"), t.c("danger")),
        _ => (t.c("bg-subtle"), t.c("text-tertiary")),
    };
    pill_badge(channel_state_label(&channel.state, t), bg, fg)
}

fn form(this: &Workbench, channel: &Channel, editor: &Editor, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let mut form = col()
        .gap(px(10.))
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-app"));
    if !channel.help.is_empty() {
        form = form.child(note(t, channel.help.clone()));
    }
    const FIELD_IDS: [&str; 8] = [
        "bot-field-0",
        "bot-field-1",
        "bot-field-2",
        "bot-field-3",
        "bot-field-4",
        "bot-field-5",
        "bot-field-6",
        "bot-field-7",
    ];
    for (i, (field, input)) in channel.fields.iter().zip(&editor.fields).enumerate() {
        let title = if field.required {
            format!("{} *", field.title)
        } else {
            field.title.clone()
        };
        let mut cell = col().gap(px(4.)).child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-primary"))
                .child(title),
        );
        match input {
            FieldInput::Text(input) => {
                cell = cell.child(
                    row()
                        .w_full()
                        .h(px(32.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-surface"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Input::new(input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .w_full()
                                .px_0()
                                .py_0(),
                        ),
                );
            }
            FieldInput::Choice(selected) => {
                let options: Vec<_> = field
                    .options
                    .iter()
                    .enumerate()
                    .map(|(id, label)| (id, label.as_str()))
                    .collect();
                cell = cell.child(segmented_small(
                    t,
                    FIELD_IDS[i],
                    selected.unwrap_or(usize::MAX),
                    &options,
                    cx,
                    move |this, choice, _, cx| {
                        if let Some(editor) = &mut this.live_bots.channel_settings.editor
                            && let Some(FieldInput::Choice(current)) = editor.fields.get_mut(i)
                        {
                            *current = Some(choice);
                            cx.notify();
                        }
                    },
                ));
            }
        }
        if !field.hint.is_empty() {
            cell = cell.child(note(t, field.hint.clone()));
        }
        form = form.child(cell);
    }
    let idx = editor.index;
    if !channel.connected {
        let private_bot = this
            .live_bots
            .channel_settings
            .snapshot
            .as_ref()
            .is_some_and(|s| s.private_bot);
        if !private_bot
            && let Some(roles) = &channel.roles
            && !roles.is_empty()
        {
            let mut roles_box = col().gap(px(6.)).pt(px(2.)).child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Who can call it", "谁可以叫它")),
            );
            for (ri, role) in roles.iter().enumerate() {
                let current = editor
                    .initial_access
                    .get(&role.id)
                    .map(String::as_str)
                    .unwrap_or(role.default_access.as_str());
                let mut choices = row().flex_wrap().gap(px(4.));
                for (ci, acc) in role.choices.iter().enumerate() {
                    let blocked = channel.grant_held && acc == "act";
                    let rid = role.id.clone();
                    let acc_val = acc.clone();
                    choices = choices.child(
                        chip_btn(
                            SharedString::from(format!("bot-init-role-{idx}-{ri}-{ci}")),
                            role_access_label(acc, t),
                            current == acc.as_str(),
                            t,
                        )
                        .when(blocked, |el| el.opacity(0.45))
                        .when(!blocked, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ed) = &mut this.live_bots.channel_settings.editor {
                                    ed.initial_access.insert(rid.clone(), acc_val.clone());
                                    cx.notify();
                                }
                            }))
                        }),
                    );
                }
                roles_box = roles_box.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.))
                        .child(div().text_size(px(t.ui)).child(role_title_label(role, t)))
                        .child(choices),
                );
            }
            form = form.child(roles_box);
        }
        let usable_agents = this.usable_channel_agents();
        if !usable_agents.is_empty() {
            let mut start_chips = row().flex_wrap().gap(px(6.)).child(
                chip_btn(
                    SharedString::from(format!("bot-init-agent-default-{idx}")),
                    t.tr("Same as Bot", "跟随 Bot"),
                    editor.initial_start.is_none(),
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(ed) = &mut this.live_bots.channel_settings.editor {
                        ed.initial_start = None;
                        cx.notify();
                    }
                })),
            );
            for (ai, (agent_id, agent_name)) in usable_agents.into_iter().enumerate() {
                let active = editor.initial_start.as_deref() == Some(agent_id.as_str());
                start_chips = start_chips.child(
                    chip_btn(
                        SharedString::from(format!("bot-init-agent-{idx}-{ai}")),
                        agent_name,
                        active,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ed) = &mut this.live_bots.channel_settings.editor {
                            ed.initial_start = Some(agent_id.clone());
                            cx.notify();
                        }
                    })),
                );
            }
            form = form
                .child(note(t, t.tr("New chats start on", "新对话使用的智能体")))
                .child(start_chips);
        }
    }
    let submit_label = if channel.connected {
        t.tr("Save", "保存")
    } else {
        t.tr("Connect", "连接")
    };
    form.child(note(
        t,
        t.tr(
            "Credentials are verified by the channel plugin and stored in this computer's key store.",
            "凭据由渠道插件校验并保存在本机密钥库中。",
        ),
    ))
    .child(
        row()
            .flex_wrap()
            .gap(px(8.))
            .child(secondary_btn(
                t,
                "cancel-channel-edit",
                t.tr("Cancel", "取消"),
                None,
                cx,
                |this, _, cx| {
                    this.close_channel_editor(cx);
                },
            ))
            .child(primary_btn(
                t,
                "submit-channel-connect",
                submit_label,
                None,
                cx,
                move |this, _, cx| {
                    this.submit_channel_connect(idx, cx);
                },
            )),
    )
}

fn render_roles_section(
    this: &Workbench,
    channel: &Channel,
    roles: &[ChannelRole],
    index: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let waiting: Vec<&ChannelRole> = roles.iter().filter(|r| r.waiting).collect();
    let mut section = col().gap(px(8.)).pt(px(4.));
    let mut head = row().justify_between().flex_wrap().gap(px(8.)).child(
        div()
            .text_size(px(t.ui))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.c("text-primary"))
            .child(t.tr("Who can call it", "谁可以叫它")),
    );
    if waiting.len() > 1 {
        let all_map: serde_json::Map<String, Value> = waiting
            .iter()
            .map(|r| (r.id.clone(), json!(r.default_access)))
            .collect();
        head = head.child(secondary_btn_small(
            t,
            ("bot-roles-agree-all", index),
            t.tr("Agree to all", "全部同意"),
            None,
            cx,
            move |this, _, cx| {
                this.run_channel_op(index, "roleAccess", json!({ "value": all_map }), cx);
            },
        ));
    }
    section = section.child(head);

    for (ri, role) in roles.iter().enumerate() {
        let title = role_title_label(role, t);
        if role.waiting {
            let role_id_refuse = role.id.clone();
            let role_id_agree = role.id.clone();
            let default_access = role.default_access.clone();
            let line = if t.zh {
                format!(
                    "插件新增角色「{}」（建议：{}）",
                    title,
                    role_access_label(&role.default_access, t)
                )
            } else {
                format!(
                    "New role “{}” (suggested: {})",
                    title,
                    role_access_label(&role.default_access, t)
                )
            };
            section = section.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-app"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .child(div().flex_1().min_w(px(140.)).child(note(t, line)))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(secondary_btn_small(
                                t,
                                SharedString::from(format!("role-refuse-{index}-{ri}")),
                                t.tr("Ignore", "忽略"),
                                None,
                                cx,
                                move |this, _, cx| {
                                    this.run_channel_op(
                                        index,
                                        "roleAccess",
                                        role_access_payload(&role_id_refuse, "ignore"),
                                        cx,
                                    );
                                },
                            ))
                            .child(primary_btn_small(
                                t,
                                SharedString::from(format!("role-agree-{index}-{ri}")),
                                t.tr("Agree", "同意"),
                                true,
                                cx,
                                move |this, _, cx| {
                                    this.run_channel_op(
                                        index,
                                        "roleAccess",
                                        role_access_payload(&role_id_agree, &default_access),
                                        cx,
                                    );
                                },
                            )),
                    ),
            );
            continue;
        }
        let choices: &[String] = &role.choices;
        let mut chips = row().flex_wrap().gap(px(4.));
        for (ci, access) in choices.iter().enumerate() {
            let active = role.access == *access;
            let blocked = channel.grant_held && access == "act";
            let role_id = role.id.clone();
            let next_val = access.clone();
            let chip = chip_btn(
                SharedString::from(format!("role-access-{index}-{ri}-{ci}")),
                role_access_label(access, t),
                active,
                t,
            )
            .when(blocked, |el| el.opacity(0.45))
            .when(!blocked, |el| {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.run_channel_op(
                        index,
                        "roleAccess",
                        role_access_payload(&role_id, &next_val),
                        cx,
                    );
                }))
            });
            chips = chips.child(chip);
        }
        section = section.child(
            col()
                .gap(px(4.))
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .text_color(t.c("text-primary"))
                                .child(title),
                        )
                        .child(chips),
                )
                .when(!role.description.is_empty(), |el| {
                    el.child(note(t, role.description.clone()))
                }),
        );
    }

    if let Some(ga) = this
        .live_bots
        .channel_settings
        .group_access_editor
        .as_ref()
        .filter(|e| e.channel_index == index)
        && let Some(group) = channel.groups.get(ga.group_index)
    {
        let mut box_el = col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-app"))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(if t.zh {
                        format!("群组单独权限：{}", group.name)
                    } else {
                        format!("Group access: {}", group.name)
                    }),
            );
        for (ri, role) in roles.iter().enumerate() {
            let current = ga.overrides.get(&role.id).and_then(|v| v.as_deref());
            let mut choices_row = row().flex_wrap().gap(px(4.));
            let rid_same = role.id.clone();
            choices_row = choices_row.child(
                chip_btn(
                    SharedString::from(format!("ga-same-{index}-{ri}")),
                    t.tr("As channel", "同渠道"),
                    current.is_none(),
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ed) = &mut this.live_bots.channel_settings.group_access_editor {
                        ed.overrides.insert(rid_same.clone(), None);
                        cx.notify();
                    }
                })),
            );
            for (ci, acc) in role.choices.iter().enumerate() {
                let blocked = channel.grant_held && acc == "act";
                let rid = role.id.clone();
                let acc_clone = acc.clone();
                choices_row = choices_row.child(
                    chip_btn(
                        SharedString::from(format!("ga-val-{index}-{ri}-{ci}")),
                        role_access_label(acc, t),
                        current == Some(acc.as_str()),
                        t,
                    )
                    .when(blocked, |el| el.opacity(0.45))
                    .when(!blocked, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(ed) =
                                &mut this.live_bots.channel_settings.group_access_editor
                            {
                                ed.overrides.insert(rid.clone(), Some(acc_clone.clone()));
                                cx.notify();
                            }
                        }))
                    }),
                );
            }
            box_el = box_el.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().text_size(px(t.ui)).child(role_title_label(role, t)))
                    .child(choices_row),
            );
        }
        let has_any_override =
            group.own_access.is_some() || ga.overrides.values().any(Option::is_some);
        let group_idx = ga.group_index;
        box_el = box_el.child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(secondary_btn_small(
                    t,
                    "ga-cancel",
                    t.tr("Cancel", "取消"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.live_bots.channel_settings.group_access_editor = None;
                        cx.notify();
                    },
                ))
                .when(has_any_override, |el| {
                    el.child(secondary_btn_small(
                        t,
                        ("ga-reset", index),
                        t.tr("Reset to channel defaults", "恢复渠道默认"),
                        None,
                        cx,
                        move |this, _, cx| {
                            this.live_bots.channel_settings.group_access_editor = None;
                            this.run_channel_op(
                                index,
                                "groupAccess",
                                json!({ "item": group_idx, "value": Value::Null }),
                                cx,
                            );
                        },
                    ))
                })
                .child(primary_btn_small(
                    t,
                    "ga-save",
                    t.tr("Save", "保存"),
                    true,
                    cx,
                    |this, _, cx| this.submit_group_access_editor(cx),
                )),
        );
        section = section.child(box_el);
    }

    section
}

fn connections(
    this: &Workbench,
    bot: &LiveBot,
    view: &Snapshot,
    index: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let channel = &view.channels[index];
    let mut body = col().gap(px(10.)).pb(px(8.)).pt(px(4.));

    if channel.mode == "legacy" {
        return body
            .child(note(
                t,
                t.tr(
                    "This channel plugin uses an older format and must be updated before connecting.",
                    "该渠道插件版本较旧，请先在插件市场更新后再连接。",
                ),
            ))
            .child(row().child(secondary_btn(
                t,
                ("bot-channel-legacy-update", index),
                t.tr("Open Plugins", "打开插件"),
                Some("PlugSocketIcon"),
                cx,
                |this, window, cx| this.open_channel_plugins(window, cx),
            )));
    }

    if channel.locked {
        body = body.child(note(
            t,
            t.tr(
                "This private Bot accepts direct messages only.",
                "此为私人 Bot，只接收私聊消息。",
            ),
        ));
    }
    if channel.conflict {
        body = body.child(
            note(
                t,
                t.tr(
                    "Another connection is receiving this bot's messages.",
                    "另一个连接正在接收该机器人的消息。",
                ),
            )
            .text_color(t.c("danger")),
        );
    }
    if channel.has_error_detail && channel.state == "error" {
        body = body.child(
            note(
                t,
                t.tr(
                    "Connection reported an error. Run Test connection or check credentials.",
                    "连接报错，请测试连接或检查凭据。",
                ),
            )
            .text_color(t.c("danger")),
        );
    }
    if channel.missing {
        body = body.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .child(note(
                    t,
                    t.tr(
                        "Complete the plugin's required settings first.",
                        "请先在插件中填写必填设置。",
                    ),
                ))
                .child(secondary_btn_small(
                    t,
                    ("bot-channel-setup-plugin", index),
                    t.tr("Set up", "去设置"),
                    None,
                    cx,
                    |this, window, cx| this.open_channel_plugins(window, cx),
                )),
        );
    }
    if channel.grant_held {
        body = body.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(t.c("warning-tint"))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(150.))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("warning"))
                        .child(t.tr(
                            "Higher access is held until you confirm this channel.",
                            "此渠道的更高权限已暂挂，需你确认后生效。",
                        )),
                )
                .child(secondary_btn_small(
                    t,
                    ("bot-channel-confirm-grant", index),
                    t.tr("Confirm access", "确认权限"),
                    None,
                    cx,
                    move |this, _, cx| this.run_channel_op(index, "confirmGrant", json!({}), cx),
                )),
        );
    }

    if !channel.personal && !channel.how_to_ask.is_empty() {
        body = body.child(note(
            t,
            if t.zh {
                format!("提及方式：{}", channel.how_to_ask)
            } else {
                format!("How to ask: {}", channel.how_to_ask)
            },
        ));
    }

    // Credentials section for per-Bot connections.
    if channel.personal && !channel.locked {
        if let Some(id_label) = channel.identity_label.as_deref() {
            let non_secrets: Vec<String> = channel
                .fields
                .iter()
                .filter_map(|f| f.value.as_deref().map(|v| format!("{}: {}", f.title, v)))
                .collect();
            let meta = if non_secrets.is_empty() {
                if t.zh {
                    format!("已连接账号：{id_label}")
                } else {
                    format!("Connected as {id_label}")
                }
            } else {
                format!("{id_label} · {}", non_secrets.join(" · "))
            };
            body = body.child(note(t, meta));
        }

        if !view.protected_store {
            body = body.child(note(
                t,
                t.tr(
                    "System encryption is required to save credentials.",
                    "保存凭据需要系统加密支持。",
                ),
            ));
        } else if let Some(editor) = this
            .live_bots
            .channel_settings
            .editor
            .as_ref()
            .filter(|e| e.index == index)
        {
            return body.child(form(this, channel, editor, cx));
        } else {
            if !channel.connected && !channel.noun.is_empty() {
                body = body.child(note(
                    t,
                    if t.zh {
                        format!("为 {} 连接专属{}。", bot.name, channel.noun)
                    } else {
                        format!("Connect {}'s own {}.", bot.name, channel.noun)
                    },
                ));
            }
            let label = if channel.connected {
                t.tr("Change credentials", "换凭据")
            } else {
                t.tr("Connect…", "连接…")
            };
            body = body.child(row().flex_wrap().gap(px(8.)).child(if channel.connected {
                secondary_btn(
                    t,
                    ("bot-channel-connect", index),
                    label,
                    None,
                    cx,
                    move |this, window, cx| this.edit_channel(index, window, cx),
                )
            } else {
                primary_btn(
                    t,
                    ("bot-channel-connect", index),
                    label,
                    None,
                    cx,
                    move |this, window, cx| this.edit_channel(index, window, cx),
                )
            }));
        }
    }

    // Shared app enable toggle (direct, no extra confirmation).
    if channel.mode == "shared" && !channel.locked {
        let enabled = channel.shared_enabled;
        let label = t.tr("Enable shared app", "启用共享应用");
        body = body.child(
            row()
                .justify_between()
                .gap(px(16.))
                .child(div().text_size(px(t.ui)).child(label))
                .child(switch_btn(
                    t,
                    ("bot-shared-app", index),
                    enabled,
                    channel.missing && !enabled,
                    cx,
                    move |this, _, cx| {
                        this.run_channel_op(index, "shared", json!({ "value": !enabled }), cx);
                    },
                )),
        );
    }

    // Per-Bot binding enable toggle (direct, no extra confirmation).
    if channel.connected || !channel.personal {
        let enabled = channel.enabled;
        let label = t.tr("Enable for this Bot", "对此 Bot 启用");
        body = body.child(
            row()
                .justify_between()
                .gap(px(16.))
                .child(div().text_size(px(t.ui)).child(label))
                .child(switch_btn(
                    t,
                    ("bot-binding", index),
                    enabled,
                    channel.locked && !enabled,
                    cx,
                    move |this, _, cx| {
                        this.run_channel_op(index, "binding", json!({ "value": !enabled }), cx);
                    },
                )),
        );
    }

    // Action command bar: Test connection (direct), Copy pairing command (direct).
    let mut commands = row().gap(px(6.)).flex_wrap();
    let mut has_commands = false;
    if !channel.locked && (channel.connected || (!channel.personal && !channel.missing)) {
        has_commands = true;
        commands = commands.child(secondary_btn(
            t,
            ("bot-channel-test", index),
            t.tr("Test connection", "测试连接"),
            None,
            cx,
            move |this, _, cx| this.run_channel_op(index, "test", json!({}), cx),
        ));
    }
    if channel.can_pair {
        has_commands = true;
        let pair_label = if channel.pairing_expires_at.is_some() {
            t.tr("New pairing command", "重新复制配对命令")
        } else {
            t.tr("Copy pairing command", "复制配对命令")
        };
        commands = commands.child(secondary_btn(
            t,
            ("bot-channel-pair", index),
            pair_label,
            Some("Copy01Icon"),
            cx,
            move |this, _, cx| this.run_channel_op(index, "pair", json!({}), cx),
        ));
    }
    if has_commands {
        body = body.child(commands);
    }

    // Pairing guidance & paired owners (direct unbind).
    if channel.can_pair {
        let target_label = channel
            .identity_label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&channel.title);
        let step1 = if t.zh {
            format!("1. 打开与 {target_label} 的私聊窗口")
        } else {
            format!("1. Open a private chat with {target_label}")
        };
        let step2 = t.tr(
            "2. Copy and send the /pair command within 5 minutes",
            "2. 复制并在 5 分钟内发送 /pair 配对命令",
        );
        let step3 = t.tr(
            "3. Once received, your account links automatically",
            "3. 收到后会自动完成账号绑定",
        );
        let mut pair_card = col()
            .gap(px(4.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"));
        if let Some(expires_at) = channel.pairing_expires_at {
            let until = format_unix_datetime(expires_at, t.zh);
            let waiting_text = if until.is_empty() {
                t.tr("Waiting for pairing command…", "正在等待配对命令…")
                    .to_owned()
            } else if t.zh {
                format!("配对命令有效至 {until}")
            } else {
                format!("Pairing command valid until {until}")
            };
            pair_card = pair_card.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(pill_badge(
                        t.tr("Waiting", "等待配对"),
                        t.c("info-tint"),
                        t.c("info"),
                    ))
                    .child(note(t, waiting_text)),
            );
        }
        pair_card = pair_card
            .child(note(t, step1))
            .child(note(t, step2))
            .child(note(t, step3))
            .child(note(
                t,
                t.tr(
                    "Each code works once. Five wrong attempts invalidate it.",
                    "每个配对码仅可使用一次，输错 5 次立即失效。",
                ),
            ));
        if channel.platform_pairing {
            pair_card = pair_card.child(note(
                t,
                t.tr(
                    "This account is shared across your bots on this platform.",
                    "此平台的账号可在你的其他 Bot 上共用，无需重复绑定。",
                ),
            ));
        }
        body = body.child(pair_card);
    }
    if !channel.owners.is_empty() {
        body = body.child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(t.tr("Paired accounts", "已绑定账号")),
        );
        for (i, owner) in channel.owners.iter().enumerate() {
            let date = format_unix_date(owner.paired_at, t.zh);
            let sub = if date.is_empty() {
                String::new()
            } else if t.zh {
                format!("绑定于 {date}")
            } else {
                format!("Paired {date}")
            };
            body = body.child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .justify_between()
                    .child(
                        row()
                            .gap(px(6.))
                            .min_w_0()
                            .child(icon("UserIcon", 14., t.c("shell-muted")))
                            .child(
                                col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(t.ui))
                                            .text_color(t.c("text-primary"))
                                            .child(owner.name.clone()),
                                    )
                                    .when(!sub.is_empty(), |el| el.child(note(t, sub))),
                            ),
                    )
                    .child(secondary_btn_small(
                        t,
                        SharedString::from(format!("bot-owner-unbind-{index}-{i}")),
                        t.tr("Unbind", "解除绑定"),
                        None,
                        cx,
                        move |this, _, cx| {
                            this.run_channel_op(index, "removeOwner", json!({ "item": i }), cx);
                        },
                    )),
            );
        }
    }

    // Pending group/channel replies waiting for owner review (with preview, inline edit & error receipt).
    if !channel.pending_replies.is_empty() && !channel.locked {
        body = body.child(
            div()
                .text_size(px(t.ui))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(t.tr("Replies waiting for you", "待审核的群回复")),
        );
        let active_reply_editor = this
            .live_bots
            .channel_settings
            .reply_editor
            .as_ref()
            .filter(|ed| ed.channel_index == index);
        let busy = this.live_bots.channel_settings.pending.is_some();
        for (i, reply) in channel.pending_replies.iter().enumerate() {
            let editing_this = active_reply_editor.filter(|ed| ed.reply_index == i);
            let mut meta_parts: Vec<String> = Vec::new();
            if let Some(send_as) = reply.send_as.as_deref().filter(|s| !s.is_empty()) {
                meta_parts.push(if t.zh {
                    format!("以 {send_as} 发送")
                } else {
                    format!("As {send_as}")
                });
            }
            if let Some(ms) = reply.took_ms {
                meta_parts.push(format_reply_duration(ms, t.zh));
            }
            let created = format_unix_datetime(reply.created_at, t.zh);
            if !created.is_empty() {
                meta_parts.push(created);
            }
            if reply.report {
                meta_parts.push(t.tr("Work report", "任务汇报").to_owned());
            }
            let meta = meta_parts.join(" · ");

            let mut card = col()
                .gap(px(8.))
                .p(px(10.))
                .rounded(px(8.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(if !reply.error.is_empty() {
                    t.c("danger")
                } else {
                    t.c("border-subtle")
                })
                .child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            col()
                                .flex_1()
                                .min_w(px(120.))
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(t.ui))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(reply.chat_title.clone()),
                                )
                                .when(!meta.is_empty(), |el| el.child(note(t, meta))),
                        )
                        .when(reply.can_open_chat, |el| {
                            el.child(secondary_btn_small(
                                t,
                                SharedString::from(format!("bot-reply-open-{index}-{i}")),
                                t.tr("Open chat", "去对话查看"),
                                None,
                                cx,
                                move |this, _, cx| {
                                    this.run_channel_op(
                                        index,
                                        "replyOpenChat",
                                        json!({ "item": i }),
                                        cx,
                                    );
                                },
                            ))
                        }),
                );

            if !reply.ask_text.is_empty() {
                let quote = match reply.ask_sender.as_deref().filter(|s| !s.is_empty()) {
                    Some(sender) => format!("{sender}: {}", reply.ask_text),
                    None => reply.ask_text.clone(),
                };
                card = card.child(
                    div()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(t.c("bg-subtle"))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(quote),
                );
            }

            if let Some(ed) = editing_this {
                card = card
                    .child(
                        div()
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .bg(t.c("bg-surface"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                Textarea::new(&ed.input)
                                    .appearance(false)
                                    .bordered(false)
                                    .w_full()
                                    .min_h(px(72.))
                                    .text_size(px(t.ui)),
                            ),
                    )
                    .child(note(
                        t,
                        t.tr(
                            "Changes only what is sent to the group; the chat stays as written.",
                            "仅修改发往群里的内容，不影响原对话记录。",
                        ),
                    ));
            } else if !reply.body.is_empty() {
                card = card.child(
                    div()
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .bg(t.c("bg-surface"))
                        .text_size(px(t.ui))
                        .text_color(t.c("text-primary"))
                        .child(reply.body.clone()),
                );
            } else {
                card = card.child(note(
                    t,
                    t.tr(
                        "Reply preview unavailable on this host. Open the chat to inspect before sending.",
                        "未能读取待发正文，请先打开对话查看后再发送。",
                    ),
                ));
            }

            if !reply.files.is_empty() {
                let mut files_col = col().gap(px(4.));
                for file in &reply.files {
                    let size_label = format_reply_bytes(file.size);
                    files_col = files_col.child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(icon("File01Icon", 13., t.c("shell-muted")))
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("text-primary"))
                                    .child(file.name.clone()),
                            )
                            .child(note(t, size_label))
                            .when_some(file.problem.as_deref(), |el, prob| {
                                el.child(pill_badge(
                                    reply_file_problem_label(prob, t),
                                    t.c("warning-tint"),
                                    t.c("warning"),
                                ))
                            }),
                    );
                }
                card = card.child(files_col);
            }

            if !reply.error.is_empty() {
                card = card.child(
                    row()
                        .gap(px(6.))
                        .p(px(8.))
                        .rounded(px(6.))
                        .bg(t.c("danger-tint"))
                        .child(icon("AlertCircleIcon", 14., t.c("danger")))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(120.))
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("danger"))
                                .child(reply.error.clone()),
                        ),
                );
            }

            let is_editing = editing_this.is_some();
            let can_send = if let Some(ed) = editing_this {
                !busy && !ed.input.read(cx).value().trim().is_empty()
            } else {
                !busy
            };
            let edit_label = if is_editing {
                t.tr("Cancel", "取消")
            } else {
                t.tr("Edit", "编辑")
            };
            let send_label = if is_editing {
                t.tr("Send edited", "发送修改后内容")
            } else {
                t.tr("Send", "发送")
            };
            card = card.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(secondary_btn_small(
                        t,
                        SharedString::from(format!("bot-reply-keep-{index}-{i}")),
                        t.tr("Keep in Kettu", "留在 Kettu"),
                        None,
                        cx,
                        move |this, _, cx| {
                            this.run_channel_op(
                                index,
                                "answerReply",
                                json!({ "item": i, "value": "keep" }),
                                cx,
                            );
                        },
                    ))
                    .child(secondary_btn_small(
                        t,
                        SharedString::from(format!("bot-reply-edit-{index}-{i}")),
                        edit_label,
                        None,
                        cx,
                        move |this, window, cx| {
                            if is_editing {
                                this.live_bots.channel_settings.reply_editor = None;
                                cx.notify();
                            } else {
                                this.open_reply_editor(index, i, window, cx);
                            }
                        },
                    ))
                    .child(primary_btn_small(
                        t,
                        SharedString::from(format!("bot-reply-send-{index}-{i}")),
                        send_label,
                        can_send,
                        cx,
                        move |this, _, cx| {
                            if is_editing {
                                this.submit_reply_editor(cx);
                            } else {
                                this.run_channel_op(
                                    index,
                                    "answerReply",
                                    json!({ "item": i, "value": "send" }),
                                    cx,
                                );
                            }
                        },
                    )),
            );

            body = body.child(card);
        }
    }

    // Roles table (if host exposes upstream roles) OR legacy maxLevel ceiling.
    if (channel.connected || !channel.personal) && !channel.locked {
        if let Some(roles) = &channel.roles {
            body = body.child(render_roles_section(this, channel, roles, index, cx));
        } else {
            let levels = ["read", "write", "commands", "full"];
            let mut chips = row().flex_wrap().gap(px(6.));
            for (li, lvl) in levels.iter().enumerate() {
                let active =
                    channel.max_level == *lvl || (channel.max_level.is_empty() && *lvl == "read");
                let lvl_str = *lvl;
                chips = chips.child(
                    chip_btn(
                        SharedString::from(format!("bot-ch-level-{index}-{li}")),
                        max_level_label(lvl_str, t),
                        active,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_channel_op(index, "maxLevel", json!({ "value": lvl_str }), cx);
                    })),
                );
            }
            body = body
                .child(note(t, t.tr("Highest level", "级别上限")))
                .child(chips);
        }

        // Start agent picker (Same as Bot or any usable local agent).
        let usable_agents = this.usable_channel_agents();
        if !usable_agents.is_empty() {
            let mut agent_chips = row().flex_wrap().gap(px(6.)).child(
                chip_btn(
                    SharedString::from(format!("bot-ch-agent-default-{index}")),
                    t.tr("Same as Bot", "跟随 Bot"),
                    channel.start_agent_id.is_none(),
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_channel_op(index, "start", json!({ "value": Value::Null }), cx);
                })),
            );
            for (ai, (agent_id, agent_name)) in usable_agents.into_iter().enumerate() {
                let active = channel.start_agent_id.as_deref() == Some(agent_id.as_str());
                agent_chips = agent_chips.child(
                    chip_btn(
                        SharedString::from(format!("bot-ch-agent-{index}-{ai}")),
                        agent_name,
                        active,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_channel_op(
                            index,
                            "start",
                            json!({ "value": agent_id.clone() }),
                            cx,
                        );
                    })),
                );
            }
            body = body
                .child(note(t, t.tr("New chats start on", "新对话使用的智能体")))
                .child(agent_chips);
        }

        // Reply send mode applies to both group channels and direct-only channels with roles
        // on non-private bots (matches upstream AnswersSection); reply length, project and
        // groups stay group-only.
        if channel.group || (!view.private_bot && channel.roles.is_some() && channel.connected) {
            let modes = [
                ("review_first", t.tr("Review first", "先审核")),
                ("auto", t.tr("Send now", "直接发送")),
                ("kettu_only", t.tr("Keep in Kettu", "仅留在 Kettu")),
            ];
            let mode = modes
                .iter()
                .find(|(key, _)| *key == channel.reply_mode)
                .map_or("review_first", |item| item.0);
            let mode_label = if channel.group {
                t.tr("Group replies", "群回复")
            } else {
                t.tr("Replies", "回复方式")
            };
            body = body.child(note(t, mode_label)).child(segmented_small(
                t,
                "bot-reply-mode",
                mode,
                &modes,
                cx,
                move |this, choice, _, cx| {
                    this.run_channel_op(index, "replyMode", json!({ "value": choice }), cx);
                },
            ));
        }

        // Group reply length, project selector and group admission.
        if channel.group {
            let lengths = [
                ("summary", t.tr("Summary", "摘要")),
                ("full", t.tr("Full reply", "完整回复")),
            ];
            let length = lengths
                .iter()
                .find(|(key, _)| *key == channel.reply_length)
                .map_or("summary", |item| item.0);
            body = body
                .child(note(t, t.tr("Reply length", "回帖写多少")))
                .child(segmented_small(
                    t,
                    "bot-reply-length",
                    length,
                    &lengths,
                    cx,
                    move |this, choice, _, cx| {
                        this.run_channel_op(index, "replyLength", json!({ "value": choice }), cx);
                    },
                ));

            // Project selector (Bot workspace or granted projects).
            let ws_label = if t.zh {
                format!("{} 的工作区", bot.name)
            } else {
                format!("{}'s workspace", bot.name)
            };
            let mut proj_chips = row().flex_wrap().gap(px(6.)).child(
                chip_btn(
                    SharedString::from(format!("bot-ch-proj-ws-{index}")),
                    ws_label,
                    channel.project_index.is_none(),
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_channel_op(index, "project", json!({ "value": Value::Null }), cx);
                })),
            );
            for (pi, project) in view.projects.iter().enumerate() {
                let label = if project.remote {
                    format!("{} (remote)", project.name)
                } else {
                    project.name.clone()
                };
                proj_chips = proj_chips.child(
                    chip_btn(
                        SharedString::from(format!("bot-ch-proj-{index}-{pi}")),
                        label,
                        channel.project_index == Some(pi),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_channel_op(index, "project", json!({ "value": pi }), cx);
                    })),
                );
            }
            body = body
                .child(note(t, t.tr("Project for group chats", "群聊工作项目")))
                .child(proj_chips);

            // Groups list (sorted asking -> joined -> declined) + Load older groups.
            if !channel.groups.is_empty() || channel.has_more_groups {
                body = body.child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(if channel.scopes {
                            t.tr("Repositories", "仓库")
                        } else {
                            t.tr("Groups", "群组")
                        }),
                );
                for (i, group) in channel.groups.iter().enumerate() {
                    let mut left = col().flex_1().min_w(px(120.)).child(
                        div()
                            .truncate()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-primary"))
                            .child(group.name.clone()),
                    );
                    if !group.ask_text.is_empty() {
                        left = left.child(note(t, group.ask_text.clone()));
                    } else {
                        let mut meta = Vec::new();
                        if group.own_access.is_some() {
                            meta.push(t.tr("Custom group access", "已设单独权限").to_owned());
                        }
                        if group.chat_count > 0 {
                            meta.push(if t.zh {
                                format!("{} 段对话", group.chat_count)
                            } else if group.chat_count == 1 {
                                "1 chat".to_owned()
                            } else {
                                format!("{} chats", group.chat_count)
                            });
                        }
                        if !meta.is_empty() {
                            left = left.child(note(t, meta.join(" · ")));
                        }
                    }
                    let mut acts = row().flex_wrap().gap(px(6.));
                    if group.status == "asking" {
                        acts = acts
                            .child(secondary_btn_small(
                                t,
                                SharedString::from(format!("bot-grp-dec-{index}-{i}")),
                                t.tr("Decline", "拒绝"),
                                None,
                                cx,
                                move |this, _, cx| {
                                    this.run_channel_op(
                                        index,
                                        "rejectGroup",
                                        json!({ "item": i }),
                                        cx,
                                    );
                                },
                            ))
                            .child(primary_btn_small(
                                t,
                                SharedString::from(format!("bot-grp-acc-{index}-{i}")),
                                t.tr("Join", "加入"),
                                true,
                                cx,
                                move |this, _, cx| {
                                    this.run_channel_op(
                                        index,
                                        "acceptGroup",
                                        json!({ "item": i }),
                                        cx,
                                    );
                                },
                            ));
                    } else if group.status == "declined" {
                        acts = acts
                            .child(note(t, t.tr("Declined", "已拒绝")))
                            .child(secondary_btn_small(
                                t,
                                SharedString::from(format!("bot-grp-rejoin-{index}-{i}")),
                                t.tr("Join", "加入"),
                                None,
                                cx,
                                move |this, _, cx| {
                                    this.run_channel_op(
                                        index,
                                        "acceptGroup",
                                        json!({ "item": i }),
                                        cx,
                                    );
                                },
                            ))
                            .child(secondary_btn_small(
                                t,
                                SharedString::from(format!("bot-grp-rm-{index}-{i}")),
                                t.tr("Remove", "移除"),
                                None,
                                cx,
                                move |this, _, cx| {
                                    this.run_channel_op(
                                        index,
                                        "removeGroup",
                                        json!({ "item": i }),
                                        cx,
                                    );
                                },
                            ));
                    } else {
                        acts = acts.child(note(t, t.tr("Joined", "已加入")));
                        if group.has_chat {
                            acts = acts.child(secondary_btn_small(
                                t,
                                SharedString::from(format!("bot-grp-open-{index}-{i}")),
                                t.tr("Open chat", "打开对话"),
                                None,
                                cx,
                                move |this, _, cx| {
                                    this.run_channel_op(
                                        index,
                                        "groupOpenChat",
                                        json!({ "item": i }),
                                        cx,
                                    );
                                },
                            ));
                        }
                        if channel.roles.is_some() {
                            acts = acts.child(secondary_btn_small(
                                t,
                                SharedString::from(format!("bot-grp-access-{index}-{i}")),
                                t.tr("Access", "权限"),
                                None,
                                cx,
                                move |this, _, cx| this.open_group_access_editor(index, i, cx),
                            ));
                        }
                        acts = acts.child(secondary_btn_small(
                            t,
                            SharedString::from(format!("bot-grp-rm-{index}-{i}")),
                            t.tr("Remove", "移除"),
                            None,
                            cx,
                            move |this, _, cx| {
                                this.run_channel_op(index, "removeGroup", json!({ "item": i }), cx);
                            },
                        ));
                    }
                    body = body.child(
                        row()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.))
                            .child(left)
                            .child(acts),
                    );
                }
                if channel.has_more_groups {
                    body = body.child(row().child(secondary_btn_small(
                        t,
                        ("bot-grp-more", index),
                        t.tr("Load older groups", "加载更多群组"),
                        None,
                        cx,
                        move |this, _, cx| {
                            this.run_channel_op(index, "channelGroups", json!({}), cx);
                        },
                    )));
                }
            }
        }

        // Scopes editor (e.g. GitHub owner/repo allowlist).
        if channel.scopes {
            if let Some(scope_ed) = this
                .live_bots
                .channel_settings
                .scope_editor
                .as_ref()
                .filter(|e| e.index == index)
            {
                body = body.child(
                    col()
                        .gap(px(6.))
                        .child(note(
                            t,
                            t.tr(
                                "Routing scopes (comma-separated, e.g. owner/repo)",
                                "路由范围（逗号分隔，如 owner/repo）",
                            ),
                        ))
                        .child(
                            row()
                                .w_full()
                                .h(px(32.))
                                .px(px(10.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .bg(t.c("bg-surface"))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Input::new(&scope_ed.input)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .w_full()
                                        .px_0()
                                        .py_0(),
                                ),
                        )
                        .child(
                            row()
                                .gap(px(6.))
                                .child(secondary_btn_small(
                                    t,
                                    "bot-scope-cancel",
                                    t.tr("Cancel", "取消"),
                                    None,
                                    cx,
                                    |this, _, cx| {
                                        this.live_bots.channel_settings.scope_editor = None;
                                        cx.notify();
                                    },
                                ))
                                .child(primary_btn_small(
                                    t,
                                    "bot-scope-save",
                                    t.tr("Save", "保存"),
                                    true,
                                    cx,
                                    |this, _, cx| this.submit_scope_editor(cx),
                                )),
                        ),
                );
            } else {
                let current_scopes = if channel.scope_list.is_empty() {
                    t.tr("All", "全部").to_owned()
                } else {
                    channel.scope_list.join(", ")
                };
                body = body.child(
                    row()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            col()
                                .flex_1()
                                .min_w(px(120.))
                                .child(note(t, t.tr("Routing scopes", "路由范围")))
                                .child(
                                    div()
                                        .text_size(px(t.ui))
                                        .text_color(t.c("text-primary"))
                                        .child(current_scopes),
                                ),
                        )
                        .child(secondary_btn_small(
                            t,
                            ("bot-scope-edit", index),
                            t.tr("Edit", "编辑"),
                            None,
                            cx,
                            move |this, window, cx| this.open_scope_editor(index, window, cx),
                        )),
                );
            }
        }
    }

    // Destructive disconnect section (keeps upstream AlertDialog confirmation).
    if channel.personal && channel.connected {
        body = body.child(
            row()
                .pt(px(6.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .child(note(
                    t,
                    t.tr(
                        "Disconnect and forget credentials for this Bot.",
                        "断开连接并删除此 Bot 的凭据。",
                    ),
                ))
                .child(danger_btn(
                    t,
                    ("bot-channel-disconnect", index),
                    t.tr("Disconnect", "断开连接"),
                    false,
                    cx,
                    move |this, window, cx| this.confirm_channel_disconnect(index, window, cx),
                )),
        );
    }

    body
}

impl Workbench {
    pub(crate) fn render_bot_channels(
        &self,
        bot: &LiveBot,
        fallback: Div,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let state = &self.live_bots.channel_settings;
        let snapshot = state.snapshot.as_ref().filter(|view| view.bot_id == bot.id);

        let channel_count = snapshot.map_or(0, |v| v.channels.len());
        let webhook_count = snapshot.map_or(0, |v| v.webhooks.entries.len());
        let ch_tab_label = if channel_count > 0 {
            if t.zh {
                format!("外部渠道 ({channel_count})")
            } else {
                format!("Channels ({channel_count})")
            }
        } else {
            t.tr("Channels", "外部渠道").to_owned()
        };
        let wh_tab_label = if webhook_count > 0 {
            format!("Webhook ({webhook_count})")
        } else {
            t.tr("Webhooks", "Webhook").to_owned()
        };

        let mut body = col().gap(px(10.)).child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(
                            chip_btn(
                                "bot-section-channels",
                                ch_tab_label,
                                state.section == SectionTab::Channels,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let st = &mut this.live_bots.channel_settings;
                                st.section = SectionTab::Channels;
                                st.clear_editors();
                                cx.notify();
                            })),
                        )
                        .child(
                            chip_btn(
                                "bot-section-webhooks",
                                wh_tab_label,
                                state.section == SectionTab::Webhooks,
                                t,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let st = &mut this.live_bots.channel_settings;
                                st.section = SectionTab::Webhooks;
                                st.clear_editors();
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .when(state.section == SectionTab::Channels, |el| {
                            el.child(secondary_btn_small(
                                t,
                                "bot-channel-plugins",
                                t.tr("Plugins", "渠道插件"),
                                Some("PlugSocketIcon"),
                                cx,
                                |this, window, cx| this.open_channel_plugins(window, cx),
                            ))
                        })
                        .when(state.pending.is_none(), |el| {
                            el.child(secondary_btn_small(
                                t,
                                "bot-channel-reload",
                                if state.failed {
                                    t.tr("Retry", "重试")
                                } else {
                                    t.tr("Refresh", "刷新")
                                },
                                Some("RefreshIcon"),
                                cx,
                                |this, _, cx| this.send_channel_settings("list", json!({}), cx),
                            ))
                        }),
                ),
        );

        if state.pending.is_some() && snapshot.is_none() {
            return body.child(note(t, t.tr("Loading…", "加载中…")));
        }

        let Some(view) = snapshot else {
            return body.child(fallback);
        };

        if state.pending.is_some() {
            body = body.child(note(t, t.tr("Working…", "处理中…")));
        }

        if state.section == SectionTab::Webhooks {
            return body.child(webhooks_view::render_webhooks_section(self, bot, view, cx));
        }

        if view.channels.is_empty() {
            return body.child(note(
                t,
                t.tr(
                    "Install a channel plugin to connect a chat app or GitHub.",
                    "安装渠道插件后可连接聊天应用或 GitHub。",
                ),
            ));
        }

        for (index, channel) in view.channels.iter().enumerate() {
            let expanded = state.expanded == Some(index);
            let mut sub_parts = Vec::new();
            if let Some(id_label) = channel.identity_label.as_deref() {
                sub_parts.push(id_label.to_owned());
            } else if !channel.personal && !channel.how_to_ask.is_empty() {
                sub_parts.push(channel.how_to_ask.clone());
            } else if channel.personal && !channel.connected {
                sub_parts.push(t.tr("Not connected", "未连接").to_owned());
            }
            if channel.connected && !channel.active && !channel.conflict {
                sub_parts.push(t.tr("Not receiving", "未在接收").to_owned());
            } else if channel.connected && channel.direct && !channel.group {
                sub_parts.push(t.tr("Private chat", "私聊").to_owned());
            }
            if channel.connected && channel.can_pair {
                sub_parts.push(
                    if channel.owners.is_empty() {
                        t.tr("Not paired", "未绑定账号")
                    } else {
                        t.tr("Paired", "已绑定")
                    }
                    .to_owned(),
                );
            }
            if channel.locked {
                sub_parts.push(t.tr("Private Bot", "私人 Bot").to_owned());
            }
            let summary = sub_parts.join(" · ");

            let row_head = row()
                .id(("bot-channel-details", index))
                .aria_expanded(expanded)
                .aria_label(channel.title.clone())
                .py(px(8.))
                .px(px(8.))
                .rounded(px(8.))
                .gap(px(10.))
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let state = &mut this.live_bots.channel_settings;
                    state.clear_editors();
                    state.expanded = (!expanded).then_some(index);
                    cx.notify();
                }))
                .child(icon("PlugSocketIcon", 15., t.c("shell-muted")))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(channel.title.clone()),
                        )
                        .when(!summary.is_empty(), |el| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 1.5))
                                    .text_color(t.c("shell-muted"))
                                    .child(summary),
                            )
                        }),
                )
                .when(channel.conflict, |el| {
                    el.child(pill_badge(
                        t.tr("Conflict", "冲突"),
                        t.c("danger-tint"),
                        t.c("danger"),
                    ))
                })
                .child(channel_status_pill(channel, t))
                .child(crate::ui::chevron(
                    ("bot-channel-chev", index),
                    expanded,
                    14.,
                    t.c("shell-muted"),
                    t,
                ));

            body = body.child(row_head);
            body = body.child(crate::ui::disclosure_enter(
                ("bot-channel-body", index),
                expanded,
                t,
                expanded.then(|| connections(self, bot, view, index, cx).into_any_element()),
            ));
        }

        body
    }
}
