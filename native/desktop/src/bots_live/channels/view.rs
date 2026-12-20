use super::*;

fn form(this: &Workbench, channel: &Channel, editor: &Editor, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let mut form = col().gap(px(10.));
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
        let mut cell = col()
            .gap(px(4.))
            .child(div().text_size(px(t.ui)).child(title));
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
                cell = cell.child(segmented(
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
        form = form.child(cell);
    }
    form.child(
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
            .child(action(
                t,
                Change::new(editor.index, "connect", t.tr("Connect", "连接")),
                cx,
            )),
    )
}

fn connections(
    this: &Workbench,
    view: &Snapshot,
    index: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let channel = &view.channels[index];
    let mut body = col().gap(px(10.)).pb(px(6.));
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
    if channel.missing {
        body = body.child(note(
            t,
            t.tr(
                "Complete the plugin's required settings first.",
                "请先在插件中填写必填设置。",
            ),
        ));
    }
    if channel.personal && !channel.locked {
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
            let label = if channel.connected {
                t.tr("Change credentials", "换凭据")
            } else {
                t.tr("Connect", "连接")
            };
            body = body.child(row().child(secondary_btn(
                t,
                "bot-channel-connect",
                label,
                None,
                cx,
                move |this, window, cx| {
                    this.edit_channel(index, window, cx);
                },
            )));
        }
    }
    let mut commands = row().gap(px(6.)).flex_wrap();
    if channel.personal && channel.connected {
        commands = commands.child(action(
            t,
            Change::new(index, "disconnect", t.tr("Disconnect", "断开连接")),
            cx,
        ));
    }
    if !channel.locked && (channel.connected || (!channel.personal && !channel.missing)) {
        commands = commands.child(action(
            t,
            Change::new(index, "test", t.tr("Test connection", "测试连接")),
            cx,
        ));
    }
    if channel.can_pair {
        commands = commands.child(action(
            t,
            Change::new(index, "pair", t.tr("Copy pairing command", "复制配对命令")),
            cx,
        ));
    }
    if !channel.personal && !channel.locked {
        let enabled = channel.shared_enabled;
        let label = t.tr("Enable shared app", "启用共享应用");
        body = body.child(
            row()
                .justify_between()
                .gap(px(16.))
                .child(label)
                .child(switch_btn(
                    t,
                    "bot-shared-app",
                    enabled,
                    channel.missing && !enabled,
                    cx,
                    move |this, window, cx| {
                        this.confirm_channel_change(
                            Change::new(
                                index,
                                "shared",
                                if enabled {
                                    t.tr("Disable shared app", "停用共享应用")
                                } else {
                                    label
                                },
                            )
                            .value(!enabled),
                            window,
                            cx,
                        )
                    },
                )),
        );
    }
    if channel.connected || !channel.personal {
        let enabled = channel.enabled;
        let label = t.tr("Enable for this Bot", "对此 Bot 启用");
        body = body.child(
            row()
                .justify_between()
                .gap(px(16.))
                .child(label)
                .child(switch_btn(
                    t,
                    "bot-binding",
                    enabled,
                    channel.locked && !enabled,
                    cx,
                    move |this, window, cx| {
                        this.confirm_channel_change(
                            Change::new(
                                index,
                                "binding",
                                if enabled {
                                    t.tr("Disable for this Bot", "对此 Bot 停用")
                                } else {
                                    label
                                },
                            )
                            .value(!enabled),
                            window,
                            cx,
                        )
                    },
                )),
        );
    }
    body = body.child(commands);
    if channel.can_pair {
        body=body.child(note(t,t.tr("A pairing code works for 5 minutes and only once. Five wrong attempts invalidate it.","配对码 5 分钟内有效，用一次就作废，输错 5 次也作废。")));
        if channel.platform_pairing {
            body = body.child(note(
                t,
                t.tr(
                    "This account is shared across your bots on this platform.",
                    "此平台的账号可在你的其他 Bot 上共用，无需重复绑定。",
                ),
            ));
        }
    }
    for (i, owner) in channel.owners.iter().enumerate() {
        body = body.child(
            row()
                .gap(px(8.))
                .justify_between()
                .child(owner.name.clone())
                .child(action(
                    t,
                    Change::new(index, "removeOwner", t.tr("Unbind", "解除绑定")).item(i),
                    cx,
                )),
        );
    }
    if channel.group && (channel.connected || !channel.personal) && !channel.locked {
        let modes = [
            ("review_first", t.tr("Review first", "先审核")),
            ("auto", t.tr("Send now", "直接发送")),
            ("kettu_only", t.tr("Keep in Kettu", "仅留在 Kettu")),
        ];
        let lengths = [
            ("summary", t.tr("Summary", "摘要")),
            ("full", t.tr("Full reply", "完整回复")),
        ];
        let mode = modes
            .iter()
            .find(|(key, _)| *key == channel.reply_mode)
            .map_or("review_first", |item| item.0);
        let length = lengths
            .iter()
            .find(|(key, _)| *key == channel.reply_length)
            .map_or("summary", |item| item.0);
        body = body
            .child(note(t, t.tr("Group replies", "群回复")))
            .child(segmented(
                t,
                "bot-reply-mode",
                mode,
                &modes,
                cx,
                move |this, choice, window, cx| {
                    this.confirm_channel_change(
                        Change::new(
                            index,
                            "replyMode",
                            t.tr("Change reply mode", "修改回复方式"),
                        )
                        .value(choice),
                        window,
                        cx,
                    );
                },
            ))
            .child(note(t, t.tr("Reply length", "回帖写多少")))
            .child(segmented(
                t,
                "bot-reply-length",
                length,
                &lengths,
                cx,
                move |this, choice, window, cx| {
                    this.confirm_channel_change(
                        Change::new(
                            index,
                            "replyLength",
                            t.tr("Change reply length", "修改回复长度"),
                        )
                        .value(choice),
                        window,
                        cx,
                    );
                },
            ));
        for (i, group) in channel.groups.iter().enumerate() {
            let mut line = row().gap(px(8.)).flex_wrap().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(group.name.clone()),
            );
            if group.status == "asking" {
                line = line
                    .child(action(
                        t,
                        Change::new(index, "rejectGroup", t.tr("Decline", "拒绝")).item(i),
                        cx,
                    ))
                    .child(action(
                        t,
                        Change::new(index, "acceptGroup", t.tr("Join", "加入")).item(i),
                        cx,
                    ));
            } else {
                line = line
                    .child(note(
                        t,
                        if group.status == "joined" {
                            t.tr("Joined", "已加入")
                        } else {
                            t.tr("Declined", "已拒绝")
                        },
                    ))
                    .child(action(
                        t,
                        Change::new(index, "removeGroup", t.tr("Remove", "移除")).item(i),
                        cx,
                    ));
            }
            body = body.child(line);
        }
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
        let mut body = col().gap(px(8.)).child(
            row()
                .gap(px(6.))
                .flex_wrap()
                .child(secondary_btn(
                    t,
                    "bot-channel-plugins",
                    t.tr("Plugins", "渠道插件"),
                    Some("PlugSocketIcon"),
                    cx,
                    |this, window, cx| this.open_channel_plugins(window, cx),
                ))
                .when(state.pending.is_none(), |el| {
                    el.child(secondary_btn(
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
        );
        if state.pending.is_some() {
            return body.child(note(t, t.tr("Working…", "处理中…")));
        }
        let Some(view) = state.snapshot.as_ref().filter(|view| view.bot_id == bot.id) else {
            return body.child(fallback);
        };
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
            body = body.child(
                row()
                    .id(("bot-channel-details", index))
                    .aria_expanded(expanded)
                    .aria_label(channel.title.clone())
                    .py(px(8.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .gap(px(10.))
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let state = &mut this.live_bots.channel_settings;
                        state.editor = None;
                        state.expanded = (!expanded).then_some(index);
                        cx.notify();
                    }))
                    .child(div().flex_1().truncate().child(channel.title.clone()))
                    .child(note(t, channel_state_label(&channel.state, t)))
                    .child(crate::ui::chevron(
                        ("bot-channel-chev", index),
                        expanded,
                        14.,
                        t.c("shell-muted"),
                        t,
                    )),
            );
            body = body.child(crate::ui::disclosure_enter(
                ("bot-channel-body", index),
                expanded,
                t,
                expanded.then(|| connections(self, view, index, cx).into_any_element()),
            ));
        }
        body
    }
}
