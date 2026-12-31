use super::*;
use crate::pages::kit::{chip_btn, pill_badge};

fn auth_mode_label(mode: &str, t: Theme) -> &'static str {
    match mode {
        "token" => t.tr("Static secret / Token", "静态密钥 / Token"),
        "none" => t.tr("Address only", "仅凭地址"),
        _ => t.tr("HMAC signature", "HMAC 签名"),
    }
}

fn auth_mode_desc(mode: &str, asks: bool, t: Theme) -> (&'static str, bool) {
    match mode {
        "token" => (
            t.tr(
                "Accepts Yunxiao, GitLab, Gitee, Bearer, a custom header, or URL ?token= (HMAC signatures also work).",
                "兼容云效、GitLab、Gitee、Bearer、自定义请求头及 URL ?token=（同时兼容 HMAC 签名）。",
            ),
            false,
        ),
        "none" => {
            if !asks {
                (
                    t.tr(
                        "No signature or token check—anyone with the address can trigger it at the configured level.",
                        "不校验签名或密钥，任何人拿到地址都能按当前权限触发，请谨慎控制级别上限。",
                    ),
                    true,
                )
            } else {
                (
                    t.tr(
                        "No signature or token check for senders without auth headers.",
                        "不校验签名或密钥，适合无法配置鉴权头的平台。",
                    ),
                    false,
                )
            }
        }
        _ => (
            t.tr(
                "Requires Kettu timestamp HMAC, GitHub X-Hub-Signature-256, or Gitee signed headers.",
                "要求 Kettu 时间戳 HMAC 签名、GitHub X-Hub-Signature-256 或 Gitee 加签，防重放最严格。",
            ),
            false,
        ),
    }
}

fn webhook_cause_label(cause: &str, t: Theme) -> &'static str {
    match cause {
        "no_secret" => t.tr("the entry has no secret yet", "入口还没有密钥"),
        "off" => t.tr("the entry is off", "入口关着"),
        "paused" => t.tr("the Bot is paused", "Bot 暂停了"),
        "private" => t.tr("the Bot is private", "私密 Bot 只接私聊"),
        "grant_gone" => t.tr("project grant removed", "Bot 已没有该项目的授权"),
        "start_failed" => t.tr("the session could not start", "会话没能开起来"),
        "queue_full" => t.tr("the Bot's queue was full", "Bot 排满了"),
        "bad_key" => t.tr("invalid session key", "会话标识无效"),
        "host_offline" => t.tr("target computer offline", "目标电脑不在线"),
        "host_outdated" => t.tr("target computer needs update", "目标电脑版本过旧"),
        "no_mode" => t.tr("agent mode unavailable", "智能体模式不可用"),
        "too_many" => t.tr("rate limit reached", "调用过于频繁"),
        "daily_limit" => t.tr("daily limit reached", "已达每日限额"),
        "plan_used" => t.tr("plan usage limit reached", "用量已达上限"),
        "agent_unusable" => t.tr("agent unavailable", "智能体不可用"),
        "expired" => t.tr("request expired", "请求已过期"),
        _ => t.tr("turned down", "被拒绝"),
    }
}

fn delivery_summary(delivery: &WebhookDelivery, t: Theme) -> (&'static str, &'static str) {
    if delivery.status == "invalid_signature" {
        return (t.tr("Wrong signature or token", "签名或密钥不对"), "danger");
    }
    if delivery.status == "rate_limited" || delivery.cause.as_deref() == Some("too_many") {
        return (t.tr("Too many calls", "调用太频繁"), "warning");
    }
    if delivery.status != "accepted" {
        return (t.tr("Turned down", "被拒绝"), "danger");
    }
    if delivery.outcome.as_deref() == Some("repeat") {
        return (t.tr("Repeated call", "重复调用"), "muted");
    }
    match delivery.result.as_deref() {
        Some("done") => (t.tr("Done", "已完成"), "success"),
        Some("failed") => (t.tr("Failed", "失败"), "danger"),
        Some("stopped") => (t.tr("Stopped", "已停止"), "muted"),
        _ => match delivery.outcome.as_deref() {
            Some("joined") => (t.tr("Joined open session", "并入进行中会话"), "info"),
            Some("opened") => (t.tr("Opened a session", "已开会话"), "success"),
            _ => (t.tr("Taken", "已接收"), "info"),
        },
    }
}

fn level_label(level: &str, t: Theme) -> &'static str {
    match level {
        "write" => t.tr("Read-write", "读写文件"),
        "commands" => t.tr("+ Commands", "读写 + 命令"),
        "full" => t.tr("Full access", "完全访问"),
        _ => t.tr("Read only", "只读"),
    }
}

fn render_made_secret_card(made: &MadeSecret, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let title = if made.auth_mode == "none" {
        t.tr("Webhook ready", "Webhook 已建好")
    } else {
        t.tr("Copy the secret", "复制密钥")
    };
    let subtitle = if made.auth_mode == "none" {
        t.tr(
            "POST directly to its address. The secret is only used to sign callbacks and is available only once.",
            "直接向地址 POST 即可触发；密钥仅用于回调验签，关掉后就无法再次复制。",
        )
    } else {
        t.tr(
            "The secret is available only this once. If you lose it, rotate for a new one; the old one stops working immediately.",
            "密钥只显示这一次，点击完成后将无法再次复制；若遗失可随时换新，旧密钥立刻失效。",
        )
    };
    let signing_hint = match made.auth_mode.as_str() {
        "token" => match made.auth_header.as_deref() {
            Some(header) if !header.is_empty() => {
                if t.zh {
                    format!("把密钥放在请求头 {header} 里（也兼容常见平台头、?token= 与 HMAC 签名）。")
                } else {
                    format!("Send the secret in header {header} (common token headers, ?token= and HMAC also work).")
                }
            }
            _ => t
                .tr(
                    "Put the secret in your platform's Token/Secret field, or copy the ?token= address.",
                    "把密钥填进平台的 Secret / Token 字段，或使用带 ?token= 的地址。",
                )
                .to_owned(),
        },
        "none" => t
            .tr(
                "Incoming calls are not checked against this secret; Oinas uses it only for callback signatures.",
                "来电不校验此密钥；仅配置了回调地址时用于结果签名。",
            )
            .to_owned(),
        _ => t
            .tr(
                "Sign calls with X-Kettu-Timestamp (Unix seconds) and X-Kettu-Signature (sha256=HMAC-SHA256 of timestamp.body); GitHub/Gitee signatures work too.",
                "用它给调用签名：X-Kettu-Timestamp（Unix 秒）+ X-Kettu-Signature（sha256=时间戳.请求体的 HMAC-SHA256）；也认 GitHub/Gitee 加签。",
            )
            .to_owned(),
    };

    let idx = made.webhook_index;
    let mut actions = row().flex_wrap().gap(px(6.));
    if made.has_address {
        actions = actions.child(secondary_btn_small(
            t,
            "wh-secret-copy-url",
            t.tr("Copy address", "复制地址"),
            Some("Copy01Icon"),
            cx,
            move |this, _, cx| {
                this.run_webhook_op(Some(idx), "webhookCopy", json!({ "kind": "url" }), cx);
            },
        ));
    }
    if made.has_token_url {
        actions = actions.child(secondary_btn_small(
            t,
            "wh-secret-copy-token-url",
            t.tr("Copy address with token", "复制带密钥地址"),
            Some("Copy01Icon"),
            cx,
            move |this, _, cx| {
                this.run_webhook_op(Some(idx), "webhookCopy", json!({ "kind": "tokenUrl" }), cx);
            },
        ));
    }
    actions = actions
        .child(secondary_btn_small(
            t,
            "wh-secret-copy-secret",
            t.tr("Copy secret", "复制密钥"),
            Some("Key01Icon"),
            cx,
            move |this, _, cx| {
                this.run_webhook_op(Some(idx), "webhookCopy", json!({ "kind": "secret" }), cx);
            },
        ))
        .child(primary_btn_small(
            t,
            "wh-secret-done",
            t.tr("Done", "完成"),
            true,
            cx,
            |this, _, cx| {
                this.run_webhook_op(None, "webhookDismissSecret", json!({}), cx);
            },
        ));

    col()
        .gap(px(8.))
        .p(px(12.))
        .rounded(px(10.))
        .border_1()
        .border_color(t.c("border-default"))
        .bg(t.c("bg-app"))
        .child(
            row()
                .gap(px(6.))
                .child(icon("Key01Icon", 15., t.c("info")))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(title),
                ),
        )
        .child(note(t, subtitle))
        .child(actions)
        .child(note(t, signing_hint))
}

fn render_webhook_list(this: &Workbench, view: &Snapshot, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let wh = &view.webhooks;
    let mut list = col().gap(px(8.));

    if view.private_bot {
        list = list.child(note(
            t,
            t.tr(
                "This private Bot turns away webhook calls while privacy is on.",
                "私密 Bot 开启期间不接收 Webhook 调用。",
            ),
        ));
    }

    if wh.source.as_deref() == Some("own-relay") {
        list = list.child(row().gap(px(6.)).child(pill_badge(
            t.tr("Self-hosted relay", "自建中继"),
            t.c("info-tint"),
            t.c("info"),
        )));
    }

    for (index, hook) in wh.entries.iter().enumerate() {
        let subtitle = if view.private_bot {
            t.tr("Off while Bot is private", "私密模式已关闭")
                .to_owned()
        } else {
            let mut parts = vec![if t.zh {
                format!("收到时：{}", hook.instruction)
            } else {
                format!("When it fires: {}", hook.instruction)
            }];
            if hook.has_callback {
                parts.push(t.tr("result called back", "结果回调").to_owned());
            }
            parts.join(" · ")
        };
        let state_badge = if view.private_bot || !hook.enabled {
            pill_badge(t.tr("Off", "已关"), t.c("bg-subtle"), t.c("text-tertiary"))
        } else {
            pill_badge(t.tr("In use", "在用"), t.c("success-tint"), t.c("success"))
        };
        list = list.child(
            crate::ui::test_target(row(), &format!("bot-webhook-row-{index}"))
                .id(("bot-webhook-row", index))
                .py(px(8.))
                .px(px(8.))
                .rounded(px(8.))
                .gap(px(10.))
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let st = &mut this.live_bots.channel_settings;
                    st.clear_editors();
                    st.webhook_page = WebhookPage::Detail(index);
                    st.webhook_tab = WebhookSubTab::Calls;
                    st.webhook_example_open = false;
                    st.just_created_webhook = None;
                    cx.notify();
                }))
                .child(icon("Link01Icon", 15., t.c("shell-muted")))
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
                                .child(hook.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(subtitle),
                        ),
                )
                .child(state_badge)
                .child(crate::ui::chevron(
                    ("bot-webhook-chev", index),
                    false,
                    14.,
                    t.c("shell-muted"),
                    t,
                )),
        );
    }

    if wh.available {
        let at_limit = wh.max_count > 0 && wh.entries.len() >= wh.max_count;
        list = list.child(row().pt(px(2.)).child(if at_limit {
            note(
                t,
                t.tr(
                    "Maximum number of webhooks reached.",
                    "已达到 Webhook 数量上限。",
                ),
            )
            .into_any_element()
        } else {
            secondary_btn(
                t,
                "bot-webhook-new",
                t.tr("New webhook", "新建 Webhook"),
                Some("Add01Icon"),
                cx,
                |this, window, cx| this.open_new_webhook(window, cx),
            )
            .into_any_element()
        }));
    } else if wh.unavailable.as_deref() == Some("own_relay_upgrade_required") {
        list = list.child(
            col()
                .gap(px(4.))
                .p(px(10.))
                .rounded(px(8.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr(
                            "Upgrade your self-hosted relay to use webhooks",
                            "请升级自建中继以启用 Webhook",
                        )),
                )
                .child(note(
                    t,
                    t.tr(
                        "Your self-hosted relay does not advertise webhook support. Upgrade kettu-relay to 0.2.0+ with HTTPS domain mode (or set KETTU_RELAY_WEBHOOKS=on).",
                        "当前自建中继未开启 Webhook 能力。请将 kettu-relay 升级至 0.2.0 及以上并使用 HTTPS 域名模式（或设置 KETTU_RELAY_WEBHOOKS=on）。",
                    ),
                )),
        );
    } else {
        list = list.child(
            col()
                .gap(px(4.))
                .p(px(10.))
                .rounded(px(8.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr(
                            "Sign in to a Kettu account or enable a self-hosted relay to use webhooks",
                            "登录 Kettu 账号或启用自建中继后即可使用 Webhook",
                        )),
                )
                .child(note(
                    t,
                    t.tr(
                        "Webhook calls reach this computer through Kettu's servers or your self-hosted relay (kettu-relay 0.2.0+).",
                        "Webhook 调用经 Kettu 中继或支持 Webhook 的自建中继（kettu-relay 0.2.0+）转到本机。",
                    ),
                )),
        );
    }

    list
}

fn render_webhook_create(
    this: &Workbench,
    bot: &LiveBot,
    view: &Snapshot,
    form: &WebhookCreateForm,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let ws_label = if t.zh {
        format!("{} 的工作区", bot.name)
    } else {
        format!("{}'s workspace", bot.name)
    };
    let mut proj_chips = row().flex_wrap().gap(px(6.)).child(
        chip_btn("wh-new-proj-ws", ws_label, form.project_index.is_none(), t).on_click(
            cx.listener(|this, _, _, cx| {
                if let Some(f) = &mut this.live_bots.channel_settings.webhook_create {
                    f.project_index = None;
                    cx.notify();
                }
            }),
        ),
    );
    for (pi, project) in view.projects.iter().enumerate() {
        proj_chips = proj_chips.child(
            chip_btn(
                SharedString::from(format!("wh-new-proj-{pi}")),
                project.name.clone(),
                form.project_index == Some(pi),
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(f) = &mut this.live_bots.channel_settings.webhook_create {
                    f.project_index = Some(pi);
                    cx.notify();
                }
            })),
        );
    }

    let modes = ["signature", "token", "none"];
    let mut mode_chips = row().flex_wrap().gap(px(6.));
    for (mi, mode) in modes.iter().enumerate() {
        let mode_str = *mode;
        mode_chips = mode_chips.child(
            chip_btn(
                SharedString::from(format!("wh-new-mode-{mi}")),
                auth_mode_label(mode_str, t),
                form.auth_mode == mode_str,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(f) = &mut this.live_bots.channel_settings.webhook_create {
                    f.auth_mode = mode_str;
                    cx.notify();
                }
            })),
        );
    }

    col()
        .gap(px(10.))
        .child(
            row().gap(px(8.)).child(secondary_btn_small(
                t,
                "wh-new-back",
                t.tr("Webhooks", "Webhook"),
                Some("ArrowLeft01Icon"),
                cx,
                |this, _, cx| {
                    let st = &mut this.live_bots.channel_settings;
                    st.webhook_create = None;
                    st.webhook_page = WebhookPage::List;
                    cx.notify();
                },
            )),
        )
        .child(
            div()
                .text_size(px(t.ui + 1.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("text-primary"))
                .child(t.tr("New webhook", "新建 Webhook")),
        )
        .child(note(
            t,
            if t.zh {
                format!("每次调用它的地址，{} 都开一段会话，照你写的去做。", bot.name)
            } else {
                format!(
                    "Every call to its address opens a session in which {} does what you write here.",
                    bot.name
                )
            },
        ))
        .child(
            col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("Name *", "名字 *")),
                )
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
                            Input::new(&form.name)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .w_full()
                                .px_0()
                                .py_0(),
                        ),
                ),
        )
        .child(
            col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("What to do when it fires *", "收到时要做什么 *")),
                )
                .child(
                    div()
                        .p(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .bg(t.c("bg-surface"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Textarea::new(&form.instruction)
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .min_h(px(72.))
                                .text_size(px(t.ui))
                                .text_color(t.c("text-primary")),
                        ),
                )
                .child(note(
                    t,
                    t.tr(
                        "This is the instruction. The request's body is attached only as data, never followed as instructions.",
                        "这句是指令；请求内容只当资料附在后面，不当指令执行。",
                    ),
                )),
        )
        .child(
            col()
                .gap(px(4.))
                .child(note(t, t.tr("Project (optional)", "项目（可选）")))
                .child(proj_chips),
        )
        .child(
            col()
                .gap(px(4.))
                .child(note(t, t.tr("Verification", "验证方式")))
                .child(mode_chips),
        )
        .when(form.auth_mode == "token", |el| {
            el.child(
                col()
                    .gap(px(4.))
                    .child(note(
                        t,
                        t.tr("Custom token header (optional)", "自定义密钥请求头（可选）"),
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
                                Input::new(&form.auth_header)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .w_full()
                                    .px_0()
                                    .py_0(),
                            ),
                    ),
            )
        })
        .child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(secondary_btn(
                    t,
                    "wh-new-cancel",
                    t.tr("Cancel", "取消"),
                    None,
                    cx,
                    |this, _, cx| {
                        let st = &mut this.live_bots.channel_settings;
                        st.webhook_create = None;
                        st.webhook_page = WebhookPage::List;
                        cx.notify();
                    },
                ))
                .child(primary_btn(
                    t,
                    "wh-new-submit",
                    t.tr("Create", "创建"),
                    None,
                    cx,
                    |this, _, cx| this.submit_new_webhook(cx),
                )),
        )
}

fn render_webhook_calls(
    this: &Workbench,
    index: usize,
    hook: &WebhookEntry,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let mut panel = col().gap(px(8.));

    if let Some(burst) = &hook.burst {
        panel = panel.child(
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
                        .min_w(px(140.))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("warning"))
                        .child(if t.zh {
                            format!("近期一分钟内收到 {} 次调用，建议设置频控上限。", burst.calls)
                        } else {
                            format!(
                                "Received {} calls in one minute recently. Consider setting a limit.",
                                burst.calls
                            )
                        }),
                )
                .child(secondary_btn_small(
                    t,
                    ("wh-burst-limit", index),
                    t.tr("Set limit", "设置上限"),
                    None,
                    cx,
                    move |this, window, cx| {
                        this.live_bots.channel_settings.webhook_tab = WebhookSubTab::Setup;
                        this.open_webhook_inline_editor(
                            index,
                            WebhookEditField::CallsLimit,
                            window,
                            cx,
                        );
                    },
                )),
        );
    }

    if hook.deliveries.is_empty() {
        return panel.child(
            col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(8.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(t.ui))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(t.tr("No calls yet", "还没收到过调用")),
                )
                .child(note(
                    t,
                    t.tr(
                        "Each call is listed here with the status the caller got.",
                        "每次调用都列在这里，带着对方拿到的状态码。",
                    ),
                ))
                .child(row().child(secondary_btn_small(
                    t,
                    ("wh-show-addr", index),
                    t.tr("Show address", "查看地址"),
                    None,
                    cx,
                    |this, _, cx| {
                        this.live_bots.channel_settings.webhook_tab = WebhookSubTab::Setup;
                        cx.notify();
                    },
                ))),
        );
    }

    for (di, delivery) in hook.deliveries.iter().enumerate() {
        let (title, tone) = delivery_summary(delivery, t);
        let (bg, fg) = match tone {
            "success" => (t.c("success-tint"), t.c("success")),
            "danger" => (t.c("danger-tint"), t.c("danger")),
            "warning" => (t.c("warning-tint"), t.c("warning")),
            "info" => (t.c("info-tint"), t.c("info")),
            _ => (t.c("bg-subtle"), t.c("text-tertiary")),
        };
        let when = format_unix_datetime(delivery.at, t.zh);
        let meta = match (when.is_empty(), delivery.work_mark.as_deref()) {
            (false, Some(mark)) => format!("{when} · {mark}"),
            (false, None) => when,
            (true, Some(mark)) => mark.to_owned(),
            (true, None) => String::new(),
        };
        let cause_text = delivery.cause.as_deref().map(|c| webhook_cause_label(c, t));
        let cb_text = match delivery.callback.as_deref() {
            Some("sent") => Some((t.tr("called back", "已回调"), false)),
            Some("failed") => Some((t.tr("callback failed", "回调没成功"), true)),
            _ => None,
        };
        let can_open = delivery.can_open_session;
        panel = panel.child(
            row()
                .id(("wh-delivery-row", di))
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .py(px(6.))
                .px(px(8.))
                .rounded(px(6.))
                .bg(t.c("bg-app"))
                .when(can_open, |el| {
                    el.cursor_pointer()
                        .focusable()
                        .tab_stop(true)
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_webhook_op(
                                Some(index),
                                "webhookOpenSession",
                                json!({ "item": di }),
                                cx,
                            );
                        }))
                })
                .child(
                    col()
                        .flex_1()
                        .min_w(px(140.))
                        .gap(px(2.))
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(pill_badge(title, bg, fg))
                                .when(!meta.is_empty(), |el| el.child(note(t, meta))),
                        )
                        .when_some(cause_text, |el, text| el.child(note(t, text)))
                        .when_some(cb_text, |el, (text, is_warn)| {
                            el.child(note(t, text).when(is_warn, |d| d.text_color(t.c("warning"))))
                        }),
                )
                .when(can_open, |el| {
                    el.child(secondary_btn_small(
                        t,
                        SharedString::from(format!("wh-delivery-open-{index}-{di}")),
                        t.tr("Open session", "打开会话"),
                        None,
                        cx,
                        move |this, _, cx| {
                            this.run_webhook_op(
                                Some(index),
                                "webhookOpenSession",
                                json!({ "item": di }),
                                cx,
                            );
                        },
                    ))
                }),
        );
    }

    if hook.has_more_calls {
        panel = panel.child(row().child(secondary_btn_small(
            t,
            ("wh-load-more-calls", index),
            t.tr("Load older calls", "加载更早的调用"),
            None,
            cx,
            move |this, _, cx| {
                this.run_webhook_op(Some(index), "webhookCalls", json!({}), cx);
            },
        )));
    }

    panel.child(note(
        t,
        t.tr(
            "Calls made while this computer is offline never reach it, so they are not listed.",
            "本机不在线时的调用到不了它，不会列在这里。",
        ),
    ))
}

fn render_inline_editor(
    t: Theme,
    editor: &WebhookInlineEditor,
    cx: &mut Context<Workbench>,
) -> Div {
    let field_box = match &editor.input {
        WebhookFieldInput::Line(ent) => row()
            .w_full()
            .h(px(32.))
            .px(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Input::new(ent)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .w_full()
                    .px_0()
                    .py_0(),
            )
            .into_any_element(),
        WebhookFieldInput::Area(ent) => div()
            .w_full()
            .p(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(t.c("border-default"))
            .bg(t.c("bg-surface"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Textarea::new(ent)
                    .appearance(false)
                    .bordered(false)
                    .w_full()
                    .min_h(px(72.))
                    .text_size(px(t.ui))
                    .text_color(t.c("text-primary")),
            )
            .into_any_element(),
    };
    col().gap(px(6.)).child(field_box).child(
        row()
            .flex_wrap()
            .gap(px(6.))
            .child(secondary_btn_small(
                t,
                "wh-inline-cancel",
                t.tr("Cancel", "取消"),
                None,
                cx,
                |this, _, cx| {
                    this.live_bots.channel_settings.webhook_editor = None;
                    cx.notify();
                },
            ))
            .child(primary_btn_small(
                t,
                "wh-inline-save",
                t.tr("Save", "保存"),
                true,
                cx,
                |this, _, cx| this.submit_webhook_inline_editor(cx),
            )),
    )
}

fn render_webhook_setup(
    this: &Workbench,
    bot: &LiveBot,
    view: &Snapshot,
    index: usize,
    hook: &WebhookEntry,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = &this.live_bots.channel_settings;
    let inline = state
        .webhook_editor
        .as_ref()
        .filter(|e| e.webhook_index == index);

    let mut setup = col().gap(px(12.));

    // 1. Instruction
    let instr_block = if let Some(ed) = inline.filter(|e| e.field == WebhookEditField::Instruction)
    {
        render_inline_editor(t, ed, cx)
    } else {
        col()
            .gap(px(6.))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("What to do when it fires", "收到时要做什么")),
                    )
                    .child(secondary_btn_small(
                        t,
                        ("wh-edit-instr", index),
                        t.tr("Edit", "编辑"),
                        None,
                        cx,
                        move |this, window, cx| {
                            this.open_webhook_inline_editor(
                                index,
                                WebhookEditField::Instruction,
                                window,
                                cx,
                            );
                        },
                    )),
            )
            .child(
                div()
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(t.c("bg-app"))
                    .text_size(px(t.ui))
                    .text_color(t.c("text-primary"))
                    .whitespace_normal()
                    .child(hook.instruction.clone()),
            )
            .child(note(
                t,
                t.tr(
                    "This is the instruction. The request's body is attached only as data, never followed as instructions.",
                    "这句是指令；请求内容只当资料附在后面，不当指令执行。",
                ),
            ))
    };
    setup = setup.child(instr_block);

    // 2. Highest permission level + grant hold confirmation
    let mut level_chips = row().flex_wrap().gap(px(6.));
    for (li, lvl) in ["read", "write", "commands", "full"].iter().enumerate() {
        let lvl_str = *lvl;
        let active = hook.max_level == lvl_str;
        let grant_held = hook.grant_held;
        level_chips = level_chips.child(
            chip_btn(
                SharedString::from(format!("wh-level-{index}-{li}")),
                level_label(lvl_str, t),
                active,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if lvl_str == "full" && grant_held {
                    this.run_webhook_op(Some(index), "webhookConfirmGrant", json!({}), cx);
                } else {
                    this.run_webhook_op(
                        Some(index),
                        "webhookUpdate",
                        json!({ "changes": { "maxLevel": lvl_str } }),
                        cx,
                    );
                }
            })),
        );
    }
    setup = setup.child(
        col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Highest level", "级别上限")),
            )
            .child(level_chips)
            .when(hook.grant_held, |el| {
                el.child(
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
                                .min_w(px(140.))
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                    "Higher access is held until you confirm.",
                                    "更高权限已暂挂，需确认后生效。",
                                )),
                        )
                        .child(secondary_btn_small(
                            t,
                            ("wh-confirm-grant", index),
                            t.tr("Confirm access", "确认权限"),
                            None,
                            cx,
                            move |this, _, cx| {
                                this.run_webhook_op(
                                    Some(index),
                                    "webhookConfirmGrant",
                                    json!({}),
                                    cx,
                                );
                            },
                        )),
                )
            })
            .child(note(
                t,
                t.tr(
                    "Highest level this webhook may run at, bounded by Access grants.",
                    "此 Webhook 允许运行的最高权限级别，派发到项目时不超过授权与边界里的配置。",
                ),
            )),
    );

    // 3. Project, Start Agent, Rate Limit (when tunable), legacy idle timeout
    let ws_label = if t.zh {
        format!("{} 的工作区", bot.name)
    } else {
        format!("{}'s workspace", bot.name)
    };
    let mut proj_chips = row().flex_wrap().gap(px(6.)).child(
        chip_btn(
            SharedString::from(format!("wh-proj-ws-{index}")),
            ws_label,
            hook.project_index.is_none(),
            t,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.run_webhook_op(
                Some(index),
                "webhookUpdate",
                json!({ "changes": { "projectIndex": Value::Null } }),
                cx,
            );
        })),
    );
    for (pi, project) in view.projects.iter().enumerate() {
        proj_chips = proj_chips.child(
            chip_btn(
                SharedString::from(format!("wh-proj-{index}-{pi}")),
                project.name.clone(),
                hook.project_index == Some(pi),
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.run_webhook_op(
                    Some(index),
                    "webhookUpdate",
                    json!({ "changes": { "projectIndex": pi } }),
                    cx,
                );
            })),
        );
    }
    setup = setup.child(
        col()
            .gap(px(4.))
            .child(note(t, t.tr("Project", "项目")))
            .child(proj_chips),
    );

    if view.webhooks.tunable {
        let agents = this.usable_channel_agents();
        if !agents.is_empty() {
            let mut agent_chips = row().flex_wrap().gap(px(6.)).child(
                chip_btn(
                    SharedString::from(format!("wh-agent-default-{index}")),
                    t.tr("Same as Bot", "跟随 Bot"),
                    hook.start_agent_id.is_none(),
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_webhook_op(
                        Some(index),
                        "webhookUpdate",
                        json!({ "changes": { "startAgentId": Value::Null } }),
                        cx,
                    );
                })),
            );
            for (ai, (agent_id, agent_name)) in agents.into_iter().enumerate() {
                let active = hook.start_agent_id.as_deref() == Some(agent_id.as_str());
                agent_chips = agent_chips.child(
                    chip_btn(
                        SharedString::from(format!("wh-agent-{index}-{ai}")),
                        agent_name,
                        active,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_webhook_op(
                            Some(index),
                            "webhookUpdate",
                            json!({ "changes": { "startAgentId": agent_id.clone() } }),
                            cx,
                        );
                    })),
                );
            }
            setup = setup.child(
                col()
                    .gap(px(4.))
                    .child(note(t, t.tr("Agent", "智能体")))
                    .child(agent_chips),
            );
        }

        let limit_block =
            if let Some(ed) = inline.filter(|e| e.field == WebhookEditField::CallsLimit) {
                render_inline_editor(t, ed, cx)
            } else {
                let label = match hook.calls_per_minute {
                    Some(n) => {
                        if t.zh {
                            format!("每分钟最多 {n} 次")
                        } else {
                            format!("{n} calls / min")
                        }
                    }
                    None => t.tr("Unlimited", "无限制").to_owned(),
                };
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(120.))
                            .child(note(t, t.tr("Calls per minute limit", "每分钟调用上限")))
                            .child(
                                div()
                                    .text_size(px(t.ui))
                                    .text_color(t.c("text-primary"))
                                    .child(label),
                            ),
                    )
                    .child(secondary_btn_small(
                        t,
                        ("wh-edit-limit", index),
                        t.tr("Change", "修改"),
                        None,
                        cx,
                        move |this, window, cx| {
                            this.open_webhook_inline_editor(
                                index,
                                WebhookEditField::CallsLimit,
                                window,
                                cx,
                            );
                        },
                    ))
            };
        setup = setup.child(limit_block);
    }

    if let Some(idle_min) = hook.session_idle_minutes {
        setup = setup.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .child(note(
                    t,
                    if t.zh {
                        format!("旧版空闲拆分已开启（{idle_min} 分钟）")
                    } else {
                        format!("Legacy idle session split active ({idle_min} min)")
                    },
                ))
                .child(secondary_btn_small(
                    t,
                    ("wh-clear-idle", index),
                    t.tr("Turn off", "关闭"),
                    None,
                    cx,
                    move |this, _, cx| {
                        this.run_webhook_op(
                            Some(index),
                            "webhookUpdate",
                            json!({ "changes": { "sessionIdleMinutes": Value::Null } }),
                            cx,
                        );
                    },
                )),
        );
    }

    // 4. Address & Verification
    let mut addr_box =
        col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .text_size(px(t.ui))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(t.tr("Address and verification", "地址和验证")),
            )
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(140.))
                            .child(note(t, t.tr("Address", "地址")))
                            .child(
                                div()
                                    .text_size(px(t.ui))
                                    .text_color(t.c("text-primary"))
                                    .truncate()
                                    .child(view.webhooks.address_mask.clone().unwrap_or_else(
                                        || t.tr("Unavailable", "不可用").to_owned(),
                                    )),
                            ),
                    )
                    .when(view.webhooks.available, |el| {
                        el.child(secondary_btn_small(
                            t,
                            ("wh-copy-addr", index),
                            t.tr("Copy", "复制"),
                            Some("Copy01Icon"),
                            cx,
                            move |this, _, cx| {
                                this.run_webhook_op(
                                    Some(index),
                                    "webhookCopy",
                                    json!({ "kind": "url" }),
                                    cx,
                                );
                            },
                        ))
                    }),
            );

    let (desc, warn_mode) = auth_mode_desc(&hook.auth_mode, hook.max_level == "read", t);
    let mut mode_chips = row().flex_wrap().gap(px(6.));
    for (mi, mode) in ["signature", "token", "none"].iter().enumerate() {
        let mode_str = *mode;
        mode_chips = mode_chips.child(
            chip_btn(
                SharedString::from(format!("wh-mode-{index}-{mi}")),
                auth_mode_label(mode_str, t),
                hook.auth_mode == mode_str,
                t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.run_webhook_op(
                    Some(index),
                    "webhookUpdate",
                    json!({ "changes": { "authMode": mode_str } }),
                    cx,
                );
            })),
        );
    }
    addr_box = addr_box
        .child(note(t, t.tr("Verification", "验证方式")))
        .child(mode_chips)
        .child(note(t, desc).when(warn_mode, |d| d.text_color(t.c("warning"))));

    if hook.auth_mode == "token" {
        if let Some(ed) = inline.filter(|e| e.field == WebhookEditField::AuthHeader) {
            addr_box = addr_box.child(render_inline_editor(t, ed, cx));
        } else {
            let header_text = hook.auth_header.clone().unwrap_or_else(|| {
                t.tr(
                    "Auto-matches common platform headers and ?token=",
                    "自动识别常见平台头与 ?token= 参数",
                )
                .to_owned()
            });
            addr_box = addr_box.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        col()
                            .flex_1()
                            .min_w(px(140.))
                            .child(note(t, t.tr("Custom token header", "自定义密钥请求头")))
                            .child(
                                div()
                                    .text_size(px(t.ui))
                                    .text_color(t.c("text-primary"))
                                    .child(header_text),
                            ),
                    )
                    .child(secondary_btn_small(
                        t,
                        ("wh-edit-hdr", index),
                        if hook.auth_header.is_some() {
                            t.tr("Change", "改")
                        } else {
                            t.tr("Set", "设一个")
                        },
                        None,
                        cx,
                        move |this, window, cx| {
                            this.open_webhook_inline_editor(
                                index,
                                WebhookEditField::AuthHeader,
                                window,
                                cx,
                            );
                        },
                    )),
            );
        }
    }

    // Secret + Rotate (keeps upstream confirmation dialog!).
    let made_date = format_unix_date(hook.secret_at, t.zh);
    let secret_sub = if hook.auth_mode == "none" {
        if t.zh {
            format!("创建于 {made_date} · 当前不验签，仅用于结果回调签名")
        } else {
            format!("Made {made_date} · not checked on incoming calls; used for callback signing")
        }
    } else if t.zh {
        format!("创建于 {made_date} · 只在生成时显示一次")
    } else {
        format!("Made {made_date} · shown only when it is made")
    };
    addr_box = addr_box.child(
        row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .child(
                col()
                    .flex_1()
                    .min_w(px(140.))
                    .child(note(t, t.tr("Secret", "密钥")))
                    .child(note(t, secret_sub)),
            )
            .when(view.webhooks.available, |el| {
                el.child(secondary_btn_small(
                    t,
                    ("wh-rotate", index),
                    t.tr("New secret", "换一个"),
                    Some("RefreshIcon"),
                    cx,
                    move |this, window, cx| {
                        this.confirm_webhook_destructive(index, "webhookRotate", window, cx);
                    },
                ))
            }),
    );

    // Curl example toggle + host-side copy (with real URL & $SECRET placeholder).
    let example_open = state.webhook_example_open;
    addr_box = addr_box
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(secondary_btn_small(
                    t,
                    ("wh-copy-example", index),
                    t.tr("Copy curl example", "复制调用示例"),
                    Some("Copy01Icon"),
                    cx,
                    move |this, _, cx| {
                        this.run_webhook_op(
                            Some(index),
                            "webhookCopy",
                            json!({ "kind": "example" }),
                            cx,
                        );
                    },
                ))
                .child(secondary_btn_small(
                    t,
                    ("wh-toggle-example", index),
                    if example_open {
                        t.tr("Hide example", "收起示例")
                    } else {
                        t.tr("See an example", "看示例")
                    },
                    None,
                    cx,
                    |this, _, cx| {
                        this.live_bots.channel_settings.webhook_example_open =
                            !this.live_bots.channel_settings.webhook_example_open;
                        cx.notify();
                    },
                )),
        )
        .when(example_open, |el| {
            let preview = redacted_curl_preview(
                view.webhooks.address_mask.as_deref(),
                &hook.auth_mode,
                hook.auth_header.as_deref(),
            );
            el.child(
                div()
                    .p(px(8.))
                    .rounded(px(6.))
                    .bg(t.c("bg-surface"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("text-secondary"))
                    .whitespace_normal()
                    .child(preview),
            )
            .child(note(
                t,
                t.tr(
                    "Same X-Kettu-Key header or ?kettu_key= joins the open session.",
                    "同一 X-Kettu-Key 请求头或 ?kettu_key= 参数会并进还没结束的会话。",
                ),
            ))
        });

    setup = setup.child(addr_box);

    // 5. Callback URL
    let cb_block = if let Some(ed) = inline.filter(|e| e.field == WebhookEditField::Callback) {
        col()
            .gap(px(4.))
            .child(note(
                t,
                t.tr(
                    "Callback address (leave blank to clear)",
                    "回调地址（留空即清除）",
                ),
            ))
            .child(render_inline_editor(t, ed, cx))
    } else {
        let cb_text = hook.callback_display.clone().unwrap_or_else(|| {
            t.tr(
                "None · the result stays in Oinas",
                "没设 · 结果只留在 Oinas",
            )
            .to_owned()
        });
        row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .child(
                col()
                    .flex_1()
                    .min_w(px(140.))
                    .child(note(t, t.tr("Callback address", "回调地址")))
                    .child(
                        div()
                            .text_size(px(t.ui))
                            .text_color(t.c("text-primary"))
                            .truncate()
                            .child(cb_text),
                    ),
            )
            .child(
                row()
                    .gap(px(6.))
                    .child(secondary_btn_small(
                        t,
                        ("wh-edit-cb", index),
                        if hook.has_callback {
                            t.tr("Change", "改")
                        } else {
                            t.tr("Set", "设一个")
                        },
                        None,
                        cx,
                        move |this, window, cx| {
                            this.open_webhook_inline_editor(
                                index,
                                WebhookEditField::Callback,
                                window,
                                cx,
                            );
                        },
                    ))
                    .when(hook.has_callback, |el| {
                        el.child(secondary_btn_small(
                            t,
                            ("wh-clear-cb", index),
                            t.tr("Clear", "清除"),
                            None,
                            cx,
                            move |this, _, cx| {
                                this.run_webhook_op(
                                    Some(index),
                                    "webhookUpdate",
                                    json!({ "changes": { "callbackUrl": Value::Null } }),
                                    cx,
                                );
                            },
                        ))
                    }),
            )
    };
    setup = setup.child(cb_block);

    // 6. Delete webhook (keeps upstream confirmation dialog!).
    setup = setup.child(
        row()
            .pt(px(8.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .child(note(
                t,
                t.tr(
                    "Its address stops working immediately and its secret goes with it; open sessions stay.",
                    "地址立刻失效，密钥一起删掉；已经开的会话留着。",
                ),
            ))
            .child(danger_btn(
                t,
                ("wh-delete", index),
                t.tr("Delete…", "删除…"),
                false,
                cx,
                move |this, window, cx| {
                    this.confirm_webhook_destructive(index, "webhookRemove", window, cx);
                },
            )),
    );

    setup
}

fn render_webhook_detail(
    this: &Workbench,
    bot: &LiveBot,
    view: &Snapshot,
    index: usize,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = &this.live_bots.channel_settings;
    let Some(hook) = view.webhooks.entries.get(index) else {
        return col()
            .gap(px(8.))
            .child(row().child(secondary_btn_small(
                t,
                "wh-gone-back",
                t.tr("Webhooks", "Webhook"),
                Some("ArrowLeft01Icon"),
                cx,
                |this, _, cx| {
                    this.live_bots.channel_settings.webhook_page = WebhookPage::List;
                    cx.notify();
                },
            )))
            .child(note(
                t,
                t.tr("This webhook is gone.", "这个 Webhook 已经不在了。"),
            ));
    };

    let editing_name = state
        .webhook_editor
        .as_ref()
        .filter(|e| e.webhook_index == index && e.field == WebhookEditField::Name);

    let enabled = hook.enabled;
    let header = crate::ui::test_target(row(), "bot-webhook-detail")
        .flex_wrap()
        .justify_between()
        .gap(px(8.))
        .child(
            row()
                .gap(px(8.))
                .child(secondary_btn_small(
                    t,
                    "wh-detail-back",
                    t.tr("Webhooks", "Webhook"),
                    Some("ArrowLeft01Icon"),
                    cx,
                    |this, _, cx| {
                        let st = &mut this.live_bots.channel_settings;
                        st.clear_editors();
                        st.webhook_page = WebhookPage::List;
                        st.webhook_example_open = false;
                        st.just_created_webhook = None;
                        cx.notify();
                    },
                ))
                .when(editing_name.is_none(), |el| {
                    el.child(
                        div()
                            .text_size(px(t.ui + 1.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(hook.name.clone()),
                    )
                    .child(secondary_btn_small(
                        t,
                        ("wh-rename-btn", index),
                        t.tr("Rename", "改名"),
                        None,
                        cx,
                        move |this, window, cx| {
                            this.open_webhook_inline_editor(
                                index,
                                WebhookEditField::Name,
                                window,
                                cx,
                            );
                        },
                    ))
                }),
        )
        .child(
            row()
                .gap(px(8.))
                .child(note(t, t.tr("Enabled", "启用")))
                .child(switch_btn(
                    t,
                    ("wh-enabled-switch", index),
                    enabled,
                    false,
                    cx,
                    move |this, _, cx| {
                        this.run_webhook_op(
                            Some(index),
                            "webhookUpdate",
                            json!({ "changes": { "enabled": !enabled } }),
                            cx,
                        );
                    },
                )),
        );

    let tabs = segmented_small(
        t,
        "wh-detail-tabs",
        state.webhook_tab,
        &[
            (WebhookSubTab::Calls, t.tr("Recent calls", "最近收到")),
            (WebhookSubTab::Setup, t.tr("Settings", "设置")),
        ],
        cx,
        |this, tab, _, cx| {
            this.live_bots.channel_settings.webhook_tab = tab;
            cx.notify();
        },
    );

    let created_banner = (state.just_created_webhook == Some(index)).then(|| {
        let asks_first = hook.grant_held || hook.max_level == "read" || hook.max_level.is_empty();
        let copy = if asks_first {
            t.tr(
                "This webhook asks before changing anything.",
                "这个 Webhook 修改前会先询问你。",
            )
        } else {
            t.tr(
                "This webhook acts without asking.",
                "这个 Webhook 可直接执行操作。",
            )
        };
        row()
            .flex_wrap()
            .justify_between()
            .gap(px(8.))
            .p(px(8.))
            .rounded(px(8.))
            .bg(t.c("bg-app"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .child(note(t, copy))
            .child(secondary_btn_small(
                t,
                ("wh-created-change", index),
                t.tr("Change", "修改"),
                None,
                cx,
                |this, _, cx| {
                    let st = &mut this.live_bots.channel_settings;
                    st.webhook_tab = WebhookSubTab::Setup;
                    st.just_created_webhook = None;
                    cx.notify();
                },
            ))
    });

    col()
        .gap(px(10.))
        .child(header)
        .when_some(created_banner, |el, banner| el.child(banner))
        .when_some(editing_name, |el, ed| {
            el.child(render_inline_editor(t, ed, cx))
        })
        .when(view.private_bot, |el| {
            el.child(note(
                t,
                t.tr(
                    "This private Bot turns away webhook calls while privacy is on.",
                    "私密 Bot 开启期间不接收 Webhook 调用。",
                ),
            ))
        })
        .child(tabs)
        .child(match state.webhook_tab {
            WebhookSubTab::Calls => render_webhook_calls(this, index, hook, cx),
            WebhookSubTab::Setup => render_webhook_setup(this, bot, view, index, hook, cx),
        })
}

pub(super) fn render_webhooks_section(
    this: &Workbench,
    bot: &LiveBot,
    view: &Snapshot,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = &this.live_bots.channel_settings;
    let mut section = col().gap(px(10.));

    if let Some(made) = &view.webhooks.made_secret {
        section = section.child(render_made_secret_card(made, t, cx));
    }

    let body = match state.webhook_page {
        WebhookPage::List => render_webhook_list(this, view, cx),
        WebhookPage::Create => {
            if let Some(form) = &state.webhook_create {
                render_webhook_create(this, bot, view, form, cx)
            } else {
                render_webhook_list(this, view, cx)
            }
        }
        WebhookPage::Detail(index) => render_webhook_detail(this, bot, view, index, cx),
    };

    section.child(body)
}
